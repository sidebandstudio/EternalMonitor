//! What the dashboard shows about this PC: Windows' own counters, and what
//! HWiNFO and RTSS choose to publish. Read-only, and local to this PC.
//!
//! A source that is missing, stale or malformed gives a warning and no
//! reading. RTSS program names are never read. HWiNFO labels can include
//! the user's own text, so keep them local to the dashboard.

#[cfg(windows)]
mod graphics;
#[cfg(any(windows, test))]
mod hwinfo;
#[cfg(any(windows, test))]
mod native;
#[cfg(any(windows, test))]
mod rtss;
#[cfg(windows)]
mod windows;

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Sources {
    pub native: bool,
    pub gpu_sensors: bool,
    pub hwinfo: bool,
    pub rtss: bool,
    pub stream: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            native: true,
            gpu_sensors: true,
            hwinfo: false,
            rtss: false,
            stream: false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Reading {
    /// The same for the same sensor across samples and launches.
    pub id: String,
    pub label: String,
    pub unit: String,
    pub value: f64,
    /// "Windows", "HWiNFO", "RTSS" or "EternalMonitor".
    pub source: &'static str,
}

/// The worker has no window language. Translate these on the UI thread,
/// including any warning still on screen when the language changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))] // Most sources exist only on Windows.
pub(crate) enum Warning {
    Unavailable,
    #[cfg(not(windows))]
    WindowsOnly,
    Cpu,
    Gpu,
    Memory,
    Gadget,
    Partial,
    Stale,
    Changed,
    RtssClosed,
    RtssFormat,
    RtssAmbiguous,
    RtssInvalid,
    RtssIdle,
}

impl Warning {
    pub(super) fn text(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Unavailable => tr("Hardware readings are unavailable."),
            #[cfg(not(windows))]
            Self::WindowsOnly => tr("PC sensors are available on Windows only."),
            Self::Cpu => tr("CPU usage is unavailable."),
            Self::Gpu => tr("GPU usage is unavailable."),
            Self::Memory => tr("Memory usage is unavailable."),
            Self::Gadget => tr(
                "Open HWiNFO and enable “Report value in Gadget” for the sensors you want to see.",
            ),
            Self::Partial => tr("Some HWiNFO sensors could not be read."),
            Self::Stale => tr("HWiNFO has stopped updating its sensors."),
            Self::Changed => tr("HWiNFO readings changed during the check. Trying again."),
            Self::RtssClosed => tr("Open RTSS to see the frame rate."),
            Self::RtssFormat => tr("This RTSS data format is unsupported."),
            Self::RtssAmbiguous => tr("RTSS can’t tell which app is in front."),
            Self::RtssInvalid => tr("RTSS reported an invalid frame rate."),
            Self::RtssIdle => tr("RTSS has no frame rate for the active app."),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Sample {
    pub readings: Vec<Reading>,
    pub warnings: Vec<Warning>,
}

/// Reads the sources on the dashboard's worker. CPU, GPU and frame rate come
/// from the difference between two samples, so the first has none of them.
#[derive(Default)]
pub(crate) struct Sampler {
    #[cfg(windows)]
    inner: windows::Sampler,
}

impl Sampler {
    pub(crate) fn sample(&mut self, sources: Sources) -> Sample {
        let mut sample = Sample::default();
        #[cfg(windows)]
        self.inner.sample(sources, &mut sample);
        #[cfg(not(windows))]
        if sources.native || sources.hwinfo || sources.rtss {
            sample.warnings.push(Warning::WindowsOnly);
        }
        if sources.stream {
            let values = crate::stats::PIPELINE_STATS
                .try_lock()
                .and_then(|stats| stats.dashboard_stream(std::time::Instant::now()));
            if let Some((fps, mbps, ms)) = values {
                sample.stream(fps, mbps, ms);
            }
        }
        sample
    }
}

impl Sample {
    fn stream(&mut self, fps: f64, mbps: f64, ms: Option<f64>) {
        let mut add = |id: &str, label: &str, unit: &str, value: f64| {
            if value.is_finite() && value >= 0.0 {
                self.readings.push(Reading {
                    id: format!("stream/{id}"),
                    label: label.into(),
                    unit: unit.into(),
                    value,
                    source: "EternalMonitor",
                });
            }
        };
        add("fps", "Stream FPS", "FPS", fps);
        add("bandwidth", "Bandwidth", "Mbps", mbps);
        if let Some(ms) = ms {
            add("encode-ms", "Encode time", "ms", ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_settings_keep_the_defaults() {
        let sources: Sources = serde_json::from_str("{}").unwrap();
        assert_eq!(sources, Sources::default());
        assert!(sources.native && sources.gpu_sensors && !sources.hwinfo && !sources.rtss);
        let previous: Sources = serde_json::from_str(r#"{"native":false}"#).unwrap();
        assert!(!previous.native);
        let sources: Sources = serde_json::from_str(r#"{"rtss":true}"#).unwrap();
        assert!(sources.native && !sources.hwinfo && sources.rtss);
        let saved = serde_json::to_string(&sources).unwrap();
        assert_eq!(serde_json::from_str::<Sources>(&saved).unwrap(), sources);
    }

    #[test]
    fn only_a_live_stream_supplies_recent_local_metrics() {
        use std::time::{Duration, Instant};
        let mut stats = crate::stats::PipelineStats::new();
        stats.mark_pipeline_started();
        stats.record_transport(125_000, 1, 0.0, "private".to_owned());
        assert!(stats.dashboard_stream(Instant::now()).is_none());
        stats.record_encode(2750, Duration::ZERO, 10, 0);
        stats.record_transport(125_000, 1, 0.0, "private".to_owned());
        let now = Instant::now();
        let (fps, mbps, ms) = stats.dashboard_stream(now).unwrap();
        assert_eq!((mbps, ms), (2.0, Some(2.75)));
        let mut sample = Sample::default();
        sample.stream(fps, mbps, ms);
        assert_eq!(sample.readings.len(), 3);
        assert_eq!(sample.readings[0].id, "stream/fps");
        assert!(sample.readings.iter().all(|r| r.source == "EternalMonitor"));
        assert!(stats
            .dashboard_stream(now + Duration::from_secs(3))
            .is_none());
        stats.mark_pipeline_stopped();
        assert!(stats.dashboard_stream(now).is_none());
        stats.reset_connection_stats();
        stats.mark_pipeline_started();
        assert!(stats.dashboard_stream(Instant::now()).is_none());
    }

    #[test]
    fn nothing_is_read_with_every_source_off() {
        let sample = Sampler::default().sample(Sources {
            native: false,
            gpu_sensors: false,
            hwinfo: false,
            rtss: false,
            stream: false,
        });
        assert!(sample.readings.is_empty() && sample.warnings.is_empty());
    }
}
