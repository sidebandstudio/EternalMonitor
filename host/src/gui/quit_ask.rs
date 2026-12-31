//! Asked once when somebody quits while a button of the deck keeps the
//! microphone off: "Your microphone is still off." It stays off after the
//! end, and without EternalMonitor nobody would look for the reason here.
//!
//! Asked once for each new version too, when nothing would be cut short:
//! "Update before it closes?".
//!
//! On Linux, the first close to the tray says where the window goes before it
//! hides: "Still running", with "Quit" and "OK".
//!
//! Neither is asked when the computer shuts down, an update installs, or the app
//! restarts or is told to end: then it stays off, and says so at the next
//! start.
//!
//! Automation names: the dialogs are "Your microphone is still off.", with
//! "Leave it off" and "Turn it on", "Update before it closes?", with "Just
//! close" and "Update and close", and "Still running", with "Quit" and "OK".

use eframe::egui::{self, vec2, Color32, Frame, Id, Key, Margin, RichText, Stroke};

use super::theme::*;
use super::widgets::{self, Tone};
use super::AnalyzerApp;
use crate::i18n::tr;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuitAsk {
    #[default]
    No,
    Open {
        about: About,
        /// The window still hears of the close that opened it.
        opening: bool,
        /// Turning it on came to nothing.
        failed: bool,
    },
    /// It is answered, or the app closes for a reason of its own.
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    Microphone,
    Update,
    /// The first close to the Linux tray.
    #[cfg(target_os = "linux")]
    Tray,
}

impl QuitAsk {
    pub(super) fn is_open(self) -> bool {
        matches!(self, Self::Open { .. })
    }
}

impl AnalyzerApp {
    /// Closes the window without a question: an update or a restart goes on.
    pub(super) fn close_without_asking(&mut self, ctx: &egui::Context) {
        self.quit_ask = QuitAsk::Over;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The window may be about to close. Closed again while the question is
    /// open, the microphone stays off.
    pub(super) fn ask_before_quitting(&mut self, ctx: &egui::Context) {
        let closes = ctx.input(|input| input.viewport().close_requested());
        match &mut self.quit_ask {
            QuitAsk::Open { opening, .. } if *opening => {
                *opening = closes;
                if closes {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            }
            // Closed again while it says where the window goes: as OK.
            #[cfg(target_os = "linux")]
            QuitAsk::Open {
                about: About::Tray, ..
            } if closes => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.tray_hint_answered(ctx, true);
            }
            QuitAsk::No if closes && !told_to_end() => {
                #[cfg(target_os = "linux")]
                if self.close_to_tray(ctx) {
                    return;
                }
                let about = if self.control.shared.deck.keeps_a_microphone_off() {
                    About::Microphone
                } else if self.welcome.is_none() && self.updates.asks_at_close() {
                    About::Update
                } else {
                    return;
                };
                self.quit_ask = QuitAsk::Open {
                    about,
                    opening: true,
                    failed: false,
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                // Quit is also next to the clock and in the Dock.
                #[cfg(windows)]
                self.tray.open();
                #[cfg(not(windows))]
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
            _ => {}
        }
    }

    /// With a microphone off, Cmd+Q closes the window, which then asks.
    #[cfg(target_os = "macos")]
    pub(super) fn quits_through_the_window(&self, ctx: &egui::Context) {
        let (ctx, deck) = (ctx.clone(), self.control.shared.deck.clone());
        super::mac_quit::ask_first(move || {
            let asks = !told_to_end() && deck.keeps_a_microphone_off();
            if asks {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
            asks
        });
    }

    pub(super) fn quit_question(&mut self, ctx: &egui::Context) {
        let QuitAsk::Open { about, failed, .. } = self.quit_ask else {
            return;
        };
        let (title, no, yes) = match about {
            About::Microphone => (
                tr("Your microphone is still off."),
                tr("Leave it off"),
                tr("Turn it on"),
            ),
            About::Update => (
                tr("Update before it closes?"),
                tr("Just close"),
                tr("Update and close"),
            ),
            #[cfg(target_os = "linux")]
            About::Tray => (tr("Still running"), tr("Quit"), tr("OK")),
        };
        let mut answer = None;
        egui::Modal::new(Id::new("quit-ask"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0, BORDER_STRONG))
                    .corner_radius(16.0)
                    .inner_margin(Margin::same(24))
                    .shadow(egui::Shadow {
                        offset: [0, 20],
                        blur: 56,
                        spread: 0,
                        color: Color32::from_black_alpha(160),
                    }),
            )
            .show(ctx, |ui| {
                widgets::dialog(ui, title);
                ui.set_width(340.0);
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                widgets::wrapped(ui, title, |text| {
                    RichText::new(text)
                        .family(semibold())
                        .size(18.0)
                        .color(TEXT)
                });
                let says = match about {
                    About::Update => Some(tr(
                        "About half a minute. After that, EternalMonitor stays closed.",
                    )),
                    #[cfg(target_os = "linux")]
                    About::Tray => Some(self.tray_hint_body()),
                    About::Microphone => None,
                };
                if let Some(says) = says {
                    widgets::wrapped(ui, says, |text| {
                        RichText::new(text).size(BODY).color(TEXT_MUTED)
                    });
                }
                if failed {
                    let says = tr("The computer didn't change the sound.");
                    let note = widgets::wrapped(ui, says, |text| {
                        RichText::new(text).size(SMALL).color(WARNING)
                    });
                    ctx.accesskit_node_builder(note.id, |node| {
                        node.set_live(egui::accesskit::Live::Polite);
                    });
                }
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button(ui, Tone::Primary, None, yes).clicked() {
                        answer = Some(true);
                    }
                    if widgets::button(ui, Tone::Ghost, None, no).clicked() {
                        answer = Some(false);
                    }
                });
            });
        let escape = ctx.input(|input| input.key_pressed(Key::Escape));
        // Shown now. Escape keeps it running, as the close did.
        #[cfg(target_os = "linux")]
        if about == About::Tray {
            self.tray_hint_shown();
            if let Some(keep) = answer.or(escape.then_some(true)) {
                self.tray_hint_answered(ctx, keep);
            }
            return;
        }
        if escape {
            answer = Some(false);
        }
        match answer {
            Some(true) if about == About::Update => {
                // The line shows how it goes, and the window closes after it.
                self.quit_ask = QuitAsk::Over;
                self.update_and_close();
            }
            Some(true) if !self.control.shared.deck.turn_microphones_on() => {
                self.quit_ask = QuitAsk::Open {
                    about,
                    opening: false,
                    failed: true,
                };
            }
            Some(_) => self.close_without_asking(ctx),
            None => {}
        }
    }
}

/// A signal ends the app, as at a shutdown.
fn told_to_end() -> bool {
    #[cfg(unix)]
    return super::CLOSE_REQUESTED.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(unix))]
    false
}
