//! Linux builds come from a source checkout or a distribution package.
//! Reuse release checks and Beta signature verification, without ever
//! fetching or launching the Windows installer.
use super::{
    fetch_beta, fetch_manifest, newer, CheckStatus, Endpoints, UpdateError, CHECK_INTERVAL,
};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/sidebandstudio/EternalMonitor/releases";

#[derive(Default)]
pub(crate) struct Releases {
    checked: Option<Instant>,
    request: Option<Receiver<Result<Option<String>, UpdateError>>>,
    result: Option<Result<Option<String>, UpdateError>>,
    manual: bool,
    dismissed: Option<String>,
}

impl Releases {
    pub fn change_channel(&mut self, enabled: bool) {
        // Drop any answer for the channel we just left.
        self.request = None;
        self.result = None;
        self.checked = None;
        self.manual = enabled;
    }

    pub fn tick(&mut self, automatic: bool, beta: bool, ctx: &eframe::egui::Context) {
        if let Some(request) = &self.request {
            self.result = Some(match request.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Disconnected) => {
                    Err(UpdateError::Network("Release check stopped".into()))
                }
                Err(TryRecvError::Empty) => return,
            });
            self.request = None;
        }
        let period = Duration::from_secs(CHECK_INTERVAL);
        if self.manual || (automatic && self.checked.is_none_or(|at| at.elapsed() >= period)) {
            self.check(beta, ctx);
        }
        if automatic {
            if let Some(at) = self.checked {
                ctx.request_repaint_after(period.saturating_sub(at.elapsed()));
            }
        }
    }

    pub fn check(&mut self, beta: bool, ctx: &eframe::egui::Context) {
        if self.request.is_some() {
            return;
        }
        self.checked = Some(Instant::now());
        self.manual = false;
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.request = Some(rx);
        let spawned = std::thread::Builder::new()
            .name("release-check".into())
            .spawn(move || {
                let endpoints = Endpoints::production();
                let stable = fetch_manifest(&endpoints).map(|release| release.version);
                let beta = beta.then(|| fetch_beta(&endpoints).map(|release| release.version));
                let _ = tx.send(latest(VERSION, stable, beta));
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            self.request = None;
            self.result = Some(Err(UpdateError::Network(e.to_string())));
        }
    }

    pub fn status(&self) -> CheckStatus {
        if self.request.is_some() {
            return CheckStatus::Checking;
        }
        match &self.result {
            Some(Ok(Some(_))) => CheckStatus::Available,
            Some(Ok(None)) => CheckStatus::UpToDate,
            Some(Err(error)) => CheckStatus::Failed(super::CheckProblem::of(error)),
            None => CheckStatus::NotChecked,
        }
    }

    pub fn version(&self) -> Option<&str> {
        self.result.as_ref()?.as_ref().ok()?.as_deref()
    }

    pub fn offer(&self) -> Option<&str> {
        self.version()
            .filter(|&version| Some(version) != self.dismissed.as_deref())
    }

    pub fn dismiss(&mut self) {
        self.dismissed = self.version().map(str::to_owned);
    }

    pub fn page(&self) -> String {
        match self.version() {
            Some(version) if super::is_beta(version) => format!("{RELEASES}/tag/beta"),
            Some(version) => format!("{RELEASES}/tag/v{version}"),
            None => RELEASES.to_owned(),
        }
    }
}

fn latest(
    current: &str,
    stable: Result<String, UpdateError>,
    beta: Option<Result<String, UpdateError>>,
) -> Result<Option<String>, UpdateError> {
    let mut highest = current.to_owned();
    let mut failed = None;
    for release in std::iter::once(stable).chain(beta) {
        match release {
            Ok(version) if newer(&version, &highest) => highest = version,
            Ok(_) => (),
            Err(e) => failed = Some(e),
        }
    }
    if highest != current {
        Ok(Some(highest))
    } else if let Some(e) = failed {
        Err(e)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn highest_requested_release_and_no_false_all_clear() {
        let release = |v: &str| Ok(v.to_string());
        let offline = || Err(UpdateError::Network("offline".into()));
        assert_eq!(latest("0.4.0", release("0.3.9"), None).unwrap(), None);
        assert_eq!(
            latest("0.4.0", release("0.5.0"), Some(release("0.5.0-beta.1")))
                .unwrap()
                .as_deref(),
            Some("0.5.0")
        );
        assert_eq!(
            latest("0.4.0", offline(), Some(release("0.5.0-beta.2")))
                .unwrap()
                .as_deref(),
            Some("0.5.0-beta.2")
        );
        assert!(latest("0.4.0", release("0.3.9"), Some(offline())).is_err());
    }
    #[test]
    fn the_release_check_keeps_the_reason_for_a_failure() {
        let reason = super::super::CheckProblem::Certificate;
        let releases = Releases {
            result: Some(Err(UpdateError::Request(reason))),
            ..Default::default()
        };
        assert_eq!(releases.status(), CheckStatus::Failed(reason));
    }

    #[test]
    fn dismissing_an_offer_leaves_the_release_in_settings() {
        let mut releases = Releases {
            result: Some(Ok(Some("0.4.1".into()))),
            ..Default::default()
        };
        releases.dismiss();
        assert!(releases.offer().is_none());
        assert_eq!(releases.page(), format!("{RELEASES}/tag/v0.4.1"));
        releases.result = Some(Ok(Some("0.4.2".into())));
        assert_eq!(releases.offer(), Some("0.4.2"));
        releases.change_channel(false);
        assert_eq!(releases.status(), CheckStatus::NotChecked);
        assert_eq!(releases.page(), RELEASES);
    }
}
