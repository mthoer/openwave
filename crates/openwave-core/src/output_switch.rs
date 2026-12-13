//! The headset/speaker switch: which two system outputs it flips between and
//! where the next flip lands. The switch moves the desktop's default output,
//! the one games, browsers and players follow; mix outputs are left alone.

use crate::model::{OperationError, OutputSnapshot, Result};
use crate::routing::eligible_output;

/// The analog profile a Wave's headphone jack needs. Its digital (IEC958)
/// profile looks like a second device in desktop pickers but stays silent there.
pub const ANALOG_PROFILE: &str = "analog-stereo";
const PROFILE_PROPERTY: &str = "device.profile.name";
const CARD_PROPERTY: &str = "device.name";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputSide {
    Headset,
    Speakers,
}

impl OutputSide {
    pub fn other(self) -> Self {
        match self {
            Self::Headset => Self::Speakers,
            Self::Speakers => Self::Headset,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Headset => "headset",
            Self::Speakers => "speakers",
        }
    }
    pub fn parse(text: &str) -> Result<Option<Self>> {
        match text {
            "headset" => Ok(Some(Self::Headset)),
            "speakers" => Ok(Some(Self::Speakers)),
            "toggle" => Ok(None),
            _ => Err(OperationError::invalid(
                "Output side must be headset, speakers or toggle",
            )),
        }
    }
}

/// A headset choice is `auto` (the Wave's headphone jack) or a sink name; a
/// speaker choice is a sink name, or empty until one is picked.
pub fn validate_choice(side: OutputSide, choice: &str) -> Result<()> {
    let valid = match (side, choice) {
        (OutputSide::Headset, "auto") | (OutputSide::Speakers, "") => true,
        (_, "auto" | "" | "none") => false,
        (_, name) => !name.starts_with("openwave_") && !name.contains('\0'),
    };
    if valid {
        Ok(())
    } else {
        Err(OperationError::invalid(match side {
            OutputSide::Headset => "Headset output must be auto or a non-OpenWave sink name",
            OutputSide::Speakers => "Speaker output must be empty or a non-OpenWave sink name",
        }))
    }
}

fn profile(output: &OutputSnapshot) -> Option<&str> {
    output
        .properties
        .get(PROFILE_PROPERTY)
        .and_then(|value| value.as_str())
}

/// True when this output is a Wave left on a non-analog profile.
pub fn needs_analog_profile(output: &OutputSnapshot) -> bool {
    output.is_wave && profile(output).is_some_and(|profile| profile != ANALOG_PROFILE)
}

/// The card behind an output, for a profile change.
pub fn card_name(output: &OutputSnapshot) -> Option<&str> {
    output
        .properties
        .get(CARD_PROPERTY)
        .and_then(|value| value.as_str())
        .filter(|name| !name.is_empty())
}

/// The sink a card shows once its output profile is analog:
/// `alsa_output.X.iec958-stereo` becomes `alsa_output.X.analog-stereo`.
pub fn analog_sink_name(node_name: &str) -> Option<String> {
    let (base, suffix) = node_name.rsplit_once('.')?;
    (!base.is_empty() && !suffix.is_empty()).then(|| format!("{base}.{ANALOG_PROFILE}"))
}

/// The card profile that swaps only the output half for analog and keeps the
/// microphone half: `output:iec958-stereo+input:mono-fallback` becomes
/// `output:analog-stereo+input:mono-fallback`. `None` when the card offers no
/// such profile or is already analog.
pub fn analog_card_profile(active: &str, available: &[String]) -> Option<String> {
    let mut parts: Vec<String> = active.split('+').map(str::to_owned).collect();
    let output = parts.iter_mut().find(|part| part.starts_with("output:"))?;
    let analog = format!("output:{ANALOG_PROFILE}");
    if *output == analog {
        return None;
    }
    *output = analog;
    let wanted = parts.join("+");
    available.contains(&wanted).then_some(wanted)
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputSwitch<'a> {
    pub headset: Option<&'a OutputSnapshot>,
    pub speakers: Option<&'a OutputSnapshot>,
    /// Which side the desktop default output is on now, if either.
    pub active: Option<OutputSide>,
}

