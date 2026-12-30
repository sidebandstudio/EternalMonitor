//! A tunnel may belong to several pipeline generations. Only its worker
//! closes this record. The next worker can find it by the same cable even
//! when the service comes back with different device numbers.

use super::{Cables, CloseReport};
use crate::transport::link::{CloseCause, CloseGuard};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::time::Instant;
use tracing::warn;

/// Allow for Windows noticing a removal after an EOF. The next poll or
/// successful reopen finishes the line, without holding up the tunnel.
const LOOK_AFTER: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct History {
    plug: Option<u64>,
    removed: Option<Instant>,
    pending: Option<End>,
    back_from: Option<Instant>,
}

struct End {
    at: Instant,
    open: Duration,
    cause: &'static str,
    way: &'static str,
}

impl History {
    pub(super) fn observe(
        &mut self,
        plug: Option<u64>,
        removed: &HashMap<u64, std::time::Instant>,
        now: Instant,
    ) {
        if let Some(previous) = self
            .plug
            .filter(|_| self.plug != plug && self.removed.is_none())
        {
            self.removed = Some(
                removed
                    .get(&previous)
                    .copied()
                    .map_or(now, Instant::from_std),
            );
        }
        self.plug = plug;
        if self
            .pending
            .as_ref()
            .is_some_and(|end| now.saturating_duration_since(end.at) >= LOOK_AFTER)
        {
            self.report();
        }
    }

    fn opened(&mut self, now: Instant) {
        self.report();
        if let Some(at) = self.back_from.take() {
            warn!(
                after_ms = now.saturating_duration_since(at).as_millis() as u64,
                "USB tunnel returned"
            );
        }
        self.removed = None;
    }

    // A negative offset means Windows saw the plug disappear first.
    fn position(&self, closed: Instant) -> (&'static str, i64) {
        match self.removed {
            Some(at) if at <= closed => ("gone", -(closed.duration_since(at).as_millis() as i64)),
            Some(at) if at.duration_since(closed) <= LOOK_AFTER => {
                ("gone", at.duration_since(closed).as_millis() as i64)
            }
            Some(_) => ("present", 0),
            None if self.plug.is_some() => ("present", 0),
            None => ("unknown", 0),
        }
    }

    fn report(&mut self) {
        let Some(end) = self.pending.take() else {
            return;
        };
        let (plug, offset) = self.position(end.at);
        warn!(cause = %end.cause, way = %end.way, open_ms = end.open.as_millis() as u64,
            plug = %plug, removed_ms = offset, "USB picture tunnel ended");
    }
}

pub(super) struct Device {
    pub key: String,
    pub cables: Arc<Cables>,
    pub own: bool,
    pub stopped: Arc<OnceLock<&'static str>>,
}

pub(super) struct Tunnel<'a> {
    device: Option<&'a Device>,
    guard: CloseGuard,
}

impl<'a> Tunnel<'a> {
    pub(super) fn new(device: Option<&'a Device>, guard: CloseGuard, now: Instant) -> Self {
        if let Some(device) = device {
            if let Some(cable) = device.cables.0.lock().get_mut(&device.key) {
                cable.history.opened(now);
            }
        }
        Self { device, guard }
    }
}

impl Drop for Tunnel<'_> {
    fn drop(&mut self) {
        let Some(device) = self.device else { return };
        let Some((at, CloseReport { cause, open, .. })) = self.guard.finish_video() else {
            return;
        };
        let cause = match cause {
            CloseCause::Host => device.stopped.get().copied().unwrap_or("host"),
            other => other.as_str(),
        };
        if let Some(cable) = device.cables.0.lock().get_mut(&device.key) {
            cable.history.pending = Some(End {
                at,
                open,
                cause,
                way: if device.own { "own" } else { "apple" },
            });
            // A temporary device number cannot identify a returning iPad.
            if !device.key.starts_with("number ") {
                cable.history.back_from = Some(at);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plug_can_go_before_or_after_the_tunnel_even_between_polls() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut history = History::default();
        assert_eq!(history.position(start), ("unknown", 0));
        history.observe(Some(1), &HashMap::new(), start);
        assert_eq!(history.position(start), ("present", 0));
        let removed = HashMap::from([(1, at(700).into_std())]);
        // By the time the list answered it was already back.
        history.observe(Some(2), &removed, at(2000));
        assert_eq!(history.position(at(900)), ("gone", -200));
        assert_eq!(history.position(at(100)), ("gone", 600));
        history.opened(at(2500));
        assert_eq!(history.position(at(3000)), ("present", 0));
        history.observe(None, &HashMap::new(), at(6500));
        assert_eq!(history.position(at(3000)), ("present", 0));
    }
}
