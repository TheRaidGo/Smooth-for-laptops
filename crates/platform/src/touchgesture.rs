//! Owning the touch-screen edge gestures while Smooth replaces the taskbar.
//!
//! Windows shell edge swipes (Start from the bottom, Action Center from the right) read the
//! per-user `EdgeUI\AllowEdgeSwipe` policy and the `Touch\EnableC2DEdgyGesture` switch. The
//! policy key is protected on current Windows builds and may not be writable without elevation,
//! while the Touch switch is always per-user. Both are turned off on a best-effort basis; the
//! previous values are kept in `%LOCALAPPDATA%\Smooth\edge_swipe.txt` and restored on exit, by
//! the guard after a crash, and by `--restore`.
use crate::util::{data_dir, reg_u32};
use smooth_core::store::{load, save};
use std::path::PathBuf;
use windows::core::*;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};

const POLICY_KEY: &str = r"Software\Policies\Microsoft\Windows\EdgeUI";
const POLICY_VALUE: &str = "AllowEdgeSwipe";
const TOUCH_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Touch";
const C2D_VALUE: &str = "EnableC2DEdgyGesture";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Backup {
    #[serde(default)]
    policy: Option<u32>,
    #[serde(default)]
    c2d: Option<u32>,
}

fn note() -> PathBuf {
    data_dir().join("edge_swipe.txt")
}

fn set_value(key_path: &str, name: &str, value: Option<u32>) -> bool {
    unsafe {
        let mut key = HKEY::default();
        let created = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key_path),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            None,
            &mut key,
            None,
        );
        if !created.is_ok() {
            return false;
        }
        let result = match value {
            Some(v) => RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(std::slice::from_raw_parts(&v as *const u32 as *const u8, 4))).is_ok(),
            None => {
                let r = RegDeleteValueW(key, &HSTRING::from(name));
                r.is_ok() || r.0 == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.0
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

fn set_different(key_path: &str, name: &str, value: Option<u32>) -> (bool, bool) {
    if reg_u32(HKEY_CURRENT_USER, key_path, name) == value {
        return (true, false);
    }
    let ok = set_value(key_path, name, value);
    (ok, ok)
}

fn broadcast_policy() {
    let text = w!("Policy");
    let mut out = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(text.as_ptr() as isize), SMTO_ABORTIFHUNG, 300, Some(&mut out));
    }
}

/// Turns the shell's own edge swipes off and remembers what was there before.
pub fn suppress() {
    let path = note();
    if !path.exists() {
        let backup = Backup {
            policy: reg_u32(HKEY_CURRENT_USER, POLICY_KEY, POLICY_VALUE),
            c2d: reg_u32(HKEY_CURRENT_USER, TOUCH_KEY, C2D_VALUE),
        };
        let _ = std::fs::create_dir_all(data_dir());
        if save(&path, &backup).is_err() {
            return;
        }
    }
    let mut changed = false;
    // The Touch switch is the writable one on a standard user account.
    for (key, value) in [(TOUCH_KEY, C2D_VALUE), (POLICY_KEY, POLICY_VALUE)] {
        if reg_u32(HKEY_CURRENT_USER, key, value) != Some(0) {
            let (ok, did) = set_different(key, value, Some(0));
            changed |= ok && did;
        }
    }
    if changed {
        broadcast_policy();
    }
}

/// Puts back the shell edge swipe settings saved by `suppress`. Safe to call at any time.
pub fn restore() {
    let path = note();
    if !path.exists() {
        return;
    }
    let backup: Backup = load(&path);
    let mut ok = true;
    let mut changed = false;
    for (key, name, original) in [(TOUCH_KEY, C2D_VALUE, backup.c2d), (POLICY_KEY, POLICY_VALUE, backup.policy)] {
        // A protected policy that was never changed is already in its original state.
        let (done, did) = set_different(key, name, original);
        ok &= done;
        changed |= done && did;
    }
    if ok {
        // Do not leave behind the empty Touch key if Smooth created it.
        if backup.c2d.is_none() {
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(TOUCH_KEY));
            }
        }
        let _ = std::fs::remove_file(path);
        if changed {
            broadcast_policy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_round_trips_absent_and_present_values() {
        let b = Backup { policy: None, c2d: Some(0) };
        let text = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Backup>(&text).unwrap(), b);
        let old = Backup::default();
        assert_eq!((old.policy, old.c2d), (None, None));
    }
}
