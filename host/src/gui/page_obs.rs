//! Connects OBS, in three steps that tick themselves, and puts its buttons
//! on a page of their own.

use eframe::egui::{
    self, vec2, Align, Align2, FontId, Frame, Key, Layout, Margin, RichText, Sense, Stroke, Ui,
    ViewportCommand,
};

use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, Page};
use crate::deck::book::Change;
use crate::deck::obs::{Seen, Stage};
use crate::deck::source::{Do, Offer};
use crate::deck::{self, View};
use crate::i18n::{self, tr};

#[derive(Default)]
pub(super) struct ObsPage {
    password: String,
    /// Ticks chosen by hand override the defaults for this OBS profile.
    ticks: Vec<(Do, bool)>,
}

impl ObsPage {
    fn ticked(&self, what: &Do, can_replay: bool) -> bool {
        let by_hand = self.ticks.iter().find(|(of, _)| of == what);
        by_hand.map_or_else(
            || match what.what.as_str() {
                "mute" => false,
                "replay_buffer" | "save_replay" => can_replay,
                _ => true,
            },
            |(_, on)| *on,
        )
    }
}

impl AnalyzerApp {
    pub(super) fn obs_page(&mut self, ui: &mut Ui) {
        let deck = self.control.shared.deck.clone();
        let seen = deck.obs.seen();
        if seen.stage == Stage::Connected {
            self.obs_buttons(ui, &deck.view(), seen.replay.is_some());
            return;
        }
        heading(ui, tr("Connect OBS"));
        let once = tr("OBS asks for this once. The password stays on this computer.");
        widgets::wrapped(ui, once, muted);
        ui.add_space(8.0);
        let now = if matches!(seen.stage, Stage::Asks { .. }) || seen.trying {
            2
        } else {
            1
        };
        let title = tr("In OBS, open Tools, then WebSocket Server Settings");
        step(ui, 1, now, title, |ui| {
            if seen.runs == Some(false) {
                widgets::wrapped(ui, tr("OBS isn't open yet."), body);
                if deck.has_obs() {
                    let open = widgets::button(ui, Tone::Secondary, None, tr("Open OBS"));
                    if open.clicked() {
                        deck.open_obs();
                    }
                }
                // It looks again until OBS is there.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
                return;
            }
            let tick =
                tr("Tick Enable WebSocket server there and press Apply. This step ticks itself.");
            widgets::wrapped(ui, tick, body);
            ui.horizontal(|ui| {
                widgets::spinner(ui, 16.0);
                widgets::wrapped(ui, tr("Waiting for OBS"), muted);
            });
        });
        let title = tr("Click Show Connect Info and copy the password");
        step(ui, 2, now, title, |ui| self.obs_password(ui, &seen));
        step(ui, 3, now, tr("Choose your buttons"), |_| {});
        ui.add_space(4.0);
        let versions = tr("Works with OBS 28 and later, on Windows and Mac.");
        widgets::wrapped(ui, versions, muted);
    }

