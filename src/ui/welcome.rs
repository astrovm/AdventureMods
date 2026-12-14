//! The first screen: one card per game, saying whether it is ready for mods.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Color32, RichText, Ui, Vec2};

use super::dialogs::{Answer, ChoiceDialog};
use super::images::{self, ImageCache, cover_resource};
use super::widgets::{self, ButtonKind, Tone};
use super::{motion, theme};
use crate::path_display::display_path;
use crate::setup::restore;
use crate::steam::game::{Game, GameKind};
use crate::steam::library::{self, DetectionResult, InaccessibleGame};
use crate::steam::shadow;
use crate::{tr, trf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GameInstallOption {
    Detected(Game),
    Inaccessible(PathBuf),
    /// In the Steam folder a snap can't open, which the banner above the
    /// games asks access for.
    Blocked(PathBuf),
}

impl GameInstallOption {
    fn same_installation(&self, other: &Self) -> bool {
        // A portal grant can replace a direct host path on the next scan.
        // Their filesystem identifiers can differ across the two mounts.
        if let (Self::Detected(a), Self::Detected(b)) = (self, other)
            && a.path != b.path
            && let (Some(left), Some(right)) = (&a.shadow_location, &b.shadow_location)
        {
            return left.host == right.host;
        }
        self == other
    }

    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Detected(game) => &game.path,
            Self::Inaccessible(path) | Self::Blocked(path) => path,
        }
    }

    fn is_accessible(&self) -> bool {
        matches!(self, Self::Detected(_))
    }

    fn selector_label(&self) -> String {
        if self.is_accessible() {
            display_path(self.path())
        } else {
            trf!("{path} (Needs access)", path = display_path(self.path()))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardState {
    Detected,
    Missing,
    Inaccessible,
}

/// What a card shows. Rebuilt when the scan or the chosen install changes,
/// so the disk is not checked every frame.
#[derive(Clone, Debug)]
struct GameCard {
    kind: GameKind,
    state: CardState,
    options: Vec<GameInstallOption>,
    selected: usize,
    // Retain the requested path if a drive disappears. Never use a different
    // installation simply because it is the only one still available.
    chosen: Option<GameInstallOption>,
    modded: bool,
    steam_repair: bool,
    /// A snap can't open the Steam folder, so a game it can't find may still
    /// be installed.
    steam_blocked: bool,
}

impl GameCard {
    fn new(kind: GameKind, state: CardState, options: Vec<GameInstallOption>) -> Self {
        let selected = options
            .iter()
            .position(GameInstallOption::is_accessible)
            .unwrap_or(0);
        let mut card = Self {
            kind,
            state,
            options,
            selected,
            chosen: None,
            modded: false,
            steam_repair: false,
            steam_blocked: false,
        };
        card.refresh();
        card
    }

    fn select(&mut self, index: usize) {
        if let Some(option) = self.options.get(index) {
            self.selected = index;
            self.chosen = Some(option.clone());
            self.refresh();
        }
    }

    fn select_option(&mut self, option: &GameInstallOption, explicit: bool) {
        if let Some(index) = self
            .options
            .iter()
            .position(|candidate| candidate.same_installation(option))
        {
            self.selected = index;
            self.chosen = explicit.then(|| self.options[index].clone());
            self.refresh();
        } else if explicit {
            self.chosen = Some(option.clone());
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        let accessible = self
            .selected_option()
            .filter(|option| option.is_accessible())
            .map(|option| option.path().to_path_buf());
        let accessible = accessible.as_deref();
        self.modded = accessible.is_some_and(|path| restore::is_modded(path, self.kind));
        self.steam_repair =
            self.kind != GameKind::Shadow && accessible.is_some_and(restore::needs_steam_repair);
    }

    fn selected_option(&self) -> Option<&GameInstallOption> {
        self.options
            .get(self.selected)
            .filter(|option| self.chosen.as_ref().is_none_or(|chosen| chosen == *option))
    }

    /// A line under the name, only when the user has to do something the
    /// buttons don't already say.
    fn note(&self) -> Option<&'static str> {
        match self.selected_option() {
            None if !self.options.is_empty() => {
                Some(tr!("That installation is no longer available."))
            }
            None if self.kind == GameKind::Shadow => Some(shadow::folder_hint()),
            None if self.steam_blocked => None,
            None => Some(tr!("Install it in Steam, then scan again.")),
            Some(GameInstallOption::Detected(_)) if self.steam_repair => Some(tr!(
                "Let Steam verify the game files to finish restoring it."
            )),
            Some(_) => None,
        }
    }

    /// The main button's label and, when there is one, the second button's.
    fn actions(&self) -> Option<(&'static str, Option<&'static str>)> {
        match self.selected_option()? {
            GameInstallOption::Inaccessible(_) => Some((tr!("Grant Access"), None)),
            GameInstallOption::Blocked(_) => None,
            GameInstallOption::Detected(_) if self.steam_repair => {
                Some((tr!("Verify in Steam"), Some(tr!("Set Up"))))
            }
            GameInstallOption::Detected(_) if self.modded => {
                Some((tr!("Change Mods"), Some(tr!("Restore"))))
            }
            GameInstallOption::Detected(_) => Some((tr!("Set Up"), None)),
        }
    }

    fn primary_action(&self) -> Option<WelcomeAction> {
        Some(match self.selected_option()?.clone() {
            GameInstallOption::Inaccessible(path) => WelcomeAction::GrantAccess(path),
            GameInstallOption::Blocked(_) => return None,
            GameInstallOption::Detected(_) if self.steam_repair => {
                WelcomeAction::VerifyInSteam(self.kind)
            }
            GameInstallOption::Detected(game) => WelcomeAction::SetUp(game),
        })
    }

    fn secondary_action(&self) -> Option<WelcomeAction> {
        let GameInstallOption::Detected(game) = self.selected_option()?.clone() else {
            return None;
        };
        // Waiting for a Steam repair, the second button sets the game up again.
        if self.steam_repair {
            Some(WelcomeAction::SetUp(game))
        } else {
            self.modded.then_some(WelcomeAction::ConfirmRestore(game))
        }
    }
}

/// What the user asked for on the welcome screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WelcomeAction {
    SetUp(Game),
    ChooseShadowFolder,
    GetShadow,
    GrantAccess(PathBuf),
    VerifyInSteam(GameKind),
    ConfirmRestore(Game),
}

struct InstallPicker {
    card: usize,
    // Bind the dialog's labels to their original paths. The next scan can
    // reorder the installation list while the dialog is open.
    options: Vec<GameInstallOption>,
    dialog: ChoiceDialog,
}

#[derive(Default)]
pub struct WelcomeScreen {
    result: Option<DetectionResult>,
    cards: Vec<GameCard>,
    install_picker: Option<InstallPicker>,
    /// The game in focus: its tile is large and its buttons show.
    selected: usize,
    /// Focus the selected game's main button on the next frame.
    focus_first: bool,
    /// Height of the content last frame, to center it vertically.
    content_height: f32,
    /// Each game's blurred cover, behind everything while it is selected.
    backdrops: HashMap<GameKind, egui::TextureHandle>,
}

impl WelcomeScreen {
    // Back can show the card before the next scan completes. Point it at
    // the chosen installation immediately, including when it is a new grant.
    pub(super) fn choose_shadow_folder(&mut self, folder: PathBuf) -> Game {
        let game = Game::new(GameKind::Shadow, folder);
        if let Some(card) = self
            .cards
            .iter_mut()
            .find(|card| card.kind == GameKind::Shadow)
        {
            let chosen = GameInstallOption::Detected(game.clone());
            card.options
                .retain(|candidate| !candidate.same_installation(&chosen));
            card.options.push(chosen);
            card.state = CardState::Detected;
            card.select(card.options.len() - 1);
        }
        game
    }

    pub fn set_result(&mut self, result: DetectionResult) {
        // Build cards in GameKind::ALL order on every scan. An automatic
        // suggestion may change if its drive disappears. An explicit choice
        // must never silently become a different copy.
        let previous = std::mem::replace(&mut self.cards, build_game_cards(&result));
        if self.result.is_none() {
            // Start on the first game there is something to do with.
            self.selected = self
                .cards
                .iter()
                .position(|card| card.actions().is_some())
                .unwrap_or(0);
        }
        for (card, old) in self.cards.iter_mut().zip(previous) {
            if let Some(option) = old.chosen.as_ref().or_else(|| old.selected_option()) {
                // A folder access grant replaces the old inaccessible option.
                card.select_option(
                    option,
                    old.chosen
                        .as_ref()
                        .is_some_and(GameInstallOption::is_accessible),
                );
            }
        }
        self.result = Some(result);
    }

    pub fn has_result(&self) -> bool {
        self.result.is_some()
    }

    pub fn focus_first(&mut self) {
        self.focus_first = true;
    }

    pub fn show(&mut self, ui: &mut Ui, images: &mut ImageCache) -> Option<WelcomeAction> {
        if let Some(picker) = &mut self.install_picker {
            match picker.dialog.show(ui.ctx()) {
                Some(Answer::Button(option)) => {
                    self.cards[picker.card].select_option(&picker.options[option], true);
                    self.install_picker = None;
                }
                Some(Answer::Dismissed) => self.install_picker = None,
                None => {}
            }
        }

        let Some(result) = &self.result else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 2.0 - 60.0);
                ui.add(egui::Spinner::new().size(48.0));
                ui.label(RichText::new(tr!("Looking for your games…")).color(theme::TEXT_DIM));
            });
            return None;
        };
        // A snap that can't open the Steam folder asks for it through the file
        // chooser, which also brings back the games the other banner would ask
        // access for.
        let blocked_folder = result.blocked_steam_folders.first().cloned();
        let alert = inaccessible_alert(&result.inaccessible);

        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let free = ui.available_height() - self.content_height;
                ui.add_space((free / 2.0).max(16.0));
                let content = ui.vertical(|ui| {
                    let margin = side_margin(ui.available_width());
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(margin as i8, 0))
                        .show(ui, |ui| {
                            let mut banner_action = None;
                            if let Some(folder) = &blocked_folder {
                                if widgets::button_banner(
                                    ui,
                                    Tone::Warning,
                                    tr!("Adventure Mods needs access to your Steam folder."),
                                    tr!("Grant Access"),
                                ) {
                                    banner_action =
                                        Some(WelcomeAction::GrantAccess(folder.clone()));
                                }
                                ui.add_space(12.0);
                            } else if let Some(alert) = &alert {
                                widgets::banner(ui, Tone::Warning, alert);
                                ui.add_space(12.0);
                            }
                            self.show_tiles(ui, images);
                            ui.add_space(28.0);
                            action = self.show_selected(ui).or(banner_action);
                        });
                });
                self.content_height = content.response.rect.height();
                ui.add_space(16.0);
            });
        action
    }

    /// The selected game's blurred cover fills the window, fading between
    /// games, with the bottom darkened so text stays readable. Call it before
    /// anything else is drawn, as it paints over the whole window.
    /// Only the selected game has its cover behind the screen, and only when
    /// the game is there: a missing game has nothing to show yet.
    fn has_backdrop(&self, index: usize) -> bool {
        index == self.selected && self.cards[index].state != CardState::Missing
    }

    pub fn paint_backdrops(&mut self, ctx: &egui::Context) {
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::background());
        for (index, card) in self.cards.iter().enumerate() {
            let shown = ctx.animate_bool_with_time_and_easing(
                egui::Id::unique(("backdrop", card.kind)),
                self.has_backdrop(index),
                motion::SCREEN as f32 * 2.0,
                motion::ease_out,
            );
            if shown <= 0.0 {
                continue;
            }
            let texture = self.backdrops.entry(card.kind).or_insert_with(|| {
                let image = images::decode_backdrop(cover_resource(card.kind))
                    .expect("bundled covers decode");
                ctx.load_texture(
                    format!("backdrop-{:?}", card.kind),
                    image,
                    egui::TextureOptions::LINEAR,
                )
            });
            painter.image(
                texture.id(),
                screen,
                cover_uv(texture.aspect_ratio(), screen.aspect_ratio()),
                Color32::WHITE.gamma_multiply(0.42 * shown),
            );
        }
        let mut shade = egui::Mesh::default();
        let clear = theme::BACKGROUND.gamma_multiply(0.15);
        let dark = theme::BACKGROUND.gamma_multiply(0.92);
        for (pos, color) in [
            (screen.left_top(), clear),
            (screen.right_top(), clear),
            (screen.right_bottom(), dark),
            (screen.left_bottom(), dark),
        ] {
            shade.colored_vertex(pos, color);
        }
        shade.add_triangle(0, 1, 2);
        shade.add_triangle(0, 2, 3);
        painter.add(shade);
    }

    /// One tile per game; the selected one is larger and outlined in gold.
    fn show_tiles(&mut self, ui: &mut Ui, images: &mut ImageCache) {
        let (small, large) = tile_widths(ui.available_width(), self.cards.len());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = TILE_GAP;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Max), |ui| {
                for index in 0..self.cards.len() {
                    let card = &self.cards[index];
                    let grow = ui.ctx().animate_bool_with_time_and_easing(
                        egui::Id::unique(("tile-grow", card.kind)),
                        index == self.selected,
                        motion::TILE_GROW,
                        motion::ease_out,
                    );
                    let width = egui::lerp(small..=large, grow);
                    let size = tile_size(width);
                    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                    let name = card.kind.name();
                    response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                    let highlight = motion::highlight(ui, &response);
                    paint_tile(ui, rect, card, images, grow, highlight);
                    if response.gained_focus() {
                        self.selected = index;
                    }
                    if response.clicked() {
                        self.selected = index;
                        // A, or a click, moves on to the game's buttons.
                        self.focus_first = true;
                    }
                }
            });
        });
    }

    /// The selected game's name, what it needs, and its buttons.
    fn show_selected(&mut self, ui: &mut Ui) -> Option<WelcomeAction> {
        let index = self.selected.min(self.cards.len() - 1);
        let card = &self.cards[index];
        let mut action = None;
        let mut open_picker = false;
        ui.label(
            RichText::new(card.kind.name().to_uppercase())
                .font(theme::font(ui.ctx(), 34.0, theme::heavy()))
                .extra_letter_spacing(1.0),
        );
        if let Some(note) = card.note() {
            ui.label(RichText::new(note).color(theme::TEXT_DIM));
        }
        let choose_again = card.selected_option().is_none() && !card.options.is_empty();
        if card.options.len() > 1 || choose_again {
            ui.allocate_ui(Vec2::new(ui.available_width().min(520.0), 0.0), |ui| {
                // The row truncates long paths. The picker still shows each full path.
                let label = card
                    .selected_option()
                    .map(GameInstallOption::selector_label)
                    .unwrap_or_else(|| tr!("Select installation").to_owned());
                let summary = if Path::new(&label).ends_with(shadow::FLATPAK_DATA) {
                    "Flatpak"
                } else {
                    &label
                };
                if widgets::choice_row(ui, tr!("Installation"), summary)
                    .on_hover_text(tr!("Choose which installation to set up"))
                    .clicked()
                {
                    open_picker = true;
                }
            });
        }
        // A native game can live anywhere, even outside Steam libraries.
        if card.kind == GameKind::Shadow && card.selected_option().is_none() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let choose =
                    widgets::button_sized(ui, tr!("Choose Folder"), ButtonKind::Suggested, 220.0);
                if std::mem::take(&mut self.focus_first) {
                    choose.request_focus();
                }
                if choose.clicked() {
                    action = Some(WelcomeAction::ChooseShadowFolder);
                }
                if card.options.is_empty()
                    && widgets::button(ui, tr!("Get Shadow Recompiled"), ButtonKind::Normal)
                        .clicked()
                {
                    action = Some(WelcomeAction::GetShadow);
                }
            });
        }
        if let (Some((primary, secondary)), Some(option)) = (card.actions(), card.selected_option())
        {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let response = widgets::button_sized(ui, primary, ButtonKind::Suggested, 220.0)
                    .on_hover_text(display_path(option.path()));
                if std::mem::take(&mut self.focus_first) {
                    response.request_focus();
                }
                if response.clicked() {
                    action = card.primary_action();
                }
                if let Some(secondary) = secondary
                    && widgets::button_sized(ui, secondary, ButtonKind::Normal, 160.0).clicked()
                {
                    action = card.secondary_action();
                }
                if card.kind == GameKind::Shadow
                    && widgets::button(ui, tr!("Choose Folder"), ButtonKind::Normal).clicked()
                {
                    action = Some(WelcomeAction::ChooseShadowFolder);
                }
            });
        }
        // Resolve the selected path again only on a game action. A drive
        // may have been redirected even if the scan has not finished yet.
        if let Some(WelcomeAction::SetUp(game) | WelcomeAction::ConfirmRestore(game)) = &action
            && game.verify_location().is_err()
        {
            let card = &mut self.cards[index];
            card.chosen = Some(card.options.remove(card.selected));
            card.refresh();
            return None;
        }
        if open_picker {
            let options = card
                .options
                .iter()
                .map(GameInstallOption::selector_label)
                .collect();
            self.install_picker = Some(InstallPicker {
                card: index,
                options: card.options.clone(),
                dialog: ChoiceDialog::new(
                    "install-picker",
                    trf!("{game} Installation", game = card.kind.name()),
                    options,
                    (!choose_again).then_some(card.selected),
                ),
            });
        }
        action
    }

    #[cfg(test)]
    fn card(&self, kind: GameKind) -> &GameCard {
        self.cards.iter().find(|card| card.kind == kind).unwrap()
    }
}

