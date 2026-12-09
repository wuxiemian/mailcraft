// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The system's own start-at-sign-in entry: what is written where, and taking it away again.
//! Nothing here touches the settings of the account the tests run as: Windows uses a key of the
//! tests' own beside the Run key, and the other systems a folder of their own.

#![cfg(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]

#[cfg(windows)]
#[test]
fn the_run_key_is_written_for_the_owner_alone_and_taken_away() {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use crate::launch_at_login::MINIMIZED;
    use crate::launch_at_login::platform::{current_at, set_at};

    /// The test's own key, removed however the test ends.
    struct Clean(String);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
        }
    }

    let key = format!(r"Software\MailCraft\Tests\launch-at-login-{}", std::process::id());
    let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&key);
    let _clean = Clean(key.clone());
    let exe = std::path::Path::new(r"C:\Program Files\MailCraft\mailcraft.exe");

    assert!(!current_at(&key, "MailCraft").unwrap());
    assert!(set_at(&key, "MailCraft", true, exe).unwrap());
    let run = RegKey::predef(HKEY_CURRENT_USER).open_subkey(&key).unwrap();
    let written: String = run.get_value("MailCraft").unwrap();
    assert_eq!(written, format!("\"{}\" {MINIMIZED}", exe.display()));
    assert!(current_at(&key, "MailCraft").unwrap());
    assert!(!set_at(&key, "MailCraft", false, exe).unwrap(), "the answer says where the setting now stands");
    assert!(!current_at(&key, "MailCraft").unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn the_launch_agent_names_the_program_and_the_flag_and_is_taken_away() {
    use crate::launch_at_login::MINIMIZED;
    use crate::launch_at_login::platform;

    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("MailCraft & Sons.app/Contents/MacOS/mailcraft");
    let path = platform::plist_path(dir.path());
    assert!(!path.exists());
    assert!(platform::set_at(dir.path(), true, &exe).unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("<key>RunAtLoad</key>"));
    assert!(text.contains(&format!("<string>{MINIMIZED}</string>")), "the flag is the argument");
    assert!(text.contains("MailCraft &amp; Sons.app"), "the program's path is XML-escaped");
    assert!(!platform::set_at(dir.path(), false, &exe).unwrap(), "the answer says where the setting now stands");
    assert!(!path.exists());
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
#[test]
fn the_autostart_entry_names_the_program_and_the_flag_and_is_taken_away() {
    use crate::launch_at_login::MINIMIZED;
    use crate::launch_at_login::platform;

    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("MailCraft $home/mailcraft");
    let path = platform::entry_path(dir.path());
    assert!(!path.exists());
    assert!(platform::set_at(dir.path(), true, &exe).unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("Type=Application"));
    assert!(text.contains(&format!(" {MINIMIZED}")), "the entry starts in the tray");
    assert!(text.contains("\\$home"), "the dollar is escaped in the Exec line");
    assert!(!platform::set_at(dir.path(), false, &exe).unwrap(), "the answer says where the setting now stands");
    assert!(!path.exists());
}
