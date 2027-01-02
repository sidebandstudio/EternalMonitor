//! The buttons of the phone or tablet, to change with the mouse: on the left
//! a page as the device shows it, on the right what can be put on it.
//! Everything goes through [`Deck::change`](crate::deck::Deck::change), as
//! it does from the device.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, DragAndDrop, FontId, Frame, Key, Margin, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::icons::{self, Icon};
use super::renderer;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, Page};
use crate::deck::book::{Change, COLUMNS, ROWS};
use crate::deck::grid::Grid;
use crate::deck::obs::Stage;
use crate::deck::source::{symbol_name, Do, Face, Form, Group, Look, Picture, Words, SYMBOLS};
use crate::deck::{self, ButtonView, PageView, View};
use crate::i18n::{self, tr, trf};

mod fixed;

const BETWEEN: f32 = 8.0;
/// From the drawn device's edge to its buttons.
const EDGE: f32 = 16.0;
const ROW: f32 = 58.0;
/// A refusal stays for this long.
const TELLS: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Programs,
    Sound,
    Shortcuts,
    More,
}

impl Tab {
    /// Where a source's list is found. A new one is under More.
    fn of(group: &Group) -> Self {
        match group.id {
            "programs" => Self::Programs,
            "sound" | "music" => Self::Sound,
            "shortcuts" => Self::Shortcuts,
            _ => Self::More,
        }
    }
}

/// What the page keeps between frames.
#[derive(Default)]
pub(super) struct Buttons {
    page: usize,
    selected: Option<(u32, Grid, usize)>,
    tab: Tab,
    /// The programs' pictures, by their names.
    pictures: HashMap<String, Option<TextureHandle>>,
    /// The graphics device they were loaded on.
    pictures_on: u64,
    /// The button whose name is being typed.
    naming: Option<(u32, String)>,
    address: String,
    /// The keys pressed next become a button.
    hears_keys: bool,
    /// Why something didn't work, and since when.
    refused: Option<(Words, f64)>,
}

/// What hangs on the pointer.
#[derive(Clone)]
enum Dragged {
    New(Do, Words),
    Button(u32, Words, Form),
}

