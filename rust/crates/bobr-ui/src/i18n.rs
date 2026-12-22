//! String catalog. Every text of the interface is a key of `locales/`,
//! a key without a translation is shown in English.

pub const LOCALES: [&str; 2] = ["en", "ru"];

/// Changes the language of Bobr and of the component library.
pub fn set_locale(locale: &str) {
    gpui_kit::component::set_locale(locale);
}

/// The catalog text of `key` in the current language.
pub fn tr(key: &str) -> String {
    rust_i18n::t!(key).into_owned()
}

/// The language of the system as given by the POSIX variables, English if Bobr has no translation.
pub fn system_locale() -> &'static str {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .map_or("en", |value| supported(&value))
}

fn supported(value: &str) -> &'static str {
    LOCALES
        .into_iter()
        .find(|locale| value.split(['_', '.', '-', '@']).next() == Some(locale))
        .unwrap_or("en")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_and_fallback() {
        assert_eq!(supported("ru_RU.UTF-8"), "ru");
        assert_eq!(supported("de_DE.UTF-8"), "en");
        assert_eq!(rust_i18n::t!("button.cancel", locale = "ru"), "Отмена");
        // Missing in ru on purpose: a product name is not translated
        assert_eq!(
            rust_i18n::t!("gallery.title", locale = "ru"),
            "Bobr components"
        );
        assert_eq!(rust_i18n::t!("button.cancel", locale = "de"), "Cancel");
    }
}
