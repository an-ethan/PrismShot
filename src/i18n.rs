//! Bilingual localization (`Korean` / `English`) for PrismShot.
//! Supports instant runtime switching (`KR` <-> `EN`), Windows UI language auto-detection,
//! and lightweight persistence in `HKCU\Software\PrismShot`.

use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::core::w;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, REG_SZ,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ko = 0,
    En = 1,
}

static CURRENT_LANG: AtomicU8 = AtomicU8::new(0); // Default Ko

const PREFS_REG_PATH: windows::core::PCWSTR = w!("Software\\PrismShot");
const LANG_VAL_NAME: windows::core::PCWSTR = w!("Language");

#[inline]
pub fn lang() -> Lang {
    if CURRENT_LANG.load(Ordering::Relaxed) == 1 {
        Lang::En
    } else {
        Lang::Ko
    }
}

#[inline]
pub fn is_en() -> bool {
    lang() == Lang::En
}

/// Pick localized string cleanly: `tr("한글", "English")`.
#[inline]
pub fn tr(ko: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        ko
    }
}

pub fn set_lang(l: Lang, persist: bool) {
    CURRENT_LANG.store(l as u8, Ordering::SeqCst);
    if persist {
        save_lang_pref(l);
    }
}

pub fn toggle_lang() -> Lang {
    let next = match lang() {
        Lang::Ko => Lang::En,
        Lang::En => Lang::Ko,
    };
    set_lang(next, true);
    next
}

/// Initialize language from saved HKCU preference, falling back to Windows UI language (Korean -> Ko, else En).
pub fn init_lang_from_system_or_pref() {
    if let Some(saved) = load_lang_pref() {
        CURRENT_LANG.store(saved as u8, Ordering::SeqCst);
        return;
    }
    // Check Windows default UI language via GetUserDefaultUILanguage (primary lang ID 0x12 = Korean).
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    let lcid = unsafe { GetUserDefaultUILanguage() };
    let primary = lcid & 0x03FF;
    let detected = if primary == 0x12 { Lang::Ko } else { Lang::En };
    CURRENT_LANG.store(detected as u8, Ordering::SeqCst);
}

fn load_lang_pref() -> Option<Lang> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PREFS_REG_PATH, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut buf = [0u16; 16];
        let mut byte_len = (buf.len() * size_of::<u16>()) as u32;
        let ok = RegQueryValueExW(
            hkey,
            LANG_VAL_NAME,
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok || byte_len < 2 {
            return None;
        }
        let len = (byte_len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..len])
            .trim_end_matches('\0')
            .to_ascii_lowercase();
        match s.as_str() {
            "en" => Some(Lang::En),
            "ko" => Some(Lang::Ko),
            _ => None,
        }
    }
}

fn save_lang_pref(l: Lang) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyW(HKEY_CURRENT_USER, PREFS_REG_PATH, &mut hkey).is_err() {
            return;
        }
        let val = match l {
            Lang::Ko => "ko",
            Lang::En => "en",
        };
        let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes =
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * size_of::<u16>());
        let _ = RegSetValueExW(hkey, LANG_VAL_NAME, 0, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_helper_switches_cleanly() {
        let orig = lang();
        set_lang(Lang::Ko, false);
        assert_eq!(tr("영역", "Region"), "영역");
        set_lang(Lang::En, false);
        assert_eq!(tr("영역", "Region"), "Region");
        set_lang(orig, false);
    }
}
