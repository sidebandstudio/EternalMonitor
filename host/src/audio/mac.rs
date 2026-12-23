//! This Mac's sound for the device, from ScreenCaptureKit: with the Screen
//! Recording grant the picture needs anyway, and without this app's own
//! sound. While it arrives the Mac itself is silent ([`super::quiet`]).
//! Without it, for whatever reason, the Mac plays.

use std::any::Any;
use std::time::{Duration, Instant};

use super::resample::PcmBlock;
use super::AudioResult;
use crate::capture::sck::{sound, CaptureFailure, Delivery};

/// How long to wait before trying a stream again that macOS ended: the
/// displays changed, or the Mac is locked or asleep.
const RETRY: Duration = Duration::from_secs(1);
/// How long a read may take, as with WASAPI: a stop is seen soon.
const READ: Duration = Duration::from_millis(10);

type Next = Box<dyn FnMut(Duration) -> Option<Delivery<PcmBlock>>>;

struct Live {
    next: Next,
    /// From the first sound on.
    quiet: Option<Box<dyn Any>>,
}

pub struct MacSource {
    open: Box<dyn FnMut() -> Result<Next, CaptureFailure>>,
    silence: Box<dyn FnMut() -> Box<dyn Any>>,
    live: Option<Live>,
    retry_at: Instant,
}

impl MacSource {
    pub fn new() -> Self {
        Self::with(
            || {
                let stream = sound::SoundStream::start()?;
                Ok(Box::new(move |wait| stream.next(wait)))
            },
            || {
                Box::new(super::quiet::Quiet::start().map_err(|error| {
                    tracing::warn!(%error, "This Mac can't be silenced; it plays too");
                }))
            },
        )
    }

    fn with(
        open: impl FnMut() -> Result<Next, CaptureFailure> + 'static,
        silence: impl FnMut() -> Box<dyn Any> + 'static,
    ) -> Self {
        Self {
            open: Box::new(open),
            silence: Box::new(silence),
            live: None,
            retry_at: Instant::now(),
        }
    }

    pub fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        let Some(live) = &mut self.live else {
            let now = Instant::now();
            if now < self.retry_at {
                std::thread::sleep(READ.min(self.retry_at - now));
                return Ok(None);
            }
            match (self.open)() {
                Ok(next) => self.live = Some(Live { next, quiet: None }),
                Err(failure) => self.lost(failure)?,
            }
            return Ok(None);
        };
        match (live.next)(READ) {
            Some(Delivery::Frame(mut block)) => {
                if live.quiet.is_none() {
                    block.discontinuity = true;
                    live.quiet = Some((self.silence)());
                }
                Ok(Some(block))
            }
            Some(Delivery::Stopped(failure)) => {
                self.lost(failure)?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// The Mac plays at once. An error is one that waiting doesn't mend.
    fn lost(&mut self, failure: CaptureFailure) -> AudioResult<()> {
        self.live = None;
        self.retry_at = Instant::now() + RETRY;
        match failure {
            CaptureFailure::PermissionDenied | CaptureFailure::StoppedByUser => {
                Err(failure.into_error(None))
            }
            failure => {
                tracing::info!(?failure, "This Mac's sound stopped; trying again");
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::resample::PcmFormat;
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;

    struct Silent(Rc<Cell<u32>>);
    impl Drop for Silent {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    fn block() -> Delivery<PcmBlock> {
        Delivery::Frame(PcmBlock {
            format: PcmFormat::STEREO_48K,
            samples: vec![0.25; 1920],
            capture_ts_us: 1,
            discontinuity: false,
        })
    }

    /// A source with one made-up stream per entry, and how many times the
    /// Mac is silenced right now.
    fn source(streams: Vec<Vec<Delivery<PcmBlock>>>) -> (MacSource, Rc<Cell<u32>>) {
        let streams = RefCell::new(VecDeque::from(streams));
        let silent = Rc::new(Cell::new(0));
        let count = Rc::clone(&silent);
        let open = move || -> Result<Next, CaptureFailure> {
            let mut stream = VecDeque::from(streams.borrow_mut().pop_front().unwrap());
            Ok(Box::new(move |_| stream.pop_front()))
        };
        let silence = move || -> Box<dyn Any> {
            count.set(count.get() + 1);
            Box::new(Silent(Rc::clone(&count)))
        };
        (MacSource::with(open, silence), silent)
    }

    fn until_sound(source: &mut MacSource) -> PcmBlock {
        loop {
            if let Some(block) = source.read().unwrap() {
                return block;
            }
        }
    }

    #[test]
    fn the_mac_is_silent_only_while_its_sound_arrives() {
        let ended = || Delivery::Stopped(CaptureFailure::Interrupted(-3821));
        let (mut source, silent) = source(vec![vec![block(), block(), ended()], vec![block()]]);
        assert!(source.read().unwrap().is_none());
        assert_eq!(silent.get(), 0, "silent before any sound came");
        assert!(until_sound(&mut source).discontinuity);
        assert_eq!(silent.get(), 1);
        assert!(!until_sound(&mut source).discontinuity);
        assert_eq!(silent.get(), 1);
        assert!(source.read().unwrap().is_none());
        assert_eq!(silent.get(), 0, "the stream ended and the Mac is silent");
        // It comes back by itself.
        source.retry_at = Instant::now();
        assert!(until_sound(&mut source).discontinuity);
        assert_eq!(silent.get(), 1);
        drop(source);
        assert_eq!(silent.get(), 0);
    }

    #[test]
    fn a_missing_grant_is_not_tried_again() {
        let stopped = Delivery::Stopped(CaptureFailure::PermissionDenied);
        let (mut source, silent) = source(vec![vec![block(), stopped]]);
        until_sound(&mut source);
        assert!(source.read().is_err());
        assert_eq!(silent.get(), 0);
    }
}