impl AnalyzerApp {
    pub(super) fn buttons_page(&mut self, ui: &mut Ui) {
        let view = self.control.shared.deck.view();
        let mut changes = Vec::new();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let heading = ui.label(title(tr("Buttons")));
                widgets::automation_id(&heading, tr("Buttons"));
                widgets::wrapped(ui, subtitle(&view), muted);
                if view.unsaved {
                    widgets::wrapped(ui, &deck::not_saved().shown(), |text| {
                        muted(text).color(WARNING)
                    });
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let undo = widgets::button_ex(
                    ui,
                    Tone::Secondary,
                    Some(Icon::Undo),
                    tr("Undo"),
                    view.can_undo,
                    0.0,
                );
                if undo.clicked() {
                    changes.push(Change::Undo);
                }
            });
        });
        ui.add_space(4.0);
        if view.starting {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| widgets::spinner(ui, 26.0));
            return;
        }
        self.buttons.page = self.buttons.page.min(view.pages.len().saturating_sub(1));
        // In a narrow window the buttons make room for the list.
        let cell = vec2(
            if ui.available_width() < 700.0 {
                76.0
            } else {
                92.0
            },
            88.0,
        );
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.vertical(|ui| {
                ui.set_width(grid_size(cell).x + 2.0 * EDGE);
                self.device(ui, &view, cell, &mut changes);
                self.page_tabs(ui, &view, &mut changes);
                if let Some(page) = view.pages.get(self.buttons.page) {
                    fixed::controls(ui, page, &mut changes);
                }
            });
            ui.vertical(|ui| self.offers(ui, &view, &mut changes));
        });
        self.ghost(ui);
        for change in changes {
            let page = (change == Change::AddPage).then_some(view.pages.len());
            self.change_buttons(ui, change, page);
        }
    }

    /// Makes a change, and shows `page` after it if there is one to show.
    pub(super) fn change_buttons(&mut self, ui: &Ui, change: Change, page: Option<usize>) {
        let typed = matches!(&change, Change::Add { what, .. } | Change::AddAt { what, .. }
            if deck::web_page(&self.buttons.address).as_ref() == Ok(what));
        match self.control.shared.deck.change(change) {
            Ok(()) => {
                self.buttons.selected = None;
                if typed {
                    self.buttons.address.clear();
                }
                self.buttons.refused = None;
                self.buttons.page = page.unwrap_or(self.buttons.page);
            }
            Err(why) => {
                let now = ui.input(|input| input.time);
                self.buttons.refused = Some((why.says(), now));
            }
        }
        ui.ctx().request_repaint();
    }

    /// A page as the device shows it.
    fn device(&mut self, ui: &mut Ui, view: &View, cell: Vec2, changes: &mut Vec<Change>) {
        let Some(page) = view.pages.get(self.buttons.page) else {
            return;
        };
        let (frame, _) =
            ui.allocate_exact_size(grid_size(cell) + Vec2::splat(2.0 * EDGE), Sense::hover());
        ui.painter().rect(
            frame,
            26.0,
            Color32::BLACK,
            Stroke::new(3.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
        let origin = frame.min + Vec2::splat(EDGE);
        if let Some(grid) = page.grid {
            return self.fixed_device(ui, view, page, frame.shrink(EDGE), grid, changes);
        }
        self.buttons.selected = None;
        let forms: Vec<_> = page.buttons.iter().map(|button| button.form).collect();
        let places = places(&forms);
        let cell = automatic_cell(cell, &places);
        let rects: Vec<_> = places
            .into_iter()
            .zip(&forms)
            .map(|(place, form)| tile_rect(origin, place, *form, cell))
            .collect();
        for slot in free_slots(&forms) {
            let rect = tile_rect(origin, slot, Form::Button, cell);
            ui.painter().rect_stroke(
                rect,
                12.0,
                Stroke::new(1.0, mix(CANVAS, BORDER_STRONG, 60)),
                StrokeKind::Inside,
            );
        }
        for (at, (button, rect)) in page.buttons.iter().zip(&rects).enumerate() {
            let response = self.tile(ui, button, *rect);
            self.menu(&response, view, page, at, changes);
        }
        let pointer = ui.input(|input| input.pointer.interact_pos());
        let over = pointer.filter(|p| frame.contains(*p));
        if let (Some(over), true) = (over, DragAndDrop::has_payload_of_type::<Dragged>(ui.ctx())) {
            let at = drop_at(over, &rects);
            mark(ui, at, &rects, origin, cell);
            if let Some(dragged) = ui
                .input(|input| input.pointer.any_released())
                .then(|| DragAndDrop::take_payload::<Dragged>(ui.ctx()))
                .flatten()
            {
                changes.push(dropped(&dragged, page, at));
            }
        }
    }

    fn tile(&mut self, ui: &mut Ui, button: &ButtonView, rect: Rect) -> Response {
        let id = ui.id().with(("button", button.id));
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let name = button.name.shown();
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
        response.dnd_set_drag_payload(Dragged::Button(button.id, button.name.clone(), button.form));
        let hover = ui
            .ctx()
            .animate_bool_with_time(id.with("hover"), response.hovered(), 0.12);
        let gone = button.now.look == Look::Gone;
        // On its own, so that nothing after it moves down.
        {
            let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
            if response.dragged() || gone {
                ui.set_opacity(0.45);
            }
            ui.painter().rect_filled(
                rect,
                12.0,
                SURFACE_RAISED.lerp_to_gamma(SURFACE_HOVER, hover),
            );
            let narrow = rect.width() < 58.0;
            let short = rect.height() < 82.0;
            let icon = if narrow {
                Rect::from_center_size(rect.center(), Vec2::splat(22.0))
            } else if short {
                Rect::from_min_size(rect.min + vec2(9.0, 6.0), Vec2::splat(20.0))
            } else {
                Rect::from_min_size(rect.min + vec2(11.0, 11.0), Vec2::splat(26.0))
            };
            self.button_picture(ui, icon, button.picture.as_ref(), &button.symbol);
            if !narrow {
                let galley = if short {
                    clipped(
                        ui,
                        name,
                        FontId::new(11.0, medium()),
                        rect.width() - 18.0,
                        1,
                    )
                } else {
                    name_of(ui, name, rect.width() - 20.0)
                };
                let at = pos2(rect.left() + 11.0, rect.bottom() - 9.0 - galley.size().y);
                ui.painter().galley(at, galley, TEXT);
            }
        }
        widgets::focus_ring(ui, &response, rect, 12.0);
        let says = button.now.says.as_ref().filter(|_| gone);
        response
            .on_hover_text(says.unwrap_or(&button.does).shown())
            .on_hover_cursor(CursorIcon::Grab)
    }

    /// Name, picture, place, and away with it.
    fn menu(
        &mut self,
        tile: &Response,
        view: &View,
        page: &PageView,
        at: usize,
        changes: &mut Vec<Change>,
    ) {
        let button = &page.buttons[at];
        let id = button.id;
        let popup = egui::Popup::menu(tile)
            .gap(4.0)
            // No stop for Tab itself.
            .sense(Sense::CLICK)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let shown = popup.show(|ui| {
            ui.set_width(228.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            if self.buttons.naming.as_ref().is_none_or(|(of, _)| *of != id) {
                self.buttons.naming = Some((id, button.name.shown()));
            }
            widgets::wrapped(ui, tr("Name"), muted);
            if let Some((_, name)) = &mut self.buttons.naming {
                let field = egui::TextEdit::singleline(name)
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(f32::INFINITY)
                    .char_limit(40);
                let field = ui.add(field);
                widgets::automation_id_as(&field, "button-name", tr("Name"));
                if field.lost_focus() && *name != button.name.shown() {
                    let name = Some(name.clone()).filter(|name| !name.trim().is_empty());
                    changes.push(Change::Name { button: id, name });
                }
            }
            widgets::wrapped(ui, tr("Picture"), muted);
            if let Some(picture) = pictures(ui, button) {
                changes.push(Change::Picture {
                    button: id,
                    picture,
                });
            }
            ui.separator();
            if let Some(grid) = page.grid {
                fixed::move_menu(ui, page, grid, button, changes);
            }
            let last = page.buttons.len() - 1;
            let mut to = |ui: &mut Ui, label: &str, page: u32, at: usize| {
                if item(ui, label) {
                    changes.push(Change::Move {
                        button: id,
                        page,
                        at,
                    });
                    ui.close();
                }
            };
            if page.grid.is_none() && at > 0 {
                to(ui, tr("Move back"), page.id, at - 1);
            }
            if page.grid.is_none() && at < last {
                to(ui, tr("Move on"), page.id, at + 1);
            }
            for (n, other) in view.pages.iter().enumerate() {
                if other.id != page.id {
                    let label = trf("Move to page {number}", &[("number", &number(n))]);
                    to(ui, &label, other.id, other.buttons.len());
                }
            }
            if item(ui, tr("Remove")) {
                changes.push(Change::Remove { button: id });
                ui.close();
            }
        });
        if shown.is_none()
            && self
                .buttons
                .naming
                .as_ref()
                .is_some_and(|(of, _)| *of == id)
        {
            self.buttons.naming = None;
        }
    }

    fn page_tabs(&mut self, ui: &mut Ui, view: &View, changes: &mut Vec<Change>) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for n in 0..view.pages.len() {
                let label = trf("Page {number}", &[("number", &number(n))]);
                let tab = widgets::chip(ui, self.buttons.page == n, &label);
                // Something dragged waits over a page to open it.
                if tab.clicked() || tab.contains_pointer() && DragAndDrop::has_any_payload(ui.ctx())
                {
                    self.buttons.page = n;
                }
            }
            if widgets::icon_button(ui, Icon::Plus, tr("Add a page")).clicked() {
                changes.push(Change::AddPage);
            }
            if view.pages.len() > 1
                && widgets::icon_button(ui, Icon::Cross, tr("Remove this page")).clicked()
            {
                changes.push(Change::RemovePage {
                    page: view.pages[self.buttons.page].id,
                });
            }
        });
        let now = ui.input(|input| input.time);
        if let Some((why, since)) = &self.buttons.refused {
            if now - since < TELLS {
                widgets::wrapped(ui, &why.shown(), |text| muted(text).color(WARNING));
            } else {
                self.buttons.refused = None;
            }
        }
    }

    // ── What can be added ───────────────────────────────────────────────────

    fn offers(&mut self, ui: &mut Ui, view: &View, changes: &mut Vec<Change>) {
        let Some(page) = view.pages.get(self.buttons.page) else {
            return;
        };
        let tabs = [
            (Tab::Programs, tr("Programs")),
            (Tab::Sound, tr("Sound")),
            (Tab::Shortcuts, tr("Shortcuts")),
            (Tab::More, tr("More")),
        ];
        if widgets::segmented(ui, "offers", &mut self.buttons.tab, &tabs) {
            self.buttons.hears_keys = false;
        }
        let selected = self.buttons.selected.and_then(|(id, grid, slot)| {
            (id == page.id && page.grid == Some(grid)).then_some(slot)
        });
        let hint = if page.grid.is_some() {
            tr("Drag to a slot, or select an empty slot and choose a button.")
        } else {
            tr("Drag one onto the page, or click it.")
        };
        widgets::wrapped(ui, hint, muted);
        let mut add = |what: Do| {
            changes.push(match selected {
                Some(slot) => Change::AddAt {
                    page: page.id,
                    slot,
                    what,
                },
                None => Change::Add {
                    page: page.id,
                    at: usize::MAX,
                    what,
                },
            });
        };
        let groups: Vec<_> = view
            .groups
            .iter()
            .filter(|group| Tab::of(group) == self.buttons.tab)
            .collect();
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.buttons.tab == Tab::More {
                self.web_page(ui, &mut add);
                widgets::rule(ui);
                self.own_shortcut(ui, &mut add);
                widgets::rule(ui);
                self.obs_row(ui);
            }
            let offers = groups.iter().flat_map(|group| &group.offers);
            for (n, offer) in offers.enumerate() {
                if n > 0 || self.buttons.tab == Tab::More {
                    widgets::rule(ui);
                }
                let name = &offer.face.name;
                let does = deck::does(&offer.what, name, i18n::active()).shown();
                let row = self.row(ui, &offer.face, &does, Icon::Plus);
                row.dnd_set_drag_payload(Dragged::New(offer.what.clone(), name.clone()));
                if row.clicked() {
                    add(offer.what.clone());
                }
            }
            if groups.iter().any(|group| group.searching) {
                ui.add_space(14.0);
                ui.vertical_centered(|ui| widgets::spinner(ui, 20.0));
                ui.add_space(14.0);
            }
        });
        ui.add_space(GAP);
    }

    fn obs_row(&mut self, ui: &mut Ui) {
        let does = match self.control.shared.deck.obs.seen().stage {
            Stage::Connected => tr("Connected"),
            Stage::Silent => tr("OBS is closed"),
            _ => tr("Scenes, recording, going live. Takes three steps"),
        };
        let face = Face::new("record", Words::Name("OBS".into()));
        if self.row(ui, &face, does, Icon::Forward).clicked() {
            self.page = Page::Obs;
        }
    }

    /// Something to pick, with what it does under its name.
    fn row(&mut self, ui: &mut Ui, face: &Face, does: &str, end: Icon) -> Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click_and_drag());
        let name = face.name.shown();
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
        if ui.is_rect_visible(rect) {
            let hover = ui.ctx().animate_bool_with_time(
                response.id.with("hover"),
                response.hovered(),
                0.12,
            );
            ui.painter().rect_filled(
                rect.expand2(vec2(10.0, -4.0)),
                9.0,
                SURFACE.lerp_to_gamma(SURFACE_RAISED, hover),
            );
            let middle = rect.center().y;
            let icon = Rect::from_center_size(pos2(rect.left() + 17.0, middle), Vec2::splat(30.0));
            self.button_picture(ui, icon, face.picture.as_ref(), face.symbol);
            let left = rect.left() + 48.0;
            let width = rect.right() - 34.0 - left;
            let name = clipped(ui, name, FontId::new(BODY, medium()), width, 1);
            let does = clipped(ui, does.into(), FontId::proportional(SMALL), width, 1);
            let top = middle - (name.size().y + does.size().y + 2.0) / 2.0;
            let second = top + name.size().y + 2.0;
            ui.painter().galley(pos2(left, top), name, TEXT);
            ui.painter().galley(pos2(left, second), does, TEXT_MUTED);
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(rect.right() - 10.0, middle), Vec2::splat(15.0)),
                end,
                TEXT_MUTED.lerp_to_gamma(TEXT, hover),
            );
            widgets::focus_ring(ui, &response, rect.expand2(vec2(8.0, -5.0)), 9.0);
        }
        response.on_hover_cursor(CursorIcon::PointingHand)
    }

    fn web_page(&mut self, ui: &mut Ui, add: &mut impl FnMut(Do)) {
        own_row(
            ui,
            Icon::Globe,
            tr("Web page"),
            tr("Opens it in your browser"),
        );
        ui.horizontal(|ui| {
            let room = ui.available_width() - widgets::button_width(ui, None, tr("Add")) - 10.0;
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.buttons.address)
                    .hint_text(RichText::new("example.com").color(TEXT_FAINT))
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(room - 20.0),
            );
            widgets::automation_id_as(&field, "web-address", tr("Address"));
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if widgets::button(ui, Tone::Secondary, None, tr("Add")).clicked() || entered {
                match deck::web_page(&self.buttons.address) {
                    Ok(what) => add(what),
                    Err(why) => {
                        let now = ui.input(|input| input.time);
                        self.buttons.refused = Some((why, now));
                    }
                }
            }
        });
        ui.add_space(14.0);
    }

    fn own_shortcut(&mut self, ui: &mut Ui, add: &mut impl FnMut(Do)) {
        own_row(
            ui,
            Icon::Keys,
            tr("Shortcut of your own"),
            tr("Presses the keys you choose"),
        );
        let label = if self.buttons.hears_keys {
            tr("Press the keys now")
        } else {
            tr("Choose the keys")
        };
        let button = widgets::button(ui, Tone::Secondary, Some(Icon::Keys), label);
        ui.add_space(14.0);
        if button.clicked() {
            self.buttons.hears_keys = !self.buttons.hears_keys;
            // The key that pressed this button isn't the shortcut.
            return;
        }
        if !self.buttons.hears_keys {
            return;
        }
        if button.clicked_elsewhere() {
            self.buttons.hears_keys = false;
            return;
        }
        // None of them does anything else meanwhile.
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                button.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let Some(keys) = ui.input_mut(|input| pressed_keys(&mut input.events, input.modifiers))
        else {
            return;
        };
        self.buttons.hears_keys = false;
        match deck::shortcut(&keys) {
            Ok(what) => add(what),
            Err(why) => {
                let now = ui.input(|input| input.time);
                self.buttons.refused = Some((why, now));
            }
        }
    }

    // ── Pictures ────────────────────────────────────────────────────────────

    /// The program's own picture, or the drawing for `symbol`.
    fn button_picture(
        &mut self,
        ui: &Ui,
        rect: Rect,
        picture: Option<&Arc<Picture>>,
        symbol: &str,
    ) {
        let device = renderer::devices();
        if self.buttons.pictures_on != device {
            self.buttons.pictures_on = device;
            self.buttons.pictures.clear();
        }
        let texture = picture.and_then(|picture| {
            let known = self.buttons.pictures.entry(picture.id.clone());
            let new = || {
                let image = read_png(&picture.png)?;
                let name = format!("deck-{}", picture.id);
                Some(ui.ctx().load_texture(name, image, Default::default()))
            };
            known.or_insert_with(new).as_ref()
        });
        match texture {
            Some(texture) => {
                let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                ui.painter()
                    .image(texture.id(), rect, whole, Color32::WHITE);
            }
            None => icons::paint(
                ui.painter(),
                rect.shrink(3.0),
                Icon::of_button(symbol),
                TEXT,
            ),
        }
    }

    /// The name of what is dragged, at the pointer.
    fn ghost(&self, ui: &Ui) {
        let (Some(dragged), Some(at)) = (
            DragAndDrop::payload::<Dragged>(ui.ctx()),
            ui.input(|input| input.pointer.interact_pos()),
        ) else {
            return;
        };
        let (Dragged::New(_, name) | Dragged::Button(_, name, _)) = &*dragged;
        let layer = egui::LayerId::new(egui::Order::Tooltip, ui.id().with("dragged"));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        egui::Area::new(layer.id)
            .order(layer.order)
            .interactable(false)
            .fixed_pos(at + vec2(12.0, 10.0))
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(SURFACE_HOVER)
                    .stroke(Stroke::new(1.0, ACCENT))
                    .corner_radius(10.0)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| ui.label(strong(name.shown())));
            });
    }
}

