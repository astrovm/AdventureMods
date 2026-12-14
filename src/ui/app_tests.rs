use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::steam::library::InaccessibleGame;

// Fake detection reads the granted library folders: a library holding an
// `sa2` folder has SA2 installed, and one holding `locked` has SADX in a
// library the app still needs access to.
fn fake_detect(extra: &[PathBuf]) -> DetectionResult {
    let mut result = DetectionResult::default();
    for library in extra {
        if library.join("sa2").is_dir() {
            result
                .games
                .push(Game::new(GameKind::SA2, library.join("sa2")));
        }
        if library.join("blocked").is_dir() {
            result.blocked_steam_folders.push(library.join("blocked"));
        }
        if library.join("locked").is_dir() {
            result.inaccessible.push(InaccessibleGame {
                kind: GameKind::SADX,
                library_path: library.join("locked"),
            });
        }
    }
    result
}

fn exploding_detect(_: &[PathBuf]) -> DetectionResult {
    panic!("vdf exploded")
}

fn fake_restore(path: &Path, _kind: GameKind) -> anyhow::Result<RestoreReport> {
    if path.join("fail-restore").exists() {
        anyhow::bail!("launcher missing");
    }
    std::fs::remove_dir_all(path.join("mods/.modloader"))?;
    Ok(RestoreReport {
        changes: Vec::new(),
        needs_steam_verify: path.join("verify").exists(),
    })
}

struct Fixture {
    _dir: tempfile::TempDir,
    library: PathBuf,
    config: PathBuf,
    opened: Rc<RefCell<Vec<String>>>,
    folder: Rc<RefCell<Option<PathBuf>>>,
}

impl Fixture {
    fn new(library_contents: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        for folder in library_contents {
            std::fs::create_dir_all(library.join(folder)).unwrap();
        }
        let config = dir.path().join("config");
        let mut settings = Settings::load_from(&config, &|| None);
        config::save_extra_library_paths(Some(&mut settings), std::slice::from_ref(&library));
        Self {
            _dir: dir,
            library,
            config,
            opened: Rc::new(RefCell::new(Vec::new())),
            folder: Rc::new(RefCell::new(None)),
        }
    }

    fn services(&self) -> Services {
        let opened = self.opened.clone();
        let folder = self.folder.clone();
        Services {
            open_uri: Rc::new(move |uri| opened.borrow_mut().push(uri.to_owned())),
            open_manager: |root, id| std::fs::write(root.join("opened"), id.to_string()),
            pick_folder: Rc::new(move |_| {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(folder.borrow().clone()).unwrap();
                rx
            }),
            detect_games: fake_detect,
            restore_game: fake_restore,
            setup: crate::ui::setup::tests::work(),
        }
    }

    fn settings(&self) -> Settings {
        Settings::load_from(&self.config, &|| None)
    }

    fn app(&self) -> AdventureModsApp {
        AdventureModsApp::new(self.services(), Some(self.settings()))
    }

    fn harness(&self) -> Harness<'static, AdventureModsApp> {
        harness(self.app())
    }
}

fn harness(app: AdventureModsApp) -> Harness<'static, AdventureModsApp> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build_ui_state(|ui, app: &mut AdventureModsApp| app.show(ui), app)
}

/// Step frames until `done` holds, failing after a while.
fn run_until(
    harness: &mut Harness<'_, AdventureModsApp>,
    what: &str,
    done: impl Fn(&AdventureModsApp) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(harness.state()) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        harness.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    harness.run_steps(2);
}

fn scanned(app: &AdventureModsApp) -> bool {
    !app.scanning() && app.welcome.has_result()
}

fn press(harness: &mut Harness<'_, AdventureModsApp>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(4);
}

