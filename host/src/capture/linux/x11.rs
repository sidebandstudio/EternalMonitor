//! RandR 1.5 can add a logical monitor without changing a physical output.
//! Keep the exact layout we created, so we never undo someone else's edit.
pub(super) mod cursor;
use super::{layout::Layout, Error, Size};
use crate::arrangement::Side;
use crate::input::CaptureGeometry;
use x11rb::{
    connection::Connection,
    protocol::{
        randr,
        xproto::{ConnectionExt, Window},
    },
    rust_connection::RustConnection,
};

/// RandR names are the same ones accepted by --output. Prefer the
/// monitor explicitly marked primary and otherwise the one at the origin.
pub(super) fn outputs() -> Vec<crate::capture::OutputInfo> {
    list().unwrap_or_else(|error| {
        tracing::debug!(%error, "Could not list X11 monitors");
        Vec::new()
    })
}

pub(super) fn list() -> Result<Vec<crate::capture::OutputInfo>, Error> {
    let (c, index) = x11rb::connect(None)?;
    let root = c.setup().roots[index].root;
    randr::query_version(&c, 1, 5)?.reply()?;
    let monitors = randr::get_monitors(&c, root, true)?.reply()?.monitors;
    let primary = monitors
        .iter()
        .position(|m| m.primary)
        .or_else(|| monitors.iter().position(|m| m.x == 0 && m.y == 0))
        .unwrap_or(0);
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let name = c.get_atom_name(m.name)?.reply()?.name;
            Ok(crate::capture::OutputInfo {
                adapter_index: index as u32,
                output_index: i as u32,
                device_name: String::from_utf8(name)?,
                width: u32::from(m.width),
                height: u32::from(m.height),
                left: i32::from(m.x),
                top: i32::from(m.y),
                is_primary: i == primary,
                adapter_name: "X11".into(),
                adapter_id: (0, 0),
            })
        })
        .collect()
}

pub(super) struct Display {
    connection: RustConnection,
    root: Window,
    before: (u16, u16, u32, u32),
    canvas: (u16, u16),
    owned: Option<randr::MonitorInfo>,
    connector: Option<Connector>,
    change: Option<Change>,
    selected: Option<u32>,
    rect: CaptureGeometry,
}