/// Points between game tiles.
const TILE_GAP: f32 = 24.0;

/// The welcome screen's side margins: 5% of `width`, from 16 to 48 points.
fn side_margin(width: f32) -> f32 {
    (width * 0.05).clamp(16.0, 48.0)
}

/// Widths of an unselected and of the selected tile, when `count` tiles share
/// a row `width` wide. The selected one is a quarter wider, and the row
/// always fits.
fn tile_widths(width: f32, count: usize) -> (f32, f32) {
    let count = count as f32;
    let room = width - TILE_GAP * (count - 1.0);
    let small = (room / (count + 0.25)).min(560.0);
    (small, small * 1.25)
}

/// A tile `width` wide, with the shape of a Steam cover (460 by 215).
fn tile_size(width: f32) -> Vec2 {
    Vec2::new(width, width * 215.0 / 460.0)
}

/// A game's cover, dimmed unless selected, outlined in gold as it grows.
fn paint_tile(
    ui: &Ui,
    rect: egui::Rect,
    card: &GameCard,
    images: &mut ImageCache,
    selected: f32,
    highlight: f32,
) {
    let radius = egui::CornerRadius::same(14);
    let painter = ui.painter();
    if selected > 0.0 {
        painter.add(
            egui::Shadow {
                offset: [0, 12],
                blur: 30,
                spread: 4,
                color: theme::ACCENT.gamma_multiply(0.35 * selected),
            }
            .as_shape(rect, radius),
        );
    }
    painter.rect_filled(rect, radius, theme::CARD);
    if let Some(texture) = images.get(ui.ctx(), cover_resource(card.kind)) {
        let focus = selected.max(highlight);
        let light = match (card.state, card.kind) {
            // The folder and download buttons work before the first install.
            (CardState::Missing, GameKind::Shadow) => egui::lerp(90.0..=255.0, focus),
            (CardState::Missing, _) => 90.0,
            _ => egui::lerp(170.0..=255.0, focus),
        };
        paint_cover(
            ui,
            rect,
            &texture,
            images,
            card.kind,
            Color32::from_gray(light as u8),
        );
    }
    if selected > 0.0 {
        painter.rect_stroke(
            rect.expand(3.0),
            egui::CornerRadius::same(17),
            egui::Stroke::new(3.0, theme::ACCENT_BRIGHT.gamma_multiply(selected)),
            egui::StrokeKind::Outside,
        );
    }
}

