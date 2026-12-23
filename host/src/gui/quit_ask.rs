//! Asked once when somebody quits while a button of the deck keeps the
//! microphone off: "Your microphone is still off." It stays off after the
//! end, and without EternalMonitor nobody would look for the reason here.
//!
//! Not asked when the computer shuts down, an update installs, or the app
//! restarts or is told to end: then it stays off, and says so at the next
//! start.
//!
//! Automation names: the dialog is "Your microphone is still off.", with
//! "Leave it off" and "Turn it on".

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
        /// The window still hears of the close that opened it.
        opening: bool,
        /// Turning it on came to nothing.
        failed: bool,
    },
    /// It is answered, or the app closes for a reason of its own.
    Over,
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
            QuitAsk::No
                if closes
                    && !told_to_end()
                    && self.control.shared.deck.keeps_a_microphone_off() =>
            {
                self.quit_ask = QuitAsk::Open {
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
        let QuitAsk::Open { failed, .. } = self.quit_ask else {
            return;
        };
        let title = tr("Your microphone is still off.");
        let mut turn_on = None;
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
                    if widgets::button(ui, Tone::Primary, None, tr("Turn it on")).clicked() {
                        turn_on = Some(true);
                    }
                    if widgets::button(ui, Tone::Ghost, None, tr("Leave it off")).clicked() {
                        turn_on = Some(false);
                    }
                });
            });
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            turn_on = Some(false);
        }
        match turn_on {
            Some(true) if !self.control.shared.deck.turn_microphones_on() => {
                self.quit_ask = QuitAsk::Open {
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
