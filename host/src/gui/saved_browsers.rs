//! Browser pairings, alongside the other paired screens.
use eframe::egui::Ui;

use super::theme::DANGER;
use super::widgets::{self, Tone};
use crate::browser::{Door, SavedBrowser};
use crate::i18n::{tr, trf};

pub(super) fn show(ui: &mut Ui, door: Door) {
    let browsers = door.saved();
    if browsers.is_empty() {
        return;
    }
    let error = ui.id().with("browser save error");
    let action = rows(ui, &browsers);
    if let Some(id) = action {
        let failed = !door.remove(id);
        ui.data_mut(|data| data.insert_temp(error, failed));
    }
    if ui.data(|data| data.get_temp(error)) == Some(true) {
        widgets::row_note(ui, tr("Could not remove the browser. Try again."), DANGER);
    }
}

// Compare local calendar days. A change of clocks can make a day 23 or 25 hours.
fn yesterday(today: u32) -> u32 {
    if today % 100 != 1 {
        return today.saturating_sub(1);
    }
    let year = today / 10000;
    let month = today / 100 % 100;
    if month == 1 {
        return year.saturating_sub(1) * 10000 + 1231;
    }
    let last = match month {
        3 if year.is_multiple_of(400) || year.is_multiple_of(4) && !year.is_multiple_of(100) => 29,
        3 => 28,
        5 | 7 | 10 | 12 => 30,
        _ => 31,
    };
    today - 101 + last
}

fn calendar_label(day: u32, today: u32) -> String {
    if day == today {
        return tr("Today").into();
    }
    if day == yesterday(today) {
        return tr("Yesterday").into();
    }
    let number = (day % 100).to_string();
    let args = &[("day", number.as_str())];
    match day / 100 % 100 {
        1 => trf("Jan {day}", args),
        2 => trf("Feb {day}", args),
        3 => trf("Mar {day}", args),
        4 => trf("Apr {day}", args),
        5 => trf("May {day}", args),
        6 => trf("Jun {day}", args),
        7 => trf("Jul {day}", args),
        8 => trf("Aug {day}", args),
        9 => trf("Sep {day}", args),
        10 => trf("Oct {day}", args),
        11 => trf("Nov {day}", args),
        12 => trf("Dec {day}", args),
        _ => "–".into(),
    }
}

fn rows(ui: &mut Ui, browsers: &[SavedBrowser]) -> Option<Option<[u8; 16]>> {
    let mut action = None;
    let today = crate::local_time::today();
    widgets::group(ui, tr("Saved browsers"), |ui| {
        for browser in browsers {
            let name = match browser.name.split_once(" on ") {
                Some((name, os)) => trf(
                    "{browser} on {platform}",
                    &[("browser", name), ("platform", os)],
                ),
                None => browser.name.clone(),
            };
            let date = |at| {
                crate::local_time::calendar_day(at)
                    .map(|day| calendar_label(day, today))
                    .unwrap_or_else(|| "–".into())
            };
            let details = trf(
                "Added {added} · Last used {used} · Expires {end}",
                &[
                    ("added", &date(browser.added)),
                    ("used", &date(browser.last_used)),
                    ("end", &date(browser.expires())),
                ],
            );
            let permission = if browser.control {
                tr("Can control")
            } else {
                tr("Watch only")
            };
            let details = format!("{permission} · {details}");
            ui.push_id(browser.id, |ui| {
                if remove(ui, &name, &details) {
                    action = Some(Some(browser.id));
                }
            });
            widgets::rule(ui);
        }
        if remove(
            ui,
            tr("Remove all browsers"),
            tr("Each browser will need a new code."),
        ) {
            action = Some(None);
        }
    });
    action
}

