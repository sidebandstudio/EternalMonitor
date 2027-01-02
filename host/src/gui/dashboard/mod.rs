//! Optional Windows hardware window. No sampling happens before opt-in.
//! The window is independent of the video stream. Move it onto an extended
//! display like any other window, or leave a compact overlay on the PC.

#[cfg(windows)]
mod opacity;
mod position;
mod sensors;
mod view;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Ui};
use serde::{Deserialize, Serialize};

use super::theme::{muted, strong, ACCENT, CANVAS, WARNING};
use super::widgets::{self, Tone};
use super::Icon;
use crate::i18n::tr;
use crate::settings;

use sensors::{Sample, Sampler, Sources};
use view::{Preferences, View};

const TITLE: &str = "Hardware dashboard";

/// Separate from settings.json so installing a build without the feature
/// cannot lose the answer. Only preferences go to disk, never readings.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    enabled: bool,
    preferences: Preferences,
}

#[derive(PartialEq, Eq)]
enum Offer {
    Waiting,
    Showing,
    Done,
}

/// The UI sends only one request at a time. Dropping the sender ends the
/// worker even if it is waiting between samples. A slow provider cannot
/// hold up rendering, shutdown or a change of sources.
struct Worker {
    requests: Sender<Sources>,
    replies: Receiver<Sample>,
    pending: bool,
}

impl Worker {
    fn start(ctx: egui::Context) -> std::io::Result<Self> {
        let (requests, commands) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        std::thread::Builder::new()
            .name("hardware readings".into())
            .spawn(move || {
                let mut sampler = Sampler::default();
                while let Ok(sources) = commands.recv() {
                    if results.send(sampler.sample(sources)).is_err() {
                        break;
                    }
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            })?;
        Ok(Self {
            requests,
            replies,
            pending: false,
        })
    }
}

pub(super) struct Dashboard {
    path: Option<PathBuf>,
    saved: Saved,
    offer: Offer,
    dirty: Option<Instant>,
    save_failed: bool,
    view: View,
    worker: Option<Worker>,
    sample: Sample,
    next: Instant,
    last_overlay: Option<bool>,
    window_size: Option<egui::Vec2>,
    #[cfg(windows)]
    opacity: opacity::Opacity,
    #[cfg(windows)]
    placement: position::Placement,
}

impl Dashboard {
    pub(super) fn load() -> Self {
        Self::from_path(settings::app_data_dir().map(|dir| dir.join("hardware-dashboard.json")))
    }

    fn from_path(path: Option<PathBuf>) -> Self {
        let mut saved = Saved::default();
        let mut offer = Offer::Done;
        if let Some(file) = &path {
            match std::fs::read(file) {
                Ok(bytes) => saved = serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => offer = Offer::Waiting,
                Err(_) => {}
            }
        }
        saved.preferences.sanitize();
        Self {
            path,
            saved,
            offer,
            dirty: None,
            save_failed: false,
            view: View::default(),
            worker: None,
            sample: Sample::default(),
            next: Instant::now(),
            last_overlay: None,
            window_size: None,
            #[cfg(windows)]
            opacity: opacity::Opacity::default(),
            #[cfg(windows)]
            placement: position::Placement::default(),
        }
    }

    fn persist(&mut self) {
        self.dirty = None;
        self.save_failed = !self.path.as_ref().is_some_and(|path| {
            let Ok(json) = serde_json::to_string_pretty(&self.saved) else {
                return false;
            };
            if let Some(parent) = path.parent() {
                if std::fs::create_dir_all(parent).is_err() {
                    return false;
                }
            }
            settings::replace_file(path, &json).is_ok()
        });
    }

    fn offer_once(&mut self, can_offer: bool) {
        if !can_offer && self.offer == Offer::Showing {
            // A disconnect or a more important card ends this invitation.
            // It has already been counted, so it must not come back later.
            self.offer = Offer::Done;
        }
        if can_offer && self.offer == Offer::Waiting {
            // Count the offer when shown. Closing the host before choosing
            // is still a dismissal, with all readings off.
            self.offer = Offer::Showing;
            self.persist();
        }
    }

    fn reset_readings(&mut self) {
        self.worker = None;
        self.sample = Sample::default();
        self.view = View::default();
        self.next = Instant::now();
    }

