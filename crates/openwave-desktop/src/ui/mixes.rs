//! Default mixes keep their English names in the saved configuration. While a
//! default mix is untouched, it is shown in the user's language; a mix the
//! user renamed shows exactly what they typed.
use crate::i18n::{n_, tr};
use openwave_core::model::Mix;

/// Mix id, name and subtitle as `default_mixes()` creates them.
const DEFAULTS: &[(&str, &str, &str)] = &[
    ("personal", n_("Personal Mix"), n_("What you hear")),
    ("chat", n_("Chat Mix"), n_("Send to voice apps")),
    ("record", n_("Record Mix"), n_("Send to OBS or a recorder")),
];

fn shown<'a>(
    mix: &Mix,
    saved: &'a str,
    field: fn(&(&str, &'static str, &'static str)) -> &'static str,
) -> &'a str {
    DEFAULTS
        .iter()
        .find(|default| default.0 == mix.id.as_str() && field(default) == saved)
        .map_or(saved, |default| tr(field(default)))
}

/// The mix's name as shown.
pub(crate) fn name(mix: &Mix) -> &str {
    shown(mix, &mix.name, |default| default.1)
}

/// The mix's subtitle as shown.
pub(crate) fn subtitle(mix: &Mix) -> &str {
    shown(mix, &mix.subtitle, |default| default.2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openwave_core::model::default_mixes;

    #[test]
    fn the_table_matches_the_mixes_new_installations_get() {
        let mixes = default_mixes();
        assert_eq!(mixes.len(), DEFAULTS.len());
        for (id, name, subtitle) in DEFAULTS {
            let mix = mixes.values().find(|mix| mix.id.as_str() == *id).unwrap();
            assert_eq!(
                (mix.name.as_str(), mix.subtitle.as_str()),
                (*name, *subtitle)
            );
        }
    }

    #[test]
    fn untouched_defaults_are_translated_and_renamed_mixes_are_not() {
        let mut mixes = default_mixes();
        let personal = mixes
            .values_mut()
            .find(|mix| mix.id.as_str() == "personal")
            .unwrap();
        assert_eq!(name(personal), tr("Personal Mix"));
        assert_eq!(subtitle(personal), tr("What you hear"));
        personal.name = "Headphones".into();
        personal.subtitle = "Mine".into();
        assert_eq!(name(personal), "Headphones");
        assert_eq!(subtitle(personal), "Mine");
        // Another mix that happens to carry a default name is the user's own.
        personal.id = openwave_core::model::MixId::new("extra").unwrap();
        personal.name = "Chat Mix".into();
        assert_eq!(name(personal), "Chat Mix");
    }
}