fn subtitle(view: &View) -> &'static str {
    if view.on_a_device {
        tr("They change on your phone or tablet as you change them here.")
    } else {
        tr("Your phone or tablet shows them when it connects.")
    }
}

fn number(n: usize) -> String {
    (n + 1).to_string()
}

fn item(ui: &mut Ui, label: &str) -> bool {
    let width = ui.available_width();
    let item = egui::Button::selectable(false, label).min_size(vec2(width, 30.0));
    let item = widgets::menu_item(ui, item);
    widgets::automation_id(&item, label);
    item.clicked()
}

/// The head of a row that needs an answer.
fn own_row(ui: &mut Ui, icon: Icon, name: &str, does: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        // The same columns as in the rows that need none.
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(vec2(48.0, 30.0), Sense::hover());
        let middle = pos2(rect.left() + 17.0, rect.center().y);
        let picture = Rect::from_center_size(middle, Vec2::splat(24.0));
        icons::paint(ui.painter(), picture, icon, TEXT);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            widgets::wrapped(ui, name, strong);
            widgets::wrapped(ui, does, muted);
        });
    });
    ui.add_space(8.0);
}

/// The drawings, and the program's own picture first. `Some(None)` is that
/// one.
fn pictures(ui: &mut Ui, button: &ButtonView) -> Option<Option<String>> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(4.0);
        for symbol in SYMBOLS {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
            let chosen = button.picture.is_none() && button.symbol == symbol;
            response.widget_info(|| {
                let name = symbol_name(symbol).shown();
                WidgetInfo::selected(WidgetType::RadioButton, true, chosen, name)
            });
            if chosen || response.hovered() {
                ui.painter().rect_filled(rect, 7.0, SURFACE_HOVER);
            }
            let color = if chosen { ACCENT } else { TEXT };
            icons::paint(
                ui.painter(),
                rect.shrink(7.0),
                Icon::of_button(symbol),
                color,
            );
            widgets::focus_ring(ui, &response, rect, 7.0);
            if response.clicked() {
                picked = Some(Some(symbol.to_string()));
            }
        }
    });
    if widgets::quiet_link(ui, tr("Use its own picture")).clicked() {
        picked = Some(None);
    }
    picked
}