impl Display {
    pub fn open(
        extend: Option<Size>,
        output: Option<&str>,
        fps: u32,
        input: bool,
        side: Option<Side>,
    ) -> Result<Self, Error> {
        let (connection, index) = x11rb::connect(None)?;
        let screen = &connection.setup().roots[index];
        let root = screen.root;
        let (w, h) = (screen.width_in_pixels, screen.height_in_pixels);
        let before = (
            w,
            h,
            screen.width_in_millimeters.into(),
            screen.height_in_millimeters.into(),
        );
        let mut display = Self {
            connection,
            root,
            before,
            canvas: (w, h),
            owned: None,
            connector: None,
            change: None,
            selected: None,
            rect: CaptureGeometry {
                left: 0,
                top: 0,
                width: w.into(),
                height: h.into(),
            },
        };
        let c = &display.connection;
        if let Some(size) = extend {
            randr::query_version(c, 1, 5)?.reply()?;
            let atom = c.intern_atom(false, b"EternalMonitor")?.reply()?.atom;
            let monitors = randr::get_monitors(c, root, false)?.reply()?.monitors;
            if monitors.iter().any(|m| m.name == atom) {
                return Err("An EternalMonitor output already exists. Use --output EternalMonitor to share it.".into());
            }
            let free = unused_output(c, root)?;
            let name = free
                .as_ref()
                .map_or("EternalMonitor", |(_, name)| name.as_str());
            let before = Layout::x11(&list()?);
            let plan = before.with_extension(name, size, w.into(), side)?;
            let rect = plan.screen(name).ok_or("Missing X11 second screen")?;
            let (width, height) = display.size_for(&plan)?;
            // Some servers clamp the cursor to real CRTCs. Prefer a driver
            // output to a monitor that only extends the framebuffer.
            let change = Change { before, plan };
            if let Some(output) = free {
                let connector = Connector::enable(output, size, fps, &change, rect)?;
                display.change = Some(change);
                display.connector = Some(connector);
                display.canvas = (width, height);
                display.rect = rect;
                display.check()?;
                return Ok(display);
            }
            if input {
                return Err("Interactive X11 extension needs a free VIRTUAL or DUMMY connector. Use --mirror --output NAME on an active display instead.".into());
            }
            eprintln!("No virtual connector. Creating a logical monitor. Some desktops restrict the pointer to physical outputs.");
            let mm = |px: u16| u32::from(px) * 254 / 960;
            let monitor = randr::MonitorInfo {
                name: atom,
                primary: false,
                automatic: false,
                x: i16::try_from(rect.left)?,
                y: i16::try_from(rect.top)?,
                width: size.width,
                height: size.height,
                width_in_millimeters: mm(size.width),
                height_in_millimeters: mm(size.height),
                outputs: vec![],
            };
            if change.shifts() {
                change.apply(&[], (width, height), false)?;
            } else {
                randr::set_screen_size(c, root, width, height, mm(width), mm(height))?.check()?;
            }
            display.change = Some(change);
            display.canvas = (width, height);
            display.rect = area(&monitor);
            // If the server refuses the monitor, Drop still restores the canvas.
            randr::set_monitor(c, root, monitor.clone())?.check()?;
            display.owned = Some(monitor);
            display.check()?;
        } else if let Some(output) = output {
            randr::query_version(c, 1, 5)?.reply()?;
            let monitors = randr::get_monitors(c, root, true)?.reply()?.monitors;
            let atom = c.intern_atom(true, output.as_bytes())?.reply()?.atom;
            let monitor = monitors
                .iter()
                .find(|m| m.name == atom)
                .ok_or("Unknown X11 monitor. Check xrandr --listmonitors.")?;
            display.rect = area(monitor);
            display.selected = Some(atom);
            if display.rect.left < 0 || display.rect.top < 0 {
                return Err("Monitor is outside the X11 screen".into());
            }
        }
        Ok(display)
    }

    pub fn ease(
        &self,
        last: &mut Option<super::crossing::Point>,
        input: &crate::input::linux::Channel,
    ) -> Result<(), Error> {
        let (Some(name), Some(change)) = (self.name(), self.change.as_ref()) else {
            return Ok(());
        };
        let p = self.connection.query_pointer(self.root)?.reply()?;
        let here = (i32::from(p.root_x), i32::from(p.root_y));
        if !input.local_pointer_at(self.rect(), here) {
            *last = None;
            return Ok(());
        }
        if let Some(there) = last
            .replace(here)
            .and_then(|old| change.plan.crossing(name, old, here))
        {
            // XTEST and a real mouse can have moved again while the reply
            // was on the wire. Warp only from the same source pixel.
            self.connection
                .warp_pointer(
                    self.root,
                    self.root,
                    p.root_x,
                    p.root_y,
                    1,
                    1,
                    there.0.try_into()?,
                    there.1.try_into()?,
                )?
                .check()?;
            *last = None;
        }
        Ok(())
    }

    pub fn name(&self) -> Option<&str> {
        self.connector
            .as_ref()
            .map(|output| output.name.as_str())
            .or(self.owned.as_ref().map(|_| "EternalMonitor"))
    }

    pub fn canvas(&self) -> (u32, u32) {
        (self.canvas.0.into(), self.canvas.1.into())
    }

    pub fn rect(&self) -> CaptureGeometry {
        self.rect
    }

