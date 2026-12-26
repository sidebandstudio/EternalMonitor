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

fn rows(ui: &mut Ui, browsers: &[SavedBrowser]) -> Option<Option<[u8; 16]>> {
    let mut action = None;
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
                crate::local_time::day_and_time(at)
                    .map(|(_, _, date)| date)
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::gui::theme;
    use crate::i18n::{self, Lang};
    use eframe::egui::{self, accesskit::Role};
    use egui_kittest::{kittest::Queryable, Harness};

    #[test]
    fn a_browser_is_removed_only_after_confirmation() {
        let examples = ["Chrome on Android", "Firefox on Windows"].map(|name| SavedBrowser {
            id: [name.len() as u8; 16],
            name: name.into(),
            added: 1780300800,
            last_used: 1782036000,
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
            let mut harness = Harness::builder()
                .with_size(egui::vec2(730.0, 390.0))
                .with_pixels_per_point(scale)
                .with_theme(egui::Theme::Dark)
                .wgpu()
                .build_ui_state(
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
