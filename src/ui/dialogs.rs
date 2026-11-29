//! Modal dialogs. Each opens with a sensible button focused, so A and B on
//! a controller answer them.

use egui::{Id, Modal, RichText};

use super::theme;
use super::widgets::{self, ButtonKind};
use crate::tr;

/// How a dialog was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The button at this index was pressed.
    Button(usize),
    /// Closed with B, Escape or a click outside.
    Dismissed,
}

/// A dialog with a heading, some text and a row of buttons.
pub struct MessageDialog {
    id: Id,
    heading: String,
    body: String,
    /// A dim line under the body, like a credit.
    footer: Option<egui::text::LayoutJob>,
    buttons: Vec<(String, ButtonKind)>,
    /// The button focused when the dialog opens.
    default: usize,
    opened: bool,
}

impl MessageDialog {
    pub fn new(id: &str, heading: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            id: Id::unique(id),
            heading: heading.into(),
            body: body.into(),
            footer: None,
            buttons: Vec::new(),
            default: 0,
            opened: false,
        }
    }

    pub fn footer(mut self, footer: egui::text::LayoutJob) -> Self {
        self.footer = Some(footer);
        self
    }

    pub fn button(mut self, label: &str, kind: ButtonKind) -> Self {
        self.buttons.push((label.to_owned(), kind));
        self
    }

    pub fn default_button(mut self, index: usize) -> Self {
        self.default = index;
        self
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<Answer> {
        let focus = !std::mem::replace(&mut self.opened, true);
        let modal = Modal::new(self.id)
            .frame(widgets::card().inner_margin(28).fill(theme::PANEL))
            .show(ctx, |ui| {
                ui.set_max_width(560.0);
                ui.label(RichText::new(&self.heading).heading().strong());
                ui.add_space(4.0);
                ui.add(egui::Label::new(&self.body).wrap());
                if let Some(footer) = &self.footer {
                    ui.add_space(12.0);
                    ui.label(footer.clone());
                }
                ui.add_space(12.0);
                let mut pressed = None;
                ui.horizontal(|ui| {
                    for (index, (label, kind)) in self.buttons.iter().enumerate() {
                        let response = widgets::button(ui, label, *kind);
                        if focus && index == self.default {
                            response.request_focus();
                        }
                        if response.clicked() {
                            pressed = Some(index);
                        }
                    }
                });
                pressed
            });
        if let Some(index) = modal.inner {
            return Some(Answer::Button(index));
        }
        modal.should_close().then_some(Answer::Dismissed)
    }
}

/// A list of options to pick one from, such as a language.
pub struct ChoiceDialog {
    id: Id,
    title: String,
    options: Vec<String>,
    selected: Option<usize>,
    opened: bool,
}

