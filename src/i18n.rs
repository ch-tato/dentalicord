//! Translations (Project Fluent, D-002). Indonesian is the default; every UI string is a
//! message id present in both `locales/id/main.ftl` and `locales/en/main.ftl`.

use std::borrow::Cow;
use std::collections::HashMap;

use fluent_templates::fluent_bundle::FluentValue;
use fluent_templates::{LanguageIdentifier, Loader};

fluent_templates::static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "id",
        // Bidi isolation marks would show up in plain-text output and tests.
        customise: |bundle| bundle.set_use_isolating(false),
    };
}

/// Mirrors the `ui_locale` enum in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, sqlx::Type)]
#[sqlx(type_name = "ui_locale", rename_all = "lowercase")]
pub enum Locale {
    #[default]
    Id,
    En,
}

impl Locale {
    pub const ALL: [Locale; 2] = [Locale::Id, Locale::En];

    pub fn code(self) -> &'static str {
        match self {
            Locale::Id => "id",
            Locale::En => "en",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    fn langid(self) -> LanguageIdentifier {
        match self {
            Locale::Id => fluent_templates::langid!("id"),
            Locale::En => fluent_templates::langid!("en"),
        }
    }

    /// The first supported language in an `Accept-Language` header, by quality;
    /// Indonesian when none matches.
    pub fn from_accept_language(header: Option<&str>) -> Self {
        let Some(header) = header else {
            return Self::default();
        };
        let mut best: Option<(f32, Locale)> = None;
        for part in header.split(',') {
            let mut it = part.trim().split(';');
            let tag = it.next().unwrap_or("").trim().to_ascii_lowercase();
            let q = it
                .find_map(|p| p.trim().strip_prefix("q="))
                .and_then(|q| q.parse::<f32>().ok())
                .unwrap_or(1.0);
            let primary = tag.split('-').next().unwrap_or("");
            if let Some(locale) = Self::parse(primary)
                && q > 0.0
                && best.is_none_or(|(bq, _)| q > bq)
            {
                best = Some((q, locale));
            }
        }
        best.map(|(_, l)| l).unwrap_or_default()
    }
}

/// Translator for one locale; passed to every template as `t`.
#[derive(Debug, Clone, Copy)]
pub struct Tr {
    pub locale: Locale,
}

impl Tr {
    pub fn new(locale: Locale) -> Self {
        Self { locale }
    }

    /// The message for `id`. A missing id (caught by the i18n test) shows the id itself.
    pub fn t(&self, id: &str) -> String {
        LOCALES
            .try_lookup(&self.locale.langid(), id)
            .unwrap_or_else(|| id.to_owned())
    }

    /// The message for `id` with one variable.
    pub fn t1(&self, id: &str, name: &'static str, value: &str) -> String {
        let args: HashMap<Cow<'static, str>, FluentValue> =
            HashMap::from([(Cow::Borrowed(name), FluentValue::from(value.to_owned()))]);
        LOCALES
            .try_lookup_with_args(&self.locale.langid(), id, &args)
            .unwrap_or_else(|| id.to_owned())
    }

    /// The message for `id` with several variables.
    pub fn tn(&self, id: &str, vars: &[(&'static str, &str)]) -> String {
        let args: HashMap<Cow<'static, str>, FluentValue> = vars
            .iter()
            .map(|(k, v)| (Cow::Borrowed(*k), FluentValue::from((*v).to_owned())))
            .collect();
        LOCALES
            .try_lookup_with_args(&self.locale.langid(), id, &args)
            .unwrap_or_else(|| id.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_language_picks_the_best_supported_locale() {
        assert_eq!(Locale::from_accept_language(None), Locale::Id);
        assert_eq!(
            Locale::from_accept_language(Some("en-US,en;q=0.9")),
            Locale::En
        );
        assert_eq!(
            Locale::from_accept_language(Some("fr, en;q=0.5, id;q=0.8")),
            Locale::Id
        );
        assert_eq!(Locale::from_accept_language(Some("fr, de")), Locale::Id);
        assert_eq!(Locale::from_accept_language(Some("en;q=0")), Locale::Id);
    }
}
