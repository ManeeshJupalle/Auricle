//! Start with Windows: the tray's switch for launching the app at sign-in,
//! so the dictation hotkey is there before anything has been opened. Off
//! until the user turns it on.
//!
//! The entry is a value under the user's `Run` key, where Windows itself
//! looks, so the registry is the setting and nothing is saved beside it.
//! Task Manager's Startup page turns an entry off by marking it under
//! `StartupApproved` and leaving `Run` alone, so that mark is read as well.

use std::path::Path;

/// On the entry's command line, so a launch at sign-in can stay in the tray.
pub const FLAG: &str = "--autostart";

/// Whether this copy of the app starts at sign-in.
pub fn is_on() -> bool {
    std::env::current_exe().is_ok_and(|exe| registry::is_on(&registry::WINDOWS, &exe))
}

/// Turn starting at sign-in on or off, for this copy of the app.
pub fn set(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    registry::set(&registry::WINDOWS, &exe, on)
}

/// What Windows runs at sign-in.
fn command(exe: &Path) -> String {
    format!("\"{}\" {FLAG}", exe.display())
}

/// Task Manager's mark on an entry: twelve bytes, the first even while the
/// entry is on (2, or 6) and odd once it has been turned off (3, or 7).
fn turned_off(mark: &[u8]) -> bool {
    mark.first().is_some_and(|state| state % 2 == 1)
}

#[cfg(windows)]
mod registry {
    use std::path::Path;

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_ROUTINE_FLAGS,
        REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    use super::{command, turned_off};

    /// The value's name under both keys. The installer removes the entry by
    /// this name when the app is uninstalled (wix/main.wxs).
    const NAME: &str = "Auricle Copilot";

