//! A fixed page is a small map of the grid shown on the device. No empty
//! button is ever created and editing a page never sends a key press.

use super::*;

fn dimensions(grid: Grid) -> String {
    format!("{} × {}", grid.columns, grid.rows)
}

fn label(grid: Grid, slot: usize) -> String {
    trf(
        "Row {row}, column {column}",
        &[
            ("row", &number(slot / grid.columns)),
            ("column", &number(slot % grid.columns)),
        ],
    )
}

pub(super) fn controls(ui: &mut Ui, page: &PageView, changes: &mut Vec<Change>) {
    let widths = || {
        page.buttons
            .iter()
            .map(|b| (b.form.width(), None))
            .collect::<Vec<_>>()
    };
    ui.horizontal_wrapped(|ui| {
        let title = tr("Fixed grid");
        let toggle = widgets::switch(ui, page.grid.is_some(), title);
        widgets::automation_id(&toggle, title);
        let text = ui
            .add(egui::Label::new(strong(title)).sense(Sense::CLICK))
            .on_hover_cursor(CursorIcon::PointingHand);
        if toggle.clicked() || text.clicked() {
            let grid = page.grid.is_none().then(|| {
                let items = widths();
                if Grid::DEFAULT.arrange(&items).is_some() {
                    Grid::DEFAULT
                } else {
                    Grid::fitting(&items)
                        .first()
                        .copied()
                        .unwrap_or(Grid::DEFAULT)
                }
            });
            changes.push(Change::Grid {
                page: page.id,
                grid,
            });
        }
        if let Some(grid) = page.grid {
            let shown = dimensions(grid);
            let combo = widgets::combo(("grid-size", page.id), &shown, 92.0).show_ui(ui, |ui| {
                ui.label(muted(tr("Columns × rows")));
                // Largest common layouts first. No dead ends where adding a
                // column first would require temporarily removing a button.
                for size in Grid::fitting(&widths()) {
                    let choice = egui::Button::selectable(grid == size, dimensions(size))
                        .min_size(vec2(ui.available_width(), 28.0));
                    if widgets::menu_item(ui, choice).clicked() && grid != size {
                        changes.push(Change::Grid {
                            page: page.id,
                            grid: Some(size),
                        });
                        ui.close();
                    }
                }
            });
            widgets::name_combo(ui, &combo.response, &shown);
            widgets::automation_id(&combo.response, tr("Columns × rows"));
            combo.response.on_hover_text(tr("Columns × rows"));
        }
    });
}

fn occupied(page: &PageView, grid: Grid, except: Option<u32>) -> u16 {
    page.buttons
        .iter()
        .filter(|b| Some(b.id) != except)
        .filter_map(|b| grid.mask(b.slot?, b.form.width()))
        .fold(0, |used, bits| used | bits)
}

/// Find a legal move without displacing anyone else. On a full page the
/// named button at the destination can trade places with the one being moved.
fn drop_change(page: &PageView, grid: Grid, slot: usize, dragged: &Dragged) -> Option<Change> {
    let (button, form) = match dragged {
        Dragged::New(what, _) => {
            let bits = grid.mask(slot, Form::of(what).width())?;
            return (bits & occupied(page, grid, None) == 0).then(|| Change::AddAt {
                page: page.id,
                slot,
                what: what.clone(),
            });
        }
        Dragged::Button(id, _, form) => (*id, *form),
    };
    let here = page.buttons.iter().find(|b| b.id == button);
    let other = page.buttons.iter().find(|b| b.slot == Some(slot));
    if let Some(other) = other {
        let old = here?;
        if old.id == other.id {
            return None;
        }
        let from = old.slot?;
        let moving = grid.mask(slot, old.form.width())?;
        let back = grid.mask(from, other.form.width())?;
        let rest = occupied(page, grid, Some(old.id)) & !grid.mask(slot, other.form.width())?;
        if (moving | back) & rest != 0 || moving & back != 0 {
            return None;
        }
    } else {
        if grid.mask(slot, form.width())? & occupied(page, grid, Some(button)) != 0 {
            return None;
        }
    }
    Some(Change::Pin {
        page: page.id,
        button,
        slot,
        swap: other.map(|b| b.id),
    })
}

