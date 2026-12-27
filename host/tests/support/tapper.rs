//! What a connected iPad asks of the screen, and hears about it.

use eternal_host::control::SharedControl;
use eternal_host::screen_controls::Asker;
use eternal_wire::v2::control::{ScreenAsk, ScreenState, Wish};

pub struct Tapper<'a> {
    shared: &'a SharedControl,
    device: u64,
    number: u32,
}

impl<'a> Tapper<'a> {
    pub fn new(shared: &'a SharedControl, device: u64) -> Self {
        Self {
            shared,
            device,
            number: 0,
        }
    }

    fn asker(&self) -> Asker {
        Asker {
            session: self.shared.session.lock().session_id().unwrap(),
            device: self.device,
            after: None,
        }
    }

    pub fn tap(&mut self, kind: u8, value: u8) {
        self.number += 1;
        let wish = Wish {
            number: self.number,
            kind,
            value,
        };
        let ask = ScreenAsk { wishes: vec![wish] };
        self.shared.screen_controls.ask(self.asker(), &ask);
    }

    /// What the iPad hears. Every tap has been read by then.
    pub fn hears(&self) -> ScreenState {
        let state = self.shared.screen_controls.for_device(self.asker());
        let state = state.unwrap();
        assert_eq!(state.handled, self.number);
        state
    }
}
