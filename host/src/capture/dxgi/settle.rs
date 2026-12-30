//! Duplicate DXGI presents carry no new detail. One exception is a still
//! ending on a coarse NVENC key picture: give it a single predictive frame.
//! Repeating arbitrary P pictures can cross the GOP boundary and turn a
//! clear still into a blockier, much larger key picture.
use parking_lot::Mutex;
use std::time::{Duration, Instant};

pub(super) fn unchanged(next: &[u8], previous: &[u8]) -> bool {
    // A sample can only disprove equality. Even a one-pixel edit passes.
    if next.len() != previous.len() || next.is_empty() {
        return false;
    }
    let stride = next.len() / 32;
    (1..32).all(|i| next[stride * i] == previous[stride * i]) && next == previous
}

pub(super) fn skip_duplicate(
    last_send: Instant,
    force_idr: bool,
    key_picture: &Mutex<Option<Instant>>,
) -> bool {
    !force_idr
        && !super::keepalive_due(last_send.elapsed(), false, true)
        && !due(last_send, key_picture)
}

pub(super) fn due(last_send: Instant, key_picture: &Mutex<Option<Instant>>) -> bool {
    if last_send.elapsed() < Duration::from_millis(90) {
        return false;
    }
    let mut key = key_picture.lock();
    if *key != Some(last_send) {
        return false;
    }
    *key = None;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_presents_skip_publication_but_keep_the_frame_budget() {
        use super::super::{frame_budget_for, Pace};
        let key = Mutex::new(None);
        let mut pace = Pace::default();
        let mut start = Instant::now();
        let readback = Duration::from_millis(3);
        for fps in [60, 60, 30, 30] {
            let budget = frame_budget_for(fps);
            assert!(skip_duplicate(Instant::now(), false, &key));
            let wait = pace.wait(start, start + readback, budget);
            assert_eq!(readback + wait, budget);
            start += budget;
        }
    }

    #[test]
    fn duplicate_exceptions_still_publish() {
        let now = Instant::now();
        let key = Mutex::new(None);
        assert!(!skip_duplicate(now, true, &key));
        assert!(!skip_duplicate(now - Duration::from_secs(1), false, &key));
        let coarse = now - Duration::from_millis(120);
        *key.lock() = Some(coarse);
        assert!(!skip_duplicate(coarse, false, &key));
        assert!(skip_duplicate(coarse, false, &key));
    }

    #[test]
    fn only_the_last_key_picture_gets_one_follow_up() {
        let at = Instant::now() - Duration::from_secs(1);
        let key = Mutex::new(Some(at));
        assert!(!due(at + Duration::from_millis(1), &key));
        assert!(due(at, &key));
        assert!(!due(at, &key));
    }

    #[test]
    fn single_pixel_changes_always_pass() {
        let old = [0; 8192];
        assert!(unchanged(&old, &old));
        let mut new = old;
        new[8101] = 1;
        assert!(!unchanged(&new, &old));
        assert!(!unchanged(&old[..4096], &old));
    }
}
