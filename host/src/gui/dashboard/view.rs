//! What the hardware window and its overlay draw. The window around it, the
//! readings and the file they are kept in belong to the parent module.

mod compact;
mod full;
mod options;
mod style;
#[cfg(test)]
mod tests;
mod tiles;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::i18n::{tr, trf};
use eframe::egui::Ui;
use serde::{Deserialize, Serialize};

use super::super::theme;
use super::sensors::{Reading, Sample, Sources};

pub(crate) const INTERVAL_MS: std::ops::RangeInclusive<u64> = 500..=5000;
pub(crate) const OPACITY: std::ops::RangeInclusive<f32> = 0.35..=1.0;
pub(crate) const SCALE: std::ops::RangeInclusive<f32> = 0.75..=2.0;

/// The longest trend there is to choose, and so what is kept of one.
const HISTORY: Duration = Duration::from_secs(5 * 60);
/// Longer without a sample than any refresh rate: the PC slept, or nothing
/// was read. The trend has a gap there.
const GAP: Duration = Duration::from_secs(12);
/// More than anyone looks at, and a limit for a damaged file.
const MOST_PICKS: usize = 200;

/// A reading someone chose. Its name is kept for when it is away.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pick {
    id: String,
    label: String,
    source: String,
}

/// Convert only for display and for editing limits. History, comparisons
/// and stored limits always use the unit the provider actually reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Temperature {
    #[default]
    Automatic,
    Celsius,
    Fahrenheit,
}

impl Temperature {
    fn unit(self, source: &str) -> &str {
        match (source.trim(), self) {
            ("°C" | "°F", Self::Celsius) => "°C",
            ("°C" | "°F", Self::Fahrenheit) => "°F",
            _ => source,
        }
    }

    fn display(self, source: &str, value: f64) -> f64 {
        match (source.trim(), self) {
            ("°C", Self::Fahrenheit) => value * 1.8 + 32.0,
            ("°F", Self::Celsius) => (value - 32.0) / 1.8,
            _ => value,
        }
    }

    fn to_source(self, source: &str, entered: f64) -> f64 {
        let raw = match (source.trim(), self) {
            ("°C", Self::Fahrenheit) => (entered - 32.0) / 1.8,
            ("°F", Self::Celsius) => entered * 1.8 + 32.0,
            _ => return entered,
        };
        // Keep equality at a threshold such as 37 °C / 98.6 °F.
        (raw * 1e9).round() / 1e9
    }
}

/// The active layout stays in the original fields so older choices survive
/// the upgrade. An inactive layout contains selections and styling only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct OverlayLayout {
    style: style::Style,
    readings: Option<Vec<Pick>>,
}

impl OverlayLayout {
    fn fresh(preset: style::Preset) -> Self {
        Self {
            style: style::Style {
                preset,
                ..Default::default()
            },
            readings: None,
        }
    }
}

fn tidy_picks(picks: &mut Option<Vec<Pick>>) {
    if let Some(picks) = picks {
        let mut seen = HashSet::new();
        picks.retain(|pick| !pick.id.is_empty() && seen.insert(pick.id.clone()));
        picks.truncate(MOST_PICKS);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub sources: Sources,
    pub interval_ms: u64,
    /// Compact and always on top, instead of the window.
    pub overlay: bool,
    /// Clicks go through the overlay. The window ignores it.
    pub locked: bool,
    pub opacity: f32,
    pub scale: f32,
    pub(super) position: super::position::Position,
    pub(super) last_position: Option<[i32; 2]>,
    pub graphs: bool,
    /// How far back the trends go.
    pub minutes: u64,
    pub(super) temperature: Temperature,
    /// The window's readings in their order. `None` chooses for them.
    pub window_readings: Option<Vec<Pick>>,
    /// The same for the overlay.
    pub overlay_readings: Option<Vec<Pick>>,
    pub(super) style: style::Style,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) other_presets: Vec<OverlayLayout>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            sources: Sources::default(),
            interval_ms: 1000,
            overlay: false,
            locked: false,
            opacity: 0.9,
            scale: 1.0,
            position: super::position::Position::default(),
            last_position: None,
            graphs: true,
            minutes: 1,
            temperature: Temperature::Automatic,
            window_readings: None,
            overlay_readings: None,
            style: style::Style::default(),
            other_presets: Vec::new(),
        }
    }
}

