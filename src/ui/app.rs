//! The window: header, status banner, the current screen, dialogs and toasts.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use egui::{Align2, RichText, Ui, Vec2};

use super::dialogs::{Answer, MessageDialog};
use super::gamepad::{Gamepad, PadButton};
use super::images::{self, ImageCache};
use super::setup::{SetupEvent, SetupFlow, SetupWork};
use super::welcome::{WelcomeAction, WelcomeScreen};
use super::widgets::{self, ButtonKind, Tone};
use super::{FolderPicker, UriOpener};
use super::{motion, theme};
use crate::path_display::display_path;
use crate::settings::{Settings, Value, WINDOW_HEIGHT_KEY, WINDOW_MAXIMIZED_KEY, WINDOW_WIDTH_KEY};
use crate::setup::config;
use crate::setup::restore::{self, RestoreReport};
use crate::steam::game::{Game, GameKind};
use crate::steam::library::{DetectionResult, resolve_granted_steam_library};
use crate::steam::shadow;
use crate::{tr, trf};

const TOAST_SECONDS: f64 = 4.0;
/// Toasts sit this far above the bottom of the window, clear of the footer.
const TOAST_OFFSET: Vec2 = Vec2::new(0.0, -110.0);
const ISSUES_URL: &str = "https://github.com/astrovm/AdventureMods/issues";

/// Everything the app does outside itself. Tests swap these for fakes.
#[derive(Clone)]
pub struct Services {
    pub open_uri: UriOpener,
    pub open_manager: fn(&Path, u64) -> std::io::Result<()>,
    pub pick_folder: FolderPicker,
    pub detect_games: fn(&[PathBuf]) -> DetectionResult,
    pub restore_game: fn(&Path, GameKind) -> anyhow::Result<RestoreReport>,
    pub setup: SetupWork,
}

impl Services {
    pub fn real() -> Self {
        Self {
            open_uri: std::rc::Rc::new(super::launch_uri),
            open_manager: super::launch_manager,
            pick_folder: std::rc::Rc::new(super::pick_library_folder),
            detect_games: crate::steam::library::detect_games_with_extra_libraries,
            restore_game: restore::restore_original_game,
            setup: SetupWork::real(),
        }
    }
}

/// The smallest the UI shrinks to in a small window, so text stays readable.
const MIN_ZOOM: f32 = 0.8;
/// The biggest the UI grows to in a big window.
const MAX_ZOOM: f32 = 2.0;
/// Zoom steps per 100%. Every zoom lays out and draws text anew, so a few
/// steps keep resizing smooth.
const ZOOM_STEPS: f32 = 40.0;

/// Scale the UI with the window, so it keeps the layout instead of cutting
/// off the mod preview in a small window or looking tiny in a big one.
fn fit_zoom_to_window(ctx: &egui::Context) {
    let zoom = ctx.zoom_factor();
    let wanted = zoom_for_window(ctx.content_rect().size() * zoom);
    if wanted != zoom {
        ctx.set_zoom_factor(wanted);
        // Lay out again at the new zoom, so the old one never shows.
        ctx.request_discard("zoom follows the window");
    }
}

/// The zoom that fits the layout in a window of `size`, unzoomed.
fn zoom_for_window(size: Vec2) -> f32 {
    let fit = (size.x / super::LAYOUT_WIDTH).min(size.y / super::LAYOUT_HEIGHT);
    // Rounded down, so the layout still fits.
    ((fit * ZOOM_STEPS).floor() / ZOOM_STEPS).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// The first window's size on a `monitor`: two thirds of its height in the
/// layout's shape, so it looks the same on every screen, but at least the
/// default size and never bigger than the monitor.
fn first_window_size(monitor: Vec2) -> Vec2 {
    let height = (monitor.y * 2.0 / 3.0).max(super::DEFAULT_HEIGHT);
    let size = Vec2::new(height * super::LAYOUT_WIDTH / super::LAYOUT_HEIGHT, height);
    size.min(monitor)
}

/// `size` shrunk to fit on a `monitor`, or `None` when it already fits.
fn fit_to_monitor(size: Vec2, monitor: Vec2) -> Option<Vec2> {
    let fitted = size.min(monitor);
    (fitted != size).then_some(fitted)
}

/// The window size to restore next time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowState {
    pub size: Vec2,
    pub maximized: bool,
    /// Whether the size came from an earlier run.
    pub saved: bool,
}