    fn size_for(&self, plan: &Layout) -> Result<(u16, u16), Error> {
        let range = randr::get_screen_size_range(&self.connection, self.root)?.reply()?;
        let (width, height) = plan.bounds();
        let width = u16::try_from(width).map_err(|_| "Desktop is too wide")?;
        let height = u16::try_from(height).map_err(|_| "Desktop is too tall")?;
        if width > range.max_width
            || height > range.max_height
            || width > i16::MAX as u16
            || height > i16::MAX as u16
        {
            return Err(format!(
                "X11 supports up to {}×{} here. Try a smaller second screen.",
                range.max_width, range.max_height
            )
            .into());
        }
        Ok((width, height))
    }

    pub fn reusable(&self) -> bool {
        self.connector.is_some()
    }

    // Restart ximagesrc on the new rectangle without unplugging the
    // connector. Otherwise the window manager evacuates all its windows.
    pub fn reconfigure(&mut self, size: Size, fps: u32, side: Option<Side>) -> Result<(), Error> {
        self.check()?;
        let connector = self.connector.as_ref().ok_or("Missing X11 connector")?;
        connector.check(&self.connection)?;
        let change = self.change.as_ref().ok_or("Missing saved layout")?;
        let plan =
            change
                .before
                .with_extension(&connector.name, size, self.before.0.into(), side)?;
        let rect = plan
            .screen(&connector.name)
            .ok_or("Missing X11 second screen")?;
        let canvas = self.size_for(&plan)?;
        let transition = Change {
            before: change.plan.clone(),
            plan,
        };
        let replacement = if rect.width != self.rect.width
            || rect.height != self.rect.height
            || fps != connector.requested_hz
        {
            Some(Connector::enable(
                (connector.id, connector.name.clone()),
                size,
                fps,
                &transition,
                rect,
            )?)
        } else {
            if transition.shifts() {
                transition.apply(&[], canvas, false)?;
            }
            None
        };
        self.canvas = canvas;
        self.rect = rect;
        self.change.as_mut().unwrap().plan = transition.plan;
        if let Some(next) = replacement {
            let previous = self.connector.replace(next).unwrap();
            previous.discard()?;
        }
        self.check()
    }

    pub fn check(&self) -> Result<(), Error> {
        let actual = self.connection.get_geometry(self.root)?.reply()?;
        if (actual.width, actual.height) != self.canvas {
            return Err("The X11 desktop size changed. Restart sharing.".into());
        }
        self.check_output()
    }

    fn check_output(&self) -> Result<(), Error> {
        if let Some(atom) = self.selected {
            let listed = randr::get_monitors(&self.connection, self.root, true)?.reply()?;
            if !listed
                .monitors
                .iter()
                .any(|m| m.name == atom && area(m) == self.rect)
            {
                return Err("The selected monitor moved or disconnected".into());
            }
        }
        if let Some(connector) = &self.connector {
            let active = randr::get_monitors(&self.connection, self.root, true)?.reply()?;
            if !active
                .monitors
                .iter()
                .any(|m| m.outputs.contains(&connector.id) && area(m) == self.rect)
            {
                return Err("The second display was moved or disconnected".into());
            }
        }
        if let Some(owned) = &self.owned {
            let listed = randr::get_monitors(&self.connection, self.root, false)?.reply()?;
            if !listed.monitors.iter().any(|m| {
                m.name == owned.name && area(m) == self.rect && m.outputs.is_empty() && !m.automatic
            }) {
                return Err("The X11 second screen was removed or moved".into());
            }
        }
        Ok(())
    }

    pub fn source(&self) -> String {
        let CaptureGeometry {
            left,
            top,
            width,
            height,
        } = self.rect;
        let right = left as u32 + width - 1;
        let bottom = top as u32 + height - 1;
        format!("ximagesrc name=desktop show-pointer=true use-damage=false startx={left} starty={top} endx={right} endy={bottom}")
    }

