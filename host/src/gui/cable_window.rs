//! What the PC says about an iPad on the cable: one small window when it
//! didn't connect, and a card or a line for the rest. Wi-Fi is one click away
//! in every state.

use eframe::egui::{self, vec2, Color32, Frame, Margin, Rect, Sense, Stroke, Ui};

use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, StatsSnapshot};
use crate::i18n::{about_device, tr, trf, Device};
use crate::transport::apple_usb::APPLE_DEVICES_STORE_URL;
use crate::transport::cable::way::{NotInstalled, Order, Say};
use crate::transport::cable::{order, Progress, View, STORE_TERMS};

/// The names of [`STORE_TERMS`], with their addresses.
fn terms() -> [(&'static str, &'static str); 3] {
    let [transaction, license, seizure] = STORE_TERMS;
    [
        (tr("Terms of Transaction"), transaction),
        (tr("Store License Terms"), license),
        (tr("Seizure Warning"), seizure),
    ]
}

/// A card on the home page for what isn't said in the window: the title, the
/// text, and whether **Fix it** helps. About an `iphone`, or an iPad.
pub(super) fn card(say: Say, iphone: bool) -> Option<(&'static str, &'static str, bool)> {
    about_device(Device::of(iphone), || card_words(say))
}

fn card_words(say: Say) -> Option<(&'static str, &'static str, bool)> {
    Some(match say {
        Say::GettingReady => (
            tr("Windows is still getting ready for your iPad"),
            tr("This needs the internet. Wi-Fi works meanwhile."),
            false,
        ),
        Say::Unlock => (
            tr("The cable is waiting for your iPad"),
            tr("Unlock it if it's locked, and tap Trust if it asks. Wi-Fi works meanwhile."),
            false,
        ),
        say if say.failed() => (
            tr("The cable didn't connect"),
            tr("Wi-Fi works meanwhile."),
            true,
        ),
        _ => return None,
    })
}

