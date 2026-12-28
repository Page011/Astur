//! Windows' light / dark modes and accent colour. Compiled into the window
//! manager and, through `#[path]`, into Settings: astur-config has no Win32.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
    KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

pub const ACCENT: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
pub const PERSONALIZE: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

/// Windows' mode for app windows.
pub fn apps_light() -> bool {
    light(w!("AppsUseLightTheme"))
}

/// The same for the taskbar and tray ("Windows mode").
pub fn taskbar_light() -> bool {
    light(w!("SystemUsesLightTheme"))
}

fn light(value: PCWSTR) -> bool {
    let mut data = 0u32;
    let mut cb = 4u32;
    // SAFETY: reads one DWORD into a DWORD. Missing = dark.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut cb),
        )
    };
    read.is_ok() && data == 1
}

/// The Windows accent (COLORREF) for a light or dark surface; DWM's base
/// colour when there is no palette.
pub fn accent(light: bool) -> Option<u32> {
    let mut palette = [0u8; 32];
    let mut cb = 32u32;
    // SAFETY: reads at most `cb` bytes into the 32-byte buffer.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            ACCENT,
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(palette.as_mut_ptr().cast()),
            Some(&mut cb),
        )
    };
    if read.is_ok() {
        if let Some(shade) = astur_config::accent_shade(&palette[..cb as usize], light) {
            return Some(shade);
        }
    }
    let mut argb = 0u32;
    let mut opaque = BOOL(0);
    // SAFETY: both out-params point at live locals.
    unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.ok()?;
    // 0xAARRGGBB; the alpha is a blend weight, not part of the colour.
    Some(((argb & 0xFF) << 16) | (argb & 0xFF00) | ((argb >> 16) & 0xFF))
}

/// Runs `changed` once, then after every write to a value of `key` (under
/// HKCU). Returns only when it cannot watch. The registry, not a broadcast
/// message, which may not reach an elevated Astur. Give it its own thread.
pub fn watch_user_key(key: PCWSTR, mut changed: impl FnMut()) {
    // SAFETY: a key and an event of our own, closed after the last use.
    unsafe {
        let mut open = HKEY::default();
        let opened = RegOpenKeyExW(HKEY_CURRENT_USER, key, 0, KEY_NOTIFY, &mut open).is_ok();
        let event = CreateEventW(None, false, false, PCWSTR::null());
        let (true, Ok(event)) = (opened, event) else {
            return;
        };
        // Armed before each look, so a write during it, or between the caller's
        // own first read and this thread, is not missed.
        while RegNotifyChangeKeyValue(open, BOOL(0), REG_NOTIFY_CHANGE_LAST_SET, event, BOOL(1))
            .is_ok()
        {
            changed();
            if WaitForSingleObject(event, INFINITE) != WAIT_OBJECT_0 {
                break;
            }
        }
        let _ = RegCloseKey(open);
        let _ = CloseHandle(event);
    }
}
