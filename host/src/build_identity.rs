//! Build identity is fixed before launch. Never derive it from a mutable
//! setting or the name of the executable (both can change between runs).
pub const DEVELOPER: bool = cfg!(feature = "developer");
pub const NAME: &str = if DEVELOPER {
    "EternalMonitor Dev"
} else {
    "EternalMonitor"
};

// Keep the installed app's existing Secret Service keys and desktop
// entry. A Dev build also has its own pairing database and OBS settings.
#[cfg(target_os = "linux")]
pub const SECRET_APP: &str = if DEVELOPER {
    "com.sidebandstudio.eternalmonitor.dev"
} else {
    "com.sidebandstudio.eternalmonitor"
};

#[cfg(target_os = "linux")]
pub const DESKTOP_ID: &str = if DEVELOPER {
    "com.eternal.monitor.dev"
} else {
    "com.eternal.monitor"
};

#[cfg(feature = "developer")]
pub const ICON: &[u8] = include_bytes!("../assets/dev_256.png");
#[cfg(not(feature = "developer"))]
pub const ICON: &[u8] = include_bytes!("../assets/icon_256.png");

pub fn version() -> String {
    let version = env!("CARGO_PKG_VERSION");
    if DEVELOPER {
        format!("{version} · DEV · {}", env!("ETERNAL_BUILD_REVISION"))
    } else {
        version.to_owned()
    }
}

/// A preflight only. The stream still binds its own socket on its chosen adapter.
pub fn check_port(port: u16) -> std::io::Result<()> {
    use std::io::Error;
    std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, port))
        .map(drop)
        .map_err(|e| {
            let message = format!("EM Dev needs UDP port {port}. Quit the other host first. {e}");
            Error::new(e.kind(), message)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_before_display_cleanup_when_the_host_port_is_busy() {
        let listener = std::net::UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(check_port(port).is_err());
        drop(listener);
        assert!(check_port(0).is_ok());
    }

    #[test]
    fn branding_and_storage_follow_the_build() {
        let dev = cfg!(feature = "developer");
        let folder = if dev {
            "EternalMonitor Dev"
        } else {
            "EternalMonitor"
        };
        assert_eq!(NAME, folder);
        #[cfg(target_os = "linux")]
        {
            let suffix = if dev { ".dev" } else { "" };
            assert_eq!(DESKTOP_ID, format!("com.eternal.monitor{suffix}"));
            assert_eq!(
                SECRET_APP,
                format!("com.sidebandstudio.eternalmonitor{suffix}")
            );
        }
        assert_eq!(version().contains("DEV"), dev);
        assert_eq!(ICON == include_bytes!("../assets/dev_256.png"), dev);
        if let Some(path) = crate::settings::app_data_dir() {
            assert!(path.ends_with(folder));
        }
        if let Some(path) = crate::transport::v3::store_dir() {
            assert!(path.ends_with(std::path::Path::new(folder).join("credentials")));
        }
        #[cfg(windows)]
        assert!(crate::transport::v3::KEYRING_SUBKEY.ends_with(&format!(r"\{folder}\credstore")));
    }
}