impl<'a> OutputSwitch<'a> {
    pub fn resolve(
        outputs: &'a [OutputSnapshot],
        default: Option<&str>,
        headset: &str,
        speakers: &str,
    ) -> Self {
        let exact = |name: &str| {
            (!name.is_empty())
                .then(|| {
                    outputs
                        .iter()
                        .find(|output| eligible_output(output) && output.node_name == name)
                })
                .flatten()
        };
        let headset = if headset == "auto" {
            // Prefer the jack on its analog profile; a Wave left on digital still
            // counts, and the switch then moves it back to analog.
            outputs
                .iter()
                .filter(|output| eligible_output(output) && output.is_wave)
                .min_by_key(|output| {
                    (
                        profile(output) != Some(ANALOG_PROFILE),
                        output.node_name.as_str(),
                    )
                })
        } else {
            exact(headset)
        };
        let speakers = exact(speakers)
            .filter(|output| headset.is_none_or(|headset| headset.node_name != output.node_name));
        let side = |output: Option<&OutputSnapshot>| {
            output.is_some_and(|output| default == Some(output.node_name.as_str()))
        };
        let active = if side(headset) {
            Some(OutputSide::Headset)
        } else if side(speakers) {
            Some(OutputSide::Speakers)
        } else {
            None
        };
        Self {
            headset,
            speakers,
            active,
        }
    }

