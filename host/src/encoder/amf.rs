//! Which graphics card AMF opens on.
//!
//! On its own, FFmpeg opens AMF on the card Windows lists first, which is
//! the one that shows the main screen. A PC can have two AMD cards with a
//! driver each: a Radeon and the graphics part of a Ryzen. Once this process
//! has used one of them, AMF can refuse the other ("codec not supported",
//! error 30; RX 7600S and Radeon 680M, December 2026). Pictures come from
//! ordinary memory, so the other card encodes them as well.

use std::fmt::Display;

use ffmpeg_next::codec::encoder::video::Encoder;
use tracing::warn;

pub(super) static CARDS: Cards = Cards::new();

/// An AMD card: its place in Windows' list, and its PCI device ID, which
/// stays when that place changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AmdCard {
    pub(crate) index: u32,
    pub(crate) device_id: u32,
}

/// The card AMF opened on after the first one refused, by device ID. Later
/// sessions open there at once. Kept until Restart.
pub(super) struct Cards(parking_lot::Mutex<Option<u32>>);

impl Cards {
    const fn new() -> Self {
        Self(parking_lot::Mutex::new(None))
    }

    /// The user clicked Restart, maybe after a driver update.
    pub(super) fn forget(&self) {
        *self.0.lock() = None;
    }

    /// `open` on the first card (`None`), or, where that fails, on one of
    /// the PC's AMD `cards`, if it has several. The first card's error is
    /// returned when none opens.
    fn open<T, E: Display>(
        &self,
        encoder: &str,
        cards: impl Fn() -> Vec<AmdCard>,
        mut open: impl FnMut(Option<u32>) -> Result<T, E>,
    ) -> Result<T, E> {
        let known = *self.0.lock();
        if let Some(known) = known {
            let card = cards().into_iter().find(|card| card.device_id == known);
            if let Some(Ok(session)) = card.map(|card| open(Some(card.index))) {
                return Ok(session);
            }
            self.forget();
        }
        let error = match open(None) {
            Ok(session) => return Ok(session),
            Err(error) => error,
        };
        let cards = cards();
        if cards.len() > 1 {
            for card in cards {
                if let Ok(session) = open(Some(card.index)) {
                    *self.0.lock() = Some(card.device_id);
                    warn!(encoder, %error, card = card.index,
                        "AMF did not open on the first graphics card; it runs on this one until Restart");
                    return Ok(session);
                }
            }
        }
        Err(error)
    }
}

/// Opens AMF on the first card, or on the PC's other AMD card.
pub(super) fn open(
    name: &str,
    context: &impl super::NewContext,
) -> Result<Encoder, ffmpeg_next::Error> {
    CARDS.open(name, cards, |card| {
        let encoder = context()?;
        let options = super::open_options(name, &encoder);
        match card {
            None => encoder.open_with(options),
            Some(_) => crate::diagnostics::while_probing(|| {
                super::nvenc::open_on_direct3d(encoder, options, card)
            }),
        }
    })
}

fn cards() -> Vec<AmdCard> {
    #[cfg(windows)]
    return crate::gpu::amd_cards();
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADEON: AmdCard = AmdCard {
        index: 1,
        device_id: 0x7480,
    };
    const RYZEN: AmdCard = AmdCard {
        index: 0,
        device_id: 0x1681,
    };

    /// Opens with `works` saying which cards take a session: what opened,
    /// and the cards tried in order.
    fn opens(
        way: &Cards,
        cards: &[AmdCard],
        works: &[Option<u32>],
    ) -> (Result<Option<u32>, String>, Vec<Option<u32>>) {
        let mut tried = Vec::new();
        let opened = way.open(
            "h264_amf",
            || cards.to_vec(),
            |card| {
                tried.push(card);
                works
                    .contains(&card)
                    .then_some(card)
                    .ok_or(format!("{card:?} refused"))
            },
        );
        (opened, tried)
    }

    #[test]
    fn a_card_that_encodes_is_the_only_one_tried() {
        let both = [RADEON, RYZEN];
        assert_eq!(
            opens(&Cards::new(), &both, &[None, Some(1)]),
            (Ok(None), vec![None])
        );
    }

    #[test]
    fn a_first_card_that_refuses_leaves_encoding_to_the_other_until_restart() {
        let way = Cards::new();
        let both = [RADEON, RYZEN];
        assert_eq!(
            opens(&way, &both, &[Some(1)]),
            (Ok(Some(1)), vec![None, Some(1)])
        );
        // The next session goes there at once, also at its new place.
        let moved = [AmdCard { index: 2, ..RADEON }, RYZEN];
        assert_eq!(
            opens(&way, &moved, &[Some(2)]),
            (Ok(Some(2)), vec![Some(2)])
        );
        way.forget();
        assert_eq!(opens(&way, &both, &[None]), (Ok(None), vec![None]));
    }

    #[test]
    fn a_card_that_went_away_leaves_encoding_to_the_first_again() {
        let way = Cards::new();
        assert!(opens(&way, &[RADEON, RYZEN], &[Some(1)]).0.is_ok());
        assert_eq!(opens(&way, &[RYZEN], &[None]), (Ok(None), vec![None]));
        // It is forgotten, too.
        assert_eq!(opens(&way, &[RADEON], &[None]), (Ok(None), vec![None]));
    }

    #[test]
    fn a_pc_without_another_amd_card_fails_as_before() {
        assert_eq!(
            opens(&Cards::new(), &[RADEON], &[]),
            (Err("None refused".into()), vec![None])
        );
        // Two cards that both refuse: the first card's error.
        assert_eq!(
            opens(&Cards::new(), &[RADEON, RYZEN], &[]).0,
            Err("None refused".into())
        );
    }
}
