//! Start-on-boot registry control and the LAN-IP fallback — the only Win32
//! surface the GUI needs. Non-Windows builds get honest stubs so the rest of
//! the GUI stays portable.

#[cfg(windows)]
pub use windows_impl::{first_lan_ipv4, forget, read_startup_registry, set_startup_registry};

/// The argument the Run entry starts EternalMonitor with: Windows started it
/// at sign-in, so its window opens minimised.
pub const SIGN_IN_ARG: &str = "--autostart";

/// Whether Windows started this launch at sign-in ("Start with Windows").
/// `args` are the launch's arguments after the executable.
pub fn started_at_sign_in<T: AsRef<std::ffi::OsStr>>(args: impl IntoIterator<Item = T>) -> bool {
    args.into_iter().any(|arg| arg.as_ref() == SIGN_IN_ARG)
}

/// At launch: whether Start with Windows is on, which the Run entry decides
/// over settings.json (`registry_on`), and, when it is, `write` the entry
/// again for the current exe. After an installer upgrade or a move the old
/// path would silently fail to launch at sign-in, and an entry written before
/// 0.3.5 has no [`SIGN_IN_ARG`].
pub fn refresh_at_launch(registry_on: bool, write: impl FnOnce() -> Result<(), String>) -> bool {
    if registry_on {
        if let Err(error) = write() {
            tracing::warn!(error = %error, "Failed to refresh startup registry path on launch");
        }
    }
    registry_on
}

/// Autostart is a Windows-only concept (HKCU Run key); the GUI hides the
/// checkbox off-Windows and these stubs keep call sites compiling.
#[cfg(not(windows))]
pub fn read_startup_registry() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_startup_registry(_enabled: bool) -> Result<(), String> {
    Err("Start on boot is only supported on Windows".to_string())
}