impl WindowState {
    pub fn load(settings: Option<&Settings>) -> Self {
        let int = |key| settings.and_then(|settings| settings.int(key));
        Self {
            size: Vec2::new(
                int(WINDOW_WIDTH_KEY).map_or(super::DEFAULT_WIDTH, |width| width as f32),
                int(WINDOW_HEIGHT_KEY).map_or(super::DEFAULT_HEIGHT, |height| height as f32),
            ),
            maximized: settings
                .and_then(|settings| settings.boolean(WINDOW_MAXIMIZED_KEY))
                .unwrap_or(false),
            saved: int(WINDOW_WIDTH_KEY).is_some() && int(WINDOW_HEIGHT_KEY).is_some(),
        }
    }
}

enum Dialog {
    ConfirmRestore(Game, MessageDialog),
    SteamVerify(GameKind, MessageDialog),
    About(MessageDialog),
}

struct Toast {
    text: String,
    until: f64,
}

impl Toast {
    /// From 0 to 1 while it appears, 1 while shown, and back to 0 as it
    /// leaves.
    fn fade(&self, now: f64) -> f32 {
        let shown = now - (self.until - TOAST_SECONDS);
        let left = self.until - now;
        (shown.min(left) / motion::SCREEN).clamp(0.0, 1.0) as f32
    }
}

/// A scan of the Steam libraries running in the background.
struct Scan {
    id: u64,
    result: Receiver<anyhow::Result<DetectionResult>>,
}

#[derive(Clone)]
enum FolderRequest {
    Steam(PathBuf),
    ShadowSteam,
    Shadow,
}

pub struct AdventureModsApp {
    services: Services,
    settings: Option<Settings>,
    extra_library_paths: Vec<PathBuf>,
    latest_scan: u64,
    scan: Option<Scan>,
    welcome: WelcomeScreen,
    setup: Option<SetupFlow>,
    status: Option<(String, bool)>,
    toasts: Vec<Toast>,
    dialog: Option<Dialog>,
    restoring: Option<(GameKind, Receiver<anyhow::Result<RestoreReport>>)>,
    granting: Option<(FolderRequest, Receiver<Option<PathBuf>>)>,
    images: Option<ImageCache>,
    gamepad: Option<Gamepad>,
    pad_presses: Vec<PadButton>,
    /// Keyboard or controller in use: keep something focused.
    navigating: bool,
    window: WindowState,
    /// Whether the window was checked against its monitor yet.
    fitted: bool,
    transition: motion::ScreenTransition,
    logo: Option<egui::TextureHandle>,
}

impl AdventureModsApp {
    pub fn new(services: Services, settings: Option<Settings>) -> Self {
        let extra_library_paths = config::load_extra_library_paths(settings.as_ref());
        let window = WindowState::load(settings.as_ref());
        let mut app = Self {
            services,
            settings,
            extra_library_paths,
            latest_scan: 0,
            scan: None,
            welcome: WelcomeScreen::default(),
            setup: None,
            status: None,
            toasts: Vec::new(),
            dialog: None,
            restoring: None,
            granting: None,
            images: None,
            gamepad: None,
            pad_presses: Vec::new(),
            navigating: false,
            window,
            fitted: false,
            transition: motion::ScreenTransition::default(),
            logo: None,
        };
        app.detect_games();
        app
    }

    pub fn set_gamepad(&mut self, gamepad: Gamepad) {
        self.gamepad = Some(gamepad);
    }

    pub fn window_state(&self) -> WindowState {
        self.window
    }

