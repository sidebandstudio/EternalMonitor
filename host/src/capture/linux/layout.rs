//! The desktop uses nonnegative output coordinates. The shared arrangement
//! UI puts the main screen at the origin. Only translate when applying a
//! change, keeping the relative positions of all existing displays.
use crate::arrangement::{self, MonitorName, Screen, Side};
use crate::capture::OutputInfo;
use crate::input::CaptureGeometry;

use super::{Error, Size};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Panel {
    pub name: String,
    pub id: u32,
    pub primary: bool,
    pub rect: CaptureGeometry,
    pub scales: Option<crate::display_scale::Scales>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Layout(pub Vec<Panel>);

#[derive(Clone)]
pub(super) struct Display {
    pub name: String,
    pub layout: Layout,
}

impl Display {
    pub fn move_to(&mut self, side: Side) -> Result<(), Error> {
        if super::kde() {
            self.move_kde(side)
        } else {
            super::gnome::move_to(self, side)
        }
    }
}

impl Layout {
    pub fn outputs(self) -> Vec<OutputInfo> {
        self.0
            .into_iter()
            .map(|p| OutputInfo {
                adapter_index: 0,
                output_index: p.id,
                device_name: p.name,
                width: p.rect.width,
                height: p.rect.height,
                left: p.rect.left,
                top: p.rect.top,
                is_primary: p.primary,
                adapter_name: "Wayland".into(),
                adapter_id: (0, 0),
            })
            .collect()
    }

    pub fn x11(outputs: &[OutputInfo]) -> Self {
        Self(
            outputs
                .iter()
                .map(|out| Panel {
                    scales: None,
                    name: out.device_name.clone(),
                    id: out.output_index,
                    primary: out.is_primary,
                    rect: CaptureGeometry {
                        left: out.left,
                        top: out.top,
                        width: out.width,
                        height: out.height,
                    },
                })
                .collect(),
        )
    }

    pub fn screen(&self, name: &str) -> Option<CaptureGeometry> {
        self.0.iter().find(|p| p.name == name).map(|p| p.rect)
    }

    pub fn screens(&self, ipad: Option<&str>) -> Vec<Screen> {
        let origin = self.0.iter().find(|p| p.primary).or_else(|| self.0.first());
        let (x, y) = origin.map_or((0, 0), |p| (p.rect.left, p.rect.top));
        self.0
            .iter()
            .map(|p| Screen {
                id: (0, p.id),
                ipad: Some(p.name.as_str()) == ipad,
                left: p.rect.left - x,
                top: p.rect.top - y,
                width: p.rect.width as i32,
                height: p.rect.height as i32,
            })
            .collect()
    }

    pub fn publish(&self, desk: &arrangement::Desk, ipad: Option<&str>, device: Option<u64>) {
        self.publish_at(desk, desk.moves(), ipad, device);
    }

    pub fn publish_at(
        &self,
        desk: &arrangement::Desk,
        moves: u64,
        ipad: Option<&str>,
        device: Option<u64>,
    ) {
        desk.named(
            self.0
                .iter()
                .map(|p| MonitorName {
                    id: (0, p.id),
                    device: p.name.clone(),
                    name: p.name.clone(),
                    built_in: p.name.starts_with("eDP") || p.name.starts_with("LVDS"),
                })
                .collect(),
        );
        desk.seen(moves, self.screens(ipad), device);
    }

    /// Produce a plan for an iPad beside the outermost monitor. The
    /// translation also makes room above/left of a screen at (0, 0).
    pub fn place(&self, ipad: &str, side: Side) -> Result<Self, Error> {
        let mut wanted = self.clone();
        let mut screens = self.screens(Some(ipad));
        let (x, y) = arrangement::spot(&screens, side).ok_or("No adjacent monitor")?;
        let second = screens
            .iter_mut()
            .find(|p| p.ipad)
            .ok_or("Missing second screen")?;
        second.left = x;
        second.top = y;
        let min_x = screens.iter().map(|p| p.left).min().unwrap_or(0);
        let min_y = screens.iter().map(|p| p.top).min().unwrap_or(0);
        for (panel, screen) in wanted.0.iter_mut().zip(screens) {
            panel.rect.left = screen.left - min_x;
            panel.rect.top = screen.top - min_y;
        }
        Ok(wanted)
    }

    /// Change only the virtual monitor's size. Keep a custom edge offset
    /// where possible and translate the desktop back to a nonnegative origin.
    pub fn resized(&self, ipad: &str, width: u32, height: u32) -> Result<Self, Error> {
        let screens =
            arrangement::resized(&self.screens(Some(ipad)), (width as i32, height as i32))
                .ok_or("Cannot resize this layout without separating or overlapping monitors")?;
        let min_x = screens.iter().map(|p| p.left).min().unwrap_or(0);
        let min_y = screens.iter().map(|p| p.top).min().unwrap_or(0);
        let mut wanted = self.clone();
        for p in &mut wanted.0 {
            let screen = screens
                .iter()
                .find(|s| s.id == (0, p.id))
                .ok_or("Missing screen in resized layout")?;
            p.rect = CaptureGeometry {
                left: screen.left - min_x,
                top: screen.top - min_y,
                width: screen.width as u32,
                height: screen.height as u32,
            };
        }
        Ok(wanted)
    }

    pub fn with_extension(
        &self,
        name: &str,
        size: Size,
        right: i32,
        side: Option<Side>,
    ) -> Result<Self, Error> {
        let mut result = self.clone();
        result.0.push(Panel {
            scales: None,
            name: name.into(),
            id: self.0.len() as u32,
            primary: false,
            rect: CaptureGeometry {
                left: right,
                top: 0,
                width: size.width.into(),
                height: size.height.into(),
            },
        });
        if let Some(side) = side {
            result.place(name, side)
        } else {
            Ok(result)
        }
    }

    pub fn bounds(&self) -> (u32, u32) {
        self.0.iter().fold((0, 0), |(w, h), p| {
            (
                w.max(p.rect.left.max(0) as u32 + p.rect.width),
                h.max(p.rect.top.max(0) as u32 + p.rect.height),
            )
        })
    }

    pub fn matches(&self, other: &Layout) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().all(|p| other.screen(&p.name) == Some(p.rect))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide() -> Layout {
        Layout(vec![Panel {
            scales: None,
            name: "eDP-1".into(),
            id: 0,
            primary: true,
            rect: CaptureGeometry {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            },
        }])
    }

    #[test]
    fn switching_size_keeps_the_join_and_custom_offset_on_each_side() {
        for side in [Side::Left, Side::Right, Side::Above, Side::Below] {
            let base = wide()
                .with_extension("iPad", "2360x1240".parse().unwrap(), 1920, Some(side))
                .unwrap();
            let resized = base.resized("iPad", 1640, 2360).unwrap();
            assert_eq!(
                arrangement::side_now(&resized.screens(Some("iPad"))),
                Some(side)
            );
            let own = resized.screen("eDP-1").unwrap();
            let extra = resized.screen("iPad").unwrap();
            assert_eq!((own.width, own.height), (1920, 1080));
            assert_eq!((extra.width, extra.height), (1640, 2360));
            match side {
                Side::Left => assert_eq!(own.left, 1640),
                Side::Right => assert_eq!(extra.left, 1920),
                Side::Above => assert_eq!(own.top, 2360),
                Side::Below => assert_eq!(extra.top, 1080),
            }
            let restored = resized.resized("iPad", 2360, 1240).unwrap();
            assert!(restored.matches(&base));
        }
    }

    #[test]
    fn every_side_touches_a_real_screen_and_keeps_the_primary_at_the_origin() {
        let mut own = wide();
        own.0.push(Panel {
            scales: None,
            name: "HDMI-1".into(),
            id: 1,
            primary: false,
            rect: CaptureGeometry {
                left: 1920,
                top: 0,
                width: 1600,
                height: 900,
            },
        });
        for side in [Side::Left, Side::Above, Side::Right, Side::Below] {
            let plan = own
                .with_extension(
                    "iPad",
                    Size {
                        width: 2360,
                        height: 1240,
                    },
                    3520,
                    Some(side),
                )
                .unwrap();
            let reported = plan.screens(Some("iPad"));
            assert_eq!(arrangement::side_now(&reported), Some(side));
            assert_eq!(&reported[..2], own.screens(None));
            assert!(plan.0.iter().all(|m| m.rect.top >= 0 && m.rect.left >= 0));
            assert_eq!(plan.place("iPad", side).unwrap(), plan);
        }
    }
}