    fn choose(&mut self, enabled: bool) {
        self.offer = Offer::Done;
        self.saved.enabled = enabled;
        if !enabled {
            self.last_overlay = None;
            #[cfg(windows)]
            {
                self.opacity.reset();
                self.placement = position::Placement::default();
            }
            self.reset_readings();
        }
        self.persist();
    }

    /// Only the invitation, not the permanent switch, counts as a notice.
    pub(super) fn home(&mut self, ui: &mut Ui, can_offer: bool) -> bool {
        let visible = !super::star_ask::out_of_sight(ui.ctx()) && ui.is_visible();
        self.offer_once(can_offer && visible);
        self.offer == Offer::Showing || self.save_failed
    }

    /// Occupy the same slot as the tour and start-up question. Return true
    /// on the frame it is answered so Home protects the controls below.
    pub(super) fn question(&mut self, ui: &mut Ui) -> bool {
        if self.offer != Offer::Showing {
            return false;
        }
        super::home::raised_card(ui, "hardware-offer", |ui| {
            let open = tr("Open dashboard");
            let decline = tr("No thanks");
            let width = widgets::button_width(ui, Some(Icon::Activity), open)
                + widgets::button_width(ui, None, decline)
                + 7.0;
            super::home::split(
                ui,
                width,
                |ui| {
                    widgets::wrapped(ui, tr(TITLE), strong);
                    widgets::wrapped(ui, tr("See CPU and memory use in a window or overlay. Move it to your second screen."), muted);
                },
                |ui| {
                    if widgets::button(ui, Tone::Primary, Some(Icon::Activity), open).clicked() {
                        self.choose(true);
                    }
                    if widgets::button(ui, Tone::Ghost, None, decline).clicked() {
                        self.choose(false);
                    }
                },
            );
        });
        ui.add_space(12.0);
        self.offer != Offer::Showing
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, busy: bool) {
        // An active overlay must always have an escape even during setup.
        if self.saved.enabled || (!busy && self.offer != Offer::Showing) {
            ui.add_space(10.0);
            widgets::list_card().show(ui, |ui| {
                let title = tr(TITLE);
                widgets::icon_row(
                    ui,
                    Icon::Activity,
                    ACCENT,
                    title,
                    "",
                    widgets::SWITCH.x,
                    |ui| {
                        if widgets::switch(ui, self.saved.enabled, title).clicked() {
                            self.choose(!self.saved.enabled);
                        }
                    },
                );
                if self.saved.enabled && self.saved.preferences.overlay {
                    ui.horizontal_wrapped(|ui| {
                        if self.saved.preferences.locked
                            && widgets::button(
                                ui,
                                Tone::Secondary,
                                Some(Icon::Lock),
                                tr("Unlock overlay"),
                            )
                            .clicked()
                        {
                            self.saved.preferences.locked = false;
                            self.persist();
                        }
                        if widgets::button(
                            ui,
                            Tone::Secondary,
                            Some(Icon::Display),
                            tr("Restore dashboard window"),
                        )
                        .clicked()
                        {
                            self.saved.preferences.overlay = false;
                            self.saved.preferences.locked = false;
                            self.persist();
                        }
                    });
                    ui.add_space(10.0);
                }
            });
        }
        if self.save_failed {
            widgets::row_note(ui, tr("Could not save dashboard settings."), WARNING);
        }
    }

