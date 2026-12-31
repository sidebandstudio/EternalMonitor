//! KWin's portal creates a 1920 × 1080 output *before* PipeWire opens it.
//! Unlike Mutter, KWin will not resize the output from the receiver's caps.
//! Configure the new connector by name. Output IDs change on every hotplug.
use super::{
    layout::{Display, Layout, Panel},
    Error, Size,
};
use crate::{arrangement::Side, input::CaptureGeometry};
use serde::Deserialize;
use std::{
    process::Command,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Point {
    x: i32,
    y: i32,
}
#[derive(Deserialize)]
struct Dimensions {
    width: u32,
    height: u32,
}
#[derive(Deserialize)]
struct Mode {
    id: String,
    size: Dimensions,
    #[serde(rename = "refreshRate", default)]
    hz: f64,
}
#[derive(Deserialize)]
struct Output {
    name: String,
    id: u32,
    #[serde(default)]
    priority: u32,
    connected: bool,
    enabled: bool,
    #[serde(default)]
    pos: Option<Point>,
    #[serde(default)]
    size: Option<Dimensions>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    rotation: u32,
    #[serde(default)]
    modes: Vec<Mode>,
    #[serde(default, rename = "currentModeId")]
    current: String,
}
#[derive(Deserialize)]
struct State {
    outputs: Vec<Output>,
}

fn doctor(args: &[String]) -> Result<Vec<u8>, Error> {
    let result = Command::new("timeout")
        .args(["3s", "kscreen-doctor"])
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .output()?;
    if !result.status.success() {
        return Err(format!("KDE refused the display change ({})", result.status).into());
    }
    Ok(result.stdout)
}

impl State {
    fn read() -> Result<Self, Error> {
        Ok(serde_json::from_slice(&doctor(&["-j".to_owned()])?)?)
    }
    fn active(&self) -> impl Iterator<Item = &Output> {
        self.outputs.iter().filter(|o| o.enabled && o.connected)
    }
    fn output(&self, name: &str) -> Result<&Output, Error> {
        self.active()
            .find(|o| o.name == name)
            .ok_or_else(|| "The KDE display was disconnected".into())
    }
    fn positions(
        &self,
        current: &Layout,
        wanted: &Layout,
        args: &mut Vec<String>,
    ) -> Result<(), Error> {
        for p in &wanted.0 {
            let old = current
                .screen(&p.name)
                .ok_or("The KDE display was removed")?;
            if (old.left, old.top) != (p.rect.left, p.rect.top) {
                let handle = selector(self.output(&p.name)?);
                args.push(format!(
                    "output.{handle}.position.{},{}",
                    p.rect.left, p.rect.top
                ));
            }
        }
        Ok(())
    }

    fn layout(&self) -> Result<Layout, Error> {
        let primary = self
            .active()
            .min_by_key(|o| o.priority)
            .ok_or("KDE reported no active display")?;
        let mut panels = Vec::new();
        for out in self.active() {
            let p = out.pos.as_ref().ok_or("Missing KDE monitor position")?;
            let s = out.size.as_ref().ok_or("Missing KDE monitor size")?;
            // The size KScreen serializes is already rotated but in
            // physical pixels. Positions, tablet mapping and KWin's
            // pointer regions all use logical coordinates.
            let scale = out.scale.unwrap_or(1.0);
            let width = (f64::from(s.width) / scale).round() as u32;
            let height = (f64::from(s.height) / scale).round() as u32;
            if !(1..=65535).contains(&width)
                || !(1..=65535).contains(&height)
                || !(0..=65535).contains(&p.x)
                || !(0..=65535).contains(&p.y)
            {
                return Err("Invalid KDE monitor geometry".into());
            }
            panels.push(Panel {
                scales: is_portal(&out.name).then(|| crate::display_scale::Scales {
                    now: (100.0 * scale).round() as u32,
                    recommended: 100,
                    offered: (100..=300)
                        .step_by(5)
                        .filter(|p| s.width * 100 >= 320 * p && s.height * 100 >= 240 * p)
                        .collect(),
                }),
                name: out.name.clone(),
                id: out.id,
                primary: out.id == primary.id,
                rect: CaptureGeometry {
                    left: p.x,
                    top: p.y,
                    width,
                    height,
                },
            });
        }
        Ok(Layout(panels))
    }
}

pub(super) fn read() -> Result<Layout, Error> {
    State::read()?.layout()
}

#[cfg(test)]
pub(super) fn refresh_rate(name: &str) -> Result<f64, Error> {
    let state = State::read()?;
    let out = state.output(name)?;
    out.current_mode()
        .map(|m| m.hz)
        .ok_or_else(|| "Missing active Plasma mode".into())
}

fn is_portal(name: &str) -> bool {
    name.starts_with("Virtual-virtual-xdp-kde-")
}

fn new_panel(
    before: &Layout,
    after: &Layout,
    mapping: Option<&str>,
) -> Result<Option<String>, Error> {
    let mut candidates = after
        .0
        .iter()
        .filter(|p| is_portal(&p.name) && before.screen(&p.name).is_none());
    let Some(candidate) = candidates.next() else {
        return Ok(None);
    };
    if candidates.next().is_some()
        || mapping
            .filter(|m| is_portal(m))
            .is_some_and(|m| m != candidate.name)
    {
        return Err("Cannot identify the new KDE display".into());
    }
    Ok(Some(candidate.name.clone()))
}

/// The KDE 6.3 picker does not have a Virtual bit and can return a monitor.
/// Never stream the user's existing screen on a request for Second Screen.
pub(super) fn identify(before: &Layout, mapping: Option<&str>) -> Result<Display, Error> {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let layout = read()?;
        if let Some(name) = new_panel(before, &layout, mapping)? {
            return Ok(Display { name, layout });
        }
        if Instant::now() >= until {
            return Err(super::CHOOSE_KDE_VIRTUAL.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn mode_size(out: &Output, size: Size) -> Size {
    // KScreen reports the mode before applying a left or right rotation.
    if matches!(out.rotation, 2 | 8) {
        Size {
            width: size.height,
            height: size.width,
        }
    } else {
        size
    }
}

impl Mode {
    fn fits(&self, size: Size) -> bool {
        self.size.width == u32::from(size.width) && self.size.height == u32::from(size.height)
    }
}

impl Output {
    fn current_mode(&self) -> Option<&Mode> {
        self.modes.iter().find(|m| m.id == self.current)
    }
}

fn nearest_mode(out: &Output, size: Size, fps: u32) -> Option<&Mode> {
    out.modes.iter().filter(|m| m.fits(size)).min_by(|a, b| {
        (a.hz - f64::from(fps))
            .abs()
            .total_cmp(&(b.hz - f64::from(fps)).abs())
    })
}

fn needs_custom_mode(out: &Output, size: Size, fps: u32) -> bool {
    nearest_mode(out, size, fps).is_none_or(|m| m.hz.round() != f64::from(fps))
}

/// Older KWin portals offer only one physical mode. KScreen can still
/// rotate that output without destroying its windows or the input grant.
/// Its reported size already includes the current rotation, but not scale.
fn fixed_mode(out: &Output, requested: Size) -> Option<(Size, Option<&'static str>)> {
    if !is_portal(&out.name) || out.modes.len() != 1 || out.current != out.modes[0].id {
        return None;
    }
    let pixels = out.size.as_ref()?;
    let mut size = Size {
        width: pixels.width.try_into().ok()?,
        height: pixels.height.try_into().ok()?,
    };
    if size.width == 0 || size.height == 0 || !matches!(out.rotation, 1 | 2 | 4 | 8) {
        return None;
    }
    let turn = size.width != size.height
        && requested.width != requested.height
        && (size.width < size.height) != (requested.width < requested.height);
    let rotation = turn.then(|| {
        std::mem::swap(&mut size.width, &mut size.height);
        if matches!(out.rotation, 2 | 8) {
            "normal"
        } else {
            "right"
        }
    });
    Some((size, rotation))
}

// kscreen-doctor's grammar splits on dots. Use the current numeric handle
// only for connector names that cannot be represented by this grammar.
fn selector(out: &Output) -> String {
    if out
        .name
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && !out.name.is_empty()
    {
        out.name.clone()
    } else {
        out.id.to_string()
    }
}

impl Display {
    /// Return the size PipeWire must actually deliver. Command-line callers
    /// requesting an exact size can still use the rotated native mode.
    pub fn fit_kde(
        &mut self,
        size: Size,
        fps: u32,
        allow_fixed: bool,
        verify_turn: impl FnOnce(Size) -> Result<bool, Error>,
    ) -> Result<Size, Error> {
        let Err(error) = self.resize(size, fps) else {
            return Ok(size);
        };
        let mut state = State::read()?;
        let out = state.output(&self.name)?;
        let Some((actual, rotation)) = fixed_mode(out, size) else {
            return Err(error);
        };
        if !allow_fixed && actual != size {
            return Err(error);
        }
        if let Some(turn) = rotation {
            state = self.turn_kde(&state, turn, actual)?;
            // Some fixed-mode KWin outputs advertise the new dimensions
            // but send empty buffers after turning. Keep the sharing grant
            // and restore the native orientation in that case.
            if turn != "normal" && !verify_turn(actual)? {
                let native = Size {
                    width: actual.height,
                    height: actual.width,
                };
                let live = State::read()?;
                if fixed_mode(live.output(&self.name)?, native) != Some((native, Some("normal"))) {
                    return Err("KDE changed the virtual output during rotation".into());
                }
                self.layout = self.turn_kde(&live, "normal", native)?.layout()?;
                if !allow_fixed {
                    return Err("KDE supplied no pixels for the rotated display".into());
                }
                tracing::warn!(
                    ?native,
                    "KDE supplied no pixels after rotation, restored the native mode"
                );
                return Ok(native);
            }
        }
        if actual != size {
            tracing::warn!(%error, ?size, ?actual, "Using KDE's fixed virtual display mode");
        }
        self.layout = state.layout()?;
        Ok(actual)
    }

    fn turn_kde(&self, state: &State, turn: &str, actual: Size) -> Result<State, Error> {
        let out = state.output(&self.name)?;
        let current = state.layout()?;
        let old = current.screen(&self.name).ok_or("Missing KDE output")?;
        let wanted = current.resized(&self.name, old.height, old.width)?;
        let mut args = vec![format!("output.{}.rotation.{turn}", selector(out))];
        state.positions(&current, &wanted, &mut args)?;
        doctor(&args)?;
        let state = State::read()?;
        if fixed_mode(state.output(&self.name)?, actual) != Some((actual, None)) {
            return Err("KDE did not apply the requested rotation".into());
        }
        Ok(state)
    }

    /// Use an existing mode if possible. Never add a mode to a physical
    /// monitor, even if it has the ID the virtual monitor had last time.
    fn resize(&mut self, size: Size, fps: u32) -> Result<(), Error> {
        if !is_portal(&self.name) {
            return Err("Only the portal output may change size".into());
        }
        let mut state = State::read()?;
        let out = state.output(&self.name)?;
        let mode = mode_size(out, size);
        if needs_custom_mode(out, mode, fps) {
            // A mode added for 60 Hz must not prevent adding 120 Hz at the
            // same size. Older Plasma versions may only offer a fixed mode.
            let output = selector(out);
            let (w, h) = (mode.width, mode.height);
            if let Err(error) = doctor(&[format!(
                "output.{output}.addCustomMode.{w}.{h}.{}.reduced",
                fps * 1000
            )]) {
                if nearest_mode(out, mode, fps).is_none() {
                    return Err(error);
                }
                tracing::debug!(%error, fps, "Using the closest available Plasma refresh rate");
            }
            // Some versions accept the command without adding a mode.
            state = State::read()?;
        }
        let out = state.output(&self.name)?;
        let chosen = nearest_mode(out, mode, fps).ok_or(
            "This KDE version cannot set the requested iPad resolution. Try 1920 × 1080 or update Plasma.",
        )?;
        if chosen.id != out.current {
            let id = &chosen.id;
            if !id.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Invalid KDE display mode".into());
            }
            let mut args = vec![format!("output.{}.mode.{id}", selector(out))];
            if !out.current_mode().is_some_and(|m| m.fits(mode)) {
                let current = state.layout()?;
                let scale = out.scale.unwrap_or(1.);
                let wanted = current.resized(
                    &self.name,
                    (f64::from(size.width) / scale).round() as u32,
                    (f64::from(size.height) / scale).round() as u32,
                )?;
                state.positions(&current, &wanted, &mut args)?;
            }
            doctor(&args)?;
            state = State::read()?;
        }
        let out = state.output(&self.name)?;
        if !out.current_mode().is_some_and(|m| m.fits(mode)) {
            return Err("KDE kept the previous resolution".into());
        }
        self.layout = state.layout()?;
        Ok(())
    }

    pub fn scale_kde(&mut self, percent: u32) -> Result<(), Error> {
        if !is_portal(&self.name) || !(100..=300).contains(&percent) {
            return Err("Invalid KDE virtual output scale".into());
        }
        let mut state = State::read()?;
        let current = state.layout()?;
        let output = state
            .outputs
            .iter_mut()
            .find(|o| o.enabled && o.connected && o.name == self.name)
            .ok_or("The KDE portal output was removed")?;
        let handle = selector(output);
        let scale = f64::from(percent) / 100.;
        output.scale = Some(scale);
        let rect = state
            .layout()?
            .screen(&self.name)
            .ok_or("Missing KDE monitor")?;
        let wanted = current.resized(&self.name, rect.width, rect.height)?;
        let mut args = vec![format!("output.{handle}.scale.{scale}")];
        state.positions(&current, &wanted, &mut args)?;
        doctor(&args)?;
        self.layout = read()?;
        Ok(())
    }

    pub fn move_kde(&mut self, side: Side) -> Result<(), Error> {
        let state = State::read()?;
        let current = state.layout()?;
        let wanted = current.place(&self.name, side)?;
        if !current.matches(&wanted) {
            let mut args = Vec::new();
            state.positions(&current, &wanted, &mut args)?;
            // One atomic KScreen change. Real monitors keep their sizes and
            // relative positions when the virtual display goes above or left.
            doctor(&args)?;
        }
        self.layout = read()?;
        if !self.layout.matches(&wanted) {
            return Err("KDE did not apply the requested position".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn panel(name: &str) -> Panel {
        Panel {
            scales: None,
            name: name.to_owned(),
            id: 0,
            primary: false,
            rect: CaptureGeometry {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            },
        }
    }

    #[test]
    fn only_a_unique_new_portal_screen_can_be_extended() {
        let mut desk = Layout(vec![
            panel("eDP-1"),
            panel("Virtual-1"),
            panel("Virtual-virtual-xdp-kde-old"),
        ]);
        let before = desk.clone();
        assert_eq!(new_panel(&before, &desk, None).unwrap(), None);
        desk.0.push(panel("HDMI-1"));
        assert_eq!(new_panel(&before, &desk, None).unwrap(), None);
        let new = "Virtual-virtual-xdp-kde-EternalMonitor";
        desk.0.push(panel(new));
        assert_eq!(
            new_panel(&before, &desk, Some(new)).unwrap().as_deref(),
            Some(new)
        );
        assert!(new_panel(&before, &desk, Some("Virtual-virtual-xdp-kde-other")).is_err());
        desk.0.push(panel("Virtual-virtual-xdp-kde-another"));
        assert!(new_panel(&before, &desk, None).is_err());
    }

    #[test]
    fn fractional_scale_and_rotation_use_the_compositors_pointer_coordinates() {
        let mut state: State = serde_json::from_str(
            r#"{"outputs":[
            {"name":"Virtual-virtual-xdp-kde-","id":1,"priority":2,"connected":true,"enabled":true,
             "pos":{"x":0,"y":0},"size":{"width":2360,"height":1240},"scale":1.5},
            {"name":"DP-1","id":2,"priority":1,"connected":true,"enabled":true,
             "pos":{"x":1573,"y":0},"size":{"width":1080,"height":1920},"rotation":2,"scale":1.25}
        ]}"#,
        )
        .unwrap();
        let layout = state.layout().unwrap();
        assert_eq!(layout.0[0].rect.width, 1573);
        assert_eq!(layout.0[0].rect.height, 827);
        assert_eq!(layout.bounds(), (1573 + 864, 1536));
        assert_eq!(
            mode_size(&state.outputs[1], "1080x1920".parse().unwrap()),
            "1920x1080".parse().unwrap()
        );
        state.outputs[1].scale = Some(0.0);
        assert!(state.layout().is_err());
    }

    #[test]
    fn single_mode_portal_turns_without_changing_the_pixel_count() {
        let mut out: Output = serde_json::from_str(
            r#"{
            "name":"Virtual-virtual-xdp-kde-","id":2,"enabled":true,"connected":true,
            "size":{"width":1920,"height":1080},"rotation":1,"scale":1.5,
            "currentModeId":"9","modes":[{"id":"9","size":{"width":1920,"height":1080}}]
        }"#,
        )
        .unwrap();
        let portrait = "1640x2360".parse().unwrap();
        let landscape = "2360x1240".parse().unwrap();
        let native = "1920x1080".parse().unwrap();
        let turned = "1080x1920".parse().unwrap();
        assert_eq!(fixed_mode(&out, landscape), Some((native, None)));
        assert_eq!(fixed_mode(&out, portrait), Some((turned, Some("right"))));
        assert_eq!(fixed_mode(&out, turned), Some((turned, Some("right"))));
        out.rotation = 8;
        out.size = Some(Dimensions {
            width: 1080,
            height: 1920,
        });
        assert_eq!(fixed_mode(&out, portrait), Some((turned, None)));
        assert_eq!(fixed_mode(&out, landscape), Some((native, Some("normal"))));
        out.name = "DP-1".into();
        assert_eq!(fixed_mode(&out, landscape), None);
        out.name = "Virtual-virtual-xdp-kde-".into();
        out.current = "10".into();
        assert_eq!(fixed_mode(&out, landscape), None);
        out.current = "9".into();
        out.modes.push(Mode {
            id: "10".into(),
            size: Dimensions {
                width: 2360,
                height: 1240,
            },
            hz: 60.,
        });
        assert_eq!(fixed_mode(&out, portrait), None);
    }

    #[test]
    fn prefer_the_nearest_actual_refresh_and_ignore_disconnected_outputs() {
        let state:State=serde_json::from_str(r#"{"outputs":[
            {"name":"DP-1","id":7,"connected":false,"enabled":false},
            {"name":"Virtual-1","id":2,"priority":0,"connected":true,"enabled":true,"pos":{"x":0,"y":0},"size":{"width":1280,"height":720}},
            {"name":"Virtual-virtual-xdp-kde-","id":1,"priority":1,"connected":true,"enabled":true,"pos":{"x":1280,"y":0},"size":{"width":2360,"height":1240},"currentModeId":"1","modes":[
                {"id":"1","size":{"width":1920,"height":1080},"refreshRate":60},
                {"id":"2","size":{"width":2360,"height":1240},"refreshRate":59.944},
                {"id":"3","size":{"width":2360,"height":1240},"refreshRate":120}
            ]}
        ]}"#).unwrap();
        let layout = state.layout().unwrap();
        assert_eq!(layout.0.len(), 2);
        assert!(layout.0[0].primary);
        assert_eq!(layout.bounds(), (3640, 1240));
        let panel = &state.outputs[2];
        let size = "2360x1240".parse().unwrap();
        assert_eq!(nearest_mode(panel, size, 60).unwrap().id, "2");
        assert_eq!(nearest_mode(panel, size, 120).unwrap().id, "3");
        assert!(!needs_custom_mode(panel, size, 60));
        assert!(!needs_custom_mode(panel, size, 120));
        assert!(needs_custom_mode(panel, size, 90));
        let fixed = "1920x1080".parse().unwrap();
        assert!(needs_custom_mode(panel, fixed, 120));
        assert_eq!(nearest_mode(panel, fixed, 120).unwrap().id, "1");
    }
}