fn remove(ui: &mut Ui, name: &str, details: &str) -> bool {
    let key = ui.id().with("confirm browser removal");
    let mut confirmed = false;
    let remove = tr("Remove");
    if ui.data(|data| data.get_temp(key)) == Some(true) {
        let width = widgets::buttons_width(ui, &[remove, tr("Cancel")]);
        widgets::setting_row(
            ui,
            name,
            tr("A connected browser will disconnect."),
            width,
            |ui| {
                if let Some(yes) = widgets::remove_or_cancel(ui) {
                    confirmed = yes;
                    ui.data_mut(|data| data.remove::<bool>(key));
                }
            },
        );
    } else {
        let width = widgets::button_width(ui, None, remove);
        widgets::setting_row(ui, name, details, width, |ui| {
            let button = widgets::button(ui, Tone::Secondary, None, remove);
            widgets::automation_id_as(&button, "Remove", &format!("{remove}, {name}"));
            if button.clicked() {
                ui.data_mut(|data| data.insert_temp(key, true));
            }
        });
    }
    confirmed
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use crate::gui::theme;
    use crate::i18n::{self, Lang};
    use eframe::egui::{self, accesskit::Role};
    use egui_kittest::{kittest::Queryable, Harness};

    #[test]
    fn saved_dates_follow_the_local_calendar() {
        assert_eq!(yesterday(20270101), 20261231);
        assert_eq!(yesterday(20280301), 20280229);
        assert_eq!(yesterday(20260301), 20260228);
        assert_eq!(yesterday(20261201), 20261130);
        i18n::activate(Lang::En);
        assert_eq!(calendar_label(20261226, 20261226), "Today");
        assert_eq!(calendar_label(20261225, 20261226), "Yesterday");
        assert_eq!(calendar_label(20261224, 20261226), "Dec 24");
    }

    #[test]
    fn a_browser_is_removed_only_after_confirmation() {
        let examples = ["Chrome on Android", "Firefox on Windows"].map(|name| SavedBrowser {
            id: [name.len() as u8; 16],
            name: name.into(),
            added: 1780300800,
            last_used: 1782036000,
            control: name.starts_with("Chrome"),
        });
        let render = std::env::var_os("ETERNAL_BROWSER_PICTURES");
        for (lang, scale) in [
            (Lang::En, 1.0),
            (Lang::De, 1.0),
            (Lang::Ar, 1.0),
            (Lang::En, 1.5),
        ] {
            if render.is_none() && (lang != Lang::En || scale != 1.0) {
                continue;
            }
            i18n::activate(lang);
            let mut first = true;
            let builder = Harness::builder()
                .with_size(egui::vec2(730.0, 390.0))
                .with_pixels_per_point(scale)
                .with_theme(egui::Theme::Dark);
            #[cfg(target_os = "macos")]
            let builder = builder.wgpu();
            let mut harness = builder.build_ui_state(
                |ui, action| {
                    if first {
                        theme::install(ui.ctx(), lang);
                        first = false;
                        return;
                    }
                    if let Some(removed) = rows(ui, &examples) {
                        *action = Some(removed);
                    }
                },
                None,
            );
            harness.run_steps(5);
            #[cfg(target_os = "macos")]
            if let Some(dir) = &render {
                let file =
                    std::path::Path::new(dir).join(format!("browsers-{}-{scale}.png", lang.code()));
                harness.render().unwrap().save(file).unwrap();
            }
            if lang != Lang::En {
                continue;
            }
            harness
                .get_by_role_and_label(Role::Button, "Remove, Chrome on Android")
                .click();
            harness.run_steps(3);
            assert!(harness.state().is_none());
            harness
                .get_by_role_and_label(Role::Button, "Cancel")
                .click();
            harness.run_steps(3);
            assert!(harness.state().is_none());
            harness
                .get_by_role_and_label(Role::Button, "Remove, Remove all browsers")
                .click();
            harness.run_steps(3);
            #[cfg(target_os = "macos")]
            if let Some(dir) = &render {
                harness
                    .render()
                    .unwrap()
                    .save(std::path::Path::new(dir).join(format!("remove-all-{scale}.png")))
                    .unwrap();
            }
            harness
                .get_by_role_and_label(Role::Button, "Remove")
                .click();
            harness.run_steps(3);
            assert_eq!(*harness.state(), Some(None));
        }
        i18n::activate(Lang::En);
    }
}