    /// Start a scan. A newer scan replaces the result of an older one.
    fn detect_games(&mut self) {
        self.latest_scan = self.latest_scan.wrapping_add(1);
        let id = self.latest_scan;
        let extra = self.extra_library_paths.clone();
        let detect = self.services.detect_games;
        let (tx, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(|| detect(&extra));
            let _ = tx.send(crate::blocking::spawn_result(outcome));
        });
        self.scan = Some(Scan { id, result });
    }

    fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Show the outcome of scan `id`, unless a newer scan replaced it.
    fn apply_scan(&mut self, id: u64, result: anyhow::Result<DetectionResult>) {
        if id != self.latest_scan {
            return;
        }
        match result {
            Ok(result) => {
                self.welcome.set_result(result);
                self.status = None;
            }
            Err(err) => {
                tracing::error!("Failed to detect games: {err}");
                self.show_status(
                    trf!("Failed to detect Steam libraries: {error}", error = err),
                    true,
                );
            }
        }
    }

    pub fn show_status(&mut self, message: impl Into<String>, is_error: bool) {
        self.status = Some((message.into(), is_error));
    }

    fn visible_status(&self) -> Option<(&str, bool)> {
        if let Some(message) = self
            .setup
            .as_ref()
            .and_then(|setup| setup.step_notice.get())
        {
            return Some((message, true));
        }
        self.status
            .as_ref()
            .map(|(text, error)| (text.as_str(), *error))
    }

    fn toast(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        let now = ctx.input(|input| input.time);
        self.toasts.push(Toast {
            text: text.into(),
            until: now + TOAST_SECONDS,
        });
    }

    /// Remember a newly granted library and scan again.
    fn library_access_granted(&mut self, path: PathBuf) {
        if !self.extra_library_paths.contains(&path) {
            self.extra_library_paths.push(path);
            config::save_extra_library_paths(self.settings.as_mut(), &self.extra_library_paths);
        }
        self.detect_games();
    }

    fn request_library_access(&mut self, expected: PathBuf) {
        let answer = (self.services.pick_folder)(&expected);
        self.granting = Some((FolderRequest::Steam(expected), answer));
    }

    /// A second grant can be for Proton on another disk. Keep the selected
    /// Steam client and its account separate from that library.
    fn proton_library(&self, folder: &Path) -> Option<(PathBuf, PathBuf)> {
        let chosen = self
            .setup
            .as_ref()
            .and_then(SetupFlow::steam_root)
            .or_else(|| {
                self.settings
                    .as_ref()?
                    .string(shadow::STEAM_FOLDER)
                    .map(Path::new)
            });
        let roots = match chosen {
            Some(root) => vec![root.to_path_buf()],
            None => crate::steam::library::steam_roots(),
        };
        let mut clients = std::collections::BTreeMap::new();
        for root in roots {
            if shadow::is_client(&root)
                && let Some(path) = crate::external::proton::granted_proton_library(&root, folder)
            {
                clients.insert(shadow::host_path(&root), (root, path));
            }
        }
        if clients.len() == 1 {
            clients.pop_first().map(|(_, pair)| pair)
        } else {
            None
        }
    }

    fn folder_chosen(&mut self, request: &FolderRequest, folder: Option<PathBuf>) {
        let Some(folder) = folder else {
            tracing::info!("Library access dialog cancelled or failed");
            return;
        };
        if let FolderRequest::ShadowSteam = request {
            if !shadow::is_client(&folder) {
                if let Some((root, library)) = self.proton_library(&folder)
                    && let Some(setup) = &mut self.setup
                {
                    setup.grant_proton_library(root, library.clone());
                    self.library_access_granted(library);
                } else {
                    let hint = tr!(
                        "Choose the Steam folder that contains config and userdata, or its library with Proton 10.0."
                    );
                    if let Some(setup) = &self.setup {
                        let _ = setup.step_notice.set(hint.to_owned());
                    } else {
                        self.show_status(hint, true);
                    }
                }
                return;
            }
            if let Some(settings) = &mut self.settings {
                settings.set(
                    shadow::STEAM_FOLDER,
                    Value::String(folder.display().to_string()),
                );
            }
            if let Some(setup) = &mut self.setup {
                setup.recheck_steam(folder.clone());
            }
            self.library_access_granted(folder);
            return;
        }
        let FolderRequest::Steam(expected) = request else {
            if !shadow::is_install(&folder) {
                self.show_status(shadow::folder_hint(), true);
                return;
            }
            let folder = crate::steam::library::try_canonicalize(&folder);
            let game = self.welcome.choose_shadow_folder(folder.clone());
            self.library_access_granted(folder);
            self.open_setup(game);
            return;
        };
        let Some(resolved) = resolve_granted_steam_library(&folder, expected) else {
            tracing::warn!(
                selected = %folder.display(),
                expected = %expected.display(),
                "Granted folder is not a usable Steam library"
            );
            self.show_status(
                trf!(
                    "That folder is not the requested Steam library. Select {path} (it must contain a steamapps folder).",
                    path = display_path(expected)
                ),
                true,
            );
            return;
        };
        tracing::info!(
            selected = %folder.display(),
            expected = %expected.display(),
            resolved = %resolved.display(),
            "Granted Steam library access"
        );
        self.library_access_granted(resolved);
    }

    fn restore_game(&mut self, game: Game) {
        let kind = game.kind;
        let restore = self.services.restore_game;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(|| restore::restore_confirmed(&game, restore));
            let _ = tx.send(crate::blocking::flatten_spawn_result(outcome));
        });
        self.restoring = Some((kind, rx));
    }

    fn restored(
        &mut self,
        ctx: &egui::Context,
        kind: GameKind,
        result: anyhow::Result<RestoreReport>,
    ) {
        match result {
            Ok(report) => {
                self.toast(ctx, trf!("{game} was restored.", game = kind.name()));
                self.detect_games();
                if report.needs_steam_verify {
                    self.dialog = Some(Dialog::SteamVerify(kind, steam_verify_dialog(kind)));
                }
            }
            Err(err) => {
                tracing::error!("Failed to restore {}: {err:#}", kind.name());
                self.show_status(
                    trf!(
                        "Could not restore {game}: {error}",
                        game = kind.name(),
                        error = err
                    ),
                    true,
                );
            }
        }
    }

    fn verify_in_steam(&self, kind: GameKind) {
        if let Some(uri) = restore::steam_verify_uri(kind) {
            (self.services.open_uri)(&uri);
        }
    }

    fn open_setup(&mut self, game: Game) {
        self.status = None;
        let languages = config::load_language_selection(self.settings.as_ref(), game.kind);
        let mods = config::load_mod_choice(self.settings.as_ref(), game.kind);
        self.setup = Some(SetupFlow::new(game, self.services.setup, languages, mods));
    }

    fn close_setup(&mut self) {
        self.setup = None;
        self.welcome.focus_first();
        // Setup changes what each game card shows.
        self.detect_games();
    }

    fn handle_welcome_action(&mut self, action: WelcomeAction) {
        match action {
            WelcomeAction::SetUp(game) => self.open_setup(game),
            WelcomeAction::GrantAccess(path) => self.request_library_access(path),
            WelcomeAction::ChooseShadowFolder => {
                let initial = crate::path_display::user_home().unwrap_or_default();
                let answer = (self.services.pick_folder)(&initial);
                self.granting = Some((FolderRequest::Shadow, answer));
            }
            WelcomeAction::GetShadow => (self.services.open_uri)(
                "https://github.com/FoxWorkshop/ShadowRecomp/releases/latest",
            ),
            WelcomeAction::VerifyInSteam(kind) => self.verify_in_steam(kind),
            WelcomeAction::ConfirmRestore(game) => {
                let dialog = restore_dialog(game.kind);
                self.dialog = Some(Dialog::ConfirmRestore(game, dialog));
            }
        }
    }

    fn handle_setup_events(&mut self, ctx: &egui::Context) {
        let Some(setup) = &mut self.setup else {
            return;
        };
        for event in setup.take_events() {
            match event {
                SetupEvent::Exit => {
                    self.close_setup();
                    return;
                }
                SetupEvent::ChooseSteamFolder => {
                    let initial = crate::steam::library::steam_roots()
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| {
                            crate::path_display::user_home()
                                .unwrap_or_default()
                                .join(".local/share/Steam")
                        });
                    let answer = (self.services.pick_folder)(&initial);
                    self.granting = Some((FolderRequest::ShadowSteam, answer));
                }
                SetupEvent::OpenUri(uri) => (self.services.open_uri)(&uri),
                SetupEvent::OpenManager(root, id, failure) => {
                    // Steam can keep the command alive for its entire session.
                    let launch = self.services.open_manager;
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        if let Err(err) = launch(&root, id) {
                            tracing::warn!("Could not open SA Mod Manager: {err}");
                            let _ = failure.set(trf!(
                                "Open SA Mod Manager from the Steam library at {path}.",
                                path = shadow::host_path(&root).display()
                            ));
                            ctx.request_repaint();
                        }
                    });
                }
                SetupEvent::SaveLanguages(kind, languages) => {
                    config::save_language_selection(self.settings.as_mut(), kind, languages);
                }
                SetupEvent::SaveMods(kind, mods) => {
                    config::save_mod_choice(self.settings.as_mut(), kind, mods);
                }
            }
        }
    }

    /// Pick up results from background work.
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(scan) = &self.scan
            && let Ok(result) = scan.result.try_recv()
        {
            let id = scan.id;
            self.scan = None;
            self.apply_scan(id, result);
        }
        if let Some((kind, rx)) = &self.restoring
            && let Ok(result) = rx.try_recv()
        {
            let kind = *kind;
            self.restoring = None;
            self.restored(ctx, kind, result);
        }
        if let Some((expected, rx)) = &self.granting
            && let Ok(folder) = rx.try_recv()
        {
            let expected = expected.clone();
            self.granting = None;
            self.folder_chosen(&expected, folder);
        }
        if let Some(setup) = &mut self.setup {
            let screen = setup.screen_key();
            setup.poll();
            if screen != setup.screen_key() {
                // The previous frame's Cancel button can now say Open Manager.
                self.pad_presses.clear();
            }
        }
        self.handle_setup_events(ctx);
        let now = ctx.input(|input| input.time);
        self.toasts.retain(|toast| toast.until > now);
    }

    /// Turn controller presses into keys egui understands, and keep the rest
    /// for the screens.
    pub fn feed_gamepad(&mut self, input: &mut egui::RawInput) {
        let presses = self
            .gamepad
            .as_ref()
            .map(Gamepad::presses)
            .unwrap_or_default();
        // Drain the controller while the system file chooser owns input.
        if self.granting.is_some() {
            return;
        }
        for press in presses {
            self.navigating = true;
            match press.key() {
                Some(key) => {
                    for pressed in [true, false] {
                        input.events.push(egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
                None => self.pad_presses.push(press),
            }
        }
    }

    /// Track whether keyboard or controller navigation is in use.
    fn track_navigation(&mut self, ctx: &egui::Context) {
        ctx.input(|input| {
            for event in &input.events {
                match event {
                    egui::Event::Key {
                        key:
                            egui::Key::ArrowUp
                            | egui::Key::ArrowDown
                            | egui::Key::ArrowLeft
                            | egui::Key::ArrowRight
                            | egui::Key::Tab,
                        pressed: true,
                        ..
                    } => self.navigating = true,
                    egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } => {
                        self.navigating = false;
                    }
                    _ => {}
                }
            }
        });
        // Nothing focused: put focus where a press makes sense.
        if self.navigating && ctx.memory(|memory| memory.focused().is_none()) {
            match &mut self.setup {
                Some(setup) => setup.focus_primary(),
                None => self.welcome.focus_first(),
            }
        }
    }

    fn handle_pad_presses(&mut self) {
        for press in std::mem::take(&mut self.pad_presses) {
            if self.dialog.is_some() || self.granting.is_some() {
                continue;
            }
            if let Some(setup) = &mut self.setup {
                let screen = setup.screen_key();
                setup.handle_pad(press);
                // Queued presses belong to the screen the player saw.
                if setup.screen_key() != screen {
                    break;
                }
            } else if press == PadButton::Refresh && !self.scanning() {
                self.detect_games();
            }
        }
    }

    /// Returns whether it resized the window.
    fn remember_window(&mut self, ctx: &egui::Context) -> bool {
        let zoom = ctx.zoom_factor();
        let fitted = ctx.input(|input| {
            let viewport = input.viewport();
            // Not `viewport.inner_rect`: Wayland has no window position, so
            // egui leaves that unset there.
            let window = input.viewport_rect().size() * zoom;
            // eframe's own check misreads fractional scaling on Wayland, so
            // shrink a window bigger than its monitor once the monitor is known.
            // The first run sizes it for the monitor instead.
            let mut fitted = None;
            if !self.fitted
                && let Some(monitor) = viewport.monitor_size
            {
                self.fitted = true;
                let (monitor, size) = (monitor * zoom, window);
                let filling = viewport.fullscreen == Some(true) || viewport.maximized == Some(true);
                fitted = if self.window.saved || filling {
                    fit_to_monitor(size, monitor)
                } else {
                    let first = first_window_size(monitor);
                    (first != size).then_some(first)
                }
                .map(|size| size / zoom);
            }
            if let Some(maximized) = viewport.maximized {
                self.window.maximized = maximized;
            }
            if !self.window.maximized {
                // Saved without the zoom, which only follows the window.
                self.window.size = window;
            }
            fitted
        });
        if let Some(size) = fitted {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        fitted.is_some()
    }

    /// Save the window size so the next start uses it.
    pub fn save_window_state(&mut self) {
        let Some(settings) = &mut self.settings else {
            return;
        };
        if !self.window.maximized {
            settings.set(
                WINDOW_WIDTH_KEY,
                Value::Int(self.window.size.x.round() as i64),
            );
            settings.set(
                WINDOW_HEIGHT_KEY,
                Value::Int(self.window.size.y.round() as i64),
            );
        }
        settings.set(WINDOW_MAXIMIZED_KEY, Value::Bool(self.window.maximized));
    }

    /// Draw one frame.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        // The new size is in points at this zoom, so the zoom waits a frame.
        if !self.remember_window(&ctx) {
            fit_zoom_to_window(&ctx);
        }
        theme::apply_ui(ui);
        self.poll(&ctx);
        if self.granting.is_some() {
            ui.disable();
        }
        self.track_navigation(&ctx);
        self.handle_pad_presses();
        if ctx.input(|input| input.key_pressed(egui::Key::F11)) {
            let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if let Some(setup) = &mut self.setup {
            setup.resolution = ctx.input(|input| {
                crate::display::resolution_from_viewport(input.viewport(), setup.resolution)
            });
        }
        self.images.get_or_insert_with(|| ImageCache::new(&ctx));
        // B on a controller, or Escape: go back, unless a dialog takes it.
        if ctx.input(|input| input.key_pressed(egui::Key::Escape))
            && self.dialog.is_none()
            && self.granting.is_none()
            && let Some(setup) = &mut self.setup
            && !setup.has_dialog()
        {
            setup.back();
        }

        theme::paint_background(&ctx);
        // The chosen game's art stays behind setup too.
        self.welcome.paint_backdrops(&ctx);
        self.show_header(ui);
        if let Some((message, is_error)) = self.visible_status() {
            egui::Panel::top("status")
                .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(24, 8)))
                .show_separator_line(false)
                .show(ui, |ui| {
                    widgets::banner(
                        ui,
                        if is_error { Tone::Error } else { Tone::Accent },
                        message,
                    );
                });
        }
        self.show_footer(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ui, |ui| self.show_screen(ui));

        self.show_dialog(&ctx);
        self.show_toasts(&ctx);
        self.handle_setup_events(&ctx);

        let busy = self.scan.is_some()
            || self.restoring.is_some()
            || self.granting.is_some()
            || self.setup.as_ref().is_some_and(SetupFlow::busy);
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn show_screen(&mut self, ui: &mut Ui) {
        let images = self.images.as_mut().expect("created before the screen");
        let key = self.setup.as_ref().map_or(0, SetupFlow::screen_key);
        let welcome = &mut self.welcome;
        let setup = &mut self.setup;
        let action = self.transition.show(ui, key, |ui| match setup {
            Some(setup) => {
                setup.show_body(ui, images);
                None
            }
            None => welcome.show(ui, images),
        });
        if let Some(action) = action {
            self.handle_welcome_action(action);
        }
    }

    fn show_header(&mut self, ui: &mut Ui) {
        let (title, subtitle) = match &self.setup {
            Some(setup) => setup.title(),
            None => (crate::config::APP_NAME.to_owned(), String::new()),
        };
        egui::Panel::top("header")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 12)))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme::TARGET_HEIGHT);
                    if let Some(setup) = &mut self.setup {
                        let back = ui.add_enabled_ui(setup.can_go_back(), widgets::back_button);
                        if back.inner.clicked() {
                            setup.back();
                        }
                    }
                    if self.setup.is_none() {
                        let logo = self.logo.get_or_insert_with(|| {
                            let image = images::decode(images::APP_ICON)
                                .expect("the bundled app icon decodes");
                            ui.ctx()
                                .load_texture("app-icon", image, egui::TextureOptions::LINEAR)
                        });
                        ui.add(egui::Image::new(&*logo).fit_to_exact_size(Vec2::splat(40.0)));
                    }
                    if self.setup.is_none() {
                        ui.label(
                            RichText::new(title.to_uppercase())
                                .font(theme::font(ui.ctx(), 20.0, theme::heavy()))
                                .extra_letter_spacing(1.5),
                        );
                    } else if subtitle.is_empty() {
                        ui.label(RichText::new(&title).heading().strong());
                    } else {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(&title).heading().strong());
                            widgets::caption(ui, &subtitle);
                        });
                    }
                    // Development builds say so, to tell them apart.
                    ui.label(
                        RichText::new(profile_badge(crate::config::PROFILE))
                            .strong()
                            .color(theme::WARNING),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.setup.is_some() {
                            return;
                        }
                        if widgets::icon_button(ui, "ℹ", tr!("About")).clicked() {
                            self.dialog = Some(Dialog::About(about_dialog()));
                        }
                        if self.scanning() {
                            ui.add_sized(
                                Vec2::splat(theme::TARGET_HEIGHT),
                                egui::Spinner::new().size(26.0),
                            );
                        } else if widgets::icon_button(ui, "⟳", tr!("Scan Again")).clicked() {
                            self.detect_games();
                        }
                    });
                });
            });
    }

    fn show_footer(&mut self, ui: &mut Ui) {
        let hints = self.gamepad.as_ref().is_some_and(Gamepad::connected);
        if self.setup.is_none() && !hints {
            return;
        }
        egui::Panel::bottom("footer")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(24, 14)))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme::TARGET_HEIGHT);
                    if hints {
                        widgets::pad_hint(ui, "A", theme::SUCCESS, tr!("Select"));
                        widgets::pad_hint(ui, "B", theme::ERROR, tr!("Back"));
                        // X and Start name what they do on this screen.
                        if let Some(setup) = &mut self.setup {
                            if let Some(label) = setup.pad_action_label() {
                                widgets::pad_hint(ui, "X", theme::ACCENT_BRIGHT, label);
                            }
                            if let Some(label) = setup.pad_next_label() {
                                widgets::pad_hint(ui, "≡", theme::TEXT_DIM, label);
                            }
                        } else {
                            widgets::pad_hint(ui, "Y", theme::WARNING, tr!("Scan Again"));
                        }
                    }
                    if let Some(setup) = &mut self.setup {
                        setup.show_footer(ui);
                    }
                });
            });
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let answer = match &mut dialog {
            Dialog::ConfirmRestore(_, message)
            | Dialog::SteamVerify(_, message)
            | Dialog::About(message) => message.show(ctx),
        };
        let Some(answer) = answer else {
            // Still open.
            self.dialog = Some(dialog);
            return;
        };
        self.welcome.focus_first();
        match (dialog, answer) {
            (Dialog::ConfirmRestore(game, _), Answer::Button(1)) => {
                self.restore_game(game);
            }
            (Dialog::SteamVerify(kind, _), Answer::Button(1)) => self.verify_in_steam(kind),
            (Dialog::About(_), Answer::Button(0)) => (self.services.open_uri)(ISSUES_URL),
            _ => {}
        }
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let now = ctx.input(|input| input.time);
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(Align2::CENTER_BOTTOM, TOAST_OFFSET)
            .interactable(false)
            .show(ctx, |ui| {
                for toast in &self.toasts {
                    ui.set_opacity(motion::ease_out(toast.fade(now)));
                    egui::Frame::new()
                        .fill(theme::CARD_RAISED)
                        .corner_radius(24)
                        .inner_margin(egui::Margin::symmetric(24, 12))
                        .shadow(egui::Shadow {
                            offset: [0, 6],
                            blur: 20,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(120),
                        })
                        .show(ui, |ui| {
                            ui.label(&toast.text);
                        });
                }
            });
        ctx.request_repaint();
    }
}