struct Words {
    title: &'static str,
    body: String,
    /// Shown above **Install**.
    terms: bool,
    primary: Option<(&'static str, Order)>,
    /// Where to get the app by hand.
    store: bool,
    /// How far it is, or that it goes on.
    works: Option<Option<f32>>,
}

fn words(view: &View) -> Words {
    let mut words = Words {
        title: tr("Sorry, the cable didn't connect"),
        body: String::new(),
        terms: false,
        primary: None,
        store: false,
        works: None,
    };
    match view.say {
        Say::Installing => {
            words.title = tr("Installing Apple Devices");
            words.body = match view.progress {
                Progress::Getting(share) => trf(
                    "{percent}% downloaded.",
                    &[("percent", &format!("{:.0}", share * 100.0))],
                ),
                Progress::Starting => tr("Starting…").into(),
                Progress::Installing => tr("Almost done…").into(),
            };
            words.works = Some(match view.progress {
                Progress::Getting(share) => Some(share),
                _ => None,
            });
        }
        Say::Starting => {
            words.title = tr("Connecting with Apple Devices");
            words.body = tr("This takes a few seconds. If your iPad asks, tap Trust.").into();
            words.works = Some(None);
        }
        // Nobody else gets the iPad from a driver that hangs.
        Say::Unplug => {
            words.title = tr("Unplug the cable and plug it in again");
            words.body = tr("Wi-Fi works meanwhile.").into();
        }
        Say::Replug => {
            words.title = tr("Unplug the cable and plug it in again");
            words.body = tr("Then Apple Devices finds your iPad. If it asks, tap Trust.").into();
        }
        Say::NotInstalled(why) if !view.apple_devices => {
            words.title = tr("Apple Devices couldn't be installed");
            words.body = match why {
                NotInstalled::Offline => tr("This PC isn't online."),
                NotInstalled::Blocked => {
                    tr("Whoever manages this PC doesn't allow the Microsoft Store.")
                }
                NotInstalled::OldWindows => tr("It needs a newer Windows."),
                NotInstalled::NoSpace => tr("There isn't enough free space on this PC."),
                NotInstalled::NoStore | NotInstalled::Terms | NotInstalled::Other => {
                    tr("You can get it from the Microsoft Store yourself.")
                }
            }
            .into();
            words.store = matches!(
                why,
                NotInstalled::NoStore | NotInstalled::Terms | NotInstalled::Other
            );
            if matches!(why, NotInstalled::Offline | NotInstalled::NoSpace) {
                words.primary = Some((tr("Try again"), Order::Install));
            }
        }
        // Also once it was installed by hand.
        _ if view.apple_devices => {
            words.body = tr("Apple's app Apple Devices can do it instead.").into();
            words.primary = Some((tr("Use Apple Devices"), Order::UseApple));
        }
        _ => {
            words.body =
                tr("Apple's free app Apple Devices can do it instead. We'll install it for you.")
                    .into();
            words.terms = true;
            words.primary = Some((tr("Install"), Order::Install));
        }
    }
    words
}

impl AnalyzerApp {
    /// The window for an iPad whose cable didn't connect. It waits behind
    /// another one, and closes by itself once the cable works.
    pub(super) fn cable_window(&mut self, ctx: &egui::Context, snap: &StatsSnapshot) {
        // The Apple Devices repair tool is specific to the Windows service.
        self.cable_window_open = self.platform == super::Platform::Windows
            && snap.cable.say.in_window()
            && self.feedback.is_none()
            && self.connection_check.is_none();
        if !self.cable_window_open {
            return;
        }
        let words = about_device(Device::of(snap.cable.iphone), || words(&snap.cable));
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::new("cable-window"))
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
                widgets::dialog(ui, words.title);
                ui.set_width(360.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                let (badge, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                ui.painter()
                    .circle_filled(badge.center(), 20.0, mix(SURFACE_RAISED, ACCENT, 14));
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(badge.center(), vec2(20.0, 20.0)),
                    Icon::Plug,
                    ACCENT,
                );
                ui.add_space(6.0);
                widgets::wrapped(ui, words.title, |text| {
                    egui::RichText::new(text)
                        .family(semibold())
                        .size(18.0)
                        .color(TEXT)
                });
                widgets::wrapped(ui, &words.body, strong);
                if let Some(share) = words.works {
                    ui.add_space(6.0);
                    match share {
                        Some(share) => {
                            let width = ui.available_width();
                            let bar = egui::ProgressBar::new(share).desired_width(width);
                            ui.add(bar.desired_height(6.0).fill(ACCENT));
                        }
                        None => widgets::spinner(ui, 18.0),
                    }
                }
                if words.terms {
                    ui.add_space(4.0);
                    widgets::wrapped(
                        ui,
                        tr("By clicking Install you accept the terms of the Microsoft Store:"),
                        faint,
                    );
                    for (name, url) in terms() {
                        widgets::link(ui, name, url);
                    }
                }
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some((label, order)) = words.primary {
                        if widgets::button(ui, Tone::Primary, None, label).clicked() {
                            answer = Some(order);
                        }
                    }
                    if words.store
                        && widgets::button(ui, Tone::Primary, None, tr("Open the Microsoft Store"))
                            .clicked()
                    {
                        super::open_windows_page(APPLE_DEVICES_STORE_URL);
                    }
                    let tone = if words.primary.is_some() || words.store {
                        Tone::Ghost
                    } else if matches!(snap.cable.say, Say::NotInstalled(_)) {
                        Tone::Primary
                    } else {
                        Tone::Secondary
                    };
                    if widgets::button(ui, tone, None, tr("Use Wi-Fi")).clicked() {
                        answer = Some(Order::UseWifi);
                    }
                });
            });
        // Escape means Wi-Fi, a click beside it nothing: it may come while
        // someone clicks in the window behind it.
        if answer.is_none() && modal.is_top_modal && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            answer = Some(Order::UseWifi);
        }
        if let Some(answer) = answer {
            order(answer);
        }
    }

    /// Someone opened Apple Devices, and it can't see the iPad we hold.
    pub(super) fn cable_notice(&mut self, ui: &mut Ui, snap: &StatsSnapshot) {
        if self.platform == super::Platform::Linux {
            return;
        }
        let words = || match snap.cable.say {
            Say::CantSee => Some((
                tr("Apple Devices can't see your iPad"),
                tr("It can't while your iPad is your second screen here."),
                Some(tr("Let Apple Devices use it")),
            )),
            Say::LetGo => Some((
                tr("Unplug the cable and plug it in again"),
                tr("Then Apple Devices can use your iPad."),
                None,
            )),
            _ => None,
        };
        let Some((title, body, button)) = about_device(Device::of(snap.cable.iphone), words) else {
            return;
        };
        let width = button.map_or(0.0, |label| widgets::button_width(ui, None, label));
        widgets::banner(ui, ACCENT, Icon::Plug, title, body, width, |ui| {
            if let Some(label) = button {
                if widgets::button(ui, Tone::Secondary, None, label).clicked() {
                    order(Order::LetGo);
                }
            }
        });
        ui.add_space(GAP - 10.0);
    }
}
