//! The Linux window starts the same command as the terminal. It never
//! starts sharing on launch, and lifetime follows the window's pipe.
use eframe::egui::{self, Color32, RichText};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

struct Host {
    process: Child,
    events: Receiver<String>,
    address: String,
    code: String,
    status: String,
}

impl Host {
    fn start(args: &[String]) -> std::io::Result<Self> {
        let mut process = Command::new(std::env::current_exe()?)
            .args(args)
            .env("ETERNAL_LINUX_WINDOW", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let reader = BufReader::new(process.stderr.take().unwrap());
        let (send, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if (line.starts_with("EM_WINDOW ") || line.starts_with("Error: "))
                    && send.send(line).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            process,
            events,
            address: String::new(),
            code: String::new(),
            status: "Starting the host…".into(),
        })
    }
    fn poll(&mut self) -> bool {
        for event in self.events.try_iter() {
            if let Some(data) = event.strip_prefix("EM_WINDOW ") {
                let mut fields = data.splitn(3, ' ');
                if let (Some(address), Some(code), Some(status)) =
                    (fields.next(), fields.next(), fields.next())
                {
                    self.address = address.to_owned();
                    self.code = code.to_owned();
                    self.status = status.to_owned();
                }
            } else if let Some(error) = event.strip_prefix("Error: ") {
                self.status = error.trim_matches('"').to_owned();
            }
        }
        self.process.try_wait().ok().flatten().is_some()
    }
    fn stop(&mut self) {
        // Closing stdin also covers the window process exiting unexpectedly.
        self.process.stdin.take();
        if self.address.is_empty() && self.process.try_wait().is_ok_and(|p| p.is_none()) {
            // The portal chooser can still be open, before the streaming loop.
            // SAFETY: the process is our own child and has not been reaped.
            unsafe {
                libc::kill(self.process.id() as i32, libc::SIGTERM);
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
        let _ = self.process.wait();
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Mode {
    #[default]
    Mirror,
    Extend,
    Tablet,
}

struct ObsSetup {
    link: std::sync::Arc<crate::deck::obs::Link>,
    password: String,
    _settings: std::fs::File,
}

impl ObsSetup {
    fn open() -> std::io::Result<Self> {
        let settings = crate::capture::linux::lock_settings()?;
        let link = std::sync::Arc::new(crate::deck::obs::Link::default());
        link.use_desktop_keyring();
        link.set_up(true);
        Ok(Self {
            link,
            password: String::new(),
            _settings: settings,
        })
    }

    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::deck::obs::Stage;
        ui.heading("Connect OBS Studio");
        ui.label("In OBS, open WebSocket Server Settings from the Tools menu. Enable the server on port 4455 and click Apply.");
        ui.add_space(8.);
        let seen = self.link.seen();
        match seen.stage {
            Stage::Unused | Stage::Silent => {
                ui.spinner();
                ui.label("Waiting for OBS on this computer…");
            }
            Stage::Asks { wrong } => {
                if wrong {
                    ui.label("OBS declined the password. Check Server Settings and try again.");
                }
                ui.label("OBS WebSocket password");
                let response =
                    ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !seen.trying && (ui.button("Connect").clicked() || enter) {
                    self.link.try_password(&self.password);
                    self.password.clear();
                }
                ui.label("The desktop keyring stores the OBS connection.");
            }
            Stage::Connected => {
                ui.label("Connected. Start a session with Deck enabled to use OBS buttons.");
            }
        }
        ui.separator();
        if ui.button("Forget OBS").clicked() {
            self.link.forget();
            return true;
        }
        ui.button("Back to session settings").clicked()
    }
}
impl Drop for ObsSetup {
    fn drop(&mut self) {
        self.link.end();
    }
}

struct Window {
    obs: Option<ObsSetup>,
    mode: Mode,
    size: String,
    output: String,
    fps: u32,
    input: bool,
    pen: bool,
    sound: bool,
    deck: bool,
    camera: bool,
    hevc: bool,
    host: Option<Host>,
    message: String,
    stopping: bool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            obs: None,
            mode: Mode::Mirror,
            size: "1920x1080".into(),
            output: String::new(),
            fps: 60,
            input: false,
            pen: false,
            sound: false,
            deck: false,
            camera: false,
            hevc: false,
            host: None,
            message: String::new(),
            stopping: false,
        }
    }
}

impl Window {
    fn arguments(&self) -> Vec<String> {
        let mut args: Vec<String> = vec![match self.mode {
            Mode::Mirror => "--mirror",
            Mode::Extend => "--extend",
            Mode::Tablet => "--tablet",
        }
        .into()];
        if self.mode == Mode::Extend {
            args.extend(["--size".into(), self.size.trim().to_owned()]);
        } else if self.mode == Mode::Mirror && !self.output.trim().is_empty() {
            args.extend(["--output".into(), self.output.trim().to_owned()]);
        }
        args.extend(["--fps".into(), self.fps.to_string()]);
        for (on, flag) in [
            (self.input && self.mode != Mode::Tablet, "--input"),
            (self.pen, "--pen"),
            (self.sound && self.mode != Mode::Tablet, "--sound"),
            (self.deck, "--deck"),
            (self.camera, "--camera"),
            (self.hevc && self.mode != Mode::Tablet, "--hevc"),
        ] {
            if on {
                args.push(flag.into())
            }
        }
        args
    }
    fn choose(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.mode, Mode::Mirror, "Mirror");
            ui.selectable_value(&mut self.mode, Mode::Extend, "Second screen");
            ui.selectable_value(&mut self.mode, Mode::Tablet, "Drawing tablet");
        });
        ui.add_space(10.);
        match self.mode {
            Mode::Extend => {
                ui.label("Place a new display beside your desktop.");
                ui.horizontal(|ui| {
                    ui.label("Resolution");
                    ui.add(egui::TextEdit::singleline(&mut self.size).desired_width(140.));
                });
            }
            Mode::Tablet => {
                ui.label("Use Apple Pencil without sharing the screen. Requires uinput access. Choose the pen display in your desktop’s tablet settings.");
            }
            Mode::Mirror => {
                if crate::capture::linux::wayland() {
                    ui.label("Choose one display in your desktop’s screen picker.");
                } else {
                    ui.label(
                        "Leave blank to share the entire X11 desktop, including all monitors.",
                    );
                    ui.horizontal(|ui| {
                        ui.label("Monitor");
                        ui.text_edit_singleline(&mut self.output);
                    });
                }
            }
        }
        if self.mode != Mode::Tablet {
            ui.horizontal(|ui| {
                ui.label("Frames per second");
                for fps in [30, 60, 90, 120] {
                    ui.selectable_value(&mut self.fps, fps, fps.to_string());
                }
            });
            ui.checkbox(&mut self.hevc, "Prefer HEVC when available");
        }
        ui.separator();
        ui.strong("Allow on paired devices");
        if self.mode != Mode::Tablet {
            ui.checkbox(&mut self.input, "Touch, pointer and keyboard");
            ui.checkbox(&mut self.pen, "Pencil pressure and tilt");
            ui.checkbox(&mut self.sound, "Computer audio");
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.deck, "Deck buttons and shortcuts");
            if self.deck && ui.button("Set up OBS").clicked() {
                match ObsSetup::open() {
                    Ok(setup) => self.obs = Some(setup),
                    Err(error) => self.message = error.to_string(),
                }
            }
        });
        ui.checkbox(&mut self.camera, "Use iPad or iPhone as a PipeWire camera");
        ui.add_space(8.);
        if ui
            .add_sized([155., 34.], egui::Button::new("Start session"))
            .clicked()
        {
            let args = self.arguments();
            let start = crate::capture::linux::Options::parse(args.clone().into_iter())
                .and_then(|_| Host::start(&args).map_err(|e| e.to_string()));
            match start {
                Ok(host) => {
                    self.host = Some(host);
                    self.stopping = false;
                    self.message.clear()
                }
                Err(message) => self.message = message,
            }
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
        if self.host.as_mut().is_some_and(Host::poll) {
            let host = self.host.take().unwrap();
            self.message = if self.stopping || !host.address.is_empty() {
                "Session ended.".into()
            } else if host.status.starts_with("Starting") {
                "Could not start the host. Run the same mode from a terminal for details.".into()
            } else {
                host.status.clone()
            };
            self.stopping = false;
        }
        egui::Frame::new().inner_margin(22).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10., 10.);
            ui.heading("EternalMonitor");
            ui.label(RichText::new("Linux host").weak());
            ui.separator();
            if let Some(setup) = self.obs.as_mut() {
                if setup.show(ui) {
                    self.obs = None;
                }
            } else if let Some(host) = self.host.as_mut() {
                ui.add_space(12.);
                if !host.address.is_empty() {
                    ui.heading(&host.address);
                    ui.label("Select this computer in EternalMonitor on your iPad or iPhone.");
                    if !host.status.starts_with("Connected") {
                        ui.label("Private pairing code");
                        ui.label(
                            RichText::new(&host.code)
                                .monospace()
                                .size(38.)
                                .color(Color32::from_rgb(197, 231, 78)),
                        );
                    }
                }
                ui.label(&host.status);
                if ui
                    .add_enabled(!self.stopping, egui::Button::new("End session"))
                    .clicked()
                {
                    host.stop();
                    self.stopping = true;
                }
            } else {
                self.choose(ui);
            }
        });
    }
}

pub fn run() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([520., 545.])
            .with_min_inner_size([485., 525.])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon_256.png"))
                    .unwrap(),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "EternalMonitor",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(Window::default()))
        }),
    )
}