/// Keep the official logo on the left and the character on the right.
/// Both the home screen and the final setup screen use a 460:215 card.
pub(super) fn paint_cover(
    ui: &Ui,
    rect: egui::Rect,
    texture: &egui::TextureHandle,
    images: &mut ImageCache,
    kind: GameKind,
    tint: Color32,
) {
    let mut crop = cover_uv(texture.aspect_ratio(), rect.aspect_ratio());
    if kind == GameKind::Shadow {
        crop = crop.translate(Vec2::new(0.02 - crop.left(), 0.0));
    }
    egui::Image::new(texture)
        .uv(crop)
        .corner_radius(14)
        .tint(tint)
        .paint_at(ui, rect);
    if kind == GameKind::Shadow
        && let Some(logo) = images.get(ui.ctx(), images::SHADOW_LOGO)
    {
        let width = rect.width() * 0.43;
        let size = Vec2::new(width, width / logo.aspect_ratio());
        let top_left =
            rect.left_top() + Vec2::new(rect.width() * 0.025, rect.height() * 0.4 - size.y * 0.5);
        // The logo has a translucent white outline. Reinforce it so the
        // dark letters stay legible against red, even on the small cards.
        let image = egui::Image::new(&logo).tint(tint);
        let title = egui::Rect::from_min_size(top_left, size);
        for _ in 0..3 {
            image.paint_at(ui, title);
        }
    }
}