impl Preferences {
    /// Brings what a file or a control said back into range.
    pub(crate) fn sanitize(&mut self) {
        let within = |value: f32, range: std::ops::RangeInclusive<f32>, otherwise: f32| {
            if value.is_finite() {
                value.clamp(*range.start(), *range.end())
            } else {
                otherwise
            }
        };
        self.style.sanitize();
        let usual = Self::default();
        self.interval_ms = self
            .interval_ms
            .clamp(*INTERVAL_MS.start(), *INTERVAL_MS.end());
        self.opacity = within(self.opacity, OPACITY, usual.opacity);
        self.scale = within(self.scale, SCALE, usual.scale);
        self.minutes = if self.minutes > 1 { 5 } else { 1 };
        tidy_picks(&mut self.window_readings);
        tidy_picks(&mut self.overlay_readings);
        let mut saved = HashSet::new();
        self.other_presets.retain_mut(|layout| {
            if layout.style.preset == self.style.preset || !saved.insert(layout.style.preset) {
                return false;
            }
            layout.style.sanitize();
            tidy_picks(&mut layout.readings);
            true
        });
    }

    /// Keep the same permission choices, history and window position. Only
    /// replace the readings, their presentation and their visual limits.
    fn select_preset(&mut self, preset: style::Preset) {
        if self.style.preset == preset {
            return;
        }
        let next = self
            .other_presets
            .iter()
            .position(|item| item.style.preset == preset)
            .map(|at| self.other_presets.swap_remove(at))
            .unwrap_or_else(|| OverlayLayout::fresh(preset));
        self.other_presets.push(OverlayLayout {
            style: std::mem::replace(&mut self.style, next.style),
            readings: std::mem::replace(&mut self.overlay_readings, next.readings),
        });
    }

    fn reset_preset(&mut self) {
        self.style = OverlayLayout::fresh(self.style.preset).style;
        self.overlay_readings = None;
    }

    /// Everything as it was at first, but for what may be read and where the
    /// person is looking at it.
    fn reset(&mut self) {
        *self = Self {
            sources: self.sources,
            overlay: self.overlay,
            ..Self::default()
        };
    }

    fn picks(&self, overlay: bool) -> &Option<Vec<Pick>> {
        if overlay {
            &self.overlay_readings
        } else {
            &self.window_readings
        }
    }

    fn picks_mut(&mut self, overlay: bool) -> &mut Option<Vec<Pick>> {
        if overlay {
            &mut self.overlay_readings
        } else {
            &mut self.window_readings
        }
    }

    fn suggested(&self, sample: &Sample, overlay: bool) -> Vec<Pick> {
        if overlay {
            self.style.preset.picks(&sample.readings)
        } else {
            automatic(&sample.readings, false)
        }
    }

    fn span(&self) -> Duration {
        Duration::from_secs(self.minutes * 60)
    }

    fn overlay_graphs(&self) -> bool {
        self.style.graphs.unwrap_or(self.graphs)
    }

    fn reads(&self, pick: &Pick) -> bool {
        match pick.source.as_str() {
            "Windows" => {
                self.sources.native
                    && (self.sources.gpu_sensors || !pick.id.starts_with("windows/card/"))
            }
            "HWiNFO" => self.sources.hwinfo,
            "RTSS" => self.sources.rtss,
            "EternalMonitor" => self.sources.stream,
            _ => true,
        }
    }

    fn reads_nothing(&self) -> bool {
        !(self.sources.native || self.sources.hwinfo || self.sources.rtss || self.sources.stream)
    }
}

/// One reading as it is drawn. `value` is `None` while there is none.
struct Tile {
    id: String,
    label: String,
    unit: String,
    source: String,
    value: Option<f64>,
    decimals: Option<u8>,
    temperature: Temperature,
}

/// What one sensor said. NaN is where it said nothing.
#[derive(Default)]
struct Series {
    unit: String,
    points: VecDeque<(Instant, f64)>,
}

#[derive(Default)]
pub(crate) struct View {
    series: HashMap<String, Series>,
    last: Option<Instant>,
    has_value: bool,
    /// Names have come that may need another font.
    new_names: bool,
}

impl View {
    /// Adds a sample to the trends. Call it once for each.
    pub(crate) fn ingest(&mut self, sample: &Sample) {
        self.ingest_at(sample, Instant::now());
    }