/// A button's name. What tells two shortcuts apart is at the end, so a long
/// name gets smaller before it is cut, and "…" says that it was.
fn name_of(ui: &Ui, name: String, width: f32) -> Arc<egui::Galley> {
    if name.chars().any(i18n::bidi::is_arabic) {
        let text = widgets::fit_line(ui, &name, width, &|text| RichText::new(text).size(SMALL));
        return clipped(ui, text, FontId::new(SMALL, medium()), width, 1);
    }
    let with = |size, rows| clipped(ui, name.clone(), FontId::new(size, medium()), width, rows);
    let sizes = [(SMALL, 2), (11.0, 2), (10.0, 3)].map(|(size, rows)| with(size, rows));
    let [_, _, smallest] = &sizes;
    let fits = sizes.iter().find(|galley| !galley.elided);
    Arc::clone(fits.unwrap_or(smallest))
}

fn clipped(ui: &Ui, text: String, font: FontId, width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, Color32::PLACEHOLDER);
    job.wrap = egui::text::TextWrapping {
        break_anywhere: rows == 1,
        max_rows: rows,
        ..egui::text::TextWrapping::truncate_at_width(width.max(1.0))
    };
    ui.painter().layout_job(job)
}

fn read_png(png: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let rgba = info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight;
    let size = [info.width as usize, info.height as usize];
    rgba.then(|| egui::ColorImage::from_rgba_unmultiplied(size, &pixels[..info.buffer_size()]))
}

