//! The overlay has its own choices. A preset only orders readings the
//! user has allowed. Switching presets never turns on another source.

use eframe::egui::Color32;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

use super::{automatic, first_looked_for, pick, Kind, Pick, Reading, MOST_PICKS};
use crate::gui::theme::{ACCENT, TEXT};
use crate::i18n::tr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Preset {
    #[default]
    Balanced,
    Gaming,
    Streaming,
    Thermals,
}

impl Preset {
    pub(super) const ALL: [Self; 4] = [
        Self::Balanced,
        Self::Gaming,
        Self::Streaming,
        Self::Thermals,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Balanced => tr("Balanced"),
            Self::Gaming => tr("Gaming"),
            Self::Streaming => tr("Streaming"),
            Self::Thermals => tr("Cooling"),
        }
    }

    pub(super) fn picks(self, readings: &[Reading]) -> Vec<Pick> {
        if self == Self::Balanced {
            return automatic(readings, true);
        }
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        let has_ram = readings.iter().any(|r| r.id == "windows/ram-used");
        for reading in readings {
            if !seen.insert(&reading.id) {
                continue;
            }
            let id = reading.id.as_str();
            let kind = first_looked_for(reading);
            let rank = match self {
                Self::Gaming => match (id, kind) {
                    ("rtss/fps", _) => 0,
                    ("rtss/frame-ms", _) => 1,
                    (_, Some(Kind::Gpu)) => 2,
                    (_, Some(Kind::GpuHeat)) => 3,
                    ("windows/vram", _) => 4,
                    (_, Some(Kind::Cpu)) => 5,
                    (_, Some(Kind::CpuHeat)) => 6,
                    ("windows/ram-used", _) => 7,
                    (_, Some(Kind::Memory)) if !has_ram => 7,
                    _ => continue,
                },
                Self::Streaming => match (id, kind) {
                    ("stream/fps", _) => 0,
                    ("stream/bandwidth", _) => 1,
                    ("stream/encode-ms", _) => 2,
                    (_, Some(Kind::Cpu)) => 3,
                    (_, Some(Kind::Gpu)) => 4,
                    (_, Some(Kind::Memory)) => 5,
                    ("windows/vram", _) => 6,
                    _ => continue,
                },
                Self::Thermals => match reading.unit.trim() {
                    "°C" | "°F" if kind == Some(Kind::CpuHeat) => 0,
                    "°C" | "°F" if kind == Some(Kind::GpuHeat) => 1,
                    "RPM" | "rpm" => 2,
                    "W" => 3,
                    "%" if id.starts_with("windows/card/") && id.ends_with("/power") => 3,
                    "°C" | "°F" => 4,
                    _ => continue,
                },
                Self::Balanced => unreachable!(),
            };
            items.push((rank, reading));
        }
        // A hundred per-core sensors should never bury the fan speeds.
        let mut first = HashSet::new();
        let mut ranked: Vec<_> = items
            .into_iter()
            .map(|(rank, reading)| (!first.insert(rank), rank, reading))
            .collect();
        ranked.sort_by_key(|&(duplicate, rank, _)| (duplicate, rank));

        ranked
            .into_iter()
            .filter(|&(duplicate, _, _)| !duplicate || self == Self::Thermals)
            .take(if self == Self::Gaming { 8 } else { 6 })
            .map(|(_, _, reading)| pick(reading))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Color {
    #[default]
    White,
    Lime,
    Cyan,
    Amber,
}

impl Color {
    pub(super) const ALL: [Self; 4] = [Self::White, Self::Lime, Self::Cyan, Self::Amber];
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::White => tr("White"),
            Self::Lime => tr("Lime"),
            Self::Cyan => tr("Cyan"),
            Self::Amber => tr("Amber"),
        }
    }
    pub(super) fn ink(self) -> Color32 {
        match self {
            Self::White => TEXT,
            Self::Lime => ACCENT,
            Self::Cyan => Color32::from_rgb(105, 225, 255),
            Self::Amber => Color32::from_rgb(255, 202, 104),
        }
    }
}

