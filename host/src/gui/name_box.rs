//! What iPads call this PC, changed in a box over the desk that the pencil
//! at the PC's name opens.
//!
//! Automation names: the pencil's id is "Rename this PC", the box "Name of
//! this PC", with "Cancel" and "Save"; on a Mac both say "Mac".

use eframe::egui::{
    self, vec2, Align2, Color32, FontId, Frame, Id, Key, Margin, Rect, RichText, Stroke, Ui,
};
use eternal_wire::name::MAX_CHARS;

use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, Platform};
use crate::computer_name;
use crate::discovery::NearbyNames;
use crate::i18n::tr;

/// How long a check mark stands for the pencil after a change.
const SAVED: f64 = 2.0;

/// The box while it is open.
pub(super) struct Naming {
    pub(super) typed: String,
    /// It has had the keyboard since it opened.
    began: bool,
    /// The pencil, which gets the keyboard back.
    pencil: Id,
    nearby: NearbyNames,
}

impl AnalyzerApp {
    /// `pencil` was clicked: the box opens with the name as it is.
    pub(super) fn open_name_box(&mut self, pencil: Id) {
        let computer = &self.control.shared.computer;
        self.home.naming = Some(Naming {
            typed: computer.shown(),
            began: false,
            pencil,
            nearby: NearbyNames::look(computer),
        });
    }

    /// The name was saved moments ago.
    pub(super) fn just_renamed(&self, now: f64) -> bool {
        self.home.renamed.is_some_and(|at| now - at < SAVED)
    }

    /// The box at the bottom of the desk, while it is open.
    pub(super) fn name_box(&mut self, ui: &Ui, desk: Rect) {
        let Some(mut naming) = self.home.naming.take() else {
            return;
        };
        let shown = widgets::appear(ui, Id::new("name-box-shown"), 0.18);
        let platform = self.platform;
        let width = (desk.width() * 0.94).min(430.0);
        let answer = egui::Area::new(Id::new("name-box"))
            .fixed_pos(desk.center_bottom() + vec2(0.0, (1.0 - shown) * 8.0 - 10.0))
            .pivot(Align2::CENTER_BOTTOM)
            .order(egui::Order::Middle)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                ui.set_opacity(shown);
                let title = platform.says(tr("Name of this PC"), tr("Name of this Mac"));
                widgets::dialog(ui, title);
                Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_STRONG))
                    .corner_radius(13.0)
                    .inner_margin(Margin::same(12))
                    .shadow(egui::Shadow {
                        offset: [0, 14],
                        blur: 40,
                        spread: 0,
                        color: Color32::from_black_alpha(170),
                    })
                    .show(ui, |ui| {
                        ui.set_width(width - 24.0);
                        contents(ui, platform, title, &mut naming)
                    })
                    .inner
            })
            .inner;
        if let Some(save) = answer {
            if save {
                self.control.shared.computer.choose(&naming.typed);
                self.persist_settings();
                self.home.renamed = Some(ui.input(|input| input.time));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(SAVED));
            }
            ui.memory_mut(|memory| memory.request_focus(naming.pencil));
        } else {
            self.home.naming = Some(naming);
        }
    }
}

/// Whether to save the name, once the user has decided.
fn contents(ui: &mut Ui, platform: Platform, title: &str, naming: &mut Naming) -> Option<bool> {
    ui.spacing_mut().item_spacing.y = 0.0;
    let title = widgets::wrapped(ui, title, |text| {
        RichText::new(text).family(medium()).size(13.0).color(TEXT)
    });
    ui.add_space(8.0);
    let mut answer = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let buttons = [tr("Cancel"), tr("Save")].map(|l| widgets::button_width(ui, None, l));
        let room = ui.available_width() - buttons[0] - buttons[1] - 16.0;
        let id = ui.id().with("field");
        let field = Frame::new()
            .fill(CANVAS)
            .stroke(Stroke::new(1.0, ACCENT))
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut naming.typed)
                        .id(id)
                        .frame(Frame::NONE)
                        .char_limit(MAX_CHARS)
                        .font(FontId::new(BODY, medium()))
                        .desired_width(room - 20.0),
                )
            })
            .inner
            .labelled_by(title.id);
        if !std::mem::replace(&mut naming.began, true) {
            // Everything selected: the first key replaces the name.
            field.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let [start, end] = [0, naming.typed.chars().count()].map(egui::text::CCursor::new);
            let all = egui::text::CCursorRange::two(start, end);
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if widgets::button(ui, Tone::Ghost, None, tr("Cancel")).clicked() {
            answer = Some(false);
        }
        if widgets::button(ui, Tone::Primary, None, tr("Save")).clicked() || entered {
            answer = Some(true);
        }
    });
    ui.add_space(8.0);
    let name = computer_name::clean(&naming.typed);
    let (note, color) = if name.is_empty() {
        (tr("Leave it empty to use the suggested name."), TEXT_MUTED)
    } else if naming.nearby.has(&name) {
        (
            tr("Another PC near you has this name too. A different one is easier to tell apart."),
            WARNING,
        )
    } else if naming.typed.chars().count() >= MAX_CHARS {
        (tr("It can't be longer than this."), TEXT_MUTED)
    } else {
        (
            platform.says(
                tr("Devices on your network can see this name. Windows keeps its own."),
                tr("Devices on your network can see this name. macOS keeps its own."),
            ),
            TEXT_MUTED,
        )
    };
    let note = widgets::wrapped(ui, note, |text| {
        RichText::new(text).size(SMALL).color(color)
    });
    ui.ctx()
        .accesskit_node_builder(note.id, |node| node.set_live(egui::accesskit::Live::Polite));
    if ui.input(|input| input.key_pressed(Key::Escape)) {
        answer = Some(false);
    }
    answer
}