    fn restore(&self) -> Result<(), Error> {
        let (w, h, mm_w, mm_h) = self.before;
        // A desktop can have unused framebuffer space. The connector or
        // logical monitor still belongs to us even if it fit without a resize.
        let Some(change) = &self.change else {
            return Ok(());
        };
        let c = &self.connection;
        if let Some(connector) = &self.connector {
            self.check_output()?;
            connector.check(c)?;
            let now = c.get_geometry(self.root)?.reply()?;
            let off = ["--output", &connector.name, "--off"];
            if (now.width, now.height) == self.canvas && change.plan.matches(&Layout::x11(&list()?))
            {
                change.apply(&off, (w, h), true)?;
            } else {
                // A hotplug or system settings edit wins. Only turn off
                // our unchanged mode, leaving the other outputs alone.
                xrandr(&off)?;
            }
            return connector.discard();
        }
        let unchanged = change.shifts()
            && list().is_ok_and(|live| {
                let mut plan = change.plan.clone();
                if self.owned.is_none() {
                    plan.0.pop();
                }
                plan.matches(&Layout::x11(&live))
            });
        if let Some(monitor) = &self.owned {
            self.check_output()?;
            randr::delete_monitor(c, self.root, monitor.name)?.check()?;
        }
        let now = c.get_geometry(self.root)?.reply()?;
        if (now.width, now.height) == self.canvas {
            if unchanged {
                return change.apply(&[], (w, h), true);
            }
            let remaining = randr::get_monitors(c, self.root, false)?.reply()?.monitors;
            if remaining.iter().all(|m| {
                i32::from(m.x) + i32::from(m.width) <= i32::from(w)
                    && i32::from(m.y) + i32::from(m.height) <= i32::from(h)
            }) {
                randr::set_screen_size(c, self.root, w, h, mm_w, mm_h)?.check()?;
            }
        }
        Ok(())
    }
}

fn area(m: &randr::MonitorInfo) -> CaptureGeometry {
    CaptureGeometry {
        left: m.x.into(),
        top: m.y.into(),
        width: m.width.into(),
        height: m.height.into(),
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if let Err(e) = self.restore() {
            eprintln!("Could not restore X11 layout. Check Display Settings. {e}");
        }
    }
}

fn unused_output(c: &RustConnection, root: Window) -> Result<Option<(u32, String)>, Error> {
    let resources = randr::get_screen_resources_current(c, root)?.reply()?;
    for id in resources.outputs {
        let out = randr::get_output_info(c, id, resources.config_timestamp)?.reply()?;
        let name = String::from_utf8_lossy(&out.name);
        if out.crtc == 0
            && ["DUMMY", "VIRTUAL"].iter().any(|p| {
                name.strip_prefix(p)
                    .is_some_and(|n| n.parse::<u16>().is_ok())
            })
        {
            return Ok(Some((id, name.into_owned())));
        }
    }
    Ok(None)
}

