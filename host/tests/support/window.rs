//! What the tests of the window in different languages share.

use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{AccessKitNode, NodeT};
use egui_kittest::Harness;
use eternal_host::gui::AnalyzerApp;

/// A widget's name as UI Automation reads it: a label's text is its value.
pub fn name_of(node: &AccessKitNode<'_>) -> Option<String> {
    if node.role() == Role::Label {
        node.value()
    } else {
        node.label()
    }
}

const FOLDS: [&str; 3] = ["Advanced", "More", "On your iPhone or iPad"];

/// No text or control reaches past the window's sides or over another.
pub fn nothing_is_covered(h: &Harness<'_, AnalyzerApp>, width: f32, place: &str) {
    let shown: Vec<_> = h
        .root()
        .children_recursive()
        .filter(|node| {
            matches!(
                node.accesskit_node().role(),
                Role::Label
                    | Role::Button
                    | Role::CheckBox
                    | Role::Link
                    | Role::RadioButton
                    | Role::Tab
            )
        })
        // The whole row that opens is its button.
        .filter(|node| {
            let node = node.accesskit_node();
            node.role() == Role::Label || !FOLDS.contains(&node.author_id().unwrap_or_default())
        })
        .map(|node| (name_of(&node.accesskit_node()), node.rect().shrink(0.5)))
        .filter(|(_, rect)| rect.is_positive())
        .collect();
    assert!(shown.len() > 5, "{place}: {shown:?}");
    for (n, (name, rect)) in shown.iter().enumerate() {
        assert!(
            rect.left() >= 0.0 && rect.right() <= width,
            "{place}: {name:?} at {rect:?} is cut off"
        );
        for (other, under) in &shown[n + 1..] {
            assert!(
                !rect.intersects(*under) || rect.contains_rect(*under),
                "{place}: {name:?} at {rect:?} and {other:?} at {under:?}"
            );
        }
    }
}
