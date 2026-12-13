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
use crate::{tr, trf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GameInstallOption {
    Detected(PathBuf),
    Inaccessible(PathBuf),
    /// In the Steam folder a snap can't open, which the banner above the
    /// games asks access for.
    Blocked(PathBuf),
}

impl GameInstallOption {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Detected(path) | Self::Inaccessible(path) | Self::Blocked(path) => path,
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
    modded: bool,
    steam_repair: bool,
    /// A snap can't open the Steam folder, so a game it can't find may still
    /// be installed.
    steam_blocked: bool,
    offer_flatpak: bool,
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
            offer_flatpak: kind == GameKind::Shadow
                && !options.iter().any(|option| {
                    crate::steam::shadow::host_path(option.path())
                        .ends_with(crate::steam::shadow::FLATPAK_DATA)
                }),
            options,
            selected,
            modded: false,
            steam_repair: false,
            steam_blocked: false,
        };
        card.refresh();
        card
    }

    fn select(&mut self, index: usize) {
        if index < self.options.len() {
            self.selected = index;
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
        self.options.get(self.selected)
    }

    /// A line under the name, only when the user has to do something the
    /// buttons don't already say.
    fn note(&self) -> Option<&'static str> {
        match self.selected_option() {
            None if self.kind == GameKind::Shadow => Some(crate::steam::shadow::folder_hint()),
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
            GameInstallOption::Detected(path) => WelcomeAction::SetUp(Game {
                kind: self.kind,
                path,
            }),
        })
    }

    fn secondary_action(&self) -> Option<WelcomeAction> {
        let GameInstallOption::Detected(path) = self.selected_option()?.clone() else {
            return None;
        };
        // Waiting for a Steam repair, the second button sets the game up again.
        if self.steam_repair {
            Some(WelcomeAction::SetUp(Game {
                kind: self.kind,
                path,
            }))
        } else {
            self.modded
                .then_some(WelcomeAction::ConfirmRestore(self.kind, path))
        }
    }
}

/// What the user asked for on the welcome screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WelcomeAction {
    SetUp(Game),
    ChooseShadowFolder,
    ChooseShadowFlatpak,
    GetShadow,
    GrantAccess(PathBuf),
    VerifyInSteam(GameKind),
    ConfirmRestore(GameKind, PathBuf),
}