fn xrandr(args: &[&str]) -> Result<(), Error> {
    let out = std::process::Command::new("xrandr").args(args).output()?;
    if !out.status.success() {
        return Err(format!(
            "RandR refused the virtual mode. {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(())
}

/// xrandr applies the mode and every translated output in one transaction.
/// Keep the original positions to restore them only while our plan is live.
struct Change {
    before: Layout,
    plan: Layout,
}

impl Change {
    fn shifts(&self) -> bool {
        self.before
            .0
            .iter()
            .any(|p| self.plan.screen(&p.name) != Some(p.rect))
    }

    fn args(
        &self,
        base: &[&str],
        (width, height): (u16, u16),
        restore: bool,
    ) -> Result<Vec<String>, Error> {
        let mut args = base.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        args.extend(["--fb".into(), format!("{width}x{height}")]);
        for panel in &self.before.0 {
            // The mode change already includes this output’s new position.
            if base.starts_with(&["--output", &panel.name]) {
                continue;
            }
            let after = self
                .plan
                .screen(&panel.name)
                .ok_or("An output disappeared")?;
            if panel.rect != after {
                let pos = if restore { panel.rect } else { after };
                args.extend([
                    "--output".into(),
                    panel.name.clone(),
                    "--pos".into(),
                    format!("{}x{}", pos.left, pos.top),
                ]);
            }
        }
        Ok(args)
    }

    fn apply(&self, base: &[&str], size: (u16, u16), restore: bool) -> Result<(), Error> {
        let args = self.args(base, size, restore)?;
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        if !restore {
            if !self.before.matches(&Layout::x11(&list()?)) {
                return Err("The desktop changed before the iPad could be placed".into());
            }
            let mut check = vec!["--dryrun"];
            check.extend(&args);
            xrandr(&check)?;
        }
        xrandr(&args)
    }
}

struct Connector {
    id: u32,
    name: String,
    modeline: String,
    mode: u32,
    requested_hz: u32,
}
impl Connector {
    fn check(&self, c: &RustConnection) -> Result<(), Error> {
        let info = randr::get_output_info(c, self.id, 0)?.reply()?;
        let mode = randr::get_crtc_info(c, info.crtc, 0)?.reply()?.mode;
        if mode != self.mode {
            return Err("The user changed the second screen mode".into());
        }
        Ok(())
    }

    fn discard(&self) -> Result<(), Error> {
        xrandr(&["--delmode", &self.name, &self.modeline])?;
        xrandr(&["--rmmode", &self.modeline])
    }

    fn enable(
        (id, name): (u32, String),
        size: Size,
        fps: u32,
        change: &Change,
        rect: CaptureGeometry,
    ) -> Result<Self, Error> {
        let timing = std::process::Command::new("cvt")
            .args([
                size.width.to_string(),
                size.height.to_string(),
                fps.to_string(),
            ])
            .output()
            .map_err(|e| format!("Install cvt (xcvt) for X11 second screens. {e}"))?;
        let text = String::from_utf8(timing.stdout)?;
        let line = text
            .lines()
            .find(|s| s.starts_with("Modeline "))
            .ok_or("cvt did not return a modeline")?;
        let mut fields: Vec<_> = line.split_whitespace().skip(2).collect();
        // CVT rounds active pixels to eight. Keep its total and blanking
        // timings but expose the exact even panel width (e.g. 2388).
        let active = size.width.to_string();
        if fields
            .get(2)
            .and_then(|w| w.parse::<u16>().ok())
            .is_none_or(|w| w <= size.width)
        {
            return Err("Invalid horizontal sync timing from cvt".into());
        }
        fields[1] = &active;
        let modeline = format!(
            "EternalMonitor-{}-{:08x}",
            std::process::id(),
            getrandom::u32()?
        );
        let mut args = vec!["--newmode", modeline.as_str()];
        args.extend(fields);
        xrandr(&args)?;
        let attach = || -> Result<u32, Error> {
            xrandr(&["--addmode", &name, &modeline])?;
            let (c, _) = x11rb::connect(None)?;
            let (width, height) = change.plan.bounds();
            change.apply(
                &[
                    "--output",
                    &name,
                    "--mode",
                    &modeline,
                    "--pos",
                    &format!("{}x{}", rect.left, rect.top),
                ],
                (width.try_into()?, height.try_into()?),
                false,
            )?;
            let output = randr::get_output_info(&c, id, 0)?.reply()?;
            let crtc = randr::get_crtc_info(&c, output.crtc, 0)?.reply()?;
            Ok(crtc.mode)
        };
        let mode = attach().inspect_err(|_| {
            let _ = xrandr(&["--delmode", &name, &modeline]);
            let _ = xrandr(&["--rmmode", &modeline]);
        })?;
        Ok(Self {
            id,
            name,
            modeline,
            mode,
            requested_hz: fps,
        })
    }
}

/// Read the timing of the active RandR mode, independently of the frame
/// rate negotiated with ximagesrc. The test driver uses progressive CVT.
#[cfg(test)]
pub(super) fn refresh_rate(name: &str) -> Result<f64, Error> {
    let (c, index) = x11rb::connect(None)?;
    let root = c.setup().roots[index].root;
    let resources = randr::get_screen_resources_current(&c, root)?.reply()?;
    for id in resources.outputs {
        let out = randr::get_output_info(&c, id, resources.config_timestamp)?.reply()?;
        if out.name != name.as_bytes() || out.crtc == 0 {
            continue;
        }
        let crtc = randr::get_crtc_info(&c, out.crtc, resources.config_timestamp)?.reply()?;
        let timing = resources
            .modes
            .iter()
            .find(|m| m.id == crtc.mode)
            .ok_or("Missing active X11 timing")?;
        return Ok(f64::from(timing.dot_clock)
            / f64::from(timing.htotal)
            / f64::from(timing.vtotal));
    }
    Err("Missing active X11 output".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated Xorg server and /dev/uinput"]
    fn pencil_moves_the_pointer_from_the_main_monitor_to_the_ipad() {
        use crate::capture::linux::Options;
        use crate::input::{linux::Channel, Sink, KIND_PENCIL, PHASE_BEGAN, PHASE_MOVED};
        use eternal_wire::v2::control::InputEvent;
        use std::time::{Duration, Instant};
        use x11rb::protocol::xproto::KeyButMask;

        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("xorg-touch")
        );
        let original = Layout::x11(&list().unwrap());
        assert_eq!(original.bounds(), (1280, 720));
        let options = Options {
            extend: Some("2360x1240".parse().unwrap()),
            input: false,
            pen: true,
            ..Default::default()
        };
        let display = Display::open(options.extend, None, 60, true, None).unwrap();
        let area = display.rect();
        assert_eq!((area.left, area.top), (1280, 0));
        let (c, index) = x11rb::connect(None).unwrap();
        let root = c.setup().roots[index].root;
        let pointer = || c.query_pointer(root).unwrap().reply().unwrap();
        let mut input = Channel::new(true, None).unwrap();
        input
            .attach(9, &options, None, Some(display.canvas()))
            .unwrap();
        // Hover at the blocked part of the left edge, then put the tip down
        // at the opposite corner without hovering there first. Neither
        // action should need general mouse or keyboard permission.
        for (event_id, phase, x_norm, x) in
            [(1, PHASE_MOVED, 0, 1280), (2, PHASE_BEGAN, u16::MAX, 3639)]
        {
            c.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, 100, 100)
                .unwrap()
                .check()
                .unwrap();
            assert_eq!(pointer().root_x, 100);
            let down = phase == PHASE_BEGAN;
            let pencil = InputEvent {
                input_ver: 1,
                kind: KIND_PENCIL,
                phase,
                buttons: down.into(),
                event_id,
                x_norm,
                y_norm: u16::MAX,
                pressure_x1000: if down { 600 } else { 0 },
                scroll_dx: 0,
                scroll_dy: 0,
                keycode: 0,
                modifiers: 0,
                client_time_us: 0,
                tilt_x: 0,
                tilt_y: 0,
            };
            input.relay(9, &pencil, area, false);
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let actual = pointer();
                if (actual.root_x, actual.root_y) == (x, 1239) {
                    if !down {
                        assert!(!actual.mask.contains(KeyButMask::BUTTON1));
                    }
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Pencil phase {phase}: {actual:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!input.local_pointer_at(area, (x.into(), 1239)));
        }
        input.detach();
        drop(display);
        assert!(Layout::x11(&list().unwrap()).matches(&original));
    }

    #[test]
    #[ignore = "requires an isolated Xorg server with libinput and /dev/uinput"]
    fn direct_multitouch_reaches_the_second_screen_and_lifts_on_disconnect() {
        use crate::input::{linux::Channel, Sink, Touch};
        use eternal_wire::v2::control::{Finger, FingerPhase, Fingers};
        use std::time::{Duration, Instant};
        use x11rb::protocol::{xinput, Event};
        use xinput::XIEventMask as Mask;
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("xorg-touch")
        );
        let original = Layout::x11(&list().unwrap());
        assert_eq!(original.0.len(), 1);
        assert_eq!(original.0[0].name, "DUMMY0");
        assert_eq!(original.bounds(), (1280, 720));
        let display =
            Display::open(Some("2360x1240".parse().unwrap()), None, 60, true, None).unwrap();
        let area = display.rect();
        assert_eq!(area.left, 1280);
        let canvas = Some(display.canvas());
        let mut input = Channel::new(false, None).unwrap();
        let mut options = crate::capture::linux::Options::default();
        input.attach(2, &options, None, canvas).unwrap();
        assert_eq!(input.touch(), Touch::Missing);
        input.detach();
        let (c, index) = x11rb::connect(None).unwrap();
        let root = c.setup().roots[index].root;
        xinput::xi_query_version(&c, 2, 2).unwrap().reply().unwrap();
        xinput::xi_select_events(
            &c,
            root,
            &[xinput::EventMask {
                deviceid: xinput::Device::ALL_MASTER.into(),
                mask: vec![Mask::TOUCH_BEGIN | Mask::TOUCH_UPDATE | Mask::TOUCH_END],
            }],
        )
        .unwrap()
        .check()
        .unwrap();
        options.input = true;
        input.attach(9, &options, None, canvas).unwrap();
        assert_eq!(input.touch(), Touch::Ready);
        let finger = |contact, x| Finger {
            contact,
            phase: FingerPhase::Down,
            x_norm: x,
            y_norm: 49151,
            radius: 123,
        };
        let send = |input: &mut Channel, number, fingers| {
            input.fingers(
                9,
                &Fingers {
                    number,
                    client_time_us: 0,
                    fingers,
                },
                area,
                false,
            );
        };
        let next = || {
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                match c.poll_for_event().unwrap() {
                    Some(Event::XinputTouchBegin(e)) => {
                        break ("down", e.detail, e.root_x >> 16, e.root_y >> 16)
                    }
                    Some(Event::XinputTouchUpdate(e)) => {
                        break ("move", e.detail, e.root_x >> 16, e.root_y >> 16)
                    }
                    Some(Event::XinputTouchEnd(e)) => {
                        break ("up", e.detail, e.root_x >> 16, e.root_y >> 16)
                    }
                    _ => {}
                }
                assert!(Instant::now() < until, "missing XInput contact");
                std::thread::sleep(Duration::from_millis(8));
            }
        };
        let contacts = vec![finger(41, 16384), finger(77, 49151)];
        send(&mut input, 1, contacts.clone());
        send(&mut input, 1, contacts);
        let mut pair = [next(), next()];
        pair.sort_by_key(|p| p.2);
        eprintln!("XInput contacts {pair:?}");
        assert!(pair.iter().all(|p| p.0 == "down" && (p.3 - 929).abs() <= 1));
        assert_ne!(pair[0].1, pair[1].1);
        assert!((pair[0].2 - 1869).abs() <= 1 && (pair[1].2 - 3049).abs() <= 1);
        send(&mut input, 2, vec![finger(41, 32767), finger(77, 49151)]);
        let moved = next();
        assert_eq!((moved.0, moved.1), ("move", pair[0].1));
        assert!((moved.2 - 2459).abs() <= 1);
        send(
            &mut input,
            3,
            vec![
                Finger {
                    phase: FingerPhase::Lifted,
                    ..finger(41, 32767)
                },
                finger(77, 49151),
            ],
        );
        let up = next();
        assert_eq!((up.0, up.1), ("up", pair[0].1));
        assert!(input.tick_needed());
        input.detach();
        let released = next();
        assert_eq!((released.0, released.1), ("up", pair[1].1));
        assert_eq!(input.touch(), Touch::Missing);
        assert!(!input.tick_needed());
        drop(display);
        assert!(Layout::x11(&list().unwrap()).matches(&original));
    }

    #[test]
    #[ignore = "requires the isolated Xorg driver started by test-linux-mirror.sh --extended"]
    fn xorg_removes_the_second_screen_even_when_the_canvas_already_fits() {
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        let before = Layout::x11(&list().unwrap());
        assert_eq!(before.0.len(), 1);
        assert_eq!(before.bounds(), (1280, 720));
        xrandr(&["--fb", "2560x720"]).unwrap();
        let size = "1280x720".parse().unwrap();
        let display = Display::open(Some(size), None, 60, true, Some(Side::Right)).unwrap();
        assert_eq!(display.canvas(), (2560, 720));
        assert_eq!(list().unwrap().len(), 2);
        drop(display);
        assert!(Layout::x11(&list().unwrap()).matches(&before));
        let (c, index) = x11rb::connect(None).unwrap();
        let screen = &c.setup().roots[index];
        assert_eq!(
            (screen.width_in_pixels, screen.height_in_pixels),
            (2560, 720)
        );
        xrandr(&["--fb", "1280x720"]).unwrap();
    }

    #[test]
    #[ignore = "requires the isolated Xorg driver started by test-linux-mirror.sh --extended"]
    fn xorg_moves_rotates_crosses_and_removes_the_own_screen() {
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        let before = Layout::x11(&list().unwrap());
        assert_eq!(before.0.len(), 1);
        assert_eq!(before.0[0].name, "DUMMY0");
        assert_eq!(before.bounds(), (1280, 720));
        for (side, size) in [
            (None, "2360x1240"),
            (Some(Side::Above), "2388x1668"),
            (Some(Side::Right), "1640x2360"),
            (Some(Side::Below), "2360x1640"),
            (Some(Side::Left), "2752x2064"),
        ] {
            let size: Size = size.parse().unwrap();
            let mut display = Display::open(Some(size), None, 60, true, side).unwrap();
            display.check().unwrap();
            let actual = Layout::x11(&list().unwrap());
            let name = display.name().unwrap();
            assert_eq!(name, "DUMMY1");
            let plan = before.with_extension(name, size, 1280, side).unwrap();
            assert!(actual.matches(&plan), "{actual:?} vs {plan:?}");
            assert_eq!(actual.screen(name), Some(display.rect()));
            assert_eq!(display.canvas(), plan.bounds());
            if side.is_none() {
                let mut previous = None;
                let input = crate::input::linux::Channel::new(false, None).unwrap();
                let mut advance = |x: i16, y: i16| {
                    let c = &display.connection;
                    c.warp_pointer(x11rb::NONE, display.root, 0, 0, 0, 0, x, y)
                        .unwrap()
                        .check()
                        .unwrap();
                    display.ease(&mut previous, &input).unwrap();
                    let p = c.query_pointer(display.root).unwrap().reply().unwrap();
                    (p.root_x, p.root_y)
                };
                assert_eq!(advance(1320, 1060), (1320, 1060));
                assert_eq!(advance(1280, 1060), (1276, 716));
                assert_eq!(advance(1310, 319), (1310, 319));
                assert_eq!(advance(1280, 319), (1280, 319));
            }
            let id = display.connector.as_ref().unwrap().id;
            for (next, side) in [
                (size, Some(Side::Left)),
                (
                    Size {
                        width: size.height,
                        height: size.width,
                    },
                    Some(Side::Right),
                ),
                (size, side),
            ] {
                display.reconfigure(next, 60, side).unwrap();
                assert_eq!(id, display.connector.as_ref().unwrap().id);
                let expected = before.with_extension("DUMMY1", next, 1280, side).unwrap();
                assert!(Layout::x11(&list().unwrap()).matches(&expected));
                let modes = std::process::Command::new("xrandr")
                    .arg("--query")
                    .output()
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&modes.stdout)
                        .matches("EternalMonitor-")
                        .count(),
                    1
                );
            }
            drop(display);
            assert!(
                Layout::x11(&list().unwrap()).matches(&before),
                "left a display after {side:?}"
            );
        }
    }
}