// ── Where things are ────────────────────────────────────────────────────────

/// Row and column.
type Place = (usize, usize);

/// Where each button of a page is: one after the other, and one that doesn't
/// fit beside the last starts the next row. The device counts the same.
fn places(forms: &[Form]) -> Vec<Place> {
    Grid::sequential(forms.iter().map(|form| form.width()))
        .map(|slot| (slot / COLUMNS, slot % COLUMNS))
        .collect()
}

/// Switching a dense fixed page back to automatic can take more than
/// four rows, especially with several volume controls. Keep every row
/// visible inside the same frame without shrinking a normal page.
fn automatic_cell(mut cell: Vec2, places: &[Place]) -> Vec2 {
    let rows = places.last().map_or(0, |(row, _)| row + 1);
    if rows > ROWS {
        cell.y = (grid_size(cell).y + BETWEEN) / rows as f32 - BETWEEN;
    }
    cell
}

fn free_slots(forms: &[Form]) -> impl Iterator<Item = Place> {
    let used = places(forms).last().map_or(0, |(row, column)| {
        row * COLUMNS + column + forms.last().map_or(0, |form| form.width())
    });
    (used..ROWS * COLUMNS).map(|slot| (slot / COLUMNS, slot % COLUMNS))
}

fn grid_size(cell: Vec2) -> Vec2 {
    vec2(
        COLUMNS as f32 * (cell.x + BETWEEN) - BETWEEN,
        ROWS as f32 * (cell.y + BETWEEN) - BETWEEN,
    )
}

