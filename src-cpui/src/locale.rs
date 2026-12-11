use std::sync::atomic::{AtomicBool, Ordering};

use pinshot_core::Config;

static ENGLISH: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
pub(crate) fn init() {
    let (config, _) = Config::load();
    set(&config.general.language);
}

pub(crate) fn set(language: &str) {
    let english = match language {
        "en" => true,
        "zh" => false,
        _ => std::env::var("LANG")
            .map(|value| value.to_ascii_lowercase().starts_with("en"))
            .unwrap_or(false),
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

pub(crate) fn en() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub(crate) fn tr(zh: &'static str, english: &'static str) -> &'static str {
    if en() {
        english
    } else {
        zh
    }
}