    /// Where an entry lives, under HKEY_CURRENT_USER. A test uses its own.
    pub struct Keys<'a> {
        pub run: &'a str,
        pub approved: &'a str,
    }

    pub const WINDOWS: Keys<'static> = Keys {
        run: r"Software\Microsoft\Windows\CurrentVersion\Run",
        approved: r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
    };

    pub fn is_on(keys: &Keys, exe: &Path) -> bool {
        // An entry left by another copy of the app starts that copy, not
        // this one, so it doesn't count.
        let ours = read(keys.run, RRF_RT_REG_SZ)
            .is_some_and(|entry| text(&entry).eq_ignore_ascii_case(&command(exe)));
        ours && !read(keys.approved, RRF_RT_REG_BINARY).is_some_and(|mark| turned_off(&mark))
    }

    pub fn set(keys: &Keys, exe: &Path, on: bool) -> Result<(), String> {
        if on {
            let command: Vec<u16> = command(exe).encode_utf16().chain(Some(0)).collect();
            // SAFETY: `command` is null-terminated, outlives the call, and is
            // as long in bytes as the call is told.
            let written = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(keys.run),
                    &HSTRING::from(NAME),
                    REG_SZ.0,
                    Some(command.as_ptr().cast()),
                    (command.len() * 2) as u32,
                )
            };
            written.ok().map_err(|e| e.message())?;
        } else {
            delete(keys.run)?;
        }
        // Task Manager's mark goes either way. Left behind, it would keep an
        // entry that has just been turned on from starting.
        delete(keys.approved)
    }

    fn delete(key: &str) -> Result<(), String> {
        // SAFETY: both strings are null-terminated and outlive the call.
        let gone = unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(NAME))
        };
        if gone == ERROR_FILE_NOT_FOUND || gone == ERROR_PATH_NOT_FOUND {
            return Ok(()); // nothing there to delete
        }
        gone.ok().map_err(|e| e.message())
    }

    /// The entry's data under `key`, if it is there and of this `kind`.
    fn read(key: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let (key, name) = (HSTRING::from(key), HSTRING::from(NAME));
        let mut len = 0u32;
        // SAFETY: with no buffer the call only reports the size, into `len`.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                kind,
                None,
                None,
                Some(&mut len),
            )
        }
        .ok()
        .ok()?;
        let mut data = vec![0u8; len as usize];
        // SAFETY: `data` is `len` bytes long, which is what the call is told.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                kind,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut len),
            )
        }
        .ok()
        .ok()?;
        data.truncate(len as usize);
        Some(data)
    }

    /// A string value's bytes as text, without the null that ends it.
    fn text(data: &[u8]) -> String {
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Registry::{RegDeleteTreeW, REG_BINARY};

        /// Keys of the test's own, removed when it ends.
        struct Scratch(String);

        impl Scratch {
            fn new(name: &str) -> Scratch {
                Scratch(format!(
                    r"Software\Auricle-test-{name}-{}",
                    std::process::id()
                ))
            }
            fn run(&self) -> String {
                format!(r"{}\Run", self.0)
            }
            fn approved(&self) -> String {
                format!(r"{}\StartupApproved\Run", self.0)
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                // SAFETY: the string is null-terminated and outlives the call.
                let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
            }
        }

        /// What Task Manager writes when an entry is switched off there.
        fn mark(keys: &Keys, state: u8) {
            let mark = [state, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            // SAFETY: `mark` outlives the call and is as long as it is told.
            let written = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(keys.approved),
                    &HSTRING::from(NAME),
                    REG_BINARY.0,
                    Some(mark.as_ptr().cast()),
                    mark.len() as u32,
                )
            };
            written.ok().unwrap();
        }

        #[test]
        fn the_switch_turns_the_entry_on_and_off() {
            let scratch = Scratch::new("switch");
            let (run, approved) = (scratch.run(), scratch.approved());
            let keys = Keys {
                run: &run,
                approved: &approved,
            };
            let exe = Path::new(r"C:\Program Files\Auricle Copilot\auricle-overlay.exe");

            assert!(!is_on(&keys, exe));
            set(&keys, exe, true).unwrap();
            assert!(is_on(&keys, exe));
            assert_eq!(
                text(&read(keys.run, RRF_RT_REG_SZ).unwrap()),
                r#""C:\Program Files\Auricle Copilot\auricle-overlay.exe" --autostart"#
            );

            set(&keys, exe, false).unwrap();
            assert!(!is_on(&keys, exe));
            assert!(read(keys.run, RRF_RT_REG_SZ).is_none());
            // Off twice is still off, with nothing there to delete.
            set(&keys, exe, false).unwrap();
        }

        #[test]
        fn an_entry_task_manager_turned_off_is_off_until_turned_on_here() {
            let scratch = Scratch::new("task-manager");
            let (run, approved) = (scratch.run(), scratch.approved());
            let keys = Keys {
                run: &run,
                approved: &approved,
            };
            let exe = Path::new(r"C:\Apps\auricle-overlay.exe");

            set(&keys, exe, true).unwrap();
            mark(&keys, 3);
            assert!(!is_on(&keys, exe));

            set(&keys, exe, true).unwrap();
            assert!(is_on(&keys, exe));
            assert!(read(keys.approved, RRF_RT_REG_BINARY).is_none());

            // Task Manager's own "on" mark leaves it on.
            mark(&keys, 2);
            assert!(is_on(&keys, exe));
        }

        #[test]
        fn an_entry_for_another_copy_of_the_app_is_not_this_one() {
            let scratch = Scratch::new("other-copy");
            let (run, approved) = (scratch.run(), scratch.approved());
            let keys = Keys {
                run: &run,
                approved: &approved,
            };
            set(
                &keys,
                Path::new(r"D:\dev\target\debug\auricle-overlay.exe"),
                true,
            )
            .unwrap();

            let installed = Path::new(r"C:\Apps\auricle-overlay.exe");
            assert!(!is_on(&keys, installed));
            // Turning it on here points the entry at this copy.
            set(&keys, installed, true).unwrap();
            assert!(is_on(&keys, installed));
        }
    }
}

#[cfg(not(windows))]
mod registry {
    use std::path::Path;

    pub struct Keys;
    pub const WINDOWS: Keys = Keys;

    pub fn is_on(_: &Keys, _: &Path) -> bool {
        false
    }

    pub fn set(_: &Keys, _: &Path, _: bool) -> Result<(), String> {
        Err("starting with the computer is only set up on Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_quotes_the_path_and_says_it_is_a_sign_in_launch() {
        let exe = Path::new(r"C:\Users\O'Brien\AppData\Local\Auricle Copilot\auricle-overlay.exe");
        assert_eq!(
            command(exe),
            r#""C:\Users\O'Brien\AppData\Local\Auricle Copilot\auricle-overlay.exe" --autostart"#
        );
    }

    #[test]
    fn task_managers_mark_is_read_by_its_first_byte() {
        assert!(!turned_off(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!turned_off(&[6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(turned_off(&[3, 0, 0, 0, 9, 9, 9, 9, 9, 9, 9, 9]));
        assert!(turned_off(&[7, 0, 0, 0, 9, 9, 9, 9, 9, 9, 9, 9]));
        assert!(!turned_off(&[]));
    }
}