#[test]
fn the_app_scans_on_start_and_shows_each_game() {
    let fixture = Fixture::new(&["sa2"]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    // The game that is there starts selected.
    harness.get_by_label("SONIC ADVENTURE 2");
    harness.get_by_label("Set Up");
    harness.get_by_label("ADVENTURE MODS");

    // Scanning again from the header keeps the cards.
    press(&mut harness, "Scan Again");
    run_until(&mut harness, "rescan", scanned);
    harness.get_by_label("Set Up");
}

#[test]
fn failed_scans_show_an_error_banner_until_one_works() {
    let fixture = Fixture::new(&["sa2"]);
    let mut services = fixture.services();
    services.detect_games = exploding_detect;
    let capture = crate::test_log::LogCapture::start();
    let mut harness = harness(AdventureModsApp::new(services, None));

    run_until(&mut harness, "failed scan", |app| app.status.is_some());
    harness.get_by_label("Failed to detect Steam libraries: spawn error: vdf exploded");
    assert!(capture.contents().contains("Failed to detect games"));

    harness.state_mut().services.detect_games = fake_detect;
    harness.state_mut().extra_library_paths = vec![fixture.library.clone()];
    press(&mut harness, "Scan Again");
    run_until(&mut harness, "scan", scanned);
    assert!(harness.state().status.is_none());
}

#[test]
fn only_the_newest_scan_is_shown() {
    let fixture = Fixture::new(&["sa2"]);
    let mut app = fixture.app();
    app.detect_games();
    let stale = app.latest_scan - 1;

    app.apply_scan(stale, Err(anyhow::anyhow!("stale failure")));
    assert!(app.status.is_none());
    app.apply_scan(app.latest_scan, Ok(DetectionResult::default()));
    assert!(app.welcome.has_result());

    // Scan ids wrap instead of overflowing.
    app.latest_scan = u64::MAX;
    app.detect_games();
    assert_eq!(app.latest_scan, 0);
}

#[test]
fn granting_access_remembers_the_library_and_scans_again() {
    let fixture = Fixture::new(&["locked"]);
    let locked = fixture.library.join("locked");
    std::fs::create_dir_all(locked.join("steamapps")).unwrap();
    *fixture.folder.borrow_mut() = Some(locked.clone());
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.get_by_label_contains("needs access to the Steam library with Sonic Adventure DX");

    press(&mut harness, "Grant Access");
    run_until(&mut harness, "rescan", |app| {
        scanned(app) && app.extra_library_paths.len() == 2
    });
    assert_eq!(
        config::load_extra_library_paths(Some(&fixture.settings())),
        vec![fixture.library.clone(), locked.clone()]
    );

    // Granting the same library again saves nothing new.
    harness.state_mut().library_access_granted(locked);
    assert_eq!(harness.state().extra_library_paths.len(), 2);
}

#[test]
fn a_snap_can_be_granted_the_steam_folder_it_cannot_open() {
    let fixture = Fixture::new(&["blocked"]);
    let blocked = fixture.library.join("blocked");
    std::fs::create_dir_all(blocked.join("steamapps")).unwrap();
    *fixture.folder.borrow_mut() = Some(blocked.clone());
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.get_by_label_contains("needs access to your Steam folder");

    press(&mut harness, "Grant Access");
    run_until(&mut harness, "rescan", |app| {
        scanned(app) && app.extra_library_paths.len() == 2
    });
    assert_eq!(
        config::load_extra_library_paths(Some(&fixture.settings())),
        vec![fixture.library.clone(), blocked]
    );
}

#[test]
fn choosing_the_wrong_folder_or_cancelling_grants_nothing() {
    let fixture = Fixture::new(&["locked"]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    let capture = crate::test_log::LogCapture::start();

    // Cancelled.
    press(&mut harness, "Grant Access");
    assert!(
        capture
            .contents()
            .contains("Library access dialog cancelled")
    );

    // Not a Steam library.
    *fixture.folder.borrow_mut() = Some(fixture.library.clone());
    press(&mut harness, "Grant Access");
    harness.get_by_label_contains("That folder is not the requested Steam library.");
    assert_eq!(harness.state().extra_library_paths.len(), 1);
}

#[test]
fn restoring_a_modded_game_asks_first() {
    let fixture = Fixture::new(&["sa2/mods/.modloader"]);
    let game = fixture.library.join("sa2");
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.get_by_label("Change Mods");

    // Cancelling the question changes nothing.
    press(&mut harness, "Restore");
    harness.get_by_label("Restore the original Sonic Adventure 2?");
    press(&mut harness, "Cancel");
    assert!(game.join("mods/.modloader").exists());

    // Cancel has focus; the dialog's Restore is next to it.
    press(&mut harness, "Restore");
    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    run_until(&mut harness, "restored", |app| {
        app.restoring.is_none() && !game.join("mods/.modloader").exists()
    });
    run_until(&mut harness, "rescan", scanned);
    harness.get_by_label("Sonic Adventure 2 was restored.");
    harness.get_by_label("Set Up");
    // Nothing was converted, so there is nothing for Steam to verify.
    assert!(harness.state().dialog.is_none());
}

#[test]
fn restoring_reports_back_and_offers_verification() {
    let fixture = Fixture::new(&["sa2/mods/.modloader"]);
    let game = fixture.library.join("sa2");
    std::fs::write(game.join("verify"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    harness
        .state_mut()
        .restore_game(Game::new(GameKind::SA2, game.clone()));
    run_until(&mut harness, "restored", |app| app.restoring.is_none());
    harness.get_by_label("Sonic Adventure 2 was restored.");
    harness.get_by_label("Finish in Steam");
    press(&mut harness, "Verify in Steam");
    assert_eq!(
        *fixture.opened.borrow(),
        vec!["steam://validate/213610".to_owned()]
    );

    // Toasts go away after a few seconds.
    harness.run_steps(300);
    assert!(harness.state().toasts.is_empty());
}

#[test]
fn a_failed_restore_is_shown_in_the_banner() {
    let fixture = Fixture::new(&["sa2"]);
    let game = fixture.library.join("sa2");
    std::fs::write(game.join("fail-restore"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    harness.state_mut().dialog = Some(Dialog::ConfirmRestore(
        Game::new(GameKind::SA2, game.clone()),
        restore_dialog(GameKind::SA2),
    ));
    harness.run_steps(4);
    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    run_until(&mut harness, "restore failed", |app| app.status.is_some());
    harness.get_by_label("Could not restore Sonic Adventure 2: launcher missing");
}

#[test]
fn games_waiting_for_a_steam_repair_open_steam() {
    let fixture = Fixture::new(&["sa2"]);
    std::fs::write(fixture.library.join("sa2/.adventure-mods-steam-repair"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    press(&mut harness, "Verify in Steam");
    assert_eq!(
        *fixture.opened.borrow(),
        vec!["steam://validate/213610".to_owned()]
    );

    // Later closes the verification offer without opening Steam.
    harness.state_mut().dialog = Some(Dialog::SteamVerify(
        GameKind::SA2,
        steam_verify_dialog(GameKind::SA2),
    ));
    harness.run_steps(4);
    press(&mut harness, "Later");
    assert!(harness.state().dialog.is_none());
    assert_eq!(fixture.opened.borrow().len(), 1);
}

#[test]
fn setup_opens_from_a_card_and_returns_with_b() {
    let fixture = Fixture::new(&["sa2"]);
    std::fs::write(fixture.library.join("sa2/proton-ready"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    press(&mut harness, "Set Up");
    harness.get_by_label("Set Up Proton");
    harness.get_by_label("Sonic Adventure 2 · Step 1 of 4");
    press(&mut harness, "Continue");
    harness.get_by_label("Choose Mods");

    // The header's back button, then B (Escape), back to the games.
    press(&mut harness, "Back");
    harness.get_by_label("Set Up Proton");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert!(harness.state().setup.is_none());
    run_until(&mut harness, "rescan", scanned);
}

#[test]
fn the_main_flow_reads_in_spanish() {
    let _spanish = crate::i18n::use_language("es");
    let fixture = Fixture::new(&["sa2/mods/.modloader"]);
    std::fs::write(fixture.library.join("sa2/proton-ready"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.get_by_label("Buscar de nuevo");

    press(&mut harness, "Cambiar mods");
    harness.get_by_label("Configurar Proton");
    harness.get_by_label("Sonic Adventure 2 · Paso 1 de 4");
    press(&mut harness, "Seguir");
    harness.get_by_label("Elegí los mods");
    press(&mut harness, "Volver");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    run_until(&mut harness, "rescan", scanned);

    press(&mut harness, "Restaurar");
    harness.get_by_label("¿Restaurar Sonic Adventure 2 original?");
    press(&mut harness, "Cancelar");
    assert!(harness.state().dialog.is_none());
}

#[test]
fn setup_saves_languages_and_opens_steam_through_the_app() {
    let fixture = Fixture::new(&["sa2"]);
    let game = fixture.library.join("sa2");
    std::fs::write(game.join("proton-ready"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness
        .state_mut()
        .open_setup(Game::new(GameKind::SA2, game));
    harness.run_steps(2);

    let setup = harness.state_mut().setup.as_mut().unwrap();
    setup.on_next();
    setup.on_next();
    harness.run_steps(2);
    press(&mut harness, "Voices");
    press(&mut harness, "English");
    // B closes the open picker, not setup.
    press(&mut harness, "Subtitles");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(4);
    assert!(harness.state().setup.is_some());
    press(&mut harness, "Install");
    let saved = config::load_language_selection(Some(&fixture.settings()), GameKind::SA2);
    assert_eq!(saved.voice, crate::setup::config::VoiceLanguage::English);

    run_until(&mut harness, "finished", |app| {
        app.setup
            .as_ref()
            .is_some_and(|setup| setup.title().0 == "Sonic Adventure 2")
    });
    // X on a controller plays the game; Start leaves setup.
    harness.state_mut().pad_presses.push(PadButton::Action);
    harness.run_steps(2);
    assert_eq!(
        *fixture.opened.borrow(),
        vec!["steam://rungameid/213610".to_owned()]
    );
    harness.state_mut().pad_presses.push(PadButton::Start);
    harness.run_steps(2);
    assert!(harness.state().setup.is_none());
}

#[test]
fn the_about_dialog_links_to_the_issue_tracker() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    press(&mut harness, "About");
    harness.get_by_label(&format!("Adventure Mods {}", env!("CARGO_PKG_VERSION")));
    harness.get_by_label("Made with ❤ by astro");
    press(&mut harness, "Report an Issue");
    assert_eq!(*fixture.opened.borrow(), vec![ISSUES_URL.to_owned()]);

    press(&mut harness, "About");
    press(&mut harness, "Close");
    assert!(harness.state().dialog.is_none());
    assert_eq!(fixture.opened.borrow().len(), 1);
}

#[test]
fn controllers_navigate_and_show_button_hints() {
    let fixture = Fixture::new(&["sa2"]);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = fixture.app();
    app.set_gamepad(Gamepad::fake(rx, true));
    let mut harness = harness(app);
    run_until(&mut harness, "scan", scanned);
    // The header button and Y's hint.
    assert_eq!(harness.query_all_by_label("Scan Again").count(), 2);

    // Y scans again; it is ignored while a dialog is open. eframe feeds the
    // controller from its input hook, which the harness does not run.
    let feed = |harness: &mut Harness<'_, AdventureModsApp>| {
        harness
            .state_mut()
            .feed_gamepad(&mut egui::RawInput::default());
    };
    tx.send(PadButton::Refresh).unwrap();
    feed(&mut harness);
    harness.step();
    assert!(harness.state().scanning());
    run_until(&mut harness, "rescan", scanned);
    harness.state_mut().dialog = Some(Dialog::About(about_dialog()));
    tx.send(PadButton::Refresh).unwrap();
    feed(&mut harness);
    harness.run_steps(2);
    assert!(!harness.state().scanning());
    press(&mut harness, "Close");

    // A direction starts keyboard-style navigation on the first card; A presses it.
    let mut input = egui::RawInput::default();
    tx.send(PadButton::Down).unwrap();
    tx.send(PadButton::Confirm).unwrap();
    harness.state_mut().feed_gamepad(&mut input);
    assert_eq!(input.events.len(), 4);
    assert!(harness.state().navigating);
    harness.key_press(egui::Key::ArrowDown);
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(2);
    assert!(harness.state().setup.is_some());
    // Start does what the footer button does; X has nothing to do yet.
    assert_eq!(harness.query_all_by_label("Check Again").count(), 2);
    assert_eq!(harness.query_all_by_label("Select").count(), 1);
    assert!(harness.query_by_label("Cancel").is_none());

    // On the last step X plays the game: its button and its hint.
    harness
        .state_mut()
        .setup
        .as_mut()
        .unwrap()
        .skip_to_the_last_step();
    harness.run_steps(2);
    assert_eq!(harness.query_all_by_label("Play in Steam").count(), 2);
}

#[test]
fn picked_mods_are_saved_for_next_time() {
    let fixture = Fixture::new(&["sa2"]);
    let game = fixture.library.join("sa2");
    std::fs::write(game.join("proton-ready"), "").unwrap();
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness
        .state_mut()
        .open_setup(Game::new(GameKind::SA2, game));
    harness.run_steps(2);
    harness.state_mut().setup.as_mut().unwrap().on_next();
    harness.run_steps(2);

    let mods = crate::setup::common::recommended_mods_for_game(GameKind::SA2);
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, mods[0].name)
        .click();
    harness.run_steps(2);

    let rest = mods[1..].iter().map(|mod_entry| mod_entry.name.to_owned());
    assert_eq!(
        config::load_mod_choice(Some(&fixture.settings()), GameKind::SA2),
        Some(config::ModChoice::Mods(rest.collect()))
    );
}

#[test]
fn pointer_input_ends_keyboard_navigation() {
    let fixture = Fixture::new(&["sa2"]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);

    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    assert!(harness.state().navigating);
    harness.hover_at(egui::pos2(10.0, 10.0));
    harness.run_steps(2);
    assert!(!harness.state().navigating);

    // Inside setup, keyboard navigation focuses setup's main button.
    harness
        .state_mut()
        .open_setup(Game::new(GameKind::SA2, fixture.library.join("sa2")));
    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
}

#[test]
fn the_window_size_is_saved_unless_maximized() {
    let fixture = Fixture::new(&[]);
    let mut app = fixture.app();
    assert_eq!(
        app.window_state(),
        WindowState {
            size: Vec2::new(super::super::DEFAULT_WIDTH, super::super::DEFAULT_HEIGHT),
            maximized: false,
            saved: false,
        }
    );

    app.window = WindowState {
        size: Vec2::new(1111.0, 777.0),
        maximized: false,
        saved: true,
    };
    app.save_window_state();
    assert_eq!(
        WindowState::load(Some(&fixture.settings())),
        app.window_state()
    );

    // A maximized window keeps the size it had before.
    app.window = WindowState {
        size: Vec2::new(3000.0, 2000.0),
        maximized: true,
        saved: true,
    };
    app.save_window_state();
    let saved = WindowState::load(Some(&fixture.settings()));
    assert_eq!(saved.size, Vec2::new(1111.0, 777.0));
    assert!(saved.maximized);

    // Without settings nothing is saved.
    let mut without = AdventureModsApp::new(fixture.services(), None);
    without.save_window_state();
}

#[test]
fn a_window_size_counts_as_saved_only_with_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::load_from(dir.path(), &|| None);
    settings.set(WINDOW_WIDTH_KEY, Value::Int(1111));

    let half = WindowState::load(Some(&settings));
    assert_eq!(half.size, Vec2::new(1111.0, super::super::DEFAULT_HEIGHT));
    assert!(!half.saved);

    settings.set(WINDOW_HEIGHT_KEY, Value::Int(777));
    assert!(WindowState::load(Some(&settings)).saved);
}

#[test]
fn a_toast_fades_in_stays_and_fades_out() {
    let toast = Toast {
        text: String::new(),
        until: 10.0 + TOAST_SECONDS,
    };
    let half = motion::SCREEN / 2.0;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;

    assert_eq!(toast.fade(10.0), 0.0);
    assert!(near(toast.fade(10.0 + half), 0.5));
    assert_eq!(toast.fade(12.0), 1.0);
    assert!(near(toast.fade(10.0 + TOAST_SECONDS - half), 0.5));
    assert_eq!(toast.fade(10.0 + TOAST_SECONDS), 0.0);
}

#[test]
fn a_toast_stays_for_a_few_seconds_and_keeps_the_window_repainting() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.run_steps(5);
    assert_eq!(repaint_delay(&harness), Duration::MAX, "idle");

    let ctx = harness.ctx.clone();
    let now = ctx.input(|input| input.time);
    harness.state_mut().toast(&ctx, "Hello");
    assert_eq!(harness.state().toasts[0].until, now + TOAST_SECONDS);
    harness.run_steps(2);
    // It sits above the footer, inside the window.
    let toast = harness.get_by_label("Hello").rect();
    let window = harness.ctx.content_rect();
    assert!(
        window.bottom() - toast.bottom() >= 100.0,
        "{toast:?} in {window:?}"
    );
    assert!(window.contains_rect(toast), "{toast:?} in {window:?}");
    // The fade animates on every frame.
    assert_eq!(repaint_delay(&harness), Duration::ZERO);
}

#[test]
fn a_toast_is_gone_the_moment_its_time_is_up() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    let ctx = harness.ctx.clone();
    harness.state_mut().toast(&ctx, "Hello");
    let until = harness.state().toasts[0].until;

    harness.input_mut().time = Some(until - 0.01);
    harness.run_steps(2);
    harness.get_by_label("Hello");

    harness.input_mut().time = Some(until);
    harness.run_steps(2);
    assert!(harness.query_by_label("Hello").is_none());
    assert!(harness.state().toasts.is_empty());
}

fn inner_size_commands(harness: &Harness<'_, AdventureModsApp>) -> Vec<Vec2> {
    harness.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .filter_map(|command| match command {
            egui::ViewportCommand::InnerSize(size) => Some(*size),
            _ => None,
        })
        .collect()
}

/// A harness whose window is `window` on a `monitor`. Like on Wayland, it
/// knows the window's size but not where it is. It's built at the layout's
/// size, so the UI isn't zoomed yet.
fn harness_on_monitor(
    app: AdventureModsApp,
    monitor: Vec2,
    window: Vec2,
) -> Harness<'static, AdventureModsApp> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(
            super::super::LAYOUT_WIDTH,
            super::super::LAYOUT_HEIGHT,
        ))
        .build_ui_state(|ui, app: &mut AdventureModsApp| app.show(ui), app);
    let viewport = harness
        .input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap();
    viewport.monitor_size = Some(monitor);
    viewport.inner_rect = None;
    harness.set_size(window);
    harness
}

/// Step a frame of a window that is `size` on screen. Like winit, the
/// harness gets that size in points, so it shrinks as the UI zooms in.
fn step_window(harness: &mut Harness<'_, AdventureModsApp>, size: Vec2) {
    let zoom = harness.ctx.zoom_factor();
    harness.set_size(size / zoom);
    harness.step();
}

#[test]
fn a_resized_window_is_remembered_without_its_position() {
    let fixture = Fixture::new(&[]);
    let mut app = fixture.app();
    app.window.saved = true;
    let mut harness = harness_on_monitor(app, Vec2::new(2560.0, 1440.0), Vec2::new(960.0, 720.0));
    harness.step();

    let resized = Vec2::new(1300.0, 860.0);
    step_window(&mut harness, resized);
    step_window(&mut harness, resized);
    // Zoomed in by now, but saved at the window's real size.
    assert_ne!(harness.ctx.zoom_factor(), 1.0);
    harness.state_mut().save_window_state();

    let saved = WindowState::load(Some(&fixture.settings()));
    assert_eq!(saved.size, Vec2::new(1300.0, 860.0));
    assert!(!saved.maximized);
}

#[test]
fn a_window_bigger_than_its_monitor_shrinks_to_fit() {
    let fixture = Fixture::new(&[]);
    let mut app = fixture.app();
    app.window.saved = true;
    let mut harness = harness_on_monitor(app, Vec2::new(1280.0, 720.0), Vec2::new(1152.0, 864.0));
    harness.step();
    assert_eq!(
        inner_size_commands(&harness),
        vec![Vec2::new(1152.0, 720.0)]
    );

    // It only checks once, so a later resize is left alone.
    step_window(&mut harness, Vec2::new(1152.0, 720.0));
    assert!(inner_size_commands(&harness).is_empty());
}

#[test]
fn a_zoomed_window_bigger_than_its_monitor_shrinks_to_fit() {
    // The monitor is known only after the UI zoomed, as on Wayland.
    let fixture = Fixture::new(&[]);
    let mut app = fixture.app();
    app.window.saved = true;
    let layout = Vec2::new(super::super::LAYOUT_WIDTH, super::super::LAYOUT_HEIGHT);
    let mut harness = harness_on_monitor(app, Vec2::new(640.0, 360.0), layout);
    harness.ctx.set_zoom_factor(2.0);
    harness.step();
    // At zoom 2 the monitor is 1280 by 720 on screen. The window keeps its
    // width and loses height, then goes back to points.
    assert_eq!(
        inner_size_commands(&harness),
        vec![Vec2::new(layout.x / 2.0, 360.0)]
    );
}

#[test]
fn the_first_window_is_sized_for_its_monitor() {
    let fixture = Fixture::new(&[]);
    let default = Vec2::new(super::super::DEFAULT_WIDTH, super::super::DEFAULT_HEIGHT);
    let first_size = |monitor: Vec2, window: Vec2| {
        let mut harness = harness_on_monitor(fixture.app(), monitor, window);
        harness.step();
        inner_size_commands(&harness)
    };

    // A 1440p screen opens a bigger window.
    assert_eq!(
        first_size(Vec2::new(2560.0, 1440.0), default),
        vec![Vec2::new(1280.0, 960.0)]
    );
    // A 1080p screen already has the right size.
    assert!(first_size(Vec2::new(1920.0, 1080.0), default).is_empty());

    // A saved size is kept.
    let mut app = fixture.app();
    app.window.saved = true;
    let mut harness = harness_on_monitor(app, Vec2::new(2560.0, 1440.0), default);
    harness.step();
    assert!(inner_size_commands(&harness).is_empty());

    // So is a maximized window.
    let mut app = fixture.app();
    app.window.maximized = true;
    let mut harness = harness_on_monitor(app, Vec2::new(2560.0, 1440.0), default);
    harness
        .input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .maximized = Some(true);
    harness.step();
    assert!(inner_size_commands(&harness).is_empty());
}

#[test]
fn the_ui_zooms_after_the_window_is_resized() {
    // The new size is in points at the current zoom, so the zoom waits.
    let fixture = Fixture::new(&[]);
    let mut harness = harness_on_monitor(
        fixture.app(),
        Vec2::new(2560.0, 1440.0),
        Vec2::new(960.0, 720.0),
    );
    harness.step();
    assert_eq!(
        inner_size_commands(&harness),
        vec![Vec2::new(1280.0, 960.0)]
    );
    assert_eq!(harness.ctx.zoom_factor(), 1.0);
    // Then it zooms for the new size.
    harness.step();
    assert_eq!(harness.ctx.zoom_factor(), 1.175);
}

#[test]
fn first_window_sizes_follow_the_monitor() {
    assert_eq!(
        first_window_size(Vec2::new(2560.0, 1440.0)),
        Vec2::new(1280.0, 960.0)
    );
    assert_eq!(
        first_window_size(Vec2::new(3840.0, 2160.0)),
        Vec2::new(1920.0, 1440.0)
    );
    // Small screens get the default size.
    assert_eq!(
        first_window_size(Vec2::new(1366.0, 768.0)),
        Vec2::new(960.0, 720.0)
    );
    // Never bigger than the monitor.
    assert_eq!(
        first_window_size(Vec2::new(800.0, 600.0)),
        Vec2::new(800.0, 600.0)
    );
}

#[test]
fn the_ui_zooms_with_the_window_to_keep_the_layout() {
    assert_eq!(zoom_for_window(Vec2::new(1088.0, 816.0)), 1.0);
    // Big windows zoom in, in steps of 2.5% rounded down.
    assert_eq!(zoom_for_window(Vec2::new(1920.0, 1080.0)), 1.3);
    assert_eq!(zoom_for_window(Vec2::new(1280.0, 960.0)), 1.175);
    assert_eq!(zoom_for_window(Vec2::new(7680.0, 4320.0)), 2.0);
    assert_eq!(zoom_for_window(Vec2::new(960.0, 720.0)), 0.875);
    // The Steam Deck is a little short.
    assert_eq!(zoom_for_window(Vec2::new(1280.0, 800.0)), 0.975);
    // A window a hair smaller than a step stays on the step below.
    assert_eq!(zoom_for_window(Vec2::new(1087.0, 816.0)), 0.975);
    // Text stays readable in tiny windows.
    assert_eq!(zoom_for_window(Vec2::new(400.0, 300.0)), 0.8);

    // A Steam Deck sized window zooms out within the same frame, and stays.
    let ctx = egui::Context::default();
    let frame = |size: Vec2| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut sizes = Vec::new();
        ctx.run_ui(input, |ui| {
            fit_zoom_to_window(ui.ctx());
            sizes.push(ui.ctx().content_rect().size());
        })
        .textures_delta
        .clear();
        sizes
    };
    let deck = Vec2::new(1280.0, 800.0);
    let zoom = 0.975;
    // The first layout is thrown away and redone at the new zoom.
    let sizes = frame(deck);
    assert_eq!(sizes.len(), 2);
    assert_eq!(ctx.zoom_factor(), zoom);
    assert!((sizes[1] - deck / zoom).length() < 0.5, "{sizes:?}");
    // Then it's steady: one layout per frame.
    assert_eq!(frame(deck / zoom).len(), 1);
    assert_eq!(ctx.zoom_factor(), zoom);
}

#[test]
fn a_window_that_fits_its_monitor_keeps_its_size() {
    assert_eq!(
        fit_to_monitor(Vec2::new(1152.0, 864.0), Vec2::new(2048.0, 1152.0)),
        None
    );
    assert_eq!(
        fit_to_monitor(Vec2::new(1152.0, 864.0), Vec2::new(1024.0, 768.0)),
        Some(Vec2::new(1024.0, 768.0))
    );
}

#[test]
fn the_window_state_follows_the_viewport() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    let window = Vec2::new(1280.0, 800.0);
    step_window(&mut harness, window);
    step_window(&mut harness, window);
    assert_eq!(harness.state().window_state().size, window);
}

fn fullscreen_commands(harness: &Harness<'_, AdventureModsApp>) -> Vec<bool> {
    harness.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .filter_map(|command| match command {
            egui::ViewportCommand::Fullscreen(on) => Some(*on),
            _ => None,
        })
        .collect()
}

/// Press F11 and step only the frame that sees the key going down, so its
/// commands are the harness's output.
fn press_f11(harness: &mut Harness<'_, AdventureModsApp>) {
    harness.event(egui::Event::Key {
        key: egui::Key::F11,
        physical_key: Some(egui::Key::F11),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
}

#[test]
fn f11_toggles_fullscreen() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    harness.step();
    assert!(fullscreen_commands(&harness).is_empty());

    // In a window, F11 asks for fullscreen.
    press_f11(&mut harness);
    assert_eq!(fullscreen_commands(&harness), [true]);

    // Fullscreen already, it asks to leave.
    harness
        .input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .fullscreen = Some(true);
    press_f11(&mut harness);
    assert_eq!(fullscreen_commands(&harness), [false]);
}

#[test]
fn development_builds_get_a_badge() {
    assert_eq!(profile_badge("development"), "DEVEL");
    assert_eq!(profile_badge("default"), "");
    let _ = Services::real();
}

#[test]
fn the_eframe_app_quits_after_one_frame_when_asked() {
    let _env = crate::test_env::lock();
    let fixture = Fixture::new(&[]);
    unsafe { std::env::set_var("ADVENTURE_MODS_QUIT_AFTER_FIRST_FRAME", "1") };
    let app = EframeApp::new(fixture.app());
    unsafe { std::env::remove_var("ADVENTURE_MODS_QUIT_AFTER_FIRST_FRAME") };
    assert!(app.quit_after_first_frame);
    assert!(!EframeApp::new(fixture.app()).quit_after_first_frame);
}

#[test]
fn a_normal_frame_stays_open_and_the_test_frame_requests_close() {
    let fixture = Fixture::new(&[]);
    let mut harness = Harness::new_ui_state(
        |ui, app: &mut EframeApp| {
            eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
        },
        EframeApp {
            app: fixture.app(),
            quit_after_first_frame: false,
        },
    );
    harness.run_steps(2);
    let closes = |harness: &Harness<'_, EframeApp>| {
        harness.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    };
    assert!(!closes(&harness));
    harness.state_mut().quit_after_first_frame = true;
    harness.step();
    assert!(closes(&harness));
}

#[test]
fn eframe_hands_controller_presses_to_egui_before_each_frame() {
    let fixture = Fixture::new(&[]);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = fixture.app();
    app.set_gamepad(Gamepad::fake(rx, true));
    let mut app = EframeApp {
        app,
        quit_after_first_frame: false,
    };
    tx.send(PadButton::Down).unwrap();
    let mut input = egui::RawInput::default();

    eframe::App::raw_input_hook(&mut app, &egui::Context::default(), &mut input);

    // Down on the D-pad is a press and a release of the Down arrow key.
    let key = |pressed| egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    assert_eq!(input.events, [key(true), key(false)]);
}

#[test]
fn the_window_is_cleared_to_the_color_at_the_bottom_of_the_background() {
    let fixture = Fixture::new(&[]);
    let mut harness = Harness::new_ui_state(
        |ui, app: &mut EframeApp| {
            eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
        },
        EframeApp {
            app: fixture.app(),
            quit_after_first_frame: false,
        },
    );
    harness.run_steps(2);
    // The background gradient is painted first, under every panel. Its last
    // corner is the bottom left one.
    let meshes: Vec<egui::Color32> = harness
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Mesh(mesh) => mesh.vertices.last().map(|vertex| vertex.color),
            _ => None,
        })
        .collect();
    let bottom = meshes[0];
    assert_eq!(bottom, egui::Color32::from_rgb(0x06, 0x15, 0x3a));

    // The window shows the clear color before the first frame and while it
    // is resized, so it must be the same dark blue, fully opaque.
    let [r, g, b, a] = eframe::App::clear_color(harness.state(), &egui::Visuals::dark())
        .map(|channel| (channel * 255.0).round() as u8);
    assert_eq!(egui::Color32::from_rgba_premultiplied(r, g, b, a), bottom);
}

#[test]
fn unrelated_controller_actions_do_not_start_a_scan() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.state_mut().pad_presses.push(PadButton::Confirm);
    harness.state_mut().handle_pad_presses();
    assert!(!harness.state().scanning());
    assert!(harness.state().setup.is_none());
    assert!(harness.state().pad_presses.is_empty());
}

