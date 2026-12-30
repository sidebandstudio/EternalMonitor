//! Input from the page: one small JSON array an event, checked before the
//! session relays it as any client's.

use eternal_wire::v2::control::{Finger, FingerPhase, Fingers, InputEvent, MAX_FINGERS_DOWN};

use crate::input::{KIND_HOVER, KIND_PENCIL, PHASE_CANCELLED};

/// The longest event the page can write.
const MAX_LEN: usize = 128;
const ALL_BUTTONS: u8 = 0b111;
const FULL_PRESSURE: u16 = 1000;

/// `[kind, phase, buttons, x, y, pressure, scroll x, scroll y, key, tilt x,
/// tilt y, time]`, with the kinds, phases and units of [`InputEvent`] and
/// the time in milliseconds on the page's clock.
type Tuple = (u8, u8, u8, u16, u16, u16, i16, i16, u16, i16, i16, u64);

/// The event in one message from the page, numbered `event_id`.
pub(super) fn parse(message: &[u8], event_id: u32) -> Option<InputEvent> {
    if message.len() > MAX_LEN {
        return None;
    }
    let (kind, phase, buttons, x, y, pressure, scroll_dx, scroll_dy, key, tilt_x, tilt_y, time) =
        serde_json::from_slice::<Tuple>(message).ok()?;
    if kind > KIND_HOVER
        || phase > PHASE_CANCELLED
        || buttons > ALL_BUTTONS
        || pressure > FULL_PRESSURE
    {
        return None;
    }
    Some(InputEvent {
        input_ver: if kind == KIND_PENCIL { 2 } else { 1 },
        kind,
        phase,
        buttons,
        event_id,
        x_norm: x,
        y_norm: y,
        pressure_x1000: pressure,
        scroll_dx,
        scroll_dy,
        keycode: key,
        modifiers: 0,
        client_time_us: page_time_us(time),
        tilt_x,
        tilt_y,
    })
}

/// An ordered input channel needs one copy of each lift. Each frame
/// contains every finger still down alongside any that just ended.
pub(super) fn fingers(message: &[u8], number: u32) -> Option<Fingers> {
    type Contact = (u8, u8, u16, u16, u16);
    let (contacts, time): (Vec<Contact>, u64) = serde_json::from_slice(message).ok()?;
    if contacts.is_empty() || contacts.len() > MAX_FINGERS_DOWN {
        return None;
    }
    let mut fingers: Vec<Finger> = Vec::with_capacity(contacts.len());
    for (contact, phase, x_norm, y_norm, radius) in contacts {
        if fingers.iter().any(|finger| finger.contact == contact) {
            return None;
        }
        fingers.push(Finger {
            contact,
            phase: match phase {
                0 => FingerPhase::Down,
                1 => FingerPhase::Lifted,
                2 => FingerPhase::Cancelled,
                _ => return None,
            },
            x_norm,
            y_norm,
            radius,
        });
    }
    Some(Fingers {
        number,
        client_time_us: page_time_us(time),
        fingers,
    })
}

/// The page's clock as the session takes it: microseconds, never 0, which
/// means no time. Its pings carry the same clock.
pub(super) fn page_time_us(ms: u64) -> u64 {
    ms.saturating_mul(1000).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{KIND_TEXT, PHASE_BEGAN};

    #[test]
    fn an_event_becomes_the_sessions() {
        let pen = parse(b"[1,0,1,32768,65535,725,0,0,0,-12,30,1500]", 9).unwrap();
        assert_eq!((pen.input_ver, pen.kind, pen.event_id), (2, KIND_PENCIL, 9));
        assert_eq!((pen.x_norm, pen.y_norm), (32_768, 65_535));
        assert_eq!((pen.pressure_x1000, pen.tilt_x, pen.tilt_y), (725, -12, 30));
        assert_eq!(pen.client_time_us, 1_500_000);
        let text = parse(b"[5,0,0,0,0,0,0,0,252,0,0,0]", 10).unwrap();
        assert_eq!((text.input_ver, text.kind), (1, KIND_TEXT));
        assert_eq!((text.phase, text.keycode), (PHASE_BEGAN, 252));
        assert_eq!(text.client_time_us, 1);
    }

    #[test]
    fn the_touchscreen_keeps_contacts_and_their_lifts_together() {
        let frame = fingers(b"[[[0,1,32768,65535,655],[8,0,183,732,3]],125]", 14).unwrap();
        assert_eq!(frame.number, 14);
        assert_eq!(frame.client_time_us, 125000);
        assert_eq!(frame.fingers[0].phase, FingerPhase::Lifted);
        assert_eq!(frame.fingers[0].radius, 655);
        assert_eq!(frame.fingers[1].contact, 8);
        assert_eq!(frame.fingers[1].phase, FingerPhase::Down);
        assert!(fingers(b"[[[7,2,1,1,0],[7,0,1,1,0]],201]", 15).is_none());
        assert!(fingers(b"[[[1,3,0,0,0]],200]", 15).is_none());
    }

    #[test]
    fn anything_else_is_left_out() {
        for wrong in [
            "[7,0,0,0,0,0,0,0,0,0,0,0]",
            "[0,4,0,0,0,0,0,0,0,0,0,0]",
            "[0,0,8,0,0,0,0,0,0,0,0,0]",
            "[0,0,0,65536,0,0,0,0,0,0,0,0]",
            "[0,0,0,-1,0,0,0,0,0,0,0,0]",
            "[0,0,0,0,0,1001,0,0,0,0,0,0]",
            "[0,0,0,0,0,0,0,0,0,0,0]",
            "[0,0,0,0.5,0,0,0,0,0,0,0,0]",
            "{\"kind\":0}",
            "[]",
            "",
        ] {
            assert_eq!(parse(wrong.as_bytes(), 1), None, "{wrong}");
        }
        let long = format!("[0,0,0,0,0,0,0,0,0,0,0,{}0]", " ".repeat(MAX_LEN));
        assert_eq!(parse(long.as_bytes(), 1), None);
    }
}
