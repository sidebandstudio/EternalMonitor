//! The two on-demand display tasks. No device name or path comes from the caller.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(any(test, windows)), allow(dead_code))]

use std::ffi::OsString;
use std::time::Duration;

#[cfg(windows)]
mod device;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Enable,
    Disable,
}

fn action(mut args: impl Iterator<Item = OsString>) -> Option<Action> {
    let first = args.next()?;
    if args.next().is_some() {
        return None;
    }
    match first.to_str()? {
        "enable" => Some(Action::Enable),
        "disable" => Some(Action::Disable),
        _ => None,
    }
}

fn bundled(ids: &[u16]) -> bool {
    ids.split(|&c| c == 0)
        .take_while(|id| !id.is_empty())
        .any(|id| String::from_utf16_lossy(id).eq_ignore_ascii_case(r"Root\MttVDD"))
}

fn bound(inf: &[u16]) -> bool {
    let inf = String::from_utf16_lossy(inf).to_ascii_lowercase();
    inf.trim_end_matches('\0')
        .strip_prefix("oem")
        .and_then(|name| name.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

// A just-started adapter can refuse removal once while Windows finishes
// attaching it. Leave time for a second call inside the host's 15 s wait.
fn disable(
    mut attempt: impl FnMut() -> Result<u32, ()>,
    elapsed: impl Fn() -> Duration,
    pause: impl FnOnce(),
    still_running: impl FnOnce() -> bool,
) -> Result<u32, ()> {
    let budget = Duration::from_secs(7);
    let first = attempt();
    if first == Ok(22) || elapsed() >= budget {
        return first;
    }
    pause();
    if !still_running() || elapsed() >= budget {
        return first;
    }
    attempt()
}

// Keep the task results understood by older hosts. A monitor or a started
// device can arrive later, so only a definite problem fails an Enable.
fn result(action: Action, driver: bool, problem: u32) -> i32 {
    match action {
        Action::Disable => i32::from(problem != 22),
        Action::Enable if !driver => 3,
        Action::Enable if problem == 0 => 0,
        Action::Enable if problem <= 99 => 100 + problem as i32,
        Action::Enable => 1,
    }
}

fn toggle(
    action: Action,
    devices: impl IntoIterator<Item = u32>,
    mut change: impl FnMut(u32, Action) -> Result<(bool, u32), ()>,
) -> i32 {
    let mut code = if action == Action::Enable { 2 } else { 0 };
    for node in devices {
        let Ok((driver, problem)) = change(node, action) else {
            return 1;
        };
        code = result(action, driver, problem);
        if code != 0 {
            break;
        }
    }
    code
}

fn main() {
    // Setup probes with no arguments. Only this precise result means the
    // program started. Invalid invocations never open Configuration Manager.
    let Some(action) = action(std::env::args_os().skip(1)) else {
        std::process::exit(64);
    };
    #[cfg(windows)]
    std::process::exit(device::run(action).unwrap_or(1));
    #[cfg(not(windows))]
    {
        let _ = action;
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    #[test]
    fn only_two_fixed_commands() {
        let parse = |args: &[&str]| action(args.iter().map(OsString::from));
        assert_eq!(parse(&["enable"]), Some(Enable));
        assert_eq!(parse(&["disable"]), Some(Disable));
        for args in [
            &[][..],
            &[""],
            &["other"],
            &["enable", "name"],
            &["disable "],
        ] {
            assert_eq!(parse(args), None);
        }
    }

    #[test]
    fn exact_hardware_id_in_a_present_display_adapters_list() {
        for (ids, expected) in [
            ("ROOT\\OTHER\0root\\mttvdd\0\0", true),
            ("Root\\MttVDD\0\0", true),
            ("ROOT\\DISPLAY\\0000\0\0", false),
            ("Root\\MttVDD2\0\0", false),
            ("Virtual Display\0\0Root\\MttVDD\0", false),
            ("\0\0", false),
        ] {
            assert_eq!(bundled(&ids.encode_utf16().collect::<Vec<_>>()), expected);
        }
    }

    #[test]
    fn retry_once_only_for_the_same_running_display_with_time_left() {
        for (first, live, elapsed, runs, ok) in [
            (true, false, 0, 1, true),
            (false, true, 0, 2, true),
            (false, false, 0, 1, false),
            (false, true, 7, 1, false),
        ] {
            let mut attempts = 0;
            let result = disable(
                || {
                    attempts += 1;
                    (first || attempts == 2).then_some(22).ok_or(())
                },
                || Duration::from_secs(elapsed),
                || assert!(!first && elapsed < 7),
                || live,
            );
            assert_eq!((attempts, result.is_ok()), (runs, ok));
        }
        let mut attempts = 0;
        assert!(disable(
            || {
                attempts += 1;
                Err(())
            },
            || Duration::ZERO,
            || {},
            || true
        )
        .is_err());
        assert_eq!(attempts, 2);
        let mut states = [0, 22].into_iter();
        assert_eq!(
            disable(
                || Ok(states.next().unwrap()),
                || Duration::ZERO,
                || {},
                || true
            ),
            Ok(22)
        );
    }

    #[test]
    fn driver_and_task_results_match_the_installed_script() {
        let inf = |s: &str| bound(&s.encode_utf16().collect::<Vec<_>>());
        assert!(inf("OEM0123.Inf\0"));
        for name in ["", "oem.inf", "oem1.inf.txt", "driver.inf", "oem-1.inf"] {
            assert!(!inf(name));
        }
        for (direction, missing) in [(Enable, 2), (Disable, 0)] {
            assert_eq!(toggle(direction, [], |_, _| unreachable!()), missing);
            assert_eq!(toggle(direction, [9], |_, _| Err(())), 1);
        }
        assert_eq!(result(Enable, false, 28), 3);
        assert_eq!(result(Enable, true, 0), 0);
        for problem in [10, 22, 28, 43, 52] {
            assert_eq!(result(Enable, true, problem), 100 + problem as i32);
        }
        assert_eq!(result(Disable, true, 22), 0);
        assert_eq!(result(Disable, true, 0), 1);
        let mut changed = Vec::new();
        assert_eq!(
            toggle(Disable, [4, 7], |node, direction| {
                changed.push((node, direction));
                Ok((true, 22))
            }),
            0
        );
        assert_eq!(changed, [(4, Disable), (7, Disable)]);
    }
}