#[test]
fn a_busy_setup_has_no_controller_continue_hint() -> anyhow::Result<()> {
    let fixture = Fixture::new(&["sa2"]);
    let game = fixture.library.join("sa2");
    std::fs::write(game.join("proton-ready"), "")?;
    std::fs::write(game.join("hold-mods"), "")?;
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = fixture.app();
    app.set_gamepad(Gamepad::fake(receiver, true));
    let mut harness = harness(app);
    run_until(&mut harness, "scan", scanned);
    harness
        .state_mut()
        .open_setup(Game::new(GameKind::SA2, game.clone()));
    if let Some(setup) = &mut harness.state_mut().setup {
        setup.on_next();
        setup.on_next();
        setup.on_next();
    }
    harness.run_steps(2);
    assert!(harness.state().setup.as_ref().is_some_and(SetupFlow::busy));
    assert!(harness.query_by_label("Continue").is_none());
    assert!(harness.query_by_label("Install").is_none());
    assert!(
        harness
            .query_by_role_and_label(egui::accesskit::Role::Button, "Done")
            .is_none()
    );
    harness.get_by_label("Select");
    std::fs::remove_file(game.join("hold-mods"))?;
    run_until(&mut harness, "finished", |app| {
        app.setup.as_ref().is_some_and(|setup| !setup.busy())
    });
    Ok(())
}