/// The route-probe in `detect_local_ip` covers non-Windows development
/// machines; there is no enumeration fallback there.
#[cfg(not(windows))]
pub fn first_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    None
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use tracing::info;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteValueW, RegGetValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        KEY_SET_VALUE, REG_OPEN_CREATE_OPTIONS, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    };

    const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const RUN_VALUE_NAME: PCWSTR = if crate::build_identity::DEVELOPER {
        w!("EternalMonitor Dev")
    } else {
        w!("EternalMonitor")
    };
    /// Where Windows notes that someone turned the entry off in Task Manager.
    const APPROVED_KEY_PATH: PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");

    /// Return the first non-loopback IPv4 address bound to a local adapter, via the Win32
    /// IP Helper API. Used only as a fallback when the route-probe trick can't determine the LAN IP.
    pub fn first_lan_ipv4() -> Option<std::net::Ipv4Addr> {
        use windows::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRTABLE};

        unsafe {
            // First call sizes the buffer.
            let mut size: u32 = 0;
            let _ = GetIpAddrTable(None, &mut size, false);
            if size == 0 {
                return None;
            }
            let mut buffer = vec![0u8; size as usize];
            let table = buffer.as_mut_ptr() as *mut MIB_IPADDRTABLE;
            if GetIpAddrTable(Some(table), &mut size, false) != 0 {
                return None;
            }

            let table = &*table;
            let rows =
                std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            for row in rows {
                let ip = ipv4_from_inaddr(row.dwAddr);
                if !ip.is_loopback() && !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
        None
    }

    /// Convert a Win32 `MIB_IPADDRROW.dwAddr` (an IPv4 address stored in **network byte order in
    /// memory**) into an `Ipv4Addr`. The four octets sit in memory as `[a, b, c, d]`, and
    /// `to_ne_bytes()` returns exactly those in-memory bytes on any platform, so this yields `a.b.c.d`.
    /// Do NOT switch to `to_be_bytes()`: on little-endian that reorders the octets to `d.c.b.a`
    /// (e.g. 192.168.1.1 -> 1.1.168.192). See the test below.
    fn ipv4_from_inaddr(dword: u32) -> std::net::Ipv4Addr {
        std::net::Ipv4Addr::from(dword.to_ne_bytes())
    }

    pub fn read_startup_registry() -> bool {
        match open_run_key(KEY_READ) {
            Ok(key) => {
                let result = unsafe {
                    RegQueryValueExW(key.0, RUN_VALUE_NAME, None, None, None, Some(&mut 0u32))
                };
                result == ERROR_SUCCESS
            }
            Err(_) => false,
        }
    }

    pub fn set_startup_registry(enabled: bool) -> Result<(), String> {
        if enabled {
            let exe_path = std::env::current_exe().map_err(|error| error.to_string())?;
            let key = create_run_key()?;
            let exe_path = startup_command_bytes(exe_path.as_os_str());
            let status =
                unsafe { RegSetValueExW(key.0, RUN_VALUE_NAME, 0, REG_SZ, Some(&exe_path)) };
            if status == ERROR_SUCCESS {
                info!("Startup registry updated");
                Ok(())
            } else {
                Err(format!("Failed to set startup entry: {:?}", status))
            }
        } else {
            let key = open_run_key(KEY_SET_VALUE)?;
            let status = unsafe { RegDeleteValueW(key.0, RUN_VALUE_NAME) };
            if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
                info!("Startup registry updated");
                Ok(())
            } else {
                Err(format!("Failed to remove startup entry: {:?}", status))
            }
        }
    }

    /// For the uninstaller: takes the entry away, and what Windows noted about
    /// it. That of a copy somewhere else stays.
    pub fn forget(exe: &std::path::Path) -> Result<(), String> {
        forget_in(RUN_KEY_PATH, APPROVED_KEY_PATH, exe)
    }

    fn forget_in(run: PCWSTR, approved: PCWSTR, exe: &std::path::Path) -> Result<(), String> {
        let mut command = [0u16; 1024];
        let mut size = std::mem::size_of_val(&command) as u32;
        // SAFETY: the names are NUL-terminated, and `size` is the buffer's.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                run,
                RUN_VALUE_NAME,
                RRF_RT_REG_SZ,
                None,
                Some(command.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        match read {
            ERROR_SUCCESS => {
                let command = String::from_utf16_lossy(&command).to_lowercase();
                if !command.contains(&exe.to_string_lossy().to_lowercase()) {
                    return Ok(());
                }
            }
            ERROR_FILE_NOT_FOUND => {}
            status => return Err(format!("Failed to read startup entry: {status:?}")),
        }
        for key in [run, approved] {
            // SAFETY: as above.
            match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, RUN_VALUE_NAME) } {
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => {}
                status => return Err(format!("Failed to remove startup entry: {status:?}")),
            }
        }
        Ok(())
    }

    fn create_run_key() -> Result<OwnedRegKey, String> {
        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY_PATH,
                0,
                PCWSTR::null(),
                REG_OPEN_CREATE_OPTIONS(REG_OPTION_NON_VOLATILE.0),
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(OwnedRegKey(key))
        } else {
            Err(format!("Failed to open Run key: {:?}", status))
        }
    }

    fn open_run_key(
        access: windows::Win32::System::Registry::REG_SAM_FLAGS,
    ) -> Result<OwnedRegKey, String> {
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, 0, access, &mut key) };
        if status == ERROR_SUCCESS {
            Ok(OwnedRegKey(key))
        } else {
            Err(format!("Failed to open Run key: {:?}", status))
        }
    }

    fn startup_command_bytes(value: &OsStr) -> Vec<u8> {
        // Run values are command lines. Quote the executable so Program Files
        // and other paths with spaces remain a single executable argument,
        // then say the launch is Windows starting it at sign-in.
        std::iter::once(u16::from(b'"'))
            .chain(value.encode_wide())
            .chain([u16::from(b'"'), u16::from(b' ')])
            .chain(super::SIGN_IN_ARG.encode_utf16())
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    struct OwnedRegKey(HKEY);

    impl Drop for OwnedRegKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::ipv4_from_inaddr;
        use std::net::Ipv4Addr;

        #[test]
        fn forgetting_takes_only_this_copys_entry() {
            use super::*;
            use windows::Win32::System::Registry::{RegDeleteTreeW, RegSetKeyValueW};
            const ROOT: PCWSTR = w!("Software\\EternalMonitor-Test-Forget");
            const RUN: PCWSTR = w!("Software\\EternalMonitor-Test-Forget\\Run");
            const APPROVED: PCWSTR = w!("Software\\EternalMonitor-Test-Forget\\Approved");
            let exe =
                std::path::Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe");
            let set = |key: PCWSTR, command: &str| {
                let bytes = startup_command_bytes(OsStr::new(command));
                let (data, size) = (bytes.as_ptr().cast(), bytes.len() as u32);
                let status = unsafe {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        key,
                        RUN_VALUE_NAME,
                        REG_SZ.0,
                        Some(data),
                        size,
                    )
                };
                assert_eq!(status, ERROR_SUCCESS);
            };
            let there = |key: PCWSTR| unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key,
                    RUN_VALUE_NAME,
                    RRF_RT_REG_SZ,
                    None,
                    None,
                    None,
                ) == ERROR_SUCCESS
            };
            set(RUN, r"D:\Other\EternalMonitor-host.exe");
            set(APPROVED, "off");
            forget_in(RUN, APPROVED, exe).unwrap();
            assert!(there(RUN) && there(APPROVED), "another copy's");
            set(RUN, &exe.to_string_lossy().to_uppercase());
            forget_in(RUN, APPROVED, exe).unwrap();
            assert!(!there(RUN) && !there(APPROVED));
            // Turned off in the app: only Windows' note is left.
            set(APPROVED, "off");
            forget_in(RUN, APPROVED, exe).unwrap();
            assert!(!there(APPROVED));
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, ROOT) };
        }

        #[test]
        fn startup_command_round_trips_through_windows_argument_parsing() {
            use std::ffi::OsStr;
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::{LocalFree, HLOCAL};
            use windows::Win32::UI::Shell::CommandLineToArgvW;
            for path in [
                r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe",
                r"D:\AgentWork\Eternal-Monitor\eternal-host.exe",
                r"D:\Apps\Moniteur éternel\eternal-host.exe",
            ] {
                let bytes = super::startup_command_bytes(OsStr::new(path));
                let wide: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes(*b))
                    .collect();
                let mut count = 0;
                let args = unsafe { CommandLineToArgvW(PCWSTR(wide.as_ptr()), &mut count) };
                assert!(!args.is_null());
                let parsed: Vec<String> = (0..count as usize)
                    .map(|i| unsafe { (*args.add(i)).to_string() }.unwrap())
                    .collect();
                unsafe { LocalFree(HLOCAL(args.cast())) };
                assert_eq!(
                    parsed,
                    [path, super::super::SIGN_IN_ARG],
                    "startup command must be the executable, then the sign-in argument"
                );
            }
        }

        #[test]
        fn ipv4_from_inaddr_preserves_network_order_octets() {
            // Windows stores 192.168.1.1 as the in-memory bytes [192, 168, 1, 1] (network order);
            // the u32 we read from that memory is from_ne_bytes([192,168,1,1]). Converting back
            // must give 192.168.1.1 — not the byte-reversed 1.1.168.192 that to_be_bytes() would
            // produce on LE.
            let dword = u32::from_ne_bytes([192, 168, 1, 1]);
            assert_eq!(ipv4_from_inaddr(dword), Ipv4Addr::new(192, 168, 1, 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sign_in_argument_means_windows_started_the_launch() {
        assert!(started_at_sign_in([SIGN_IN_ARG]));
        assert!(started_at_sign_in(["19876", SIGN_IN_ARG]));
        // Started by hand: a shortcut, the Start menu or Setup's "launch now".
        assert!(!started_at_sign_in(Vec::<String>::new()));
        assert!(!started_at_sign_in(["19876"]));
        assert!(!started_at_sign_in(["--relaunch-wait", "0123"]));
        assert!(!started_at_sign_in(["--autostart=1", "autostart"]));
        let os: Vec<std::ffi::OsString> = vec![SIGN_IN_ARG.into()];
        assert!(started_at_sign_in(&os));
    }

    #[test]
    fn an_entry_that_is_on_is_written_again_at_launch() {
        // An entry from before the sign-in argument, at an old path.
        let old = r#""C:\Program Files\EternalMonitor\old\EternalMonitor-host.exe""#;
        let new =
            format!(r#""C:\Program Files\EternalMonitor\EternalMonitor-host.exe" {SIGN_IN_ARG}"#);
        let mut entry = Some(old.to_string());
        let on = refresh_at_launch(entry.is_some(), || {
            entry = Some(new.clone());
            Ok(())
        });
        assert!(on);
        assert_eq!(entry.as_deref(), Some(new.as_str()));

        // Off: nothing is written, so Start with Windows stays off.
        let on = refresh_at_launch(false, || panic!("an entry that is off is not written"));
        assert!(!on);

        // A failed write leaves the setting as the registry says.
        assert!(refresh_at_launch(true, || Err("access denied".into())));
    }

    /// The uninstaller closes the app, and removes the entry if it starts it.
    #[test]
    fn the_uninstaller_takes_the_entry_along() {
        let iss = include_str!("../../installer/EternalMonitor.iss");
        for line in [
            r"RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';",
            "RegDeleteValue(HKEY_CURRENT_USER, RunKey, 'EternalMonitor')",
            "CloseApp(App);",
        ] {
            assert!(iss.contains(line), "{line}");
        }
    }
}