#[derive(Default)]
pub struct WelcomeScreen {
    result: Option<DetectionResult>,
    cards: Vec<GameCard>,
    install_picker: Option<(usize, ChoiceDialog)>,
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
    pub fn set_result(&mut self, result: DetectionResult) {
        // Keep the install each card had chosen, when it is still there.
        let previous: Vec<_> = self
            .cards
            .iter()
            .filter_map(|card| Some((card.kind, card.selected_option()?.clone())))
            .collect();
        self.cards = build_game_cards(&result);
        if self.result.is_none() {
            // Start on the first game there is something to do with.
            self.selected = self
                .cards
                .iter()
                .position(|card| card.actions().is_some())
                .unwrap_or(0);
        }
        for card in &mut self.cards {
            if let Some((_, option)) = previous.iter().find(|(kind, _)| *kind == card.kind)
                && let Some(index) = card
                    .options
                    .iter()
                    .position(|candidate| candidate == option)
            {
                card.select(index);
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
        if let Some((card_index, picker)) = &mut self.install_picker {
            match picker.show(ui.ctx()) {
                Some(Answer::Button(option)) => {
                    let card_index = *card_index;
                    self.install_picker = None;
                    self.cards[card_index].select(option);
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
        if card.options.len() > 1
            && let Some(option) = card.selected_option()
        {
            ui.allocate_ui(Vec2::new(ui.available_width().min(520.0), 0.0), |ui| {
                if widgets::choice_row(ui, tr!("Installation"), &option.selector_label())
                    .on_hover_text(tr!("Choose which installation to set up"))
                    .clicked()
                {
                    open_picker = true;
                }
            });
        }
        // A native game can live anywhere, even outside Steam libraries.
        if card.kind == GameKind::Shadow && card.options.is_empty() {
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
                if widgets::button(ui, tr!("Choose Flatpak Folder"), ButtonKind::Normal).clicked() {
                    action = Some(WelcomeAction::ChooseShadowFlatpak);
                }
                if widgets::button(ui, tr!("Get Shadow Recompiled"), ButtonKind::Normal).clicked() {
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
                if card.offer_flatpak
                    && widgets::button(ui, tr!("Choose Flatpak Folder"), ButtonKind::Normal)
                        .clicked()
                {
                    action = Some(WelcomeAction::ChooseShadowFlatpak);
                }
            });
        }
        if open_picker {
            let options = card
                .options
                .iter()
                .map(GameInstallOption::selector_label)
                .collect();
            self.install_picker = Some((
                index,
                ChoiceDialog::new(
                    "install-picker",
                    trf!("{game} Installation", game = card.kind.name()),
                    options,
                    Some(card.selected),
                ),
            ));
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
        let light = if card.state == CardState::Missing {
            90.0
        } else {
            170.0 + 85.0 * selected.max(highlight)
        };
        paint_cover(
            ui,
            rect,
            &texture,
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

/// The Linux installer supplies square art. Crop it like a Steam header and
/// draw the title at the current display scale so it stays sharp on the Deck.
pub(super) fn paint_cover(
    ui: &Ui,
    rect: egui::Rect,
    texture: &egui::TextureHandle,
    kind: GameKind,
    tint: Color32,
) {
    egui::Image::new(texture)
        .uv(cover_uv(texture.aspect_ratio(), rect.aspect_ratio()))
        .corner_radius(14)
        .tint(tint)
        .paint_at(ui, rect);
    if kind == GameKind::Shadow {
        let center = rect.left_center() + Vec2::new(rect.width() * 0.69, 0.0);
        for (line, offset, size) in [("SHADOW", -0.065, 0.104), ("RECOMPILED", 0.15, 0.062)] {
            let font = theme::font(ui.ctx(), rect.width() * size, theme::heavy());
            let pos = center + Vec2::new(0.0, rect.height() * offset);
            ui.painter().text(
                pos + Vec2::splat(2.0),
                egui::Align2::CENTER_CENTER,
                line,
                font.clone(),
                Color32::BLACK,
            );
            ui.painter()
                .text(pos, egui::Align2::CENTER_CENTER, line, font, tint);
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
                .map(|game| GameInstallOption::Detected(game.path.clone()))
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
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn shadow_cover_has_a_legible_title_and_shadow_at_different_sizes() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let texture = ctx.load_texture(
            "art",
            egui::ColorImage::filled([32, 32], Color32::GRAY),
            Default::default(),
        );
        for (kind, width, height) in [
            (GameKind::SADX, 300., 140.),
            (GameKind::Shadow, 200., 100.),
            (GameKind::Shadow, 400., 200.),
        ] {
            let rect = egui::Rect::from_min_size(egui::pos2(35., 50.), Vec2::new(width, height));
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                paint_cover(ui, rect, &texture, kind, Color32::WHITE);
            });
            let text: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|clip| {
                    if let egui::Shape::Text(label) = &clip.shape {
                        Some(label)
                    } else {
                        None
                    }
                })
                .collect();
            if kind == GameKind::SADX {
                assert!(text.is_empty());
            } else {
                assert_eq!(text.len(), 4);
                let scale = width / 200.;
                for (labels, title, y, size) in [
                    (&text[..2], "SHADOW", 43.5, 20.8),
                    (&text[2..], "RECOMPILED", 65., 12.4),
                ] {
                    let center = rect.min + Vec2::new(138., y) * scale;
                    for (label, offset, color) in [
                        (labels[0], 2., Color32::BLACK),
                        (labels[1], 0., Color32::WHITE),
                    ] {
                        assert_eq!(label.galley.text(), title);
                        assert_eq!(label.fallback_color, color);
                        let font = &label.galley.job.sections[0].format.font_id;
                        assert!((font.size - size * scale).abs() < 0.1);
                        assert_eq!(font.family, theme::heavy());
                        let actual = label.pos + label.galley.size() * 0.5;
                        assert!(
                            actual.distance(center + Vec2::splat(offset)) < 1.0,
                            "{title} at {actual:?}"
                        );
                        assert!(rect.contains_rect(label.visual_bounding_rect()));
                    }
                }
            }
            frame.textures_delta.clear();
        }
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
        Game {
            kind,
            path: path.into(),
        }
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
            vec![GameInstallOption::Detected(path.clone())],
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
            Some(WelcomeAction::SetUp(Game {
                kind: GameKind::SADX,
                path: path.clone()
            }))
        );

        // Pretend setup ran: the card offers to change mods or restore.
        card.steam_repair = false;
        card.modded = true;
        assert_eq!(card.note(), None);
        assert_eq!(card.actions(), Some(("Change Mods", Some("Restore"))));
        assert_eq!(
            card.secondary_action(),
            Some(WelcomeAction::ConfirmRestore(GameKind::SADX, path))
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
    fn detected_shadow_offers_the_other_folder_and_avoids_a_redundant_grant() {
        let mut view = harness(Some(DetectionResult {
            games: vec![game(GameKind::Shadow, "/games/ShadowRecomp")],
            ..Default::default()
        }));
        for label in ["Set Up", "Choose Folder", "Choose Flatpak Folder"] {
            view.get_by_label(label).click();
            view.run_steps(4);
        }
        assert_eq!(
            view.state().actions,
            [
                WelcomeAction::SetUp(game(GameKind::Shadow, "/games/ShadowRecomp")),
                WelcomeAction::ChooseShadowFolder,
                WelcomeAction::ChooseShadowFlatpak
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
        view.get_by_label("Choose Folder");
        view.get_by_label("Set Up").click();
        view.run_steps(4);
        assert_eq!(
            view.state().actions.last(),
            Some(&WelcomeAction::SetUp(flatpak))
        );
    }
}