fn repaint_delay(harness: &Harness<'_, AdventureModsApp>) -> Duration {
    harness.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

#[test]
fn background_work_keeps_the_window_repainting() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness.run_steps(5);
    assert_eq!(repaint_delay(&harness), Duration::MAX, "idle");

    // Waiting for the folder dialog, the app checks the answer every 100 ms.
    let (answer, receiver) = std::sync::mpsc::channel();
    harness.state_mut().granting = Some((FolderRequest::Steam(fixture.library.clone()), receiver));
    harness.run_steps(2);
    assert_eq!(repaint_delay(&harness), Duration::from_millis(100));

    // The answer ends the wait.
    answer.send(None).unwrap();
    harness.run_steps(5);
    assert_eq!(repaint_delay(&harness), Duration::MAX);

    // So does a restore that is still running.
    let (_report, receiver) = std::sync::mpsc::channel();
    harness.state_mut().restoring = Some((GameKind::SA2, receiver));
    harness.run_steps(2);
    assert_eq!(repaint_delay(&harness), Duration::from_millis(100));
}

#[test]
fn shadow_picker_validates_and_remembers_the_native_folder() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "initial scan", scanned);
    press(&mut harness, "Shadow Recompiled");
    harness.get_by_label(shadow::folder_hint());
    press(&mut harness, "Get Shadow Recompiled");
    assert_eq!(
        *fixture.opened.borrow(),
        ["https://github.com/FoxWorkshop/ShadowRecomp/releases/latest"]
    );
    press(&mut harness, "Choose Folder");
    assert!(harness.state().setup.is_none());
    let game = fixture.library.join("My Shadow");
    std::fs::create_dir_all(&game)?;
    *fixture.folder.borrow_mut() = Some(game.clone());
    press(&mut harness, "Choose Folder");
    assert_eq!(
        harness.state().status,
        Some((shadow::folder_hint().into(), true))
    );
    assert_eq!(
        harness.state().extra_library_paths,
        std::slice::from_ref(&fixture.library)
    );
    std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    press(&mut harness, "Choose Folder");
    run_until(&mut harness, "picked game", |app| {
        scanned(app) && app.setup.is_some()
    });
    assert_eq!(
        config::load_extra_library_paths(Some(&fixture.settings())),
        [fixture.library.clone(), game.clone()]
    );
    let setup = harness.state().setup.as_ref().expect("opened setup");
    assert_eq!(setup.game(), &Game::new(GameKind::Shadow, game));
    Ok(())
}