impl ChoiceDialog {
    pub fn new(
        id: &str,
        title: impl Into<String>,
        options: Vec<String>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            id: Id::unique(id),
            title: title.into(),
            options,
            selected,
            opened: false,
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// `Button(index)` when an option was picked.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Answer> {
        let focus = !std::mem::replace(&mut self.opened, true);
        let modal = Modal::new(self.id)
            .frame(widgets::card().inner_margin(28).fill(theme::PANEL))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(RichText::new(&self.title).heading().strong());
                let mut picked = None;
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() * 0.6)
                    .show(ui, |ui| {
                        // Room for the focus ring, which the scroll area clips.
                        ui.add_space(widgets::FOCUS_RING_OUTSET);
                        for (index, option) in self.options.iter().enumerate() {
                            let label = if Some(index) == self.selected {
                                format!("✔  {option}")
                            } else {
                                option.clone()
                            };
                            let kind = if Some(index) == self.selected {
                                ButtonKind::Suggested
                            } else {
                                ButtonKind::Normal
                            };
                            let response =
                                widgets::button_sized(ui, &label, kind, ui.available_width());
                            if focus && index == self.selected.unwrap_or(0) {
                                response.request_focus();
                            }
                            if response.clicked() {
                                picked = Some(index);
                            }
                        }
                        ui.add_space(widgets::FOCUS_RING_OUTSET);
                    });
                if widgets::button(ui, tr!("Cancel"), ButtonKind::Normal).clicked() {
                    picked = Some(usize::MAX);
                }
                picked
            });
        match modal.inner {
            Some(usize::MAX) => Some(Answer::Dismissed),
            Some(index) => Some(Answer::Button(index)),
            None => modal.should_close().then_some(Answer::Dismissed),
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn message_harness() -> Harness<'static, (MessageDialog, Vec<Answer>)> {
        let dialog = MessageDialog::new("test", "Restore the original game?", "Mods stay.")
            .button("Cancel", ButtonKind::Normal)
            .button("Restore", ButtonKind::Destructive)
            .default_button(0);
        Harness::new_ui_state(
            |ui, (dialog, answers): &mut (MessageDialog, Vec<Answer>)| {
                if let Some(answer) = dialog.show(ui.ctx()) {
                    answers.push(answer);
                }
            },
            (dialog, Vec::new()),
        )
    }

    #[test]
    fn message_dialogs_report_the_pressed_button() {
        let mut harness = message_harness();
        harness.get_by_label("Mods stay.");

        harness.get_by_label("Restore").click();
        harness.run();

        assert_eq!(harness.state().1, vec![Answer::Button(1)]);
    }

    #[test]
    fn message_dialogs_focus_the_default_button_and_close_on_escape() {
        let mut harness = message_harness();

        // The default button has focus, so Enter (A) presses it.
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().1, vec![Answer::Button(0)]);

        harness.key_press(egui::Key::Escape);
        harness.run();
        assert_eq!(harness.state().1.last(), Some(&Answer::Dismissed));
    }

    fn choice_harness() -> Harness<'static, (ChoiceDialog, Vec<Answer>)> {
        let dialog = ChoiceDialog::new(
            "voices",
            "Voices",
            vec!["Japanese".into(), "English".into()],
            Some(1),
        );
        assert_eq!(dialog.title(), "Voices");
        Harness::new_ui_state(
            |ui, (dialog, answers): &mut (ChoiceDialog, Vec<Answer>)| {
                if let Some(answer) = dialog.show(ui.ctx()) {
                    answers.push(answer);
                }
            },
            (dialog, Vec::new()),
        )
    }

    #[test]
    fn choice_dialogs_mark_and_focus_the_current_option() {
        let mut harness = choice_harness();
        harness.get_by_label("✔  English");

        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().1, vec![Answer::Button(1)]);

        harness.get_by_label("Japanese").click();
        harness.run();
        assert_eq!(harness.state().1.last(), Some(&Answer::Button(0)));
    }

    #[test]
    fn choice_dialogs_without_a_selection_focus_the_first_unmarked_option() {
        let dialog = ChoiceDialog::new(
            "presets",
            "Preset",
            vec!["First".into(), "Second".into()],
            None,
        );
        let mut harness = Harness::new_ui_state(
            |ui, (dialog, answers): &mut (ChoiceDialog, Vec<Answer>)| {
                if let Some(answer) = dialog.show(ui.ctx()) {
                    answers.push(answer);
                }
            },
            (dialog, Vec::new()),
        );
        harness.get_by_label("First");
        harness.get_by_label("Second");
        assert!(harness.query_by_label("✔  First").is_none());
        assert!(harness.query_by_label("✔  Second").is_none());
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().1, vec![Answer::Button(0)]);
        harness.key_press(egui::Key::Tab);
        harness.run();
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().1.last(), Some(&Answer::Button(1)));
    }

    #[test]
    fn choice_dialogs_fill_only_the_current_option() {
        let filled = |harness: &Harness<'_, (ChoiceDialog, Vec<Answer>)>, label: &str| {
            let bounds = harness.get_by_label(label).rect();
            harness.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Rect(shape)
                    if bounds.contains(shape.rect.center())
                        && shape.rect.width() <= bounds.width()
                        && shape.rect.height() <= bounds.height()
                        && shape.fill.a() == 255)
            })
        };
        let mut harness = choice_harness();
        assert!(!filled(&harness, "Japanese"));
        assert!(filled(&harness, "✔  English"));
        harness.state_mut().0.selected = None;
        harness.run_steps(2);
        assert!(!filled(&harness, "Japanese"));
        assert!(!filled(&harness, "English"));
    }

    #[test]
    fn long_choice_lists_scroll_and_keep_cancel_on_screen() {
        let options = (1..=40).map(|n| format!("Option {n}")).collect();
        let dialog = ChoiceDialog::new("long", "Many", options, None);
        let harness = Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .build_ui_state(
                |ui, (dialog, answers): &mut (ChoiceDialog, Vec<Answer>)| {
                    if let Some(answer) = dialog.show(ui.ctx()) {
                        answers.push(answer);
                    }
                },
                (dialog, Vec::new()),
            );

        let title = harness.get_by_label("Many").rect();
        let cancel = harness.get_by_label("Cancel").rect();
        assert!(title.top() >= 0.0, "{title:?}");
        assert!(cancel.bottom() <= 600.0, "{cancel:?}");
        // The list takes at most 60% of the window.
        assert!(
            cancel.top() - title.bottom() <= 600.0 * 0.6 + 40.0,
            "{title:?} {cancel:?}"
        );
    }

    #[test]
    fn choice_dialogs_can_be_cancelled() {
        let mut harness = choice_harness();

        harness.get_by_label("Cancel").click();
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.run();

        assert_eq!(
            harness.state().1,
            vec![Answer::Dismissed, Answer::Dismissed]
        );
    }
}
