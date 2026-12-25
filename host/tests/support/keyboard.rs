//! A walk through a window with Tab.

use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers};
use egui_kittest::kittest::{AccessKitNode, NodeT};
use egui_kittest::{Harness, Node};
use eternal_host::gui::AnalyzerApp;

const CONTROLS: [Role; 8] = [
    Role::Button,
    Role::CheckBox,
    Role::ComboBox,
    Role::Link,
    Role::RadioButton,
    Role::Slider,
    Role::Tab,
    Role::TextInput,
];

/// What a person without a mouse misses in `h`: a control Tab doesn't reach,
/// one that shows nothing when it has the keyboard, is out of sight then, or
/// has no name.
pub fn missed_without_a_mouse(h: &mut Harness<'_, AnalyzerApp>) -> Vec<String> {
    // Nothing is focused to begin with.
    if let Some(focused) = h.ctx.memory(|memory| memory.focused()) {
        h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    h.run_steps(4);
    let window = h.ctx.content_rect();
    let plain = h.render().expect("render");
    let mut missed = Vec::new();
    let mut left: Vec<_> = nodes(h)
        .map(|node| node.accesskit_node())
        .filter(|node| CONTROLS.contains(&node.role()) && !node.is_disabled())
        .map(|node| (node.id(), called(&node)))
        .collect();
    let mut first = None;
    for _ in 0..200 {
        for pressed in [true, false] {
            h.event(Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(4);
        let Some((id, name, rect)) = nodes(h)
            .find(|node| node.accesskit_node().is_focused())
            .filter(|node| node.accesskit_node().id() != h.root().accesskit_node().id())
            .map(|node| {
                let rect = node.rect();
                let node = node.accesskit_node();
                (node.id(), called(&node), rect)
            })
        else {
            continue;
        };
        if first == Some(id) {
            break;
        }
        first.get_or_insert(id);
        left.retain(|(other, _)| *other != id);
        if name.ends_with("\"\"") {
            missed.push(format!("{name} at {rect:?} has no name"));
        }
        // The page glides there.
        let rect = if window.contains_rect(rect) {
            rect
        } else {
            h.run_steps(60);
            let focused = nodes(h).find(|node| node.accesskit_node().is_focused());
            focused.map_or(rect, |node| node.rect())
        };
        if !window.expand(1.0).contains_rect(rect) {
            missed.push(format!("{name} is out of sight at {rect:?}"));
            continue;
        }
        let now = h.render().expect("render");
        let around = rect.expand(4.0).intersect(window);
        let differs = |x: u32, y: u32| {
            let (was, is) = (plain.get_pixel(x, y).0, now.get_pixel(x, y).0);
            (0..3).any(|n| was[n].abs_diff(is[n]) > 24)
        };
        let count = (around.top() as u32..around.bottom() as u32)
            .flat_map(|y| (around.left() as u32..around.right() as u32).map(move |x| (x, y)))
            .filter(|(x, y)| differs(*x, *y))
            .count();
        if count < 20 {
            missed.push(format!("{name} looks the same with the keyboard, {rect:?}"));
        }
    }
    missed.extend(
        left.into_iter()
            .map(|(_, name)| format!("{name}: Tab never comes")),
    );
    if let Some(focused) = h.ctx.memory(|memory| memory.focused()) {
        h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    h.run_steps(4);
    missed
}

fn called(node: &AccessKitNode<'_>) -> String {
    let name = node.label().or_else(|| node.value());
    format!("{:?} {:?}", node.role(), name.unwrap_or_default())
}

fn nodes<'a>(h: &'a Harness<'_, AnalyzerApp>) -> impl Iterator<Item = Node<'a>> + 'a {
    h.root().children_recursive()
}