#[test]
fn shadow_restore_confirms_and_restores_the_displayed_installation() -> anyhow::Result<()> {
    use crate::setup::shadow_profile;
    let fixture = Fixture::new(&["shadow"]);
    let game = fixture.library.join("shadow");
    shadow_profile::apply(&game, &[], &[])?;
    assert!(shadow_profile::is_managed(&game));
    let mut services = fixture.services();
    services.restore_game = crate::setup::restore::restore_original_game;
    let mut view = harness(AdventureModsApp::new(services, Some(fixture.settings())));
    run_until(&mut view, "initial scan", scanned);
    view.state_mut()
        .handle_welcome_action(WelcomeAction::ConfirmRestore(Game::new(
            GameKind::Shadow,
            game.clone(),
        )));
    view.run_steps(4);
    press(&mut view, "Restore");
    run_until(&mut view, "confirmed restore", |app| {
        app.restoring.is_none()
    });
    assert!(!shadow_profile::is_managed(&game));
    assert!(view.state().status.is_none());
    Ok(())
}

#[test]
fn shadow_restore_rechecks_the_original_directory_after_confirmation() -> anyhow::Result<()> {
    use std::fs;
    for link in [true, false] {
        let fixture = Fixture::new(&["first/game/mods/.modloader", "second/game/mods/.modloader"]);
        let mut view = fixture.harness();
        run_until(&mut view, "initial scan", scanned);
        let first = fixture.library.join("first");
        let second = fixture.library.join("second");
        let original = fixture.library.join("moved");
        view.state_mut()
            .handle_welcome_action(WelcomeAction::ConfirmRestore(Game::new(
                GameKind::Shadow,
                first.join("game"),
            )));
        view.run_steps(4);
        view.get_by_label("Restore the previous Shadow mod selection?");
        fs::rename(&first, &original)?;
        if link {
            std::os::unix::fs::symlink(&second, &first)?;
        } else {
            fs::rename(&second, &first)?;
        }
        press(&mut view, "Restore");
        run_until(&mut view, "restore finished", |app| app.restoring.is_none());
        assert!(original.join("game/mods/.modloader").is_dir());
        assert!(first.join("game/mods/.modloader").is_dir());
        assert!(view.state().status.is_some());
    }
    Ok(())
}

