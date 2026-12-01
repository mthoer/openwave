//! Interface translations, compiled from po/*.po into the binary by build.rs.
//!
//! Source strings are English. Mark them with `tr("…")`, or `trf("… {name} …",
//! &[("name", &value)])` when they carry values; scripts/i18n-extract.py finds
//! both and keeps po/openwave.pot current.
use std::{fmt::Display, sync::OnceLock};

struct Catalog {
    language: &'static str,
    /// Sorted by message id.
    messages: &'static [(&'static str, &'static str)],
}
include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// The catalog for the first preferred language, as GLib orders LANGUAGE,
/// LC_ALL, LC_MESSAGES and LANG. English, C or POSIX first means untranslated.
fn select<S: AsRef<str>>(languages: &[S]) -> Option<&'static Catalog> {
    for language in languages.iter().map(AsRef::as_ref) {
        if matches!(language, "C" | "POSIX") || language == "en" || language.starts_with("en_") {
            return None;
        }
        if let Some(catalog) = CATALOGS.iter().find(|catalog| catalog.language == language) {
            return Some(catalog);
        }
    }
    None
}

fn active() -> Option<&'static Catalog> {
    static ACTIVE: OnceLock<Option<&'static Catalog>> = OnceLock::new();
    *ACTIVE.get_or_init(|| select(&glib::language_names_with_category("LC_MESSAGES")))
}

fn lookup(catalog: Option<&'static Catalog>, message: &'static str) -> &'static str {
    catalog
        .and_then(|catalog| {
            let index = catalog
                .messages
                .binary_search_by_key(&message, |(id, _)| id)
                .ok()?;
            Some(catalog.messages[index].1)
        })
        .unwrap_or(message)
}

fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    values
        .iter()
        .fold(template.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), &value.to_string())
        })
}

/// Marks a message in a constant for extraction; translate it with `tr` where shown.
pub(crate) const fn n_(message: &'static str) -> &'static str {
    message
}

/// The message in the user's language.
pub(crate) fn tr(message: &'static str) -> &'static str {
    lookup(active(), message)
}

/// The message in the user's language with each `{name}` replaced by its value.
pub(crate) fn trf(template: &'static str, values: &[(&str, &dyn Display)]) -> String {
    fill(tr(template), values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn german() -> Option<&'static Catalog> {
        select(&["de_DE.UTF-8", "de_DE", "de", "C"])
    }

    #[test]
    fn preferred_languages_pick_the_first_known_catalog() {
        assert_eq!(german().map(|c| c.language), Some("de"));
        assert!(
            select(&["fr_FR", "de", "C"]).is_some(),
            "unknown ones are skipped"
        );
        for english in [&["C"][..], &["POSIX"], &["en_GB", "de"], &["en", "de"], &[]] {
            assert!(select(english).is_none(), "{english:?} stays English");
        }
    }

    #[test]
    fn every_catalog_is_sorted_for_lookup() {
        for catalog in CATALOGS {
            assert!(
                catalog
                    .messages
                    .windows(2)
                    .all(|pair| pair[0].0 < pair[1].0),
                "{} catalog order",
                catalog.language
            );
        }
    }

    #[test]
    fn lookups_translate_or_fall_back_to_english() {
        assert_eq!(lookup(german(), "Reset"), "Zurücksetzen");
        assert_eq!(lookup(None, "Reset"), "Reset");
        assert_eq!(
            lookup(german(), "Not a known message"),
            "Not a known message"
        );
        // Whatever the test environment's language, a lookup returns some text.
        assert!(!tr("Reset").is_empty());
    }

    #[test]
    fn placeholders_take_their_values_in_any_order() {
        assert_eq!(
            fill("{b} after {a}, {a} again", &[("a", &1), ("b", &"two")]),
            "two after 1, 1 again"
        );
        assert_eq!(fill("no {value}", &[]), "no {value}");
        assert_eq!(trf("{name}", &[("name", &"x")]), "x");
        assert_eq!(n_("Reset"), "Reset", "n_ only marks; tr translates");
    }
}
