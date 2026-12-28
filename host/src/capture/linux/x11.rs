//! RandR 1.5 can add a logical monitor without changing a physical output.
//! Keep the exact layout we created, so we never undo someone else's edit.
use super::{Error, Size};
use crate::input::CaptureGeometry;
use x11rb::{
    connection::Connection,
    protocol::{
        randr,
        xproto::{ConnectionExt, Window},
    },
    rust_connection::RustConnection,
};

pub(super) struct Display {
    connection: RustConnection,
    root: Window,
    before: (u16, u16, u32, u32),
    canvas: (u16, u16),
    owned: Option<randr::MonitorInfo>,
    connector: Option<Connector>,
    selected: Option<u32>,
    rect: CaptureGeometry,
}

impl Display {
    pub fn open(
        extend: Option<Size>,
        output: Option<&str>,
        fps: u32,
        input: bool,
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
            let range = randr::get_screen_size_range(c, root)?.reply()?;
            let width = w.checked_add(size.width).ok_or("Desktop is too wide")?;
            let height = h.max(size.height);
            if width > range.max_width || height > range.max_height || width > i16::MAX as u16 {
                return Err(format!(
                    "X11 supports up to {}×{} here. Try a smaller second screen.",
                    range.max_width, range.max_height
                )
                .into());
            }
            // Some servers clamp the cursor to real CRTCs. Prefer a driver
            // output to a monitor that only extends the framebuffer.
            if let Some(name) = unused_output(c, root)? {
                let connector = Connector::enable(name, size, fps, w)?;
                display.connector = Some(connector);
                display.canvas = (width, height);
                display.rect = CaptureGeometry {
                    left: w.into(),
                    top: 0,
                    width: size.width.into(),
                    height: size.height.into(),
                };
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
                x: w as i16,
                y: 0,
                width: size.width,
                height: size.height,
                width_in_millimeters: mm(size.width),
                height_in_millimeters: mm(size.height),
                outputs: vec![],
            };
            randr::set_screen_size(c, root, width, height, mm(width), mm(height))?.check()?;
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

    pub fn rect(&self) -> CaptureGeometry {
        self.rect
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

    pub fn source(&self, fps: u32) -> String {
        let CaptureGeometry {
            left,
            top,
            width,
            height,
        } = self.rect;
        let right = left as u32 + width - 1;
        let bottom = top as u32 + height - 1;
        format!("ximagesrc show-pointer=true use-damage=false startx={left} starty={top} endx={right} endy={bottom} ! video/x-raw,framerate={fps}/1")
    }

    fn restore(&self) -> Result<(), Error> {
        let (w, h, mm_w, mm_h) = self.before;
        if self.canvas == (w, h) {
            return Ok(());
        }
        let c = &self.connection;
        if let Some(connector) = &self.connector {
            self.check_output()?;
            let info = randr::get_output_info(c, connector.id, 0)?.reply()?;
            let mode = randr::get_crtc_info(c, info.crtc, 0)?.reply()?.mode;
            if mode != connector.mode {
                return Err("The user changed the second screen mode".into());
            }
            let now = c.get_geometry(self.root)?.reply()?;
            if (now.width, now.height) == self.canvas {
                xrandr(&[
                    "--output",
                    &connector.name,
                    "--off",
                    "--fb",
                    &format!("{w}x{h}"),
                ])?;
            } else {
                xrandr(&["--output", &connector.name, "--off"])?;
            }
            xrandr(&["--delmode", &connector.name, &connector.modeline])?;
            return xrandr(&["--rmmode", &connector.modeline]);
        }
        if let Some(monitor) = &self.owned {
            self.check_output()?;
            randr::delete_monitor(c, self.root, monitor.name)?.check()?;
        }
        let now = c.get_geometry(self.root)?.reply()?;
        if (now.width, now.height) == self.canvas {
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

struct Connector {
    id: u32,
    name: String,
    modeline: String,
    mode: u32,
}
impl Connector {
    fn enable((id, name): (u32, String), size: Size, fps: u32, left: u16) -> Result<Self, Error> {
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
        let fields: Vec<_> = line.split_whitespace().skip(2).collect();
        if fields.get(1).and_then(|w| w.parse::<u16>().ok()) != Some(size.width) {
            return Err("Choose an X11 width divisible by eight".into());
        }
        let modeline = format!("EternalMonitor-{}", std::process::id());
        let mut args = vec!["--newmode", modeline.as_str()];
        args.extend(fields);
        xrandr(&args)?;
        let attach = || -> Result<u32, Error> {
            xrandr(&["--addmode", &name, &modeline])?;
            let (c, _) = x11rb::connect(None)?;
            xrandr(&[
                "--output",
                &name,
                "--mode",
                &modeline,
                "--pos",
                &format!("{left}x0"),
            ])?;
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
        })
    }
}
