//! What iPads call this PC, changed in a box over the desk that the pencil
//! at the PC's name opens.
//!
//! Automation names: the pencil's id is "Rename this PC", the box "Name of
//! this PC", with "Cancel" and "Save"; on a Mac both say "Mac".

use eframe::egui::{self, vec2, Align2, Color32, Frame, Id, Margin, Rect, RichText, Stroke, Ui};
use eternal_wire::name::MAX_CHARS;

use super::theme::*;
use super::widgets;
use super::{AnalyzerApp, Platform};
use crate::computer_name;
use crate::deck;
use crate::discovery::NearbyNames;
use crate::i18n::tr;

/// How long a check mark stands for the pencil after a change.
const SAVED: f64 = 2.0;

/// The box while it is open.
pub(super) struct Naming {
    pub(super) typing: widgets::Typing,
    /// The pencil, which gets the keyboard back.
    pencil: Id,
    nearby: NearbyNames,
    /// The name as it couldn't be saved.
    unsaved: Option<String>,
}

impl AnalyzerApp {
    /// `pencil` was clicked: the box opens with the name as it is.
    pub(super) fn open_name_box(&mut self, pencil: Id) {
        let computer = &self.control.shared.computer;
        self.home.naming = Some(Naming {
            typing: widgets::Typing::new(computer.shown()),
            pencil,
            nearby: NearbyNames::look(computer),
            unsaved: None,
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
                self.control.shared.computer.choose(&naming.typing.name);
                if self.settings_file().save().is_err() {
                    naming.unsaved = Some(naming.typing.name.clone());
                    // Ready to type or save again.
                    naming.typing = widgets::Typing::new(naming.typing.name);
                    self.home.naming = Some(naming);
                    return;
                }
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
    let answer = widgets::name_field(ui, &mut naming.typing, widgets::Named::By(title.id));
    ui.add_space(8.0);
    let name = computer_name::clean(&naming.typing.name);
    let unsaved = deck::not_saved().shown();
    let (note, color) = if naming.unsaved.as_ref() == Some(&naming.typing.name) {
        (unsaved.as_str(), WARNING)
    } else if name.is_empty() {
        (tr("Leave it empty to use the suggested name."), TEXT_MUTED)
    } else if naming.nearby.has(&name) {
        (
            tr("Another PC near you has this name too. A different one is easier to tell apart."),
            WARNING,
        )
    } else if naming.typing.name.chars().count() >= MAX_CHARS {
        (tr("It can't be longer than this."), TEXT_MUTED)
    } else {
        (
            match platform {
                Platform::Windows => {
                    tr("Devices on your network can see this name. Windows keeps its own.")
                }
                Platform::Mac => {
                    tr("Devices on your network can see this name. macOS keeps its own.")
                }
                Platform::Linux => {
                    tr("Devices on your network can see this name. Linux keeps its own.")
                }
            },
            TEXT_MUTED,
        )
    };
    let note = widgets::wrapped(ui, note, |text| {
        RichText::new(text).size(SMALL).color(color)
    });
    ui.ctx()
        .accesskit_node_builder(note.id, |node| node.set_live(egui::accesskit::Live::Polite));
    answer
}
