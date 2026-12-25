//! The code that gets the app for an iPhone or iPad, drawn on an iPad with
//! the app's logo in it, and the choice between the finished app and the
//! Beta. The code that connects looks different and never stands beside it.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Painter, Rect, RichText, Sense, Ui, Vec2,
    WidgetInfo, WidgetType,
};
use qrcode::{EcLevel, QrCode};

use super::theme::*;
use super::{desk, widgets};
use crate::i18n::tr;

/// Whether the finished app runs on an iPhone. Until then only its Beta does.
const IPHONE_IN_STORE: bool = false;

const IPAD: Vec2 = vec2(232.0, 308.0);
const TILE: f32 = 180.0;
/// Between the iPad and the choice, and between that and the words.
const GAPS: (f32, f32) = (12.0, 8.0);
const CHOICE: f32 = 32.0;

/// Where the app comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Store {
    AppStore,
    Beta,
}

impl Store {
    /// What goes with this `version` of the PC's app.
    pub(super) fn of(version: &str) -> Self {
        if crate::updates::is_beta(version) {
            Self::Beta
        } else {
            Self::AppStore
        }
    }

    /// Its app and its page. Neither is a secret.
    fn page(self) -> (&'static str, &'static str) {
        match self {
            Self::AppStore => ("App Store", "https://apps.apple.com/app/id6774838098"),
            Self::Beta => ("TestFlight", "https://testflight.apple.com/join/ppc9QfXc"),
        }
    }

    pub(super) fn has_iphone(self) -> bool {
        IPHONE_IN_STORE || self == Self::Beta
    }

    /// The logo hides some of it, so it says everything more than once.
    fn code(self) -> Option<QrCode> {
        QrCode::with_error_correction_level(self.page().1, EcLevel::H).ok()
    }
}

pub(super) struct StoreCode {
    pub(super) store: Store,
    codes: [Option<QrCode>; 2],
}

impl StoreCode {
    pub(super) fn new(store: Store) -> Self {
        Self {
            store,
            codes: [Store::AppStore.code(), Store::Beta.code()],
        }
    }

    /// The code on an iPad in `room`, the choice under it, and what the Beta
    /// is. Nothing moves when the user chooses. Where the code is.
    pub(super) fn with_choice(
        &mut self,
        ui: &mut Ui,
        room: Rect,
        shown: f32,
        grown: f32,
        logo: impl Fn(&Painter, Rect),
    ) -> Rect {
        let words = beta_words_height(ui, room.width());
        let under = GAPS.0 + CHOICE;
        let ipad = vec2(
            IPAD.x * grown,
            (IPAD.y * grown)
                .min(room.height() - under - GAPS.1 - words)
                .max(TILE * grown + 24.0),
        );
        let lowest = room.bottom() - words - GAPS.1 - under - ipad.y;
        let top = (room.center().y - (ipad.y + under) / 2.0)
            .min(lowest)
            .max(room.top());
        let ipad = Rect::from_min_size(pos2(room.center().x - ipad.x / 2.0, top), ipad);
        let tile = self.paint(ui, ipad, shown, logo);

        let options = [(Store::AppStore, "App Store"), (Store::Beta, tr("Beta"))];
        let width = widgets::segmented_width(ui, &options.map(|(_, label)| label));
        let choice = Rect::from_min_size(
            pos2(room.center().x - width / 2.0, ipad.bottom() + GAPS.0),
            vec2(width, CHOICE),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(choice), |ui| {
            widgets::segmented_of(
                ui,
                "store",
                &mut self.store,
                &options,
                Some(tr("Get the app")),
            )
        });
        let beta = self.beta(ui);
        if beta > 0.0 {
            let words = Rect::from_min_size(
                pos2(room.left(), choice.bottom() + GAPS.1),
                vec2(room.width(), words),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(words), |ui| {
                ui.multiply_opacity(beta);
                beta_words(ui);
            });
        }
        tile
    }

    /// The code of the chosen store on the drawn iPad `ipad`. Where the code
    /// is.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        ipad: Rect,
        shown: f32,
        logo: impl Fn(&Painter, Rect),
    ) -> Rect {
        let painter = ui.painter();
        desk::paint_frame(painter, ipad);
        let grown = (ipad.width() / IPAD.x).max(1.0);
        let side = TILE * grown;
        let name = (ipad.height() - side - 24.0).clamp(0.0, 36.0 * grown);
        let tile = Rect::from_center_size(ipad.center() - vec2(0.0, name / 2.0), vec2(side, side));
        painter.rect_filled(tile, 14.0, Color32::WHITE);
        // One goes before the other comes: two at once are neither.
        let beta = self.beta(ui);
        let (store, part) = if beta < 0.5 {
            (Store::AppStore, 1.0 - 2.0 * beta)
        } else {
            (Store::Beta, 2.0 * beta - 1.0)
        };
        if let Some(code) = &self.codes[store as usize] {
            let square = desk::paint_code(ui, painter, tile, code, shown * part);
            let hole = Rect::from_center_size(tile.center(), vec2(square, square) * 9.0);
            painter.rect_filled(hole, 0.0, Color32::WHITE);
            logo(painter, hole.shrink(square));
        }
        if name > 24.0 {
            painter.text(
                pos2(ipad.center().x, tile.bottom() + 28.0 * grown),
                Align2::CENTER_CENTER,
                store.page().0,
                FontId::new(15.0 * grown, semibold()),
                TEXT.gamma_multiply(part),
            );
        }
        let response = ui.interact(ipad, ui.id().with("app-code"), Sense::hover());
        let label = tr("Code for the app");
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, label));
        widgets::automation_id(&response, label);
        tile
    }

    /// How far the choice has gone from the App Store to the Beta.
    pub(super) fn beta(&self, ui: &Ui) -> f32 {
        ui.ctx().animate_bool_with_time(
            egui::Id::new("store-code-beta"),
            self.store == Store::Beta,
            widgets::moving(ui.ctx(), 0.18),
        )
    }
}

fn first_line(text: String) -> RichText {
    RichText::new(text).size(13.0).color(TEXT)
}

fn second_line(text: String) -> RichText {
    RichText::new(text).size(12.0).color(TEXT_MUTED)
}

type Style = fn(String) -> RichText;

fn lines() -> [(&'static str, Style); 2] {
    [
        (tr("New things first. It can still have bugs."), first_line),
        (
            tr("Opens TestFlight, Apple's free app for trying Betas."),
            second_line,
        ),
    ]
}

/// What the Beta is, in the middle of the room there is.
pub(super) fn beta_words(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.vertical_centered(|ui| {
        for (text, style) in lines() {
            widgets::wrapped(ui, text, style);
        }
    });
}

fn beta_words_height(ui: &Ui, width: f32) -> f32 {
    let height = |(text, style)| widgets::wrapped_galley(ui, text, width, style).size().y;
    lines().map(height).iter().sum::<f32>() + 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beta_starts_with_the_beta_of_the_app() {
        assert_eq!(Store::of("0.4.0"), Store::AppStore);
        assert_eq!(Store::of("0.4.0-beta.20261224.1"), Store::Beta);
        assert!(Store::Beta.has_iphone());
    }

    /// The smaller it is, the easier a camera reads it from a small window.
    #[test]
    fn the_codes_are_small_enough_to_scan() {
        for store in [Store::AppStore, Store::Beta] {
            let code = store.code().unwrap();
            assert!(code.width() <= 41, "{store:?}: {}", code.width());
        }
    }
}