fn tile_rect(origin: Pos2, (row, column): Place, form: Form, cell: Vec2) -> Rect {
    let step = cell + Vec2::splat(BETWEEN);
    let min = origin + vec2(column as f32 * step.x, row as f32 * step.y);
    Rect::from_min_size(min, vec2(form.width() as f32 * step.x - BETWEEN, cell.y))
}

/// Before which button something lands: the pointer's side of the one under
/// it, or the end.
fn drop_at(pointer: Pos2, rects: &[Rect]) -> usize {
    rects
        .iter()
        .position(|rect| rect.expand(BETWEEN / 2.0).contains(pointer))
        .map_or(rects.len(), |at| {
            at + usize::from(pointer.x > rects[at].center().x)
        })
}

fn mark(ui: &Ui, at: usize, rects: &[Rect], origin: Pos2, cell: Vec2) {
    let (x, y) = match (rects.get(at), rects.last()) {
        (Some(before), _) => (before.left() - BETWEEN / 2.0, before.y_range()),
        (None, Some(last)) => (last.right() + BETWEEN / 2.0, last.y_range()),
        (None, None) => (
            origin.x - BETWEEN / 2.0,
            egui::Rangef::new(origin.y, origin.y + cell.y),
        ),
    };
    ui.painter().vline(x, y, Stroke::new(3.0, ACCENT));
}

