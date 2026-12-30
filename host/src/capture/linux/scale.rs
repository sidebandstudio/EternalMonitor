//! Keep native panel pixels for text sizes when the encoder and the
//! compositor can do it. Never change a physical display's scale.
use super::{gnome, kde, layout::Display, Error, Host};
use crate::{
    capture::{connected_vdd_modes, second_screen::scale::Live, Scale},
    control::SharedControl,
    display_scale::Scales,
};
use std::time::{Duration, Instant};

type Pixels = (u32, u32);

impl Display {
    fn scales(&self) -> Option<&Scales> {
        self.layout
            .0
            .iter()
            .find(|p| p.name == self.name)?
            .scales
            .as_ref()
    }

    pub fn set_scale(&mut self, target: u32) -> Result<(), Error> {
        if !self.scales().is_some_and(|s| s.offered.contains(&target)) {
            return Err("Scale unavailable on this virtual output".into());
        }
        if kde() {
            self.scale_kde(target)?;
        } else {
            gnome::set_scale(self, target)?;
        }
        if self.scales().is_none_or(|s| s.now != target) {
            return Err("The desktop kept its previous scale".into());
        }
        Ok(())
    }
}

fn target(scales: &Scales, pixels: Pixels, scale: Scale) -> Option<u32> {
    match scale {
        Scale::Leave => None,
        Scale::Percent(percent) => scales.most(percent),
        Scale::Text(text) => Some(scales.text_sizes(pixels)?[text as usize]),
        Scale::DuoBigger => scales.most(200).max(Some(scales.text_sizes(pixels)?[2])),
    }
}

/// Per portal session. If the user changed the scale in the compositor,
/// leave it alone and remember it for the connected device.
pub(super) struct Text {
    choice: Option<(Pixels, Scale)>,
    applied: Option<(u32, u32)>,
    changed: Instant,
    judged: Instant,
    last_picture: Instant,
}

impl Text {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            choice: None,
            applied: None,
            changed: now,
            judged: now,
            last_picture: now,
        }
    }

    pub fn picture(&mut self, shared: &SharedControl) {
        let now = Instant::now();
        shared.sharp_text.shown(
            1,
            now.duration_since(self.last_picture),
            super::frame_budget_for(shared.effective_fps()),
        );
        self.last_picture = now;
    }

    pub fn accepts(&self, at: Instant) -> bool {
        at >= self.changed
    }

    pub fn changed(&mut self) {
        self.changed = Instant::now();
    }

    pub fn watch(&mut self, shared: &SharedControl) {
        if self.judged.elapsed() >= Duration::from_secs(1) {
            self.judged = Instant::now();
            shared
                .sharp_text
                .look(shared.effective_fps(), shared.planned_fps(), self.judged);
            if !crate::input::linux::locked() && shared.sharp_text.desktop_is_back() {
                self.choice = None;
            }
        }
    }

    /// The live size comes from PipeWire. A mode change and its first
    /// picture can be several monitor queries apart.
    pub fn settle(
        &mut self,
        host: &Host,
        shared: &SharedControl,
        panel: &mut Display,
        pixels: Pixels,
    ) -> bool {
        let scale = host
            .wanted(shared)
            .filter(|w| (w.mode.width, w.mode.height) == pixels)
            .map_or(Scale::Leave, |w| w.scale);
        let Some(scales) = panel.scales() else {
            if scale.is_text() {
                shared.sharp_text.too_few(pixels);
            }
            return false;
        };
        let live = Live::of(pixels, scales);
        shared.vdd_live.lock().scale = Some(live);
        if self.choice == Some((pixels, scale)) {
            if self.applied.is_some_and(|(_, value)| value != live.now) {
                self.applied = None;
                shared.sharp_text.stands(None);
                if let Some((device, modes)) = connected_vdd_modes(shared) {
                    let mut memory = shared.vdd_resolutions.lock();
                    if modes.first().is_some_and(|m| (m.width, m.height) == pixels)
                        && memory.keep_scale(device, &modes, live.now, live.three)
                    {
                        memory.save();
                    }
                }
            }
            return false;
        }
        self.choice = Some((pixels, scale));
        shared.sharp_text.begin();
        shared.sharp_text.stands(None);
        let previous = self.applied.take();
        let target = match scale {
            Scale::Leave => previous
                .filter(|(_, applied)| live.now == *applied)
                .map(|(original, _)| original),
            _ => target(scales, pixels, scale),
        };
        let Some(target) = target else {
            if scale.is_text() {
                shared.sharp_text.too_few(pixels);
            }
            return false;
        };
        if live.now != target {
            let result = panel.set_scale(target);
            self.changed();
            if let Err(error) = result {
                tracing::warn!(%error, target, "The desktop declined the second screen scale");
                if scale.is_text() {
                    shared
                        .sharp_text
                        .refused(pixels, crate::input::linux::locked());
                }
                return true;
            }
            shared.vdd_live.lock().scale = panel.scales().map(|s| Live::of(pixels, s));
        }
        if scale != Scale::Leave {
            self.applied = Some((previous.map_or(live.now, |(before, _)| before), target));
            shared.sharp_text.taken(pixels);
            shared.sharp_text.stands(scale.is_text().then_some(pixels));
        }
        live.now != target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vdd_settings::TextSize;

    #[test]
    fn text_needs_three_distinct_per_output_scales() {
        let mut s = Scales {
            now: 100,
            recommended: 100,
            offered: vec![100, 200],
        };
        let native = (2360, 1640);
        assert_eq!(target(&s, native, Scale::Text(TextSize::Normal)), None);
        s.offered = vec![100, 125, 150, 175, 200];
        assert_eq!(
            TextSize::ALL.map(|t| target(&s, native, Scale::Text(t))),
            [Some(100), Some(150), Some(200)]
        );
        assert_eq!(target(&s, native, Scale::Percent(175)), Some(175));
        assert_eq!(target(&s, native, Scale::Leave), None);
    }
}
