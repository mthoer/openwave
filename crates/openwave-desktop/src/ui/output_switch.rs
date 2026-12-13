//! Header-bar switch between the headset and the speakers. A click moves the
//! desktop's default output to the other side; the drop-down picks both sides.

use crate::Submit;
use adw::prelude::*;
use openwave_core::{
    i18n::{tr, trf},
    model::{AppSnapshot, PreferencesEdit},
    output_switch::{OutputSide, OutputSwitch},
    routing::eligible_output,
};
use openwave_runtime::controller::AppCommand;
use std::{cell::Cell, cell::RefCell, rc::Rc};

struct Picker {
    row: adw::ComboRow,
    /// Sink names in row order, next to their titles.
    entries: RefCell<Vec<(String, String)>>,
}

pub struct OutputSwitchButton {
    pub widget: adw::SplitButton,
    content: adw::ButtonContent,
    headset: Picker,
    speakers: Picker,
    updating: Rc<Cell<bool>>,
}

impl OutputSwitchButton {
    pub fn new(submit: Submit) -> Rc<Self> {
        let content = adw::ButtonContent::builder()
            .icon_name("audio-headphones-symbolic")
            .label(tr("Headset"))
            .build();
        let widget = adw::SplitButton::builder()
            .child(&content)
            .dropdown_tooltip(tr("Choose headset and speakers"))
            .build();
        widget.set_widget_name("output-switch");
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .width_request(340)
            .build();
        list.add_css_class("boxed-list");
        let picker = |title: &str, name: &str| {
            let row = adw::ComboRow::builder()
                .title(title)
                .model(&gtk::StringList::new(&[]))
                .build();
            row.set_widget_name(name);
            list.append(&row);
            Picker {
                row,
                entries: RefCell::default(),
            }
        };
        let headset = picker(tr("Headset"), "output-switch-headset");
        let speakers = picker(tr("Speakers"), "output-switch-speakers");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        for margin in [
            gtk::Box::set_margin_top,
            gtk::Box::set_margin_bottom,
            gtk::Box::set_margin_start,
            gtk::Box::set_margin_end,
        ] {
            margin(&body, 8);
        }
        let hint = gtk::Label::builder()
            .label(tr(
                "The switch moves the system output that games, browsers and players use. Mix outputs stay as they are.",
            ))
            .wrap(true)
            .max_width_chars(40)
            .xalign(0.0)
            .build();
        hint.add_css_class("caption");
        hint.add_css_class("dim-label");
        body.append(&list);
        body.append(&hint);
        let popover = gtk::Popover::new();
        popover.set_child(Some(&body));
        widget.set_popover(Some(&popover));
        let this = Rc::new(Self {
            widget,
            content,
            headset,
            speakers,
            updating: Rc::default(),
        });
        let send = submit.clone();
        this.widget
            .connect_clicked(move |_| send(AppCommand::SwitchOutput { side: None }));
        for side in [OutputSide::Headset, OutputSide::Speakers] {
            let (weak, submit) = (Rc::downgrade(&this), submit.clone());
            this.picker(side).row.connect_selected_notify(move |row| {
                // Selections made while rendering are not choices.
                let chosen = weak
                    .upgrade()
                    .filter(|this| !this.updating.get())
                    .and_then(|this| {
                        let entries = this.picker(side).entries.borrow();
                        entries
                            .get(row.selected() as usize)
                            .map(|(name, _)| name.clone())
                    });
                let Some(name) = chosen else {
                    return;
                };
                let mut changes = PreferencesEdit::default();
                match side {
                    OutputSide::Headset => changes.headset_output = Some(name),
                    OutputSide::Speakers => changes.speaker_output = Some(name),
                }
                submit(AppCommand::SetPreferences { changes });
            });
        }
        this
    }

    fn picker(&self, side: OutputSide) -> &Picker {
        match side {
            OutputSide::Headset => &self.headset,
            OutputSide::Speakers => &self.speakers,
        }
    }

    pub fn render(&self, snapshot: &AppSnapshot) {
        let preferences = &snapshot.preferences;
        let switch = OutputSwitch::resolve(
            &snapshot.outputs,
            snapshot.default_output.as_deref(),
            &preferences.headset_output,
            &preferences.speaker_output,
        );
        let (icon, label) = match switch.active {
            Some(OutputSide::Headset) => ("audio-headphones-symbolic", tr("Headset")),
            Some(OutputSide::Speakers) => ("audio-speakers-symbolic", tr("Speakers")),
            None => ("audio-volume-high-symbolic", tr("Other output")),
        };
        if self.content.icon_name() != icon {
            self.content.set_icon_name(icon);
        }
        if self.content.label() != label {
            self.content.set_label(label);
        }
        let target = switch.toggle_target();
        let tooltip = match target.and_then(|side| switch.output(side)) {
            Some(output) => trf(
                "Switch the system output to {output}",
                &[("output", &output.name)],
            ),
            None => tr("Choose the speakers in the menu next to this button").into(),
        };
        self.widget.set_tooltip_text(Some(&tooltip));
        // The drop-down stays usable so the speakers can be picked at all.
        self.content.set_sensitive(target.is_some());

        let outputs: Vec<(String, String)> = snapshot
            .outputs
            .iter()
            .filter(|output| eligible_output(output))
            .map(|output| (output.node_name.clone(), output.name.clone()))
            .collect();
        let automatic = match switch.headset {
            Some(output) if preferences.headset_output == "auto" => {
                trf("Automatic — {output}", &[("output", &output.name)])
            }
            _ => tr("Automatic (Wave headphone jack)").into(),
        };
        self.fill(
            OutputSide::Headset,
            ("auto".into(), automatic),
            &outputs,
            &preferences.headset_output,
        );
        self.fill(
            OutputSide::Speakers,
            (String::new(), tr("Not chosen").into()),
            &outputs,
            &preferences.speaker_output,
        );
    }