    fn obs_password(&mut self, ui: &mut Ui, seen: &Seen) {
        widgets::wrapped(ui, tr("Then paste it here."), body);
        let link = &self.control.shared.deck.obs;
        let password = &mut self.obs.password;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(password)
                    // Whoever streams may be showing this window.
                    .password(true)
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(230.0),
            );
            widgets::automation_id_as(&field, "obs-password", tr("Password from OBS"));
            if widgets::button(ui, Tone::Secondary, None, tr("Paste")).clicked() {
                password.clear();
                field.request_focus();
                ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            let ready = !password.trim().is_empty() && !seen.trying;
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            let connect =
                widgets::button_ex(ui, Tone::Primary, None, tr("Connect OBS"), ready, 0.0);
            if connect.clicked() || entered && ready {
                link.try_password(password);
            }
            if seen.trying {
                widgets::spinner(ui, 16.0);
            }
        });
        if seen.stage == (Stage::Asks { wrong: true }) && !seen.trying {
            let wrong = tr(
                "OBS didn't accept that password. Copy it again with the Copy button next to Server Password.",
            );
            widgets::wrapped(ui, wrong, |text| body(text).color(WARNING));
        }
    }

    fn obs_buttons(&mut self, ui: &mut Ui, view: &View, can_replay: bool) {
        self.obs.password.clear();
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 28.0), Sense::hover());
            icons::paint(ui.painter(), rect, Icon::Check, ACCENT);
            heading(ui, tr("OBS is connected"));
        });
        let choose = tr("These come from your OBS. Choose what you want on the page.");
        widgets::wrapped(ui, choose, muted);
        ui.add_space(8.0);
        let groups = view.groups.iter().filter(|group| group.id == "obs");
        let offers: Vec<_> = groups.flat_map(|group| &group.offers).collect();
        // Scenes and inputs can make this list arbitrarily long. Scroll
        // just the choices so Add and Disconnect stay within reach.
        let room = (ui.available_height() - 72.0).max(120.0);
        egui::ScrollArea::vertical()
            .id_salt("obs-offers")
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width() - 14.0);
                widgets::list_card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (n, offer) in offers.iter().enumerate() {
                        if n > 0 {
                            widgets::rule(ui);
                        }
                        self.obs_choice(ui, offer, can_replay);
                    }
                });
                widgets::follow_focus(ui);
            });
        ui.add_space(6.0);
        let chosen = offers.iter().map(|offer| &offer.what);
        let what: Vec<_> = chosen
            .filter(|what| self.obs.ticked(what, can_replay))
            .cloned()
            .collect();
        ui.horizontal(|ui| {
            let some = !what.is_empty();
            let add = tr("Add them on a new page");
            if widgets::button_ex(ui, Tone::Primary, None, add, some, 0.0).clicked() {
                self.add_page_with(ui, what);
                self.obs.ticks.clear();
                self.page = Page::Buttons;
            }
            if widgets::button(ui, Tone::Secondary, None, tr("Not now")).clicked() {
                self.page = Page::Buttons;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::quiet_link(ui, tr("Disconnect OBS")).clicked() {
                    self.control.shared.deck.obs.forget();
                    self.page = Page::Buttons;
                }
            });
        });
    }

    fn obs_choice(&mut self, ui: &mut Ui, offer: &Offer, can_replay: bool) {
        let what = &offer.what;
        let icon = Icon::of_button(offer.face.symbol);
        let name = offer.face.name.shown();
        let does = deck::does(what, &offer.face.name, i18n::active()).shown();
        let mut on = self.obs.ticked(what, can_replay);
        widgets::icon_row(ui, icon, TEXT, &name, &does, 50.0, |ui| {
            if widgets::toggle(ui, &mut on, &name).changed() {
                self.obs.ticks.retain(|(of, _)| of != what);
                self.obs.ticks.push((what.clone(), on));
            }
        });
    }

    fn add_page_with(&mut self, ui: &Ui, what: Vec<Do>) {
        let page = self.control.shared.deck.view().pages.len();
        self.change_buttons(ui, Change::AddPageWith { what }, Some(page));
    }
}

fn heading(ui: &mut Ui, text: &str) {
    let heading = ui.label(title(text));
    widgets::automation_id_as(&heading, "obs-title", text);
}

/// One of three steps. Only the one that is on now has more to it.
fn step(ui: &mut Ui, n: usize, now: usize, title: &str, content: impl FnOnce(&mut Ui)) {
    let edge = if n == now {
        mix(SURFACE, ACCENT, 45)
    } else {
        BORDER
    };
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, edge))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(18, 15))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                let (fill, on) = if n == now {
                    (ACCENT, ON_ACCENT)
                } else {
                    (SURFACE_HOVER, TEXT_MUTED)
                };
                ui.painter().circle_filled(rect.center(), 13.0, fill);
                if n < now {
                    icons::paint(ui.painter(), rect.shrink(6.0), Icon::Check, ACCENT);
                } else {
                    let font = FontId::new(SMALL, semibold());
                    let center = rect.center();
                    ui.painter()
                        .text(center, Align2::CENTER_CENTER, n.to_string(), font, on);
                }
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    let color = if n == now { TEXT } else { TEXT_MUTED };
                    widgets::wrapped(ui, title, |text| strong(text).color(color));
                    if n == now {
                        content(ui);
                    }
                });
            });
        });
}

fn body(text: String) -> RichText {
    RichText::new(text).size(BODY).color(TEXT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offer_both_replay_actions_but_only_preselect_them_when_obs_has_a_buffer() {
        let action = |name| Do::new("obs", name, serde_json::Value::Null);
        let mut page = ObsPage::default();
        for name in ["replay_buffer", "save_replay"] {
            let replay = action(name);
            assert!(!page.ticked(&replay, false));
            assert!(page.ticked(&replay, true));
            page.ticks.push((replay.clone(), true));
            assert!(page.ticked(&replay, false));
        }
        assert!(page.ticked(&action("record"), false));
        assert!(!page.ticked(&action("mute"), true));
    }
}