    pub fn output(&self, side: OutputSide) -> Option<&'a OutputSnapshot> {
        match side {
            OutputSide::Headset => self.headset,
            OutputSide::Speakers => self.speakers,
        }
    }

    /// Where a toggle goes: from the headset to the speakers, from anywhere
    /// else to the headset. Falls back to the side that exists.
    pub fn toggle_target(&self) -> Option<OutputSide> {
        let preferred = if self.active == Some(OutputSide::Headset) {
            OutputSide::Speakers
        } else {
            OutputSide::Headset
        };
        [preferred, preferred.other()]
            .into_iter()
            .find(|side| self.output(*side).is_some() && self.active != Some(*side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NodeIdentity;
    use serde_json::{Map, json};

    fn output(name: &str, wave: bool, profile: Option<&str>) -> OutputSnapshot {
        let mut properties = Map::new();
        if let Some(profile) = profile {
            properties.insert(PROFILE_PROPERTY.into(), json!(profile));
        }
        properties.insert(CARD_PROPERTY.into(), json!(format!("card_{name}")));
        OutputSnapshot {
            identity: NodeIdentity {
                server_cookie: 1,
                object_serial: name.into(),
            },
            node_id: 1,
            node_name: name.into(),
            name: name.into(),
            priority: 0,
            is_wave: wave,
            properties,
        }
    }

    fn outputs() -> Vec<OutputSnapshot> {
        vec![
            output("hdmi", false, Some("hdmi-stereo")),
            output("wave.iec958-stereo", true, Some("iec958-stereo")),
            output("wave.analog-stereo", true, Some(ANALOG_PROFILE)),
            output("g560.analog-stereo", false, Some(ANALOG_PROFILE)),
            output("openwave_personal_mix", false, None),
        ]
    }

    #[test]
    fn sides_parse_name_and_flip() {
        assert_eq!(
            OutputSide::parse("headset").unwrap(),
            Some(OutputSide::Headset)
        );
        assert_eq!(
            OutputSide::parse("speakers").unwrap(),
            Some(OutputSide::Speakers)
        );
        assert_eq!(OutputSide::parse("toggle").unwrap(), None);
        assert!(OutputSide::parse("both").is_err());
        assert_eq!(OutputSide::Headset.other(), OutputSide::Speakers);
        assert_eq!(OutputSide::Speakers.other(), OutputSide::Headset);
        assert_eq!(OutputSide::Headset.id(), "headset");
        assert_eq!(OutputSide::Speakers.id(), "speakers");
    }

    #[test]
    fn choices_accept_auto_for_the_headset_and_empty_for_the_speakers() {
        assert!(validate_choice(OutputSide::Headset, "auto").is_ok());
        assert!(validate_choice(OutputSide::Speakers, "").is_ok());
        assert!(validate_choice(OutputSide::Speakers, "g560").is_ok());
        assert!(validate_choice(OutputSide::Headset, "g560").is_ok());
        for bad in ["", "none", "openwave_chat_mix", "a\0b"] {
            assert!(
                validate_choice(OutputSide::Headset, bad).is_err(),
                "{bad:?}"
            );
        }
        for bad in ["auto", "none", "openwave_chat_mix"] {
            assert!(
                validate_choice(OutputSide::Speakers, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn automatic_headset_prefers_the_analog_wave_jack() {
        let outputs = outputs();
        let switch = OutputSwitch::resolve(&outputs, Some("hdmi"), "auto", "g560.analog-stereo");
        assert_eq!(switch.headset.unwrap().node_name, "wave.analog-stereo");
        assert_eq!(switch.speakers.unwrap().node_name, "g560.analog-stereo");
        assert_eq!(switch.active, None);
        assert_eq!(switch.toggle_target(), Some(OutputSide::Headset));

        // A Wave left only on digital is still the headset, flagged for analog.
        let digital = vec![output("wave.iec958-stereo", true, Some("iec958-stereo"))];
        let switch = OutputSwitch::resolve(&digital, None, "auto", "");
        let headset = switch.headset.unwrap();
        assert!(needs_analog_profile(headset));
        assert_eq!(card_name(headset), Some("card_wave.iec958-stereo"));
        assert!(!needs_analog_profile(&outputs[2]));
        assert!(
            !needs_analog_profile(&outputs[0]),
            "only a Wave is forced to analog"
        );
    }

    #[test]
    fn the_active_side_follows_the_default_and_the_toggle_flips_it() {
        let outputs = outputs();
        let switch = OutputSwitch::resolve(
            &outputs,
            Some("wave.analog-stereo"),
            "auto",
            "g560.analog-stereo",
        );
        assert_eq!(switch.active, Some(OutputSide::Headset));
        assert_eq!(switch.toggle_target(), Some(OutputSide::Speakers));
        assert_eq!(
            switch.output(OutputSide::Speakers).unwrap().node_name,
            "g560.analog-stereo"
        );
        let switch = OutputSwitch::resolve(
            &outputs,
            Some("g560.analog-stereo"),
            "auto",
            "g560.analog-stereo",
        );
        assert_eq!(switch.active, Some(OutputSide::Speakers));
        assert_eq!(switch.toggle_target(), Some(OutputSide::Headset));
    }

    #[test]
    fn missing_or_clashing_sides_leave_one_way_or_none() {
        let outputs = outputs();
        // No speakers picked yet: the toggle only ever reaches the headset.
        let switch = OutputSwitch::resolve(&outputs, Some("hdmi"), "auto", "");
        assert_eq!(switch.speakers, None);
        assert_eq!(switch.toggle_target(), Some(OutputSide::Headset));
        let switch = OutputSwitch::resolve(&outputs, Some("wave.analog-stereo"), "auto", "");
        assert_eq!(switch.toggle_target(), None);
        // Speakers equal to the headset are not a second side.
        let switch =
            OutputSwitch::resolve(&outputs, None, "wave.analog-stereo", "wave.analog-stereo");
        assert_eq!(switch.speakers, None);
        // Without a Wave the toggle falls back to the speakers.
        let plain = vec![output("g560.analog-stereo", false, Some(ANALOG_PROFILE))];
        let switch = OutputSwitch::resolve(&plain, None, "auto", "g560.analog-stereo");
        assert_eq!(switch.headset, None);
        assert_eq!(switch.toggle_target(), Some(OutputSide::Speakers));
        // OpenWave's own sinks and vanished names never count.
        let switch = OutputSwitch::resolve(&outputs, None, "openwave_personal_mix", "unplugged");
        assert_eq!((switch.headset, switch.speakers), (None, None));
        assert_eq!(switch.toggle_target(), None);
    }

    #[test]
    fn analog_names_and_profiles_keep_everything_but_the_output_half() {
        assert_eq!(
            analog_sink_name("alsa_output.usb-Wave-00.iec958-stereo").as_deref(),
            Some("alsa_output.usb-Wave-00.analog-stereo")
        );
        assert_eq!(analog_sink_name("plain"), None);
        assert_eq!(analog_sink_name(".x"), None);
        assert_eq!(analog_sink_name("x."), None);
        let available: Vec<String> = [
            "output:analog-stereo+input:mono-fallback",
            "output:analog-stereo",
            "output:iec958-stereo+input:mono-fallback",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            analog_card_profile("output:iec958-stereo+input:mono-fallback", &available).as_deref(),
            Some("output:analog-stereo+input:mono-fallback")
        );
        assert_eq!(
            analog_card_profile("output:analog-stereo+input:mono-fallback", &available),
            None
        );
        assert_eq!(analog_card_profile("input:mono-fallback", &available), None);
        assert_eq!(
            analog_card_profile("output:iec958-ac3-surround-51", &available).as_deref(),
            Some("output:analog-stereo")
        );
        assert_eq!(
            analog_card_profile("output:iec958-stereo+input:other", &available),
            None
        );
        let mut card = outputs()[0].clone();
        card.properties.insert(CARD_PROPERTY.into(), json!(""));
        assert_eq!(card_name(&card), None);
    }
}