pub(super) fn move_menu(
    ui: &mut Ui,
    page: &PageView,
    grid: Grid,
    button: &ButtonView,
    changes: &mut Vec<Change>,
) {
    ui.menu_button(tr("Move to slot"), |ui| {
        let dragged = Dragged::Button(button.id, button.name.clone(), button.form);
        for slot in 0..grid.cells() {
            let Some(change) = drop_change(page, grid, slot, &dragged) else {
                continue;
            };
            let mut word = label(grid, slot);
            if let Change::Pin { swap: Some(id), .. } = change {
                if let Some(other) = page.buttons.iter().find(|b| b.id == id) {
                    word = format!("{word}  ⇄  {}", other.name.shown());
                }
            }
            if item(ui, &word) {
                changes.push(change);
                ui.close();
            }
        }
    });
}

impl AnalyzerApp {
    pub(super) fn fixed_device(
        &mut self,
        ui: &mut Ui,
        view: &View,
        page: &PageView,
        frame: Rect,
        grid: Grid,
        changes: &mut Vec<Change>,
    ) {
        let share = |size, n| (size + BETWEEN) / n as f32 - BETWEEN;
        let cell = vec2(
            share(frame.width(), grid.columns),
            share(frame.height(), grid.rows),
        );
        let tile = |slot: usize, form| {
            tile_rect(
                frame.min,
                (slot / grid.columns, slot % grid.columns),
                form,
                cell,
            )
        };
        let taken = occupied(page, grid, None);
        self.buttons.selected = self.buttons.selected.filter(|&(id, size, slot)| {
            id == page.id && size == grid && grid.mask(slot, 1).is_some_and(|bit| bit & taken == 0)
        });
        for slot in 0..grid.cells() {
            if taken & (1 << slot) != 0 {
                continue;
            }
            let rect = tile(slot, Form::Button);
            let id = ui.id().with(("deck-slot", page.id, slot));
            let response = ui
                .interact(rect, id, Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let key = (page.id, grid, slot);
            let selected = self.buttons.selected == Some(key);
            let spoken = label(grid, slot);
            response
                .widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, &spoken));
            if response.clicked() {
                self.buttons.selected = (!selected).then_some(key);
            }
            let ink = if selected || response.hovered() {
                ACCENT
            } else {
                BORDER_STRONG
            };
            if selected {
                ui.painter()
                    .rect_filled(rect, 12.0, ACCENT.gamma_multiply(0.1));
            }
            ui.painter().rect_stroke(
                rect,
                12.0,
                Stroke::new(if selected { 2.0 } else { 1.0 }, ink),
                StrokeKind::Inside,
            );
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
                Icon::Plus,
                ink,
            );
            widgets::focus_ring(ui, &response, rect, 12.0);
            response.on_hover_text(spoken);
        }
        for (at, button) in page.buttons.iter().enumerate() {
            let Some(slot) = button.slot else {
                continue;
            };
            let response = self.tile(ui, button, tile(slot, button.form));
            self.menu(&response, view, page, at, changes);
        }
        let Some(dragged) = DragAndDrop::payload::<Dragged>(ui.ctx()) else {
            return;
        };
        let Some(over) = ui
            .input(|input| input.pointer.interact_pos())
            .filter(|p| frame.contains(*p))
        else {
            return;
        };
        let Some(slot) = (0..grid.cells()).find(|&slot| {
            tile(slot, Form::Button)
                .expand(BETWEEN / 2.0)
                .contains(over)
        }) else {
            return;
        };
        let change = drop_change(page, grid, slot, &dragged);
        let ink = if change.is_some() { ACCENT } else { WARNING };
        let form = match &*dragged {
            Dragged::New(what, _) => Form::of(what),
            Dragged::Button(_, _, form) => *form,
        };
        ui.painter().rect_stroke(
            tile(slot, if change.is_some() { form } else { Form::Button }).intersect(frame),
            12.0,
            Stroke::new(2.0, ink),
            StrokeKind::Inside,
        );
        if ui.input(|input| input.pointer.any_released()) {
            DragAndDrop::take_payload::<Dragged>(ui.ctx());
            if let Some(change) = change {
                changes.push(change);
            } else {
                self.buttons.refused =
                    Some((deck::book::Refused::NoRoom.says(), ui.input(|i| i.time)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_page_drop_preview_uses_the_actual_width() {
        let grid = Grid::DEFAULT;
        let page = PageView {
            id: 4,
            grid: Some(grid),
            buttons: Vec::new(),
        };
        let volume = Dragged::Button(1, Words::Name(String::new()), Form::Level);
        assert!(drop_change(&page, grid, 11, &volume).is_none());
        assert_eq!(
            drop_change(&page, grid, 10, &volume),
            Some(Change::Pin {
                page: 4,
                button: 1,
                slot: 10,
                swap: None,
            })
        );
    }
}