/// The part of an image with aspect ratio `image` that covers an area with
/// aspect ratio `area`, centered.
fn cover_uv(image: f32, area: f32) -> egui::Rect {
    if area > image {
        let height = image / area;
        egui::Rect::from_min_max(
            egui::pos2(0.0, (1.0 - height) / 2.0),
            egui::pos2(1.0, (1.0 + height) / 2.0),
        )
    } else {
        let width = area / image;
        egui::Rect::from_min_max(
            egui::pos2((1.0 - width) / 2.0, 0.0),
            egui::pos2((1.0 + width) / 2.0, 1.0),
        )
    }
}

fn inaccessible_alert(inaccessible: &[InaccessibleGame]) -> Option<String> {
    let mut names = Vec::new();
    for game in inaccessible {
        let name = game.kind.name();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let games = match names[..] {
        [] => return None,
        [game] => game.to_owned(),
        // There are only two games.
        [first, second, ..] => trf!("{first} and {second}", first = first, second = second),
    };
    // Translators: {button} is the label of the game's button, "Grant Access".
    Some(trf!(
        "Adventure Mods needs access to the Steam library with {games}. Use {button} on the game below.",
        games = games,
        button = tr!("Grant Access")
    ))
}

fn build_game_cards(result: &DetectionResult) -> Vec<GameCard> {
    GameKind::ALL
        .into_iter()
        .map(|kind| {
            let mut options: Vec<GameInstallOption> = result
                .games
                .iter()
                .filter(|game| game.kind == kind)
                .map(|game| GameInstallOption::Detected(game.clone()))
                .collect();
            let detected = !options.is_empty();
            options.extend(
                result
                    .inaccessible
                    .iter()
                    .filter(|game| game.kind == kind)
                    .map(|game| {
                        let path = game.library_path.clone();
                        let blocked = result
                            .blocked_steam_folders
                            .iter()
                            .any(|folder| library::library_paths_equivalent(folder, &path));
                        if blocked {
                            GameInstallOption::Blocked(path)
                        } else {
                            GameInstallOption::Inaccessible(path)
                        }
                    }),
            );
            let state = if detected {
                CardState::Detected
            } else if options.is_empty() {
                CardState::Missing
            } else {
                CardState::Inaccessible
            };
            let mut card = GameCard::new(kind, state, options);
            card.steam_blocked = !result.blocked_steam_folders.is_empty();
            card
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;

    #[test]
    fn shadow_cover_uses_the_project_logo_and_keeps_the_face_visible() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut images = ImageCache::new(&ctx);
        use egui::emath::GuiRounding as _;
        for (kind, width) in [
            (GameKind::Shadow, 200.),
            (GameKind::Shadow, 460.),
            (GameKind::Shadow, 700.),
            (GameKind::SADX, 460.),
            (GameKind::SA2, 460.),
        ] {
            let card = GameCard::new(kind, CardState::Detected, Vec::new());
            let rect = egui::Rect::from_min_size(egui::pos2(12., 20.), tile_size(width));
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                paint_tile(ui, rect, &card, &mut images, 1.0, 0.0);
            });
            let textures = std::mem::take(&mut frame.textures_delta.set);
            frame.textures_delta.clear();
            if width == 200. {
                let logo = images.get(&ctx, images::SHADOW_LOGO).expect("logo");
                let delta = &textures[&logo.id()][0];
                assert_eq!(
                    delta.options.mipmap_mode,
                    Some(egui::TextureFilter::Linear),
                    "Logo must use mipmaps when shown on a small tile"
                );
            }
            assert!(
                !frame
                    .shapes
                    .iter()
                    .any(|clip| matches!(clip.shape, egui::Shape::Text(_))),
                "a cover should not typeset its own title"
            );
            let layers: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|clip| match &clip.shape {
                    egui::Shape::Rect(layer) if layer.brush.is_some() => Some(layer),
                    _ => None,
                })
                .collect();
            assert_eq!(layers[0].rect, rect.round_to_pixels(1.));
            if kind != GameKind::Shadow {
                assert_eq!(layers.len(), 1);
                continue;
            }
            assert_eq!(layers.len(), 4);
            assert!(layers[1..].iter().all(|layer| layer.rect == layers[1].rect));
            let crop = layers[0].brush.as_ref().expect("art").uv;
            // The eye is 61% across the wide illustration, safely to the
            // right of the logo in the narrower 460:215 cover.
            let eye = (0.61 - crop.left()) / crop.width();
            assert!((0.77..0.9).contains(&eye), "{eye}");
            let logo = layers[1].rect;
            assert!(rect.contains_rect(logo));
            // Keep the title inside the clear area to the left of the handlebars.
            let handle = rect.left() + (0.342 - crop.left()) / crop.width() * width;
            assert!(logo.right() < handle);
            assert!(logo.width() > width * 0.4);
            assert!((logo.aspect_ratio() - 4000. / 1500.).abs() < 0.09);
            assert!(((logo.center().y - rect.top()) / rect.height() - 0.4).abs() < 0.01);
        }
    }

    #[test]
    fn missing_shadow_lights_up_when_its_folder_action_is_available() {
        let ctx = egui::Context::default();
        let mut images = ImageCache::with_decoder(&ctx, |_| {
            Ok(egui::ColorImage::filled([32, 12], Color32::WHITE))
        });
        for (kind, selected, highlight, shade) in [
            (GameKind::Shadow, 0., 0., 90),
            (GameKind::Shadow, 1., 0., 255),
            (GameKind::Shadow, 0., 1., 255),
            (GameKind::SADX, 1., 0., 90),
            (GameKind::SA2, 1., 0., 90),
        ] {
            let card = GameCard::new(kind, CardState::Missing, Vec::new());
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, tile_size(320.));
                paint_tile(ui, rect, &card, &mut images, selected, highlight);
            });
            frame.textures_delta.clear();
            let mut layers = 0;
            for clip in &frame.shapes {
                if let egui::Shape::Rect(layer) = &clip.shape
                    && layer.brush.is_some()
                {
                    assert_eq!(
                        layer.fill,
                        Color32::from_gray(shade),
                        "{kind:?} selection {selected}, highlight {highlight}"
                    );
                    layers += 1;
                }
            }
            assert!(layers > 0);
        }
    }

    #[test]
    fn shadow_still_shows_its_artwork_if_the_logo_cannot_load() {
        let ctx = egui::Context::default();
        let mut images = ImageCache::with_decoder(&ctx, |resource| {
            anyhow::ensure!(resource != images::SHADOW_LOGO, "missing logo");
            images::decode(resource)
        });
        let card = GameCard::new(GameKind::Shadow, CardState::Detected, Vec::new());
        let mut frame = ctx.run_ui(Default::default(), |ui| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, tile_size(460.0));
            paint_tile(ui, rect, &card, &mut images, 1., 0.);
        });
        frame.textures_delta.clear();
        assert!(images.failed(images::SHADOW_LOGO));
        assert_eq!(
            frame
                .shapes
                .iter()
                .filter(|clip| matches!(&clip.shape,
            egui::Shape::Rect(layer) if layer.brush.is_some()))
                .count(),
            1
        );
    }

    #[test]
    fn tiles_and_margins_fit_the_window() {
        assert_eq!(side_margin(200.0), 16.0);
        assert_eq!(side_margin(600.0), 30.0);
        assert_eq!(side_margin(2000.0), 48.0);

        // Two tiles: one small, one a quarter wider, and the gap between.
        let (small, large) = tile_widths(924.0, 2);
        assert_eq!((small, large), (400.0, 500.0));
        assert_eq!(small + large + TILE_GAP, 924.0);
        assert_eq!(tile_widths(4000.0, 2), (560.0, 700.0));
        // Any count: the tiles and the gaps between them fill the row.
        assert_eq!(tile_widths(500.0, 1), (400.0, 500.0));
        assert_eq!(tile_widths(698.0, 3), (200.0, 250.0));
        assert_eq!(200.0 * 2.0 + 250.0 + TILE_GAP * 2.0, 698.0);
        assert_eq!(tile_size(460.0), Vec2::new(460.0, 215.0));
    }

    fn game(kind: GameKind, path: &str) -> Game {
        Game::new(kind, path.into())
    }

    fn inaccessible(kind: GameKind, path: &str) -> InaccessibleGame {
        InaccessibleGame {
            kind,
            library_path: path.into(),
        }
    }

    struct State {
        screen: WelcomeScreen,
        images: Option<ImageCache>,
        actions: Vec<WelcomeAction>,
    }

    fn harness(result: Option<DetectionResult>) -> Harness<'static, State> {
        let mut screen = WelcomeScreen::default();
        if let Some(result) = result {
            screen.set_result(result);
        }
        Harness::builder()
            .with_size(Vec2::new(1280.0, 800.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    theme::apply_ui(ui);
                    let images = state
                        .images
                        .get_or_insert_with(|| ImageCache::new(ui.ctx()));
                    state.screen.paint_backdrops(ui.ctx());
                    if let Some(action) = state.screen.show(ui, images) {
                        state.actions.push(action);
                    }
                },
                State {
                    screen,
                    images: None,
                    actions: Vec::new(),
                },
            )
    }

    #[test]
    fn only_the_selected_game_that_is_there_has_a_backdrop() {
        let mut screen = WelcomeScreen::default();
        // SADX is missing, SA2 is found.
        screen.set_result(DetectionResult {
            games: vec![game(GameKind::SA2, "/games/sa2")],
            ..Default::default()
        });
        assert_eq!(screen.selected, 1);
        assert!(!screen.has_backdrop(0));
        assert!(screen.has_backdrop(1));

        screen.selected = 0;
        assert!(!screen.has_backdrop(0), "missing");
        assert!(!screen.has_backdrop(1), "not selected");
    }

    #[test]
    fn cards_always_include_missing_games() {
        let cards = build_game_cards(&DetectionResult {
            games: vec![game(GameKind::SA2, "/games/sa2")],
            inaccessible: vec![],
            ..Default::default()
        });

        assert_eq!(cards.len(), 3);
        assert_eq!(cards[2].state, CardState::Missing);
        assert_eq!(cards[0].state, CardState::Missing);
        assert_eq!(cards[1].state, CardState::Detected);
        assert_eq!(
            cards[0].note(),
            Some("Install it in Steam, then scan again.")
        );
        assert!(cards[0].actions().is_none());
        assert!(cards[0].primary_action().is_none());
        assert!(cards[0].secondary_action().is_none());
    }

    #[test]
    fn games_in_a_blocked_steam_folder_leave_the_asking_to_the_banner() {
        let cards = build_game_cards(&DetectionResult {
            inaccessible: vec![inaccessible(GameKind::SADX, "/srv/steam")],
            blocked_steam_folders: vec!["/srv/steam".into()],
            ..Default::default()
        });

        let card = &cards[0];
        assert_eq!(card.state, CardState::Inaccessible);
        assert_eq!(
            card.options,
            vec![GameInstallOption::Blocked("/srv/steam".into())]
        );
        assert_eq!(card.note(), None);
        assert_eq!(card.actions(), None);
        assert_eq!(card.primary_action(), None);
        assert_eq!(card.secondary_action(), None);
        assert_eq!(
            card.options[0].selector_label(),
            "/srv/steam (Needs access)"
        );
        // SA2 isn't found, but may be in the folder the snap can't open.
        assert_eq!(cards[1].note(), None);
    }

    #[test]
    fn inaccessible_libraries_ask_for_access() {
        let cards = build_game_cards(&DetectionResult {
            games: vec![],
            inaccessible: vec![inaccessible(GameKind::SADX, "/mnt/steam")],
            ..Default::default()
        });

        let card = &cards[0];
        assert_eq!(card.state, CardState::Inaccessible);
        assert_eq!(card.note(), None, "the Grant Access button says it");
        assert_eq!(card.actions(), Some(("Grant Access", None)));
        assert_eq!(
            card.primary_action(),
            Some(WelcomeAction::GrantAccess("/mnt/steam".into()))
        );
        assert_eq!(card.secondary_action(), None);
        assert_eq!(
            card.options[0].selector_label(),
            "/mnt/steam (Needs access)"
        );
    }

    #[test]
    fn mixed_installs_prefer_one_that_can_be_set_up() {
        let cards = build_game_cards(&DetectionResult {
            games: vec![
                game(GameKind::SADX, "/games/sadx-1"),
                game(GameKind::SADX, "/games/sadx-2"),
            ],
            inaccessible: vec![
                inaccessible(GameKind::SADX, "/mnt/steam-1"),
                inaccessible(GameKind::SADX, "/mnt/steam-2"),
            ],
            ..Default::default()
        });

        let card = &cards[0];
        assert_eq!(card.options.len(), 4);
        assert_eq!(card.state, CardState::Detected);
        assert_eq!(card.note(), None, "the install picker says it");
        assert_eq!(card.selected, 0);
    }

    #[test]
    fn the_alert_names_each_game_once() {
        assert_eq!(inaccessible_alert(&[]), None);
        assert_eq!(
            inaccessible_alert(&[
                inaccessible(GameKind::SADX, "/a"),
                inaccessible(GameKind::SADX, "/b"),
                inaccessible(GameKind::SA2, "/c"),
            ])
            .unwrap(),
            "Adventure Mods needs access to the Steam library with Sonic Adventure DX and Sonic Adventure 2. Use Grant Access on the game below."
        );
    }

    #[test]
    fn modded_games_offer_restore_and_repairs_offer_verification() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().to_path_buf();
        std::fs::write(path.join("Sonic Adventure DX.exe"), "game").unwrap();
        std::fs::write(path.join(".adventure-mods-steam-repair"), "").unwrap();

        let mut card = GameCard::new(
            GameKind::SADX,
            CardState::Detected,
            vec![GameInstallOption::Detected(Game::new(
                GameKind::SADX,
                path.clone(),
            ))],
        );
        assert!(card.steam_repair);
        assert_eq!(
            card.note(),
            Some("Let Steam verify the game files to finish restoring it.")
        );
        assert_eq!(card.actions(), Some(("Verify in Steam", Some("Set Up"))));
        assert_eq!(
            card.primary_action(),
            Some(WelcomeAction::VerifyInSteam(GameKind::SADX))
        );
        assert_eq!(
            card.secondary_action(),
            Some(WelcomeAction::SetUp(Game::new(
                GameKind::SADX,
                path.clone()
            )))
        );

        // Pretend setup ran: the card offers to change mods or restore.
        card.steam_repair = false;
        card.modded = true;
        assert_eq!(card.note(), None);
        assert_eq!(card.actions(), Some(("Change Mods", Some("Restore"))));
        assert_eq!(
            card.secondary_action(),
            Some(WelcomeAction::ConfirmRestore(Game::new(
                GameKind::SADX,
                path
            )))
        );

        card.modded = false;
        assert_eq!(card.secondary_action(), None);
    }

    #[test]
    fn a_snap_that_cannot_open_steam_asks_for_the_folder() {
        let mut harness = harness(Some(DetectionResult {
            blocked_steam_folders: vec!["/srv/steam".into(), "/srv/other-steam".into()],
            ..Default::default()
        }));
        harness.get_by_label("Adventure Mods needs access to your Steam folder.");
        assert!(
            harness
                .query_by_label(&library::snap_connect_command())
                .is_none()
        );
        // The games may be in the folder it can't open.
        assert!(
            harness
                .query_by_label("Install it in Steam, then scan again.")
                .is_none()
        );

        harness.get_by_label("Grant Access").click();
        harness.run_steps(4);

        assert_eq!(
            harness.state().actions,
            vec![WelcomeAction::GrantAccess("/srv/steam".into())]
        );
    }

    #[test]
    fn only_the_banner_asks_for_the_steam_folder() {
        let mut harness = harness(Some(DetectionResult {
            inaccessible: vec![
                inaccessible(GameKind::SADX, "/srv/steam"),
                inaccessible(GameKind::SA2, "/mnt/steam"),
            ],
            blocked_steam_folders: vec!["/srv/steam".into()],
            ..Default::default()
        }));
        harness.get_by_label("Adventure Mods needs access to your Steam folder.");
        assert!(
            harness
                .query_by_label_contains("needs access to the Steam library")
                .is_none()
        );
        // SA2, in another library, starts selected and asks for that one.
        assert_eq!(harness.query_all_by_label("Grant Access").count(), 2);
        harness
            .query_all_by_label("Grant Access")
            .last()
            .unwrap()
            .click();
        harness.run_steps(4);
        assert_eq!(
            harness.state().actions,
            vec![WelcomeAction::GrantAccess("/mnt/steam".into())]
        );

        // SADX in the Steam folder has no button of its own.
        harness.get_by_label("Sonic Adventure DX").click();
        harness.run_steps(8);
        assert_eq!(harness.query_all_by_label("Grant Access").count(), 1);
    }

    #[test]
    fn the_screen_waits_for_the_first_scan() {
        let harness = harness(None);
        harness.get_by_label("Looking for your games…");
        assert!(!harness.state().screen.has_result());
    }

    #[test]
    fn pressing_a_card_button_reports_its_action() {
        let mut harness = harness(Some(DetectionResult {
            games: vec![game(GameKind::SA2, "/games/sa2")],
            inaccessible: vec![inaccessible(GameKind::SADX, "/mnt/steam")],
            ..Default::default()
        }));
        harness.get_by_label(
            "Adventure Mods needs access to the Steam library with Sonic Adventure DX. Use Grant Access on the game below.",
        );

        // The first game with a button starts selected.
        harness.get_by_label("Grant Access").click();
        harness.run_steps(4);
        harness.get_by_label("Sonic Adventure 2").click();
        harness.run_steps(8);
        harness.get_by_label("Set Up").click();
        harness.run_steps(4);

        assert!(
            harness
                .state()
                .actions
                .contains(&WelcomeAction::SetUp(game(GameKind::SA2, "/games/sa2")))
        );
        assert!(
            harness
                .state()
                .actions
                .contains(&WelcomeAction::GrantAccess("/mnt/steam".into()))
        );
    }

    #[test]
    fn shadow_shows_flatpak_in_the_row_and_the_full_path_in_the_picker() {
        let native = "/games/shadow";
        let data = "/home/test/.var/app/io.github.foxworkshop.shadowrecomp/data";
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, native), game(GameKind::Shadow, data)],
            ..Default::default()
        }));
        assert_eq!(
            view.get_by_label("Installation")
                .accesskit_node()
                .value()
                .as_deref(),
            Some(native)
        );
        view.get_by_label("Installation").click();
        view.run_steps(4);
        view.get_by_label(data).click();
        view.run_steps(4);
        assert_eq!(
            view.get_by_label("Installation")
                .accesskit_node()
                .value()
                .as_deref(),
            Some("Flatpak")
        );
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions,
            [WelcomeAction::SetUp(game(GameKind::Shadow, data))]
        );
    }

    #[test]
    fn shadow_picker_keeps_its_labels_bound_to_paths_during_a_rescan() {
        let native = "/games/shadow";
        let data = "/home/test/.var/app/io.github.foxworkshop.shadowrecomp/data";
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, native)],
            ..Default::default()
        }));
        view.state_mut().screen.choose_shadow_folder(data.into());
        view.run_steps(4);
        view.get_by_label("Installation").click();
        view.run_steps(4);
        view.state_mut().screen.set_result(DetectionResult {
            games: vec![game(GameKind::Shadow, data), game(GameKind::Shadow, native)],
            ..Default::default()
        });
        view.run_steps(4);
        view.get_by_label(&format!("✔  {data}")).click();
        view.run_steps(4);
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions,
            [WelcomeAction::SetUp(game(GameKind::Shadow, data))]
        );
    }

    #[test]
    fn shadow_picker_before_the_first_scan_does_not_create_a_stale_card() {
        let mut screen = WelcomeScreen::default();
        screen.choose_shadow_folder("/gone".into());
        assert!(!screen.has_result());
        screen.set_result(DetectionResult::default());
        assert!(screen.card(GameKind::Shadow).selected_option().is_none());
    }

    #[test]
    fn shadow_picker_preserves_identity_between_detection_and_display() -> std::io::Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let native = tmp.path().join("native");
        let data = tmp.path().join(shadow::FLATPAK_DATA);
        fs::create_dir(&native)?;
        fs::write(native.join("ShadowRecomp"), b"\x7fELF")?;
        fs::create_dir_all(data.join("game"))?;
        let games = shadow::detect(None, &[native.clone(), data.clone()]);
        assert_eq!(games.len(), 2);
        // The scan has finished, but the UI has not received the result yet.
        fs::rename(&data, tmp.path().join("moved"))?;
        std::os::unix::fs::symlink(&native, &data)?;
        let mut view = harness(Some(DetectionResult {
            games,
            ..Default::default()
        }));
        view.get_by_label("Installation").click();
        view.run_steps(4);
        view.get_by_label(&display_path(&data)).click();
        view.run_steps(4);
        // The label still comes from the old scan. The click must not
        // open the replacement before the new scan reaches the UI.
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert!(view.state().actions.is_empty());
        assert!(view.query_by_label("Set Up").is_none());
        view.get_by_label("Choose Folder");
        Ok(())
    }

    #[test]
    fn shadow_picker_rejects_redirected_setup_before_the_next_scan() -> std::io::Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let native = tmp.path().join("native");
        let flatpak = tmp.path().join("flatpak");
        fs::create_dir(&native)?;
        fs::create_dir(&flatpak)?;
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, &flatpak.to_string_lossy())],
            ..Default::default()
        }));
        fs::rename(&flatpak, tmp.path().join("moved"))?;
        std::os::unix::fs::symlink(&native, &flatpak)?;
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert!(view.state().actions.is_empty());
        assert!(view.query_by_label("Set Up").is_none());
        view.get_by_label("Choose Folder");
        Ok(())
    }

    #[test]
    fn shadow_picker_rejects_redirected_paths_from_an_earlier_scan() -> std::io::Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let native = tmp.path().join("native");
        let flatpak = tmp.path().join("flatpak");
        fs::create_dir(&native)?;
        fs::create_dir(&flatpak)?;
        let mut first = DetectionResult {
            games: vec![
                game(GameKind::Shadow, &native.to_string_lossy()),
                game(GameKind::Shadow, &flatpak.to_string_lossy()),
            ],
            ..Default::default()
        };
        let mut view = harness(Some(first.clone()));
        view.get_by_label("Installation").click();
        view.run_steps(4);
        fs::rename(&flatpak, tmp.path().join("moved"))?;
        std::os::unix::fs::symlink(&native, &flatpak)?;
        first.games.truncate(1);
        view.state_mut().screen.set_result(first);
        view.run_steps(4);
        view.get_by_label(&display_path(&flatpak)).click();
        view.run_steps(4);
        assert!(view.query_by_label("Set Up").is_none());
        view.get_by_label("Choose Folder");
        Ok(())
    }

    #[test]
    fn shadow_picker_does_not_fall_back_when_a_copy_disappears() {
        let native = "/games/shadow";
        let flatpak = "/home/test/.var/app/io.github.foxworkshop.shadowrecomp/data";
        let first = DetectionResult {
            games: vec![
                game(GameKind::Shadow, native),
                game(GameKind::Shadow, flatpak),
            ],
            ..Default::default()
        };
        let only = DetectionResult {
            games: vec![game(GameKind::Shadow, native)],
            ..Default::default()
        };
        let mut view = harness(Some(first.clone()));
        view.get_by_label("Installation").click();
        view.run_steps(4);
        view.state_mut().screen.set_result(only.clone());
        view.run_steps(4);
        view.get_by_label(flatpak).click();
        view.run_steps(4);
        for _ in 0..2 {
            assert!(view.query_by_label("Set Up").is_none());
            view.get_by_label("That installation is no longer available.");
            view.get_by_label("Choose Folder");
            view.get_by_label("Installation");
            view.state_mut().screen.set_result(only.clone());
            view.run_steps(4);
        }
        view.state_mut().screen.set_result(first);
        view.run_steps(4);
        assert_eq!(
            view.state()
                .screen
                .card(GameKind::Shadow)
                .selected_option()
                .map(GameInstallOption::path),
            Some(Path::new(flatpak))
        );
        view.state_mut().screen.set_result(only);
        view.run_steps(4);
        assert!(view.query_by_label("Set Up").is_none());
        view.get_by_label("Installation").click();
        view.run_steps(4);
        view.get_by_label(native).click();
        view.run_steps(4);
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions,
            [WelcomeAction::SetUp(game(GameKind::Shadow, native))]
        );
    }

    #[test]
    fn shadow_picker_stays_available_when_all_drives_disappear() {
        let native = "/games/shadow";
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, native)],
            ..Default::default()
        }));
        view.get_by_label("Set Up");
        view.get_by_label("Choose Folder");
        assert!(view.query_by_label("Installation").is_none());
        view.state_mut()
            .screen
            .set_result(DetectionResult::default());
        view.run_steps(4);
        view.get_by_label("Choose Folder");
        view.get_by_label("Get Shadow Recompiled");
        assert!(view.query_by_label("Installation").is_none());
        assert!(view.query_by_label("Set Up").is_none());
        view.state_mut()
            .screen
            .choose_shadow_folder("/other/copy".into());
        view.run_steps(4);
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions,
            [WelcomeAction::SetUp(game(GameKind::Shadow, "/other/copy"))]
        );
    }

    #[test]
    fn the_install_picker_switches_the_card_to_another_install() {
        let mut harness = harness(Some(DetectionResult {
            games: vec![game(GameKind::SA2, "/games/sa2")],
            inaccessible: vec![inaccessible(GameKind::SA2, "/mnt/steam")],
            ..Default::default()
        }));

        harness.get_by_label("Installation").click();
        harness.run_steps(4);
        harness.get_by_label("/mnt/steam (Needs access)").click();
        harness.run_steps(4);
        assert_eq!(harness.state().screen.card(GameKind::SA2).selected, 1);
        harness.get_by_label("Grant Access");

        // A dismissed picker changes nothing.
        harness.get_by_label("Installation").click();
        harness.run_steps(4);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(4);
        assert_eq!(harness.state().screen.card(GameKind::SA2).selected, 1);
        assert!(harness.state().screen.install_picker.is_none());
    }

    #[test]
    fn rescanning_keeps_the_chosen_install_and_focus_lands_on_the_first_card() {
        let result = DetectionResult {
            games: vec![
                game(GameKind::SADX, "/games/a"),
                game(GameKind::SADX, "/games/b"),
            ],
            inaccessible: vec![],
            ..Default::default()
        };
        let mut screen = WelcomeScreen::default();
        screen.set_result(result.clone());
        screen.cards[0].select(1);
        screen.cards[0].select(9);
        // Two installs: the third does not exist.
        screen.cards[0].select(2);
        screen.set_result(result);
        assert_eq!(screen.card(GameKind::SADX).selected, 1);

        let mut harness = harness(Some(DetectionResult {
            games: vec![game(GameKind::SADX, "/games/a")],
            inaccessible: vec![],
            ..Default::default()
        }));
        harness.state_mut().screen.focus_first();
        harness.run_steps(4);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert_eq!(
            harness.state().actions,
            vec![WelcomeAction::SetUp(game(GameKind::SADX, "/games/a"))]
        );
    }

    #[test]
    fn selecting_a_tile_shows_its_game_and_focuses_its_button() {
        let mut harness = harness(Some(DetectionResult {
            games: vec![
                game(GameKind::SADX, "/games/sadx"),
                game(GameKind::SA2, "/games/sa2"),
            ],
            inaccessible: vec![],
            ..Default::default()
        }));
        harness.run_steps(4);
        harness.get_by_label("SONIC ADVENTURE DX");

        // Moving focus onto a tile selects it, as the controller does.
        harness.get_by_label("Sonic Adventure 2").focus();
        harness.run_steps(4);
        harness.get_by_label("SONIC ADVENTURE 2");
        harness.get_by_label("Sonic Adventure DX").focus();
        harness.run_steps(4);
        harness.get_by_label("SONIC ADVENTURE DX");

        harness.get_by_label("Sonic Adventure 2").click();
        harness.run_steps(30);
        harness.get_by_label("SONIC ADVENTURE 2");
        assert!(harness.get_by_label("Set Up").is_focused());
        let sadx = harness.get_by_label("Sonic Adventure DX").rect();
        let sa2 = harness.get_by_label("Sonic Adventure 2").rect();
        assert!(sa2.width() > sadx.width(), "the selected tile is larger");
    }

    #[test]
    fn missing_games_show_dimmed_with_a_hint_and_no_buttons() {
        let mut harness = harness(Some(DetectionResult::default()));
        harness.run_steps(4);
        harness.get_by_label("Install it in Steam, then scan again.");
        assert!(harness.query_by_label("Set Up").is_none());
    }

    #[test]
    fn a_cover_that_fails_to_decode_leaves_a_plain_tile() {
        let mut harness = harness(Some(DetectionResult::default()));
        fn broken(_: &str) -> anyhow::Result<egui::ColorImage> {
            anyhow::bail!("broken cover")
        }
        let ctx = harness.ctx.clone();
        harness.state_mut().images = Some(ImageCache::with_decoder(&ctx, broken));
        let ((), logs) = crate::test_log::capture_logs(|| harness.run_steps(2));
        assert!(logs.contains("broken cover"), "{logs}");
        harness.get_by_label("Sonic Adventure 2");
    }

    #[test]
    fn narrow_windows_shrink_the_tiles_to_fit() {
        let mut harness = harness(Some(DetectionResult::default()));
        harness.set_size(Vec2::new(480.0, 900.0));
        harness.run_steps(4);
        let sa2 = harness.get_by_label("Sonic Adventure 2").rect();
        assert!(sa2.max.x <= 480.0, "{sa2:?}");
    }

    #[test]
    fn covers_are_cropped_to_fill_any_area() {
        let wide = cover_uv(2.0, 4.0);
        assert_eq!(wide.width(), 1.0);
        assert_eq!(wide.height(), 0.5);
        let tall = cover_uv(2.0, 1.0);
        assert_eq!(tall.height(), 1.0);
        assert_eq!(tall.width(), 0.5);
    }

    #[test]
    fn detected_shadow_keeps_one_picker_for_either_installation() {
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, "/games/ShadowRecomp")],
            ..Default::default()
        }));
        assert!(view.query_by_label("Choose Flatpak Folder").is_none());
        assert_eq!(view.query_all_by_label("Choose Folder").count(), 1);
        for label in ["Set Up", "Choose Folder"] {
            view.get_by_label(label).click();
            view.run_steps(4);
        }
        assert_eq!(
            view.state().actions,
            [
                WelcomeAction::SetUp(game(GameKind::Shadow, "/games/ShadowRecomp")),
                WelcomeAction::ChooseShadowFolder,
            ]
        );
        let flatpak = game(
            GameKind::Shadow,
            "/home/test/.var/app/io.github.foxworkshop.shadowrecomp/data",
        );
        view.state_mut().screen.set_result(DetectionResult {
            games: vec![flatpak.clone()],
            ..Default::default()
        });
        view.run_steps(4);
        assert!(view.query_by_label("Choose Flatpak Folder").is_none());
        assert_eq!(view.query_all_by_label("Choose Folder").count(), 1);
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions.last(),
            Some(&WelcomeAction::SetUp(flatpak))
        );
    }
}
