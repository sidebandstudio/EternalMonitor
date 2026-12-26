//! One chance to reopen a silent DXGI capture before the original
//! first-picture deadline. Nothing here asks the driver to toggle.
use super::{Duration, Instant, SharedControl, PROVE_TIMEOUT};

/// Only fixed-size facts about the first duplication. Kept in the proof
/// so capture restarts share the deadline, the retry and the one log line.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Attempt {
    pub output: Option<u64>,
    pub opened: Option<u64>,
    pub hdr: Option<bool>,
    pub format: Option<i32>,
    pub open: Option<i32>,
    pub acquire: Option<i32>,
    pub readback: Option<i32>,
    pub presented: bool,
    pub may_reopen: bool,
    pub reopened_after: Option<Duration>,
    pub reopened: Option<i32>,
}

impl Attempt {
    fn summary(mut self, image: bool, elapsed: Duration) -> Option<String> {
        if image && self.reopened_after.is_none() {
            return None;
        }
        if image {
            self.readback.get_or_insert(0);
        }
        let result = |code: Option<i32>| match code {
            None => "none".into(),
            Some(0) => "ok".into(),
            Some(1) => "empty".into(),
            Some(hr) => format!("0x{hr:08x}"),
        };
        let adapter = |id: Option<u64>| id.map_or_else(|| "unknown".into(), |n| format!("{n:x}"));
        let first = self.reopened_after.unwrap_or(elapsed);
        let second = elapsed.saturating_sub(first);
        Some(format!(
            "Virtual display first picture output={} opened={} open={} acquire={} readback={} present={} hdr={:?} format={:?} reopen={} first_ms={} second_ms={} image={image}",
            adapter(self.output), adapter(self.opened), result(self.open), result(self.acquire),
            result(self.readback), self.presented, self.hdr, self.format, result(self.reopened), first.as_millis(), second.as_millis()
        ))
    }

    pub(super) fn finish(self, image: bool, elapsed: Duration) {
        if let Some(line) = self.summary(image, elapsed) {
            tracing::warn!("{line}");
        }
    }
}

#[cfg(windows)]
pub(crate) fn record(shared: &SharedControl, generation: u64, write: impl FnOnce(&mut Attempt)) {
    let mut state = shared.second_screen.lock();
    if let Some(proof) = state
        .proving
        .as_mut()
        .filter(|p| p.generation == generation)
    {
        write(&mut proof.picture);
    }
}

/// The capture loop owns the Windows snapshot, never the transport lock.
#[derive(Default)]
pub(crate) struct Watch<T> {
    layout: Option<(T, Instant)>,
    #[cfg(windows)]
    next: Option<Instant>,
}

#[cfg(windows)]
impl Watch<crate::vdd::extend::Config> {
    pub(crate) fn poll(&mut self, shared: &SharedControl, generation: u64, name: &str) -> bool {
        if !self.due(Instant::now()) {
            return false;
        }
        let layout = if shared.client_connected()
            && shared.second_screen_chosen()
            && super::desktop_available(shared)
        {
            let _call = super::driver_call(shared, generation);
            crate::vdd_snapshot::virtual_layout(name)
        } else {
            None
        };
        self.reopen(
            shared,
            generation,
            Instant::now(),
            layout,
            crate::vdd::extend::unchanged,
        )
    }
}