    fn ingest_at(&mut self, sample: &Sample, now: Instant) {
        self.new_names |= self.last.is_none();
        self.last = Some(now);
        self.has_value = false;
        let mut here = HashSet::new();
        for reading in &sample.readings {
            if !here.insert(reading.id.as_str()) {
                continue;
            }
            if !self.series.contains_key(&reading.id) {
                self.new_names = true;
            }
            let series = self.series.entry(reading.id.clone()).or_default();
            if series.unit != reading.unit {
                // A provider can change units (for example °C to °F).
                series.points.clear();
                series.unit.clone_from(&reading.unit);
            }
            let value = if reading.value.is_finite() {
                self.has_value = true;
                reading.value
            } else {
                f64::NAN
            };
            series.points.push_back((now, value));
        }
        self.series.retain(|id, series| {
            let quiet = series.points.back().is_none_or(|(_, value)| value.is_nan());
            if !here.contains(id.as_str()) && !quiet {
                series.points.push_back((now, f64::NAN));
            }
            while series
                .points
                .front()
                .is_some_and(|(at, _)| now.duration_since(*at) > HISTORY)
            {
                series.points.pop_front();
            }
            !series.points.is_empty()
        });
    }

    /// Whether the numbers are still from now.
    fn fresh(&self, now: Instant, prefs: &Preferences) -> bool {
        let limit = Duration::from_millis(prefs.interval_ms * 3).max(Duration::from_secs(5));
        self.has_value
            && self
                .last
                .is_some_and(|last| now.duration_since(last) <= limit)
    }

    fn tiles(&self, prefs: &Preferences, sample: &Sample, overlay: bool) -> Vec<Tile> {
        let picks = match prefs.picks(overlay) {
            Some(picks) => Cow::Borrowed(picks),
            None => Cow::Owned(prefs.suggested(sample, overlay)),
        };
        picks
            .iter()
            .filter(|pick| prefs.reads(pick))
            .map(|pick| {
                let reading = sample.readings.iter().find(|r| r.id == pick.id);
                let detail = prefs.style.details.get(&pick.id).filter(|_| overlay);
                let alias = detail.map(|d| d.alias.trim()).filter(|s| !s.is_empty());
                let label = display_name(&pick.id, reading.map_or(&pick.label, |r| &r.label));
                let name = alias.unwrap_or(&label);
                let statistic = detail.map(|d| d.statistic).unwrap_or_default();
                let value = reading.filter(|r| r.value.is_finite()).and_then(|r| {
                    if statistic == style::Statistic::Latest {
                        return Some(r.value);
                    }
                    let until = self.last?;
                    let series = self.series.get(&pick.id).filter(|s| s.unit == r.unit)?;
                    let span = prefs.span();
                    statistic.summarize(
                        series
                            .points
                            .iter()
                            .filter(|(at, _)| until.saturating_duration_since(*at) <= span)
                            .map(|(_, value)| *value),
                    )
                });
                Tile {
                    id: pick.id.clone(),
                    label: statistic.label(name),
                    unit: reading
                        .map(|r| &r.unit)
                        .or_else(|| self.series.get(&pick.id).map(|series| &series.unit))
                        .cloned()
                        .unwrap_or_default(),
                    source: pick.source.clone(),
                    temperature: prefs.temperature,
                    value,
                    decimals: detail.and_then(|d| d.decimals).or_else(|| {
                        (pick.id.starts_with("windows/card/")
                            && (pick.id.ends_with("/power") || pick.id.ends_with("/temp")))
                        .then_some(1)
                    }),
                }
            })
            .collect()
    }

    /// Draws the window, or the overlay when `prefs` say so, over all of `ui`.
    pub(crate) fn show(&mut self, ui: &mut Ui, prefs: &mut Preferences, sample: &Sample) {
        if std::mem::take(&mut self.new_names) {
            let names: Vec<&str> = sample
                .readings
                .iter()
                .map(|r| r.label.as_str())
                .chain(prefs.style.details.values().map(|d| d.alias.as_str()))
                .chain(
                    prefs
                        .overlay_readings
                        .iter()
                        .flatten()
                        .map(|p| p.label.as_str()),
                )
                .chain(
                    prefs
                        .window_readings
                        .iter()
                        .flatten()
                        .map(|p| p.label.as_str()),
                )
                .collect();
            theme::draw_names(ui.ctx(), &names);
        }
        // A worker that hangs sends nothing that would repaint, and its last
        // numbers must not pass for current ones.
        ui.ctx()
            .request_repaint_after(Duration::from_millis(prefs.interval_ms.min(1000)));
        let now = Instant::now();
        if prefs.overlay {
            self.compact(ui, prefs, sample, now);
        } else {
            let previous = prefs.style.preset;
            self.full(ui, prefs, sample, now);
            // An inactive preset can have aliases in a different script.
            self.new_names |= previous != prefs.style.preset;
        }
    }
}

