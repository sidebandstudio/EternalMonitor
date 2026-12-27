//! Notices when the Mac can be controlled and when it can't: Accessibility
//! given or taken away, the Mac locked or unlocked. The window, the client's
//! controls and the input thread follow what is found here.

use std::time::Duration;

use tracing::{info, warn};

use crate::control::SharedControl;
use crate::input::InputBlocked;

/// How often it looks. Asking costs nothing and never shows a prompt.
const LOOK: Duration = Duration::from_secs(1);

/// Looks once before returning, so the first client hears the truth, and
/// then for as long as the app runs.
pub fn start(shared: &SharedControl, blocked: impl Fn() -> Option<InputBlocked> + Send + 'static) {
    note(shared, blocked());
    let shared = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("input-access".into())
        .spawn(move || loop {
            std::thread::sleep(LOOK);
            note(&shared, blocked());
        });
    if let Err(error) = spawned {
        warn!(%error, "Could not watch for the Accessibility permission");
    }
}

fn note(shared: &SharedControl, now: Option<InputBlocked>) {
    let before = std::mem::replace(&mut *shared.input_blocked.lock(), now);
    if before == now {
        return;
    }
    info!(?before, ?now, "Whether this Mac can be controlled changed");
    shared.input.recheck();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_noted_and_reaches_the_input_thread() {
        let mut shared = SharedControl::new(0, 1_000_000);
        let (thread, looked) = crate::input::InputThread::counting_looks();
        shared.input = std::sync::Arc::new(thread);
        let _stream = shared.input.begin(Default::default());
        for (now, looks) in [
            (Some(InputBlocked::NoPermission), 1),
            (Some(InputBlocked::NoPermission), 1),
            (None, 2),
            (Some(InputBlocked::ScreenLocked), 3),
        ] {
            note(&shared, now);
            assert_eq!(*shared.input_blocked.lock(), now);
            assert!(shared.input.wait_idle(Duration::from_secs(5)));
            assert_eq!(looked.load(std::sync::atomic::Ordering::SeqCst), looks);
        }
    }
}