#[test]
fn shadow_restore_dialog_explains_what_is_kept() {
    let fixture = Fixture::new(&[]);
    let mut harness = fixture.harness();
    run_until(&mut harness, "scan", scanned);
    harness
        .state_mut()
        .handle_welcome_action(WelcomeAction::ConfirmRestore(Game::new(
            GameKind::Shadow,
            fixture.library.clone(),
        )));
    harness.run_steps(5);
    harness.get_by_label("Restore the previous Shadow mod selection?");
    harness.get_by_label_contains("SA Mod Manager stay installed");
    press(&mut harness, "Cancel");
    harness.state().verify_in_steam(GameKind::Shadow);
    assert!(fixture.opened.borrow().is_empty());
}

#[test]
fn shadow_picker_also_accepts_and_remembers_flatpak_data() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let data = fixture
        .library
        .join(".var/app/io.github.foxworkshop.shadowrecomp/data");
    std::fs::create_dir_all(data.join("game"))?;
    let mut services = fixture.services();
    let grant = data.clone();
    services.pick_folder = Rc::new(move |initial| {
        assert_eq!(initial, crate::path_display::user_home().expect("home"));
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(grant.clone())).expect("send folder");
        rx
    });
    let mut harness = harness(AdventureModsApp::new(services, Some(fixture.settings())));
    run_until(&mut harness, "initial scan", scanned);
    press(&mut harness, "Shadow Recompiled");
    assert_eq!(harness.query_all_by_label("Choose Folder").count(), 1);
    assert!(harness.query_by_label("Choose Flatpak Folder").is_none());
    press(&mut harness, "Choose Folder");
    run_until(&mut harness, "grant", |app| {
        scanned(app) && app.setup.is_some()
    });
    assert_eq!(
        harness.state().setup.as_ref().expect("setup").game().path,
        data
    );
    assert_eq!(
        config::load_extra_library_paths(Some(&fixture.settings())),
        [fixture.library, data]
    );
    Ok(())
}

#[test]
fn shadow_keeps_the_folder_just_chosen_after_going_back_and_rescanning() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let native = &fixture.library;
    std::fs::create_dir_all(native)?;
    std::fs::write(native.join("ShadowRecomp"), b"\x7fELF")?;
    let flatpak = native.join(shadow::FLATPAK_DATA);
    std::fs::create_dir_all(flatpak.join("game"))?;
    let mut services = fixture.services();
    services.detect_games = |grants| DetectionResult {
        games: shadow::detect(None, grants),
        ..Default::default()
    };
    let mut view = harness(AdventureModsApp::new(services, Some(fixture.settings())));
    run_until(&mut view, "initial scan", scanned);
    for folder in [&flatpak, native] {
        *fixture.folder.borrow_mut() = Some(folder.clone());
        press(&mut view, "Choose Folder");
        run_until(&mut view, "open folder", |app| {
            scanned(app) && app.setup.is_some()
        });
        assert_eq!(
            &view.state().setup.as_ref().expect("setup").game().path,
            folder
        );
        press(&mut view, "Back");
        run_until(&mut view, "scan after Back", scanned);
        *fixture.folder.borrow_mut() = Some(native.join("missing"));
        press(&mut view, "Choose Folder");
        assert!(view.state().visible_status().is_some());
        press(&mut view, "Set Up");
        assert!(
            view.state().visible_status().is_none(),
            "old game folder warning in setup"
        );
        assert_eq!(
            &view.state().setup.as_ref().expect("reopened").game().path,
            folder
        );
        press(&mut view, "Back");
        run_until(&mut view, "second scan", scanned);
    }
    Ok(())
}

#[test]
fn shadow_keeps_a_chosen_host_folder_when_a_portal_alias_is_detected_first() -> anyhow::Result<()> {
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    let fixture = Fixture::new(&[]);
    let native = &fixture.library;
    fs::create_dir_all(native)?;
    fs::write(native.join("ShadowRecomp"), b"\x7fELF")?;
    let flatpak = native.join(shadow::FLATPAK_DATA);
    let alias = native.join("doc/test/data");
    fs::create_dir_all(flatpak.join("game"))?;
    fs::create_dir_all(alias.join("game"))?;
    rustix::fs::setxattr(
        &alias,
        "user.document-portal.host-path",
        flatpak.as_os_str().as_bytes(),
        rustix::fs::XattrFlags::empty(),
    )?;
    let mut services = fixture.services();
    services.detect_games = |grants| DetectionResult {
        games: shadow::detect(None, grants),
        ..Default::default()
    };
    let mut settings = fixture.settings();
    config::save_extra_library_paths(Some(&mut settings), &[native.clone(), alias.clone()]);
    let mut view = harness(AdventureModsApp::new(services, Some(settings)));
    run_until(&mut view, "initial scan", scanned);
    *fixture.folder.borrow_mut() = Some(flatpak.clone());
    press(&mut view, "Choose Folder");
    run_until(&mut view, "open host folder", |app| {
        scanned(app) && app.setup.is_some()
    });
    assert_eq!(
        view.state().setup.as_ref().expect("setup").game().path,
        flatpak
    );
    press(&mut view, "Back");
    run_until(&mut view, "scan after Back", scanned);
    press(&mut view, "Set Up");
    let chosen = &view.state().setup.as_ref().expect("reopened").game().path;
    assert_eq!(shadow::host_path(chosen), flatpak);
    Ok(())
}

#[test]
fn shadow_queued_cancel_cannot_launch_the_manager_when_download_finishes() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut view = fixture.harness();
    run_until(&mut view, "scan", scanned);
    let setup = crate::ui::setup::tests::completed_shadow_download(&fixture.library)?;
    assert_eq!(setup.pad_action_label(), Some("Cancel"));
    view.state_mut().setup = Some(setup);
    view.state_mut().pad_presses.push(PadButton::Action);
    view.run_steps(2);
    assert_eq!(
        view.state()
            .setup
            .as_ref()
            .expect("complete")
            .pad_action_label(),
        Some("Open Manager")
    );
    assert!(fixture.opened.borrow().is_empty());
    view.state_mut().pad_presses.push(PadButton::Action);
    view.run_steps(2);
    assert_eq!(fixture.opened.borrow().len(), 1);
    Ok(())
}

#[test]
fn shadow_setup_can_request_steam_access_from_a_confined_app() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let game = fixture.library.join("My Shadow");
    let steam = fixture.library.join("Steam");
    std::fs::create_dir_all(steam.join("config"))?;
    std::fs::create_dir_all(steam.join("userdata/42"))?;
    std::fs::create_dir_all(steam.join("steamapps"))?;
    std::fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    std::fs::create_dir_all(&game)?;
    std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let mut view = fixture.harness();
    run_until(&mut view, "scan", scanned);
    press(&mut view, "Shadow Recompiled");
    *fixture.folder.borrow_mut() = Some(game.clone());
    press(&mut view, "Choose Folder");
    run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());
    press(&mut view, "Choose Steam Folder");
    assert!(
        view.state()
            .visible_status()
            .is_some_and(|(msg, err)| err && msg.contains("Steam"))
    );
    *fixture.folder.borrow_mut() = Some(steam.clone());
    press(&mut view, "Choose Steam Folder");
    run_until(&mut view, "grant", |app| app.granting.is_none());
    assert_eq!(
        fixture.settings().string("shadow-steam-folder"),
        steam.to_str()
    );
    assert!(view.state().setup.is_some());
    assert!(view.state().visible_status().is_none());
    Ok(())
}

