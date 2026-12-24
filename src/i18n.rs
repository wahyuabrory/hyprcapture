//! Interface text. The key is the English text; a missing entry shows English.
use serde_json::{Map, Value};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Globalization::GetUserDefaultLocaleName;

pub const LANGS: [&str; 8] = ["en", "zh_CN", "zh_TW", "ja", "de", "fr", "es", "ko"];
static CURRENT: Mutex<&'static str> = Mutex::new("en");

fn catalog() -> &'static Map<String, Value> {
    static C: OnceLock<Map<String, Value>> = OnceLock::new();
    C.get_or_init(|| {
        let mut base: Map<String, Value> = serde_json::from_str(include_str!("../assets/translations.json")).expect("translations.json");
        let more: Map<String, Value> = serde_json::from_str(include_str!("../assets/translations-editor.json")).expect("translations-editor.json");
        for (lang, words) in more {
            if let (Some(b), Value::Object(w)) = (base.get_mut(&lang).and_then(Value::as_object_mut), words) {
                b.extend(w);
            }
        }
        base
    })
}
pub fn set(setting: &str) {
    let mut want = setting.to_string();
    if want == "auto" || want.is_empty() {
        want = std::env::var("HYPRCAPTURE_LANGUAGE").unwrap_or_else(|_| {
            let mut b = [0u16; 85];
            let n = unsafe { GetUserDefaultLocaleName(&mut b) };
            String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
        });
    }
    let w = want.split('.').next().unwrap_or("").replace('-', "_");
    let traditional = ["zh_TW", "zh_HK", "zh_MO", "zh_Hant"].iter().any(|t| w.starts_with(t));
    let lang = if traditional {
        "zh_TW"
    } else if w.starts_with("zh") {
        "zh_CN"
    } else {
        LANGS.iter().copied().find(|l| w.starts_with(l)).unwrap_or("en")
    };
    *CURRENT.lock().unwrap() = lang;
}
pub fn tr(s: &str) -> String {
    let lang = *CURRENT.lock().unwrap();
    catalog().get(lang).and_then(|m| m.get(s)).and_then(Value::as_str).unwrap_or(s).to_string()
}