fn profile_badge(profile: &str) -> &'static str {
    if profile == "development" {
        "DEVEL"
    } else {
        ""
    }
}

fn restore_dialog(kind: GameKind) -> MessageDialog {
    MessageDialog::new(
        "restore",
        if kind == GameKind::Shadow {
            tr!("Restore the previous Shadow mod selection?").to_owned()
        } else { trf!("Restore the original {game}?", game = kind.name()) },
        if kind == GameKind::Shadow {
            tr!("This restores the previous mod selection. Your downloaded mods and SA Mod Manager stay installed.")
        } else { tr!(
            "This puts back the game's original launcher and removes the mod loader, \
             so Steam starts the unmodded game. Downloaded mods stay in the mods folder \
             and are reused if you set the game up again."
        ) },
    )
    .button(tr!("Cancel"), ButtonKind::Normal)
    .button(tr!("Restore"), ButtonKind::Destructive)
    .default_button(0)
}

/// Offers Steam's file verification once setup converted `kind` and it was restored.
fn steam_verify_dialog(kind: GameKind) -> MessageDialog {
    MessageDialog::new(
        "steam-verify",
        tr!("Finish in Steam"),
        trf!(
            "Setup converted {game} to the 2004 version. Let Steam verify the game files to \
             get the original Steam version back.",
            game = kind.name()
        ),
    )
    .button(tr!("Later"), ButtonKind::Normal)
    .button(tr!("Verify in Steam"), ButtonKind::Suggested)
    .default_button(1)
}

