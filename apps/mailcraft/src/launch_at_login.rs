// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Start MailCraft when its owner signs in: the switch in File › Options › General and the
//! `ui.launchAtLogin` command. The entry runs this copy with [`MINIMIZED`], so a sign-in leaves
//! the window in the system tray.
//!
//! Each system keeps the entry where it expects one: the owner's own Run key on Windows, a launch
//! agent in `~/Library/LaunchAgents` on macOS, and an XDG autostart file on Linux and the BSDs.
//! Nothing needs an administrator, and the entry is never read from anywhere but the system's own
//! place for it.

use std::path::PathBuf;

/// The flag `main` reads to start with the window in the system tray.
pub(crate) const MINIMIZED: &str = "--minimized";

/// The host's half: `None` asks where the setting stands, `Some` turns it on or off, and the
/// answer is where the system now stands. `None` (no host) where the system has no such setting.
pub(crate) fn service() -> Option<Box<dyn Fn(Option<bool>) -> Result<bool, String>>> {
    #[cfg(any(
        windows,
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        if unsupported() {
            return None;
        }
        Some(Box::new(|value| match value {
            None => platform::current(),
            Some(on) => platform::set(on),
        }))
    }
    #[cfg(not(any(
        windows,
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        None
    }
}

/// This copy of the program.
fn program() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("MailCraft couldn't find its own program: {e}"))
}

/// Flatpak runs in a sandbox whose settings folder the desktop doesn't read for startup, so the
/// switch is left out there rather than written where it would do nothing.
#[cfg(target_os = "linux")]
fn unsupported() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

#[cfg(not(target_os = "linux"))]
fn unsupported() -> bool {
    false
}

#[cfg(windows)]
pub(crate) mod platform {
    use std::path::Path;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

    use super::{MINIMIZED, program};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "MailCraft";

    pub(super) fn current() -> Result<bool, String> {
        current_at(RUN, VALUE)
    }

    pub(super) fn set(on: bool) -> Result<bool, String> {
        set_at(RUN, VALUE, on, &program()?)
    }

    /// Whether `value` is in `key` in the owner's own settings.
    pub(crate) fn current_at(key: &str, value: &str) -> Result<bool, String> {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let opened = match root.open_subkey_with_flags(key, KEY_READ) {
            Ok(opened) => opened,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("The Windows startup setting couldn't be read: {e}")),
        };
        match opened.get_value::<String, _>(value) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("The Windows startup setting couldn't be read: {e}")),
        }
    }

    /// Puts this copy, told to start in the tray, in `value` in `key`, or takes the value away;
    /// then answers where it stands, so a write that didn't stick is seen.
    pub(crate) fn set_at(key: &str, value: &str, on: bool, exe: &Path) -> Result<bool, String> {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        if on {
            let command = format!("\"{}\" {MINIMIZED}", exe.to_string_lossy());
            let (run, _) = root.create_subkey(key).map_err(|e| format!("The Windows startup setting couldn't be changed: {e}"))?;
            run.set_value(value, &command).map_err(|e| format!("The Windows startup setting couldn't be changed: {e}"))?;
        } else {
            match root.open_subkey_with_flags(key, KEY_READ | KEY_WRITE) {
                Ok(run) => match run.delete_value(value) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("The Windows startup setting couldn't be changed: {e}")),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("The Windows startup setting couldn't be changed: {e}")),
            }
        }
        current_at(key, value)
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod platform {
    use std::path::{Path, PathBuf};

    use super::{MINIMIZED, program};

    /// The launch agent's label is the bundle's identifier, as `Info.plist` names it.
    const LABEL: &str = "io.github.billsecond.mailcraft";

    pub(super) fn current() -> Result<bool, String> {
        Ok(plist_path(&home()?).is_file())
    }

    pub(super) fn set(on: bool) -> Result<bool, String> {
        set_at(&home()?, on, &program()?)
    }

    fn home() -> Result<PathBuf, String> {
        std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from).ok_or_else(|| "MailCraft couldn't find your home folder".into())
    }

    pub(crate) fn plist_path(home: &Path) -> PathBuf {
        home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
    }

    /// Writes the agent that starts this copy in the tray, or removes it; then answers where it
    /// stands.
    pub(crate) fn set_at(home: &Path, on: bool, exe: &Path) -> Result<bool, String> {
        let path = plist_path(home);
        if on {
            let folder = path.parent().ok_or("The launch agent's folder isn't one")?;
            std::fs::create_dir_all(folder).map_err(|e| format!("The launch agent couldn't be written: {e}"))?;
            // Written beside and renamed, so a half-written agent is never read at sign-in.
            let staging = path.with_extension("plist.tmp");
            std::fs::write(&staging, plist_text(exe)).map_err(|e| format!("The launch agent couldn't be written: {e}"))?;
            std::fs::rename(&staging, &path).map_err(|e| format!("The launch agent couldn't be written: {e}"))?;
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("The launch agent couldn't be removed: {e}")),
            }
        }
        Ok(path.is_file())
    }

    pub(crate) fn plist_text(exe: &Path) -> String {
        let exe = xml(&exe.to_string_lossy());
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>{MINIMIZED}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"
        )
    }

    fn xml(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                _ => out.push(ch),
            }
        }
        out
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
pub(crate) mod platform {
    use std::path::{Path, PathBuf};

    use super::{MINIMIZED, program};

    const ENTRY: &str = "autostart/io.github.billsecond.mailcraft.desktop";

    pub(super) fn current() -> Result<bool, String> {
        Ok(entry_path(&config_dir()?).is_file())
    }

    pub(super) fn set(on: bool) -> Result<bool, String> {
        set_at(&config_dir()?, on, &program()?)
    }

    fn config_dir() -> Result<PathBuf, String> {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
            .ok_or_else(|| "MailCraft couldn't find your home folder".into())
    }

    pub(crate) fn entry_path(config: &Path) -> PathBuf {
        config.join(ENTRY)
    }

    /// Writes the desktop's autostart entry for this copy, or removes it; then answers where it
    /// stands.
    pub(crate) fn set_at(config: &Path, on: bool, exe: &Path) -> Result<bool, String> {
        let path = entry_path(config);
        if on {
            let folder = path.parent().ok_or("The autostart entry's folder isn't one")?;
            std::fs::create_dir_all(folder).map_err(|e| format!("The autostart entry couldn't be written: {e}"))?;
            // Written beside and renamed, so a half-written entry is never read at sign-in.
            let staging = path.with_extension("desktop.tmp");
            std::fs::write(&staging, entry_text(exe)).map_err(|e| format!("The autostart entry couldn't be written: {e}"))?;
            std::fs::rename(&staging, &path).map_err(|e| format!("The autostart entry couldn't be written: {e}"))?;
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("The autostart entry couldn't be removed: {e}")),
            }
        }
        Ok(path.is_file())
    }

    pub(crate) fn entry_text(exe: &Path) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=MailCraft\nExec={} {MINIMIZED}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            exec(&exe.to_string_lossy())
        )
    }

    /// The Desktop Entry spec's quoting: inside a double-quoted word, `"`, `` ` ``, `$` and `\`
    /// are escaped, and a literal `%` is doubled.
    fn exec(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 2);
        out.push('"');
        for ch in text.chars() {
            match ch {
                '"' | '`' | '$' | '\\' => {
                    out.push('\\');
                    out.push(ch);
                }
                '%' => out.push_str("%%"),
                _ => out.push(ch),
            }
        }
        out.push('"');
        out
    }
}