    fn fill(
        &self,
        side: OutputSide,
        first: (String, String),
        outputs: &[(String, String)],
        current: &str,
    ) {
        let picker = self.picker(side);
        let mut entries = vec![first];
        entries.extend(outputs.iter().cloned());
        if !entries.iter().any(|(name, _)| name == current) {
            entries.push((
                current.into(),
                trf("{output} (unavailable)", &[("output", &current)]),
            ));
        }
        self.updating.set(true);
        if *picker.entries.borrow() != entries {
            let titles: Vec<&str> = entries.iter().map(|(_, title)| title.as_str()).collect();
            picker.row.set_model(Some(&gtk::StringList::new(&titles)));
            *picker.entries.borrow_mut() = entries;
        }
        // The current choice is always listed, if only as unavailable.
        let index = picker
            .entries
            .borrow()
            .iter()
            .position(|(name, _)| name == current)
            .unwrap_or_default() as u32;
        if picker.row.selected() != index {
            picker.row.set_selected(index);
        }
        self.updating.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::{Rig, init_gtk};
    use openwave_core::model::{NodeIdentity, OutputSnapshot};
    use std::sync::Arc;

    fn output(name: &str, title: &str, wave: bool) -> OutputSnapshot {
        OutputSnapshot {
            identity: NodeIdentity {
                server_cookie: 1,
                object_serial: name.into(),
            },
            node_id: 1,
            node_name: name.into(),
            name: title.into(),
            priority: 0,
            is_wave: wave,
            properties: serde_json::from_value(
                serde_json::json!({"device.profile.name": "analog-stereo"}),
            )
            .unwrap(),
        }
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn the_switch_shows_the_active_side_flips_and_saves_both_choices() {
        init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let sent = Rc::new(RefCell::new(Vec::<AppCommand>::new()));
        let log = sent.clone();
        let button =
            OutputSwitchButton::new(Rc::new(move |command| log.borrow_mut().push(command)));
        let take = || std::mem::take(&mut *sent.borrow_mut());
        let mut snapshot = (*rig.snapshot()).clone();
        snapshot.outputs = Arc::new(vec![
            output("wave", "Wave XLR", true),
            output("g560", "G560", false),
            output("openwave_personal_mix", "Personal", false),
        ]);
        snapshot.default_output = Some("wave".into());
        button.render(&snapshot);
        assert_eq!(button.content.label(), tr("Headset"));
        assert_eq!(button.content.icon_name(), "audio-headphones-symbolic");
        assert!(!button.content.is_sensitive(), "no speakers chosen yet");
        assert_eq!(
            button.widget.tooltip_text().as_deref(),
            Some(tr("Choose the speakers in the menu next to this button"))
        );
        let titles = |side| {
            button
                .picker(side)
                .entries
                .borrow()
                .iter()
                .map(|(_, title)| title.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(OutputSide::Headset),
            [
                trf("Automatic — {output}", &[("output", &"Wave XLR")]),
                "Wave XLR".into(),
                "G560".into()
            ]
        );
        assert_eq!(
            titles(OutputSide::Speakers),
            [
                tr("Not chosen").to_owned(),
                "Wave XLR".into(),
                "G560".into()
            ]
        );
        assert!(take().is_empty(), "rendering sends nothing");

        // Picking the speakers saves them.
        button.speakers.row.set_selected(2);
        assert!(matches!(
            take().as_slice(),
            [AppCommand::SetPreferences { changes }]
                if changes.speaker_output.as_deref() == Some("g560") && changes.headset_output.is_none()
        ));
        button.headset.row.set_selected(1);
        assert!(matches!(
            take().as_slice(),
            [AppCommand::SetPreferences { changes }]
                if changes.headset_output.as_deref() == Some("wave")
        ));

        // With both sides known the button flips and names its target.
        let mut preferences = (*snapshot.preferences).clone();
        preferences.speaker_output = "g560".into();
        snapshot.preferences = Arc::new(preferences);
        button.render(&snapshot);
        assert!(button.content.is_sensitive());
        assert_eq!(button.speakers.row.selected(), 2);
        assert_eq!(button.headset.row.selected(), 0);
        assert_eq!(
            button.widget.tooltip_text().as_deref(),
            Some(
                trf(
                    "Switch the system output to {output}",
                    &[("output", &"G560")]
                )
                .as_str()
            )
        );
        button.widget.emit_by_name::<()>("clicked", &[]);
        assert!(matches!(
            take().as_slice(),
            [AppCommand::SwitchOutput { side: None }]
        ));
        snapshot.default_output = Some("g560".into());
        button.render(&snapshot);
        assert_eq!(button.content.label(), tr("Speakers"));
        assert_eq!(button.content.icon_name(), "audio-speakers-symbolic");
        snapshot.default_output = Some("hdmi".into());
        button.render(&snapshot);
        assert_eq!(button.content.label(), tr("Other output"));

        // A chosen device that is unplugged stays listed as unavailable, and
        // without a Wave the automatic headset names the jack it waits for.
        let mut preferences = (*snapshot.preferences).clone();
        preferences.speaker_output = "gone".into();
        snapshot.preferences = Arc::new(preferences);
        snapshot.outputs = Arc::new(vec![output("g560", "G560", false)]);
        button.render(&snapshot);
        assert_eq!(
            titles(OutputSide::Speakers).last().unwrap(),
            &trf("{output} (unavailable)", &[("output", &"gone")])
        );
        assert_eq!(
            titles(OutputSide::Headset)[0],
            tr("Automatic (Wave headphone jack)")
        );
        assert!(take().is_empty(), "re-rendering sends nothing");
    }
}