fn about_dialog() -> MessageDialog {
    MessageDialog::new(
        "about",
        format!("{} {}", crate::config::APP_NAME, env!("CARGO_PKG_VERSION")),
        tr!(
            "Set up mods for Sonic Adventure DX, Sonic Adventure 2 and Shadow Recompiled on Linux."
        ),
    )
    .footer(made_by())
    .button(tr!("Report an Issue"), ButtonKind::Normal)
    .button(tr!("Close"), ButtonKind::Suggested)
    .default_button(1)
}

/// "Made with ❤ by astro", with a red heart.
fn made_by() -> egui::text::LayoutJob {
    // Translators: {heart} is a red heart.
    let credit = tr!("Made with {heart} by astro");
    let (before, after) = credit.split_once("{heart}").unwrap_or((credit, ""));
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::proportional(20.0);
    for (text, color) in [
        (before, theme::TEXT_DIM),
        ("❤", theme::ERROR),
        (after, theme::TEXT_DIM),
    ] {
        job.append(text, 0.0, egui::TextFormat::simple(font.clone(), color));
    }
    job
}

/// The eframe side: controller input, the frame, and saving on exit.
pub struct EframeApp {
    app: AdventureModsApp,
    /// Close after one frame: the startup smoke test sets this.
    quit_after_first_frame: bool,
}

impl EframeApp {
    pub fn new(app: AdventureModsApp) -> Self {
        Self {
            app,
            quit_after_first_frame: std::env::var_os("ADVENTURE_MODS_QUIT_AFTER_FIRST_FRAME")
                .is_some(),
        }
    }
}

impl eframe::App for EframeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.app.show(ui);
        if self.quit_after_first_frame {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.app.feed_gamepad(raw_input);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.save_window_state();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BACKGROUND.to_normalized_gamma_f32()
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