impl<T> Watch<T> {
    #[cfg(windows)]
    fn due(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|at| now < at) {
            return false;
        }
        // Let a healthy duplication deliver its image before reading any paths.
        self.next
            .replace(now + Duration::from_millis(250))
            .is_some()
    }

    pub(crate) fn reopen(
        &mut self,
        shared: &SharedControl,
        generation: u64,
        now: Instant,
        layout: Option<T>,
        same: impl Fn(&T, &T) -> bool,
    ) -> bool {
        let Some(current) = layout else {
            self.layout = None;
            return false;
        };
        let Some((_, since)) = self.layout.as_ref().filter(|(old, _)| same(old, &current)) else {
            self.layout = Some((current, now));
            return false;
        };
        if now.duration_since(*since) < Duration::from_secs(1) {
            return false;
        }
        let mut state = shared.second_screen.lock();
        let Some(proof) = state.proving.as_mut() else {
            return false;
        };
        if proof.generation != generation
            || proof.capture_failed
            || proof.interrupted
            || !proof.picture.may_reopen
            || proof.picture.reopened_after.is_some()
            || now.saturating_duration_since(proof.since) >= PROVE_TIMEOUT
        {
            return false;
        }
        proof.picture.reopened_after = Some(now.saturating_duration_since(proof.since));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{needs_release, note_image, start_proving, take_unproven};
    use super::*;

    #[test]
    fn a_silent_open_records_only_fixed_size_facts_once() {
        let mut attempt = Attempt {
            output: Some(u64::MAX),
            opened: Some(12),
            open: Some(0),
            acquire: Some(0x887a0027u32 as i32),
            hdr: Some(true),
            format: Some(87),
            ..Attempt::default()
        };
        assert!(attempt.summary(true, Duration::from_millis(1600)).is_none());
        let failed = attempt.summary(false, PROVE_TIMEOUT).unwrap();
        assert!(failed.contains("acquire=0x887a0027") && failed.contains("second_ms=0"));
        attempt.reopened_after = Some(Duration::from_millis(1250));
        attempt.reopened = Some(0);
        let line = attempt.summary(true, Duration::from_millis(1600)).unwrap();
        assert!(
            line.contains("reopen=ok first_ms=1250 second_ms=350 image=true")
                && line.contains("readback=ok")
        );
        assert!(line.is_ascii() && line.len() < 256 && !line.contains('\n'));
        assert!(attempt
            .summary(false, PROVE_TIMEOUT)
            .unwrap()
            .contains("image=false"));
    }
    fn start() -> (SharedControl, Instant) {
        let shared = SharedControl::new(9876, 15_000_000);
        let start = Instant::now();
        shared.second_screen.lock().memory = super::super::Memory::with_failure("no_frames");
        start_proving(&shared, 1, start);
        (shared, start)
    }

    #[test]
    fn a_slow_first_picture_keeps_its_capture_without_a_no_frames_record() {
        for previous in [None, Some("attach_timeout"), Some("duplication_failed")] {
            let shared = SharedControl::new(9876, 15_000_000);
            if let Some(reason) = previous {
                shared.second_screen.lock().memory = super::super::Memory::with_failure(reason);
            }
            let start = Instant::now();
            start_proving(&shared, 1, start);
            let mut watch = Watch::default();
            for tick in 0..=6 {
                assert!(!watch.reopen(
                    &shared,
                    1,
                    start + Duration::from_millis(250 * tick),
                    Some(1),
                    u8::eq
                ));
            }
            note_image(&shared, 1);
            assert_eq!(take_unproven(&shared, start + PROVE_TIMEOUT), None);
        }
    }

    #[test]
    fn a_silent_duplication_reopens_once_within_the_original_five_seconds() {
        let (shared, start) = start();
        let mut watch = Watch::default();
        let mut opens = 1;
        for tick in 0..20 {
            let now = start + Duration::from_millis(250 * tick);
            let generation = if tick < 8 { 1 } else { 2 };
            if tick == 8 {
                start_proving(&shared, 2, now);
            }
            if watch.reopen(&shared, generation, now, Some(1), u8::eq) {
                opens += 1;
            }
            assert_eq!(opens, if tick < 4 { 1 } else { 2 }, "at {tick}");
            assert_eq!(take_unproven(&shared, now), None);
        }
        assert_eq!(
            take_unproven(&shared, start + PROVE_TIMEOUT),
            Some("no_frames")
        );
        assert!(!needs_release(&shared));
    }

    #[test]
    fn a_changed_or_unknown_layout_restarts_the_wait() {
        let (shared, start) = start();
        let mut watch = Watch::default();
        for (tick, layout) in [
            Some(1),
            Some(1),
            Some(2),
            Some(2),
            None,
            Some(2),
            Some(2),
            Some(2),
            Some(2),
            Some(2),
        ]
        .into_iter()
        .enumerate()
        {
            let now = start + Duration::from_millis(250 * tick as u64);
            assert_eq!(watch.reopen(&shared, 1, now, layout, u8::eq), tick == 9);
        }
        note_image(&shared, 1);
        assert_eq!(take_unproven(&shared, start + PROVE_TIMEOUT), None);
    }

    #[test]
    fn no_reopen_during_recovery_or_after_the_deadline() {
        let (shared, start) = start();
        let mut watch = Watch::default();
        assert!(!watch.reopen(&shared, 1, start, Some(1), u8::eq));
        super::super::note_interruption(&shared, 1);
        assert!(!watch.reopen(&shared, 1, start + Duration::from_secs(1), Some(1), u8::eq));
        super::super::note_recovery(&shared, 1, start + Duration::from_secs(2));
        assert!(!watch.reopen(
            &shared,
            1,
            start + PROVE_TIMEOUT + Duration::from_secs(2),
            Some(1),
            u8::eq
        ));
    }

    #[test]
    fn no_reopen_after_an_image_or_for_an_old_capture() {
        let (shared, start) = start();
        let mut watch = Watch::default();
        for tick in 0..12 {
            let now = start + Duration::from_millis(250 * tick);
            if tick == 3 {
                start_proving(&shared, 2, now);
            }
            if tick == 5 {
                note_image(&shared, 2);
            }
            let generation = if tick < 5 { 1 } else { 2 };
            assert!(!watch.reopen(&shared, generation, now, Some(1), u8::eq));
        }
    }
}