fn dropped(dragged: &Dragged, page: &PageView, at: usize) -> Change {
    match dragged {
        Dragged::New(what, _) => Change::Add {
            page: page.id,
            at,
            what: what.clone(),
        },
        Dragged::Button(button, ..) => {
            // It is taken out first, so what is behind it moves up.
            let from = page.buttons.iter().position(|b| b.id == *button);
            Change::Move {
                button: *button,
                page: page.id,
                at: at - usize::from(from.is_some_and(|from| from < at)),
            }
        }
    }
}

/// The first key pressed, with what was held, in the words of
/// [`crate::deck::shortcut`]. Takes the keys, so nothing else hears them.
/// `now` is what is held now.
fn pressed_keys(events: &mut Vec<egui::Event>, now: egui::Modifiers) -> Option<serde_json::Value> {
    // Copy, cut and paste reach a window as what they do, without what was
    // held. In Windows, Shift with Delete and with Insert does it too.
    let does = |key: &str, with_shift: &str| {
        if now.command {
            (now, key.to_string())
        } else if now.shift {
            (now, with_shift.to_string())
        } else {
            (egui::Modifiers::COMMAND, key.to_string())
        }
    };
    let of = |event: &egui::Event| match event {
        egui::Event::Copy => Some(does("C", "C")),
        egui::Event::Cut => Some(does("X", "delete")),
        egui::Event::Paste(_) => Some(does("V", "insert")),
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => Some((*modifiers, key_name(*key))),
        _ => None,
    };
    let (held, key) = events.iter().find_map(of)?;
    events.retain(|event| of(event).is_none() && !matches!(event, egui::Event::Text(_)));
    let mac = cfg!(target_os = "macos");
    let mods: Vec<_> = [
        (held.ctrl || held.command && !mac, "ctrl"),
        (held.alt, "alt"),
        (held.shift, "shift"),
        (held.mac_cmd || held.command && mac, "cmd"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    Some(serde_json::json!({ "mods": mods, "key": key }))
}

fn key_name(key: Key) -> String {
    match key {
        Key::Enter => "enter".into(),
        Key::Escape => "esc".into(),
        Key::ArrowLeft => "left".into(),
        Key::ArrowRight => "right".into(),
        Key::ArrowUp => "up".into(),
        Key::ArrowDown => "down".into(),
        Key::PageUp => "page_up".into(),
        Key::PageDown => "page_down".into(),
        Key::Plus | Key::Equals => "plus".into(),
        Key::Minus => "minus".into(),
        // A character, or a name both sides spell alike.
        key => key.symbol_or_name().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_that_does_not_fit_starts_the_next_row() {
        use Form::{Button, Level, Player};
        let forms = [Level, Button, Player, Button, Button, Level];
        assert_eq!(
            places(&forms),
            [(0, 0), (0, 2), (1, 0), (2, 0), (2, 1), (3, 0)]
        );
        assert_eq!(free_slots(&forms).collect::<Vec<_>>(), [(3, 2)]);
        assert_eq!(free_slots(&[]).count(), 12);
    }

    #[test]
    fn six_sliders_fit_inside_the_device_after_switching_to_automatic() {
        let cell = vec2(76.0, 88.0);
        let places = places(&[Form::Level; 6]);
        let small = automatic_cell(cell, &places);
        let last = tile_rect(Pos2::ZERO, places[5], Form::Level, small);
        assert!((last.bottom() - grid_size(cell).y).abs() < 0.001);
        assert_eq!(automatic_cell(cell, &places[..4]), cell);
    }

    #[test]
    fn a_button_lands_where_the_pointer_is() {
        let cell = vec2(90.0, 80.0);
        let rects: Vec<_> = (0..3)
            .map(|column| tile_rect(Pos2::ZERO, (0, column), Form::Button, cell))
            .collect();
        assert_eq!(drop_at(pos2(10.0, 40.0), &rects), 0);
        assert_eq!(drop_at(pos2(80.0, 40.0), &rects), 1);
        assert_eq!(drop_at(pos2(280.0, 40.0), &rects), 3);
        assert_eq!(drop_at(pos2(10.0, 200.0), &rects), 3);
    }

    #[test]
    fn pressed_keys_become_a_shortcut() {
        let press = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let held = egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        let mut events = vec![press(Key::M, held), egui::Event::Text("m".into())];
        let keys = pressed_keys(&mut events, held).unwrap();
        assert_eq!(
            keys,
            serde_json::json!({ "mods": ["ctrl", "shift"], "key": "M" })
        );
        assert!(events.is_empty() && deck::shortcut(&keys).is_ok());
        let none = egui::Modifiers::NONE;
        for key in [Key::F5, Key::Home, Key::Space, Key::Tab, Key::Delete] {
            let keys = pressed_keys(&mut vec![press(key, none)], none).unwrap();
            assert!(deck::shortcut(&keys).is_ok(), "{keys}");
        }
        assert_eq!(pressed_keys(&mut Vec::new(), none), None);
    }

    /// "Paste without formatting" is not "Paste".
    #[test]
    fn what_was_held_with_copy_cut_and_paste_counts() {
        let command = egui::Modifiers::COMMAND;
        let main = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let paste = || egui::Event::Paste("words".into());
        // In the order the keys are asked for.
        let with = |held| {
            if main == "cmd" {
                vec![held, main]
            } else {
                vec![main, held]
            }
        };
        for (event, held, mods, key) in [
            (paste(), command, vec![main], "V"),
            (
                paste(),
                command | egui::Modifiers::SHIFT,
                with("shift"),
                "V",
            ),
            (
                egui::Event::Copy,
                command | egui::Modifiers::ALT,
                with("alt"),
                "C",
            ),
            (egui::Event::Cut, command, vec![main], "X"),
            (
                egui::Event::Cut,
                egui::Modifiers::SHIFT,
                vec!["shift"],
                "delete",
            ),
            // Let go again already.
            (egui::Event::Cut, egui::Modifiers::NONE, vec![main], "X"),
        ] {
            let keys = pressed_keys(&mut vec![event], held).unwrap();
            let wanted = serde_json::json!({ "mods": mods, "key": key });
            assert_eq!(keys, wanted);
        }
    }

    /// Every key of a long shortcut can be read on its button.
    #[test]
    fn a_long_shortcut_fits_and_a_cut_name_says_so() {
        let ctx = egui::Context::default();
        super::super::theme::install(&ctx, i18n::Lang::En);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            // As wide as in the smallest window.
            let name = |name: &str| name_of(ui, name.into(), 72.0);
            let size = |galley: &egui::Galley| galley.job.sections[0].format.font_id.size;
            assert_eq!(size(&name("Copy")), SMALL);
            for long in [
                "Ctrl + Option + ⇧ + ⌘ + M",
                "Ctrl + Alt + Shift + Backspace",
            ] {
                let galley = name(long);
                assert!(!galley.elided, "{long}");
                assert!(
                    galley.size().y <= 42.0,
                    "{long} is {} high",
                    galley.size().y
                );
            }
            assert!(name("A name that is far too long for any button, whatever its size").elided);
        });
        output.textures_delta.clear();
    }
}