// Use the stable source ID for built-ins, even if the sensor is away and
// the stored pick was saved in a different language. Keep user labels intact.
fn display_name<'a>(id: &str, label: &'a str) -> Cow<'a, str> {
    if id.starts_with("windows/card/") {
        let metric = match id.rsplit('/').next() {
            Some("load") => "GPU",
            Some("vram") => tr("VRAM used"),
            Some("temp") => tr("GPU temp"),
            Some("clock") => tr("VRAM clock"),
            Some("power") => tr("Power"),
            Some("fan") => tr("GPU fan"),
            _ => return Cow::Borrowed(label),
        };
        return Cow::Owned(format!("{metric} · {label}"));
    }
    Cow::Borrowed(match id {
        "windows/memory" => tr("Memory"),
        "windows/ram-used" => tr("RAM used"),
        "windows/vram" => tr("VRAM used"),
        "rtss/fps" => tr("Frame rate"),
        "rtss/frame-ms" => tr("Avg frame time"),
        "stream/fps" => tr("Stream FPS"),
        "stream/bandwidth" => tr("Bandwidth"),
        "stream/encode-ms" => tr("Encode time"),
        _ if id.starts_with("hwinfo/") && label == "HWiNFO sensor" => tr("HWiNFO sensor"),
        _ => label,
    })
}

fn seconds(value: impl std::fmt::Display) -> String {
    trf("{number} s", &[("number", &value.to_string())])
}

fn pick(reading: &Reading) -> Pick {
    Pick {
        id: reading.id.clone(),
        label: reading.label.clone(),
        source: reading.source.to_string(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Fps,
    Cpu,
    Gpu,
    CpuHeat,
    GpuHeat,
    Memory,
}

/// What most people look for first, by what the sensor's name and unit say.
fn first_looked_for(reading: &Reading) -> Option<Kind> {
    if reading.id.starts_with("stream/") {
        return None;
    }
    if reading.id.starts_with("windows/card/") {
        return reading.id.ends_with("/temp").then_some(Kind::GpuHeat);
    }
    let label = reading.label.to_lowercase();
    let (cpu, gpu) = (label.contains("cpu"), label.contains("gpu"));
    let memory = label.contains("memory") || label.contains("ram");
    match reading.unit.trim() {
        "FPS" | "fps" => Some(Kind::Fps),
        "%" if cpu && !memory => Some(Kind::Cpu),
        "%" if gpu && !memory => Some(Kind::Gpu),
        "°C" | "°F" if cpu => Some(Kind::CpuHeat),
        "°C" | "°F" if gpu => Some(Kind::GpuHeat),
        "%" if memory && !gpu => Some(Kind::Memory),
        _ => None,
    }
}

/// The readings until someone chooses: one of each kind people look for, then
/// Windows' and RTSS's own, then HWiNFO's, which can be hundreds.
fn automatic(readings: &[Reading], overlay: bool) -> Vec<Pick> {
    let has_load = readings.iter().any(|r| r.id == "windows/memory");
    let mut kinds = HashSet::new();
    let mut ranked: Vec<_> = readings
        .iter()
        .enumerate()
        .map(|(at, reading)| {
            let kind = first_looked_for(reading).filter(|kind| kinds.insert(*kind));
            let rank = kind.map_or_else(
                || match reading.id.as_str() {
                    "rtss/frame-ms" => 6,
                    "windows/vram" => 7,
                    "stream/fps" => 8,
                    "stream/bandwidth" => 9,
                    "stream/encode-ms" => 10,
                    "windows/ram-used" => 11,
                    id if id.starts_with("windows/card/") && id.ends_with("/power") => 12,
                    _ => 13,
                },
                |kind| kind as usize,
            );
            (rank, at, reading)
        })
        .collect();
    ranked.sort_by_key(|(rank, at, _)| (*rank, *at));
    let mut seen = HashSet::new();
    ranked
        .into_iter()
        // Keep the system totals in the automatic list. Per-card breakdowns
        // are available by name, even if just one GPU is installed.
        .filter(|(_, _, reading)| {
            !(reading.id.starts_with("windows/card/")
                && (reading.id.ends_with("/load") || reading.id.ends_with("/vram")))
        })
        .filter(|(_, _, reading)| !(has_load && reading.id == "windows/ram-used"))
        .filter(|(_, _, reading)| seen.insert(reading.id.as_str()))
        .take(if overlay { 6 } else { 12 })
        .map(|(_, _, reading)| pick(reading))
        .collect()
}