    fn sample(&mut self, now: Instant, ctx: &egui::Context) {
        let prefs = &self.saved.preferences;
        if self.worker.is_none() && now >= self.next {
            self.worker = Worker::start(ctx.clone()).ok();
            if self.worker.is_none() {
                self.unavailable(now);
                return;
            }
        }
        let Some(worker) = &mut self.worker else {
            return;
        };
        match worker.replies.try_recv() {
            Ok(reply) => {
                worker.pending = false;
                self.view.ingest(&reply);
                self.sample = reply;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return self.unavailable(now),
        }
        if !worker.pending && now >= self.next {
            if worker.requests.send(prefs.sources).is_err() {
                return self.unavailable(now);
            }
            worker.pending = true;
            self.next = now + Duration::from_millis(prefs.interval_ms);
        }
        // Other repaints (including the host's 200 ms tick) must not push
        // the deadline back. A pending worker wakes the UI when it replies.
        if self.next > now {
            ctx.request_repaint_after(self.next - now);
        }
    }

    fn unavailable(&mut self, now: Instant) {
        self.reset_readings();
        self.sample.warnings.push(sensors::Warning::Unavailable);
        self.next = now + Duration::from_secs(5);
    }

    pub(super) fn window(&mut self, ctx: &egui::Context) {
        if !self.saved.enabled {
            return;
        }
        let now = Instant::now();
        self.sample(now, ctx);
        let before = self.saved.preferences.clone();
        let viewport = egui::ViewportId::from_hash_of("hardware-dashboard");
        let mut spec = window_spec(&before);
        if !before.overlay {
            if let Some(size) = self.window_size {
                spec = spec.with_inner_size(size);
            }
        }
        let resize = transition_size(self.last_overlay, &before, &spec);
        self.last_overlay = Some(before.overlay);
        let close = ctx.show_viewport_immediate(viewport, spec, |ui, _| {
            if ui.input(|input| input.viewport().close_requested()) {
                return true;
            }
            if let Some(size) = resize {
                // The builder changes size before it changes decorations.
                // Reapply the client size once with the final frame in place.
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
            #[cfg(windows)]
            self.placement.update(ui, &mut self.saved.preferences);
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    // Transform this viewport's content and hit testing together.
                    // Global zoom would resize the main window too.
                    let layer =
                        egui::LayerId::new(ui.layer_id().order, ui.id().with("hardware-content"));
                    ui.ctx().set_sublayer(ui.layer_id(), layer);
                    let scale = if before.overlay { before.scale } else { 1.0 };
                    let transform = egui::emath::TSTransform::from_scaling(scale);
                    ui.ctx().set_transform_layer(layer, transform);
                    let rect = transform.inverse() * ui.max_rect();
                    let mut body =
                        ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(rect));
                    body.set_clip_rect(rect);
                    // On Windows the compositor applies opacity to the whole
                    // viewport. Fading the paint as well would dim it twice.
                    #[cfg(not(windows))]
                    if before.overlay {
                        body.set_opacity(before.opacity);
                    }
                    body.painter().rect_filled(rect, 0, CANVAS);
                    self.view
                        .show(&mut body, &mut self.saved.preferences, &self.sample);
                    if !before.overlay && self.saved.preferences.overlay {
                        self.window_size = Some(ui.max_rect().size());
                    }
                });
            false
        });
        if close {
            self.choose(false);
            return;
        }
        #[cfg(windows)]
        self.opacity.apply(&before);
        if before != self.saved.preferences {
            // Unchanged layouts were already checked on load or after an edit.
            self.saved.preferences.sanitize();
            if before.sources != self.saved.preferences.sources {
                self.reset_readings();
            } else if before.interval_ms != self.saved.preferences.interval_ms {
                self.next = now;
            }
            self.dirty = Some(now);
            ctx.request_repaint();
        }
        if self
            .dirty
            .is_some_and(|then| now.duration_since(then) >= Duration::from_millis(500))
        {
            self.persist();
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.worker = None;
        if self.dirty.is_some() {
            self.persist();
        }
    }
}

fn transition_size(
    last_overlay: Option<bool>,
    prefs: &Preferences,
    spec: &egui::ViewportBuilder,
) -> Option<egui::Vec2> {
    spec.inner_size
        .filter(|_| last_overlay.is_some_and(|last| last != prefs.overlay))
}

fn window_title() -> String {
    format!("EternalMonitor — {}", tr(TITLE))
}

fn window_spec(prefs: &Preferences) -> egui::ViewportBuilder {
    let base = egui::ViewportBuilder::default()
        .with_title(window_title())
        .with_active(false)
        .with_transparent(true)
        .with_mouse_passthrough(prefs.overlay && prefs.locked)
        .with_decorations(!prefs.overlay)
        .with_resizable(true);
    if prefs.overlay {
        base.with_always_on_top()
            .with_inner_size(prefs.overlay_size() * prefs.scale)
            .with_min_inner_size(vec2(260.0, 100.0) * prefs.scale)
    } else {
        base.with_window_level(egui::WindowLevel::Normal)
            .with_inner_size([780.0, 540.0])
            .with_min_inner_size([380.0, 260.0])
    }
}

#[cfg(test)]
mod tests;
