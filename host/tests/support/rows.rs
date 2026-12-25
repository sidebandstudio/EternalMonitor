//! What a page of settings offers.

use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{By, Queryable};
use egui_kittest::Harness;
use eternal_host::gui::AnalyzerApp;

/// Controls and titles, by their AutomationId, or by what they show where
/// they have none.
pub type Rows = [(Role, &'static [&'static str])];

/// Those of `rows` that the page doesn't have.
pub fn missing(h: &Harness<'_, AnalyzerApp>, rows: &Rows) -> Vec<&'static str> {
    let named = rows
        .iter()
        .flat_map(|(role, names)| names.iter().map(move |name| (*role, *name)));
    named
        .filter(|(role, name)| {
            let (role, name) = (*role, *name);
            let there = By::new().role(role).predicate(move |node| {
                let id = node.author_id().map(str::to_owned);
                let shown = || node.label().or_else(|| node.value());
                id.or_else(shown).is_some_and(|id| id == name)
            });
            h.query_all(there).next().is_none()
        })
        .map(|(_, name)| name)
        .collect()
}