/// The window always shows the latest value. An overlay reading may
/// instead summarize the same samples as its one or five minute chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Statistic {
    #[default]
    Latest,
    Minimum,
    Average,
    Maximum,
}

impl Statistic {
    pub(super) const ALL: [Self; 4] = [Self::Latest, Self::Minimum, Self::Average, Self::Maximum];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Latest => tr("Latest"),
            Self::Minimum => tr("Minimum"),
            Self::Average => tr("Average"),
            Self::Maximum => tr("Maximum"),
        }
    }

    pub(super) fn label(self, name: &str) -> String {
        let kind = match self {
            Self::Latest => return name.to_owned(),
            Self::Minimum => tr("Min"),
            Self::Average => tr("Avg"),
            Self::Maximum => tr("Max"),
        };
        if crate::i18n::is_rtl() {
            format!("{name} · {kind}")
        } else {
            format!("{kind} · {name}")
        }
    }

    /// Use actual samples only. A gap is neither zero nor a continuation
    /// of the last sample. The caller requires a current reading too.
    pub(super) fn summarize(self, values: impl Iterator<Item = f64>) -> Option<f64> {
        let mut values = values.filter(|n| n.is_finite());
        match self {
            Self::Latest => values.last(),
            Self::Minimum => values.reduce(f64::min),
            Self::Maximum => values.reduce(f64::max),
            Self::Average => {
                let first = values.next()?;
                Some(
                    values
                        .enumerate()
                        .fold(first, |avg, (i, n)| avg + (n - avg) / (i + 2) as f64),
                )
            }
        }
    }
}

/// Overrides are keyed by the stable sensor ID. The same text can name
/// several different sensors, or be translated on the next launch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Detail {
    pub alias: String,
    pub statistic: Statistic,
    pub color: Option<Color>,
    pub decimals: Option<u8>,
    pub hide_graph: bool,
    pub limit: Option<Limit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Limit {
    pub below: bool,
    pub value: f64,
    pub unit: String,
}

impl Limit {
    /// Start from an editable round number. Sample values stay in memory,
    /// even if someone enables highlighting without setting a threshold.
    pub(super) fn new(below: bool, unit: &str) -> Self {
        let value = match unit.trim() {
            "%" if below => 10.0,
            "%" => 90.0,
            "fps" | "FPS" => 60.0,
            "ms" => 16.67,
            _ => 0.0,
        };
        Self {
            below,
            value,
            unit: unit.to_string(),
        }
    }

    pub(super) fn reached(&self, value: Option<f64>, unit: &str) -> bool {
        self.unit == unit
            && value.is_some_and(|n| {
                if self.below {
                    n < self.value
                } else {
                    n > self.value
                }
            })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(in crate::gui::dashboard) struct Style {
    pub(super) preset: Preset,
    pub(super) color: Color,
    pub rows: bool,
    /// Zero lets the available width decide.
    pub columns: u8,
    /// Follow the old shared graph setting until changed independently.
    pub graphs: Option<bool>,
    pub(super) details: BTreeMap<String, Detail>,
}

impl Style {
    pub(super) fn sanitize(&mut self) {
        self.columns = self.columns.min(4);
        let mut kept = 0;
        self.details.retain(|id, detail| {
            detail.decimals = detail.decimals.filter(|d| *d <= 3);
            detail.alias = detail
                .alias
                .chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect();
            if detail
                .limit
                .as_ref()
                .is_some_and(|l| !l.value.is_finite() || l.unit.len() > 48)
            {
                detail.limit = None;
            }
            if id.is_empty() || id.len() > 128 || *detail == Detail::default() || kept >= MOST_PICKS
            {
                return false;
            }
            kept += 1;
            true
        });
    }
}
