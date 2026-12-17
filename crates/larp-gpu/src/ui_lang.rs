//! Language of the in-game text: the F9 performance panel, the F10 settings
//! menu and the pipeline preparation panel.
//!
//! The launcher writes `LARP_UI_LANG` for the runtime it starts (`zh-CN` or
//! `en`); without it, or with any value that is not English, the panels stay
//! Chinese as before.

use std::sync::OnceLock;

fn english() -> bool {
    static ENGLISH: OnceLock<bool> = OnceLock::new();
    *ENGLISH.get_or_init(|| {
        std::env::var("LARP_UI_LANG")
            .is_ok_and(|value| value.trim().to_ascii_lowercase().starts_with("en"))
    })
}

/// Whether the in-game text is English.
pub fn in_english() -> bool {
    english()
}

/// `zh` unless the in-game text is set to English, then `en`.
pub fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        zh
    }
}