#[test]
fn shadow_grant_finishes_even_when_the_setup_view_has_closed() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let steam = fixture.library.join("Steam");
    std::fs::create_dir_all(steam.join("config"))?;
    std::fs::create_dir_all(steam.join("userdata/42"))?;
    std::fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    let mut app = AdventureModsApp::new(fixture.services(), None);
    app.folder_chosen(&FolderRequest::ShadowSteam, Some(steam.clone()));
    assert_eq!(app.extra_library_paths, [steam]);
    assert!(app.setup.is_none());
    Ok(())
}

#[test]
fn shadow_folder_picker_ignores_setup_shortcuts_even_with_a_ready_client() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let game = fixture.library.join("My Shadow");
    std::fs::create_dir_all(&game)?;
    std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    std::fs::write(game.join("proton-ready"), "")?;
    let mut view = fixture.harness();
    run_until(&mut view, "scan", scanned);
    press(&mut view, "Shadow Recompiled");
    *fixture.folder.borrow_mut() = Some(game);
    press(&mut view, "Choose Folder");
    run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());
    let (_answer, receiver) = std::sync::mpsc::channel();
    let app = view.state_mut();
    app.pad_presses
        .extend([PadButton::Action, PadButton::Start]);
    app.handle_pad_presses();
    app.handle_setup_events(&egui::Context::default());
    assert!(app.granting.is_some());
    assert_eq!(
        app.setup.as_mut().expect("setup").pad_next_label(),
        Some("Continue")
    );
    app.granting = Some((FolderRequest::ShadowSteam, receiver));
    let (pad, rx) = std::sync::mpsc::channel();
    app.set_gamepad(Gamepad::fake(rx, true));
    pad.send(PadButton::Confirm)?;
    pad.send(PadButton::Start)?;
    let mut input = egui::RawInput::default();
    app.feed_gamepad(&mut input);
    assert!(input.events.is_empty());
    assert!(app.pad_presses.is_empty());
    app.pad_presses.extend([PadButton::Start, PadButton::Start]);
    app.handle_pad_presses();
    assert!(app.pad_presses.is_empty());
    view.key_press(egui::Key::Escape);
    view.run_steps(2);
    let setup = view.state_mut().setup.as_mut().expect("setup");
    assert_eq!(setup.pad_next_label(), Some("Continue"));
    assert!(!setup.busy());
    Ok(())
}

fn shadow_finish(fixture: &Fixture) -> anyhow::Result<Harness<'static, AdventureModsApp>> {
    let game = fixture.library.join("My Shadow");
    let steam = fixture.library.join("Selected Steam");
    std::fs::create_dir_all(steam.join("config"))?;
    std::fs::create_dir_all(steam.join("userdata/42"))?;
    std::fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    let bin = steam.join("steamapps/common/Proton 10.0/files/bin");
    std::fs::create_dir_all(&bin)?;
    std::fs::write(bin.join("wine64"), "fake")?;
    std::fs::create_dir_all(&game)?;
    std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let mut services = fixture.services();
    services.setup.steam_config_status = crate::setup::common::steam_config_status_in;
    services.setup.install_runtimes = |_, _, client| {
        let root = &client.expect("validated Steam folder for runtimes").root;
        std::fs::write(root.join("dotnet"), "installed")?;
        Ok(())
    };
    services.setup.install_mod_manager = |_, _, _, client| {
        let root = &client.expect("same Steam folder for manager").root;
        std::fs::write(root.join("manager"), "installed")?;
        Ok(())
    };
    let mut view = harness(AdventureModsApp::new(services, None));
    run_until(&mut view, "scan", scanned);
    press(&mut view, "Shadow Recompiled");
    *fixture.folder.borrow_mut() = Some(game.clone());
    press(&mut view, "Choose Folder");
    run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());
    view.state_mut()
        .folder_chosen(&FolderRequest::ShadowSteam, Some(steam.clone()));
    let setup = view.state_mut().setup.as_mut().expect("setup");
    assert_eq!(setup.steam_root(), Some(steam.as_path()));
    assert_eq!(setup.pad_next_label(), Some("Continue"));
    run_until(&mut view, "Steam scan", scanned);
    // A rejected second choice must not follow a valid client to the next step.
    view.state_mut()
        .folder_chosen(&FolderRequest::ShadowSteam, Some(game));
    assert!(
        view.state()
            .visible_status()
            .is_some_and(|(text, error)| error && text.contains("Steam folder"))
    );
    press(&mut view, "Continue");
    assert!(
        view.state().visible_status().is_none(),
        "old folder warning on the mod list"
    );
    press(&mut view, "Install");
    run_until(&mut view, "launch", |app| {
        app.setup
            .as_ref()
            .is_some_and(|flow| flow.pad_action_label() == Some("Open Manager"))
    });
    assert!(steam.join("dotnet").is_file());
    assert!(steam.join("manager").is_file());
    Ok(view)
}

fn fail_manager_launch(view: &mut Harness<'_, AdventureModsApp>) {
    view.state_mut().services.open_manager = |_, _| Err(std::io::Error::other("unavailable"));
    press(view, "Open Manager");
    run_until(view, "launcher error", |app| app.visible_status().is_some());
    assert!(
        view.state()
            .visible_status()
            .is_some_and(|(text, error)| error && text.contains("Selected Steam"))
    );
}

#[test]
fn shadow_uses_the_chosen_client_without_writable_settings() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut view = shadow_finish(&fixture)?;
    let game = fixture.library.join("My Shadow");
    let steam = fixture.library.join("Selected Steam");
    press(&mut view, "Open Manager");
    run_until(&mut view, "manager launch", |_| {
        std::fs::read_to_string(steam.join("opened")).is_ok_and(|id| !id.is_empty())
    });
    assert!(fixture.opened.borrow().is_empty());
    let expected = shadow::launch_id(&game)?.to_string();
    assert_eq!(std::fs::read_to_string(steam.join("opened"))?, expected);
    fail_manager_launch(&mut view);
    view.state_mut().services.open_manager =
        |root, id| std::fs::write(root.join("retried"), id.to_string());
    press(&mut view, "Open Manager");
    run_until(&mut view, "manager retry", |_| {
        std::fs::read_to_string(steam.join("retried")).is_ok_and(|id| id == expected)
    });
    assert!(
        view.state().visible_status().is_none(),
        "stale launcher error after retry"
    );
    let previous = view
        .state()
        .setup
        .as_ref()
        .expect("setup")
        .step_notice
        .clone();
    press(&mut view, "Open Manager");
    previous.set("superseded".into()).expect("late failure");
    assert!(view.state().visible_status().is_none());
    let pending = view
        .state()
        .setup
        .as_ref()
        .expect("setup")
        .step_notice
        .clone();
    press(&mut view, "Done");
    pending.set("closed setup".into()).expect("late failure");
    assert!(view.state().visible_status().is_none());
    run_until(&mut view, "rescan after setup", scanned);
    assert!(view.state().visible_status().is_none());
    Ok(())
}

#[test]
fn shadow_exit_discards_queued_launches() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut view = fixture.harness();
    run_until(&mut view, "scan", scanned);
    let mut setup = crate::ui::setup::tests::completed_shadow_download(&fixture.library)?;
    setup.poll();
    assert_eq!(setup.pad_action_label(), Some("Open Manager"));
    let app = view.state_mut();
    app.setup = Some(setup);
    app.pad_presses
        .extend([PadButton::Start, PadButton::Action]);
    app.handle_pad_presses();
    app.handle_setup_events(&egui::Context::default());
    assert!(app.setup.is_none());
    assert!(fixture.opened.borrow().is_empty(), "launched after Done");
    Ok(())
}

#[test]
fn shadow_exit_clears_the_launcher_error_before_a_rescan() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut view = shadow_finish(&fixture)?;
    fail_manager_launch(&mut view);
    let app = view.state_mut();
    app.pad_presses.push(PadButton::Start);
    app.handle_pad_presses();
    app.handle_setup_events(&egui::Context::default());
    assert!(app.setup.is_none());
    assert!(app.scanning());
    assert!(
        app.visible_status().is_none(),
        "launcher error shown on welcome screen"
    );
    Ok(())
}

