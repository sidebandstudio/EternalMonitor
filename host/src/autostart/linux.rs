//! A per-user XDG login entry. Never invoke a shell or edit a distro entry.
use super::SIGN_IN_ARG;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const OWNER: &str = "X-EternalMonitor-Managed=true";

fn path() -> Option<PathBuf> {
    let base = crate::settings::app_data_dir()?;
    Some(
        base.parent()?
            .join("autostart")
            .join(format!("{}.desktop", crate::build_identity::DESKTOP_ID)),
    )
}

fn entry(executable: &Path) -> io::Result<String> {
    let path = executable
        .to_str()
        .filter(|p| executable.is_absolute() && !p.chars().any(char::is_control))
        .ok_or_else(|| io::Error::other("Invalid host path"))?;
    // Exec has its own quoting rules on top of desktop file escapes.
    let mut quoted = String::new();
    for ch in path.chars() {
        match ch {
            '%' => quoted.push('%'),
            '"' | '`' | '$' => quoted.push_str(r"\\"),
            '\\' => quoted.push_str(r"\\\"),
            _ => {}
        }
        quoted.push(ch);
    }
    let name = crate::build_identity::NAME;
    Ok(format!("[Desktop Entry]\nType=Application\nName={name}\nExec=\"{quoted}\" {SIGN_IN_ARG}\nTerminal=false\n{OWNER}\n"))
}

fn managed(s: &str) -> bool {
    s.lines().any(|line| line == OWNER)
}

fn update(file: &Path, executable: &Path, enabled: bool) -> io::Result<()> {
    match fs::symlink_metadata(file) {
        Ok(info) if info.is_file() && managed(&fs::read_to_string(file)?) => {
            if !enabled {
                return fs::remove_file(file);
            }
        }
        Ok(_) => return Err(io::Error::other("A different login entry has this name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !enabled {
                return Ok(());
            }
        }
        Err(e) => return Err(e),
    }
    let contents = entry(executable)?;
    let parent = file
        .parent()
        .ok_or_else(|| io::Error::other("Missing configuration folder"))?;
    fs::create_dir_all(parent)?;
    let pending = file.with_extension(format!("{}.tmp", std::process::id()));
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)?;
    let result = out
        .write_all(contents.as_bytes())
        .and_then(|_| fs::rename(&pending, file));
    if result.is_err() {
        let _ = fs::remove_file(pending);
    }
    result
}

pub fn read_startup_registry() -> bool {
    path()
        .and_then(|path| fs::read_to_string(path).ok())
        .is_some_and(|s| {
            managed(&s)
                && !s
                    .lines()
                    .any(|line| matches!(line, "Hidden=true" | "X-GNOME-Autostart-enabled=false"))
        })
}

pub fn set_startup_registry(enabled: bool) -> Result<(), String> {
    let path = path().ok_or("No configuration folder")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    update(&path, &exe, enabled).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_entry_preserves_paths_and_respects_unmanaged_entries() {
        let dir = std::env::temp_dir().join(format!("em-autostart-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("com.eternal.monitor.desktop");
        let path = Path::new("/opt/PC app 100%/$USER/monitor");
        update(&file, path, true).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(r#"Exec="/opt/PC app 100%%/\\$USER/monitor" --autostart"#));
        assert!(entry(Path::new("/bad\nName=other")).is_err());
        update(&file, Path::new("/new/eternal-host"), true).unwrap();
        assert!(fs::read_to_string(&file)
            .unwrap()
            .contains("/new/eternal-host"));
        update(&file, path, false).unwrap();
        assert!(!file.exists());
        fs::write(&file, "packaged").unwrap();
        assert!(update(&file, path, true).is_err());
        assert!(update(&file, path, false).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "packaged");
        fs::remove_dir_all(dir).unwrap();
    }
}
