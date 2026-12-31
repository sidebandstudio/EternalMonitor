//! What the dashboard shows about this PC: Windows' own counters, and what
//! HWiNFO and RTSS choose to publish. Read-only, and local to this PC.
//!
//! A source that is missing, stale or malformed gives a warning and no
//! reading. RTSS program names are never read. HWiNFO labels can include
//! the user's own text, so keep them local to the dashboard.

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
    pub hwinfo: bool,
    pub rtss: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            native: true,
            hwinfo: false,
            rtss: false,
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
    /// "Windows", "HWiNFO" or "RTSS".
    pub source: &'static str,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Sample {
    pub readings: Vec<Reading>,
    pub warnings: Vec<String>,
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
            sample
                .warnings
                .push("PC sensors are available on Windows only.".into());
        }
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_settings_keep_the_defaults() {
        let sources: Sources = serde_json::from_str("{}").unwrap();
        assert_eq!(sources, Sources::default());
        assert!(sources.native && !sources.hwinfo && !sources.rtss);
        let sources: Sources = serde_json::from_str(r#"{"rtss":true}"#).unwrap();
        assert!(sources.native && !sources.hwinfo && sources.rtss);
        let saved = serde_json::to_string(&sources).unwrap();
        assert_eq!(serde_json::from_str::<Sources>(&saved).unwrap(), sources);
    }

    #[test]
    fn nothing_is_read_with_every_source_off() {
        let sample = Sampler::default().sample(Sources {
            native: false,
            hwinfo: false,
            rtss: false,
        });
        assert!(sample.readings.is_empty() && sample.warnings.is_empty());
    }
}
