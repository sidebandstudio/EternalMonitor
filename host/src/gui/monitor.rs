//! The home page's monitor picker for Mirror and Graphics tablet.

use super::desk::{own_screens, Monitor};
use super::{AnalyzerApp, Platform, ScreenMode};
use crate::arrangement::{MonitorName, Screen};
use crate::i18n::tr;

/// The monitors to choose from, and what came of the saved choice.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Monitors {
    /// Hidden when the only monitor is already chosen.
    pub choices: Vec<Monitor>,
    /// The saved monitor isn't connected.
    pub gone: bool,
}

impl Monitors {
    /// `target` is the saved choice: empty for the main monitor.
    fn new(screens: &[Screen], names: &[MonitorName], target: &str) -> Self {
        let mut choices: Vec<Monitor> = own_screens(screens)
            .iter()
            .filter_map(|screen| {
                let named = names.iter().find(|named| named.id == screen.id)?;
                Some(Monitor {
                    id: screen.id,
                    name: name(named),
                    size: (screen.width, screen.height),
                    chosen: if target.is_empty() {
                        screen.primary()
                    } else {
                        named.device == target
                    },
                })
            })
            .collect();
        tell_apart(&mut choices, names);
        let gone = !choices.is_empty() && !choices.iter().any(|choice| choice.chosen);
        if choices.len() < 2 && !gone {
            choices.clear();
        }
        Self { choices, gone }
    }

    pub fn chosen(&self) -> Option<&Monitor> {
        self.choices.iter().find(|choice| choice.chosen)
    }
}

fn name(monitor: &MonitorName) -> String {
    if monitor.built_in {
        tr("Built-in screen").to_string()
    } else if monitor.name.is_empty() {
        let device = &monitor.device;
        device.rsplit('\\').next().unwrap_or(device).to_string()
    } else {
        monitor.name.clone()
    }
}

/// Two of the same model get a number, in the order Windows counts its
/// displays in.
fn tell_apart(choices: &mut [Monitor], names: &[MonitorName]) {
    let place = |choice: &Monitor| {
        let named = names.iter().find(|named| named.id == choice.id);
        let device = named.map_or("", |named| &named.device);
        // DISPLAY10 comes after DISPLAY9.
        (device.len(), device.to_string())
    };
    let all: Vec<_> = choices
        .iter()
        .map(|choice| (choice.name.clone(), place(choice)))
        .collect();
    for (choice, (name, place)) in choices.iter_mut().zip(&all) {
        let alike = || all.iter().filter(|(other, _)| other == name);
        if alike().count() > 1 {
            let number = alike().filter(|(_, other)| other <= place).count();
            choice.name = format!("{name} {number}");
        }
    }
}

impl AnalyzerApp {
    pub(super) fn monitor_choices(&self, mode: ScreenMode) -> Monitors {
        let target = match mode {
            ScreenMode::Tablet => &self.settings_tablet_display,
            ScreenMode::Mirror if self.platform == Platform::Windows => &self.mirror_display,
            // X11 publishes its RandR connectors in the desk layout. On
            // Wayland the user chooses in the desktop's sharing dialog.
            #[cfg(target_os = "linux")]
            ScreenMode::Mirror
                if self.platform == Platform::Linux && !crate::capture::linux::wayland() =>
            {
                &self.mirror_display
            }
            _ => return Monitors::default(),
        };
        let desk = &self.control.shared.desk;
        Monitors::new(&desk.screens(), &desk.names(), target)
    }

    /// Read the current layout again in case the monitor went away between
    /// painting the desk and the click. The main monitor follows Windows.
    pub(super) fn pick_monitor(&mut self, mode: ScreenMode, id: (u64, u32), running: bool) {
        let desk = &self.control.shared.desk;
        let screens = desk.screens();
        let screen = own_screens(&screens)
            .into_iter()
            .find(|screen| screen.id == id);
        let device = desk.names().into_iter().find(|named| named.id == id);
        if let (Some(screen), Some(named)) = (screen, device) {
            let display = if screen.primary() {
                String::new()
            } else {
                named.device
            };
            self.use_monitor(mode, display, running);
        }
    }

    pub(super) fn use_monitor(&mut self, mode: ScreenMode, display: String, running: bool) {
        match mode {
            ScreenMode::Tablet => self.set_tablet_display(display),
            ScreenMode::Mirror if self.mirror_display != display => {
                self.set_capture_display(display);
                self.apply_display(running);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: u32, left: i32) -> Screen {
        Screen {
            id: (1, id),
            ipad: false,
            left,
            top: 0,
            width: 1920,
            height: 1080,
        }
    }

    fn named(id: u32, name: &str) -> MonitorName {
        MonitorName {
            id: (1, id),
            device: format!(r"\\.\DISPLAY{id}"),
            name: name.into(),
            built_in: false,
        }
    }

    fn chosen(monitors: &Monitors) -> Vec<(u32, bool)> {
        let choices = monitors.choices.iter();
        choices.map(|choice| (choice.id.1, choice.chosen)).collect()
    }

    #[test]
    fn a_choice_that_is_gone_can_be_made_again_with_one_monitor_left() {
        let (screens, names) = (
            [screen(3, -1920), screen(1, 0)],
            [named(1, "A"), named(3, "B")],
        );
        let both = Monitors::new(&screens, &names, "");
        assert_eq!(chosen(&both), [(3, false), (1, true)]);
        let other = Monitors::new(&screens, &names, r"\\.\DISPLAY3");
        assert_eq!(chosen(&other), [(3, true), (1, false)]);
        assert!(!both.gone && !other.gone);
        // One, and the iPad draws on it.
        assert_eq!(
            Monitors::new(&screens[1..], &names[..1], ""),
            Monitors::default()
        );
        let gone = Monitors::new(&screens[1..], &names[..1], r"\\.\DISPLAY3");
        assert!(gone.gone);
        assert_eq!(chosen(&gone), [(1, false)]);
        // Before Windows has been read, nothing is said to be gone.
        assert_eq!(
            Monitors::new(&[], &[], r"\\.\DISPLAY3"),
            Monitors::default()
        );
    }

    #[test]
    fn the_main_monitor_follows_windows_and_a_named_one_stays_put() {
        let names = [
            named(1, "A"),
            named(2, "B"),
            named(3, "C"),
            named(4, "iPad"),
        ];
        let ipad = Screen {
            ipad: true,
            ..screen(4, 5760)
        };
        let before = [screen(1, 0), screen(2, 1920), screen(3, 3840), ipad];
        let after = [screen(1, -1920), screen(2, 0), screen(3, 1920), ipad];
        let main = Monitors::new(&before, &names, "");
        assert_eq!(chosen(&main), [(1, true), (2, false), (3, false)]);
        let moved = Monitors::new(&after, &names, "");
        assert_eq!(chosen(&moved), [(1, false), (2, true), (3, false)]);
        assert_eq!(Monitors::new(&after, &names, &names[0].device), main);
        assert!(Monitors::new(&after, &names, &names[3].device).gone);
    }

    #[test]
    fn two_of_a_kind_have_numbers_in_windows_order() {
        let screens = [screen(3, -1920), screen(1, 0), screen(2, 1920)];
        let names = [named(1, "U2720Q"), named(2, ""), named(3, "U2720Q")];
        let monitors = Monitors::new(&screens, &names, "");
        let names: Vec<_> = monitors.choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["U2720Q 2", "U2720Q 1", "DISPLAY2"]);
    }
}