#[test]
fn shadow_launch_error_does_not_mask_a_moved_game() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let mut view = shadow_finish(&fixture)?;
    fail_manager_launch(&mut view);
    std::fs::rename(
        fixture.library.join("My Shadow"),
        fixture.library.join("moved"),
    )?;
    press(&mut view, "Open Manager");
    assert!(
        view.state().visible_status().is_none(),
        "old error beside new folder error"
    );
    view.get_by_label("That installation is no longer available.");
    Ok(())
}

#[test]
fn shadow_folder_picker_can_grant_a_listed_proton_library_without_sonic() -> anyhow::Result<()> {
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    let fixture = Fixture::new(&[]);
    let game = fixture.library.join("My Shadow");
    let steam = fixture.library.join("Steam");
    let portal = fixture.library.join("doc/abc123/Library");
    let unlisted = fixture.library.join("Unlisted");
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    for dir in ["config", "userdata/42", "steamapps"] {
        fs::create_dir_all(steam.join(dir))?;
    }
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    let host = fixture.library.join("unavailable/Library");
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(
            r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
            host.display()
        ),
    )?;
    for root in [&unlisted, &portal] {
        let bin = root.join("steamapps/common/Proton 10.0/files/bin");
        fs::create_dir_all(&bin)?;
        fs::write(bin.join("wine64"), "fake")?;
    }
    rustix::fs::setxattr(
        &portal,
        "user.document-portal.host-path",
        host.as_os_str().as_bytes(),
        rustix::fs::XattrFlags::empty(),
    )?;
    let mut services = fixture.services();
    services.setup.steam_config_status = crate::setup::common::steam_config_status_in;
    let mut view = harness(AdventureModsApp::new(services, Some(fixture.settings())));
    run_until(&mut view, "scan", scanned);
    press(&mut view, "Shadow Recompiled");
    *fixture.folder.borrow_mut() = Some(game);
    press(&mut view, "Choose Folder");
    run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());
    for path in [&steam, &unlisted, &portal] {
        *fixture.folder.borrow_mut() = Some(path.clone());
        press(&mut view, "Choose Steam Folder");
        run_until(&mut view, "grant", |app| app.granting.is_none());
        let next = view
            .state_mut()
            .setup
            .as_mut()
            .expect("setup")
            .pad_next_label();
        assert_eq!(
            next,
            if path == &portal {
                Some("Continue")
            } else {
                Some("Check Again")
            }
        );
    }
    assert!(!view.state().extra_library_paths.contains(&unlisted));
    assert!(view.state().extra_library_paths.contains(&portal));
    assert_eq!(
        fixture.settings().string(shadow::STEAM_FOLDER),
        steam.to_str()
    );
    press(&mut view, "Continue");
    assert_eq!(
        view.state_mut()
            .setup
            .as_mut()
            .expect("setup")
            .pad_next_label(),
        Some("Install")
    );
    Ok(())
}

#[test]
fn desktop_controls_are_named_and_fit_at_maximum_zoom_in_all_languages() -> anyhow::Result<()> {
    fn check(view: &Harness<'_, AdventureModsApp>, labels: &[&'static str]) {
        let screen = view.ctx.content_rect();
        let mut seen = Vec::new();
        for label in labels {
            let translated = crate::i18n::translate(label);
            let node = view.get_by_label(translated);
            let rect = node.rect();
            assert!(
                rect.width() >= 48.0 && rect.height() >= 48.0,
                "{translated} {rect:?}"
            );
            assert!(
                screen.contains_rect(rect),
                "{translated} {rect:?} outside {screen:?}"
            );
            assert!(
                seen.iter().all(|other| !rect.intersects(*other)),
                "{translated} {rect:?} overlaps {seen:?}"
            );
            seen.push(rect);
        }
    }
    for code in ["de", "es", "fr", "it", "ja"] {
        let _lang = crate::i18n::use_language(code);
        let fixture = Fixture::new(&[]);
        let game = fixture.library.join("ShadowRecomp");
        std::fs::create_dir_all(&game)?;
        std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
        std::fs::write(game.join("proton-ready"), "")?;
        let mut app = fixture.app();
        app.window.saved = true;
        let size = Vec2::new(2176.0, 1632.0);
        let mut view = harness_on_monitor(app, size, size);
        for _ in 0..4 {
            step_window(&mut view, size);
        }
        run_until(&mut view, "scan", scanned);
        assert_eq!(view.ctx.zoom_factor(), MAX_ZOOM);
        press(&mut view, "Shadow Recompiled");
        check(&view, &["Choose Folder", "Get Shadow Recompiled"]);
        *fixture.folder.borrow_mut() = Some(game);
        press(&mut view, tr!("Choose Folder"));
        run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());
        check(&view, &["Choose Steam Folder", "Continue"]);
        press(&mut view, tr!("Continue"));
        check(&view, &["Install"]);
    }
    Ok(())
}

#[test]
fn shadow_rejects_a_late_proton_grant_and_a_stale_steam_client() -> anyhow::Result<()> {
    use std::fs;
    let fixture = Fixture::new(&[]);
    let steam = fixture.library.join("Steam");
    let extra = fixture.library.join("Extra");
    let bin = extra.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "wine")?;
    let mut settings = fixture.settings();
    settings.set(
        shadow::STEAM_FOLDER,
        Value::String(steam.display().to_string()),
    );
    let mut app = AdventureModsApp::new(fixture.services(), Some(settings));
    for dir in ["steamapps", "userdata/21", "config"] {
        fs::create_dir_all(steam.join(dir))?;
    }
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(
            r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
            extra.display()
        ),
    )?;
    assert!(app.proton_library(&extra).is_none());
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    assert_eq!(app.proton_library(&extra), Some((steam, extra.clone())));
    app.folder_chosen(&FolderRequest::ShadowSteam, Some(extra.clone()));
    assert!(!app.extra_library_paths.contains(&extra));
    assert!(app.status.as_ref().is_some_and(|(_, err)| *err));
    Ok(())
}

#[test]
fn shadow_queued_start_presses_cannot_install_before_showing_mod_selection() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let game = fixture.library.join("My Shadow");
    std::fs::create_dir_all(&game)?;
    std::fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    std::fs::write(game.join("proton-ready"), "")?;
    let mut view = fixture.harness();
    run_until(&mut view, "scan", scanned);
    press(&mut view, "Shadow Recompiled");
    *fixture.folder.borrow_mut() = Some(game);
    press(&mut view, "Choose Folder");
    run_until(&mut view, "game", |app| scanned(app) && app.setup.is_some());

    let app = view.state_mut();
    let setup = app.setup.as_mut().expect("setup");
    assert_eq!(setup.pad_next_label(), Some("Continue"));
    app.pad_presses.extend([PadButton::Start, PadButton::Start]);
    app.handle_pad_presses();
    assert!(app.pad_presses.is_empty());
    let setup = app.setup.as_mut().expect("setup");
    assert!(!setup.busy());
    assert_eq!(setup.pad_next_label(), Some("Install"));
    view.run_steps(2);
    view.get_by_label("Choose Mods");
    view.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Shadow Reloaded");
    Ok(())
}

#[test]
fn shadow_keeps_the_copy_chosen_before_the_rescan_finishes() -> anyhow::Result<()> {
    let fixture = Fixture::new(&[]);
    let native = &fixture.library;
    std::fs::create_dir_all(native)?;
    std::fs::write(native.join("ShadowRecomp"), b"\x7fELF")?;
    let flatpak = native.join(shadow::FLATPAK_DATA);
    std::fs::create_dir_all(flatpak.join("game"))?;
    let mut services = fixture.services();
    services.detect_games = |grants| DetectionResult {
        games: shadow::detect(None, grants),
        ..Default::default()
    };
    let mut view = harness(AdventureModsApp::new(services, Some(fixture.settings())));
    run_until(&mut view, "initial scan", scanned);
    let app = view.state_mut();
    app.folder_chosen(&FolderRequest::Shadow, Some(flatpak.clone()));
    app.close_setup();
    let (_delayed, result) = std::sync::mpsc::channel();
    app.scan = Some(Scan {
        id: app.latest_scan,
        result,
    });
    view.run_steps(3);
    press(&mut view, "Set Up");
    assert!(view.state().scanning());
    assert_eq!(
        view.state().setup.as_ref().expect("setup").game().path,
        flatpak
    );
    Ok(())
}
