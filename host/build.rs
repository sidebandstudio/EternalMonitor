fn main() {
    println!("cargo:rerun-if-env-changed=ETERNAL_BUILD_REVISION");
    println!("cargo:rerun-if-changed=src");
    for args in [
        vec!["rev-parse", "--git-path", "HEAD"],
        vec!["rev-parse", "--git-path", "refs"],
    ] {
        if let Ok(output) = std::process::Command::new("git").args(args).output() {
            if output.status.success() {
                println!(
                    "cargo:rerun-if-changed={}",
                    String::from_utf8_lossy(&output.stdout).trim()
                );
            }
        }
    }
    let revision = std::env::var("ETERNAL_BUILD_REVISION").unwrap_or_else(|_| {
        let hash = std::process::Command::new("git")
            .args(["rev-parse", "--short=12", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let dirty = std::process::Command::new("git")
            .args(["diff", "--quiet", "HEAD"])
            .status()
            .is_ok_and(|status| !status.success());
        format!("{hash}{}", if dirty { "+dirty" } else { "" })
    });
    println!("cargo:rustc-env=ETERNAL_BUILD_REVISION={revision}");
    let built = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    println!("cargo:rustc-env=ETERNAL_BUILT={built}");
    println!("cargo:rerun-if-changed=src/ffmpeg_log.c");
    println!("cargo:rerun-if-env-changed=ETERNAL_LINUX_FFMPEG");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // The binary must also work at login, outside cargo's environment.
        // DT_RPATH covers the private libraries' dependencies without
        // exporting a library path to apps launched by Deck.
        if let Ok(dir) = std::env::var("ETERNAL_LINUX_FFMPEG") {
            assert!(
                dir.starts_with("ffmpeg-")
                    && dir
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
            );
            println!("cargo:rustc-link-arg-bin=eternal-host=-Wl,--disable-new-dtags,-rpath,$ORIGIN/../{dir}/lib");
        }
    }
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    let mut native = cc::Build::new();
    native.file("src/ffmpeg_log.c");
    if let Some(root) = std::env::var_os("FFMPEG_DIR") {
        native.include(std::path::PathBuf::from(root).join("include"));
    } else {
        let library = pkg_config::Config::new()
            .probe("libavutil")
            .expect("libavutil headers");
        for path in library.include_paths {
            native.include(path);
        }
    }
    native.compile("eternal_ffmpeg_log");

    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winresource::WindowsResource::new();
        let dev = std::env::var_os("CARGO_FEATURE_DEVELOPER").is_some();
        let icon = if dev {
            "assets/dev.ico"
        } else {
            "assets/icon.ico"
        };
        let name = if dev {
            "EternalMonitor Dev"
        } else {
            "EternalMonitor"
        };
        println!("cargo:rerun-if-changed={icon}");
        res.set_icon(icon);
        // Windows shows these as the app's name: notifications, Task
        // Manager and the firewall prompt. Unset, they read "eternal-host".
        res.set("FileDescription", name);
        res.set("ProductName", name);
        res.compile().expect("Failed to compile Windows resources");
    }
}
