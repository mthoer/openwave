use gio::prelude::*;
use glib::{
    Variant,
    variant::{StaticVariantType, ToVariant},
};
use openwave_core::{
    model::{AppSnapshot, MixId, OperationError, Result, SourceId},
    output_switch::OutputSide,
    routing::source_groups,
    scenes::SceneId,
};
use openwave_runtime::controller::{AppCommand, RuntimeHandle};
use std::{cell::Cell, rc::Rc};

pub struct ActionCallbacks {
    pub uninstall: Rc<dyn Fn()>,
    pub prepare_uninstall: Rc<dyn Fn(String)>,
}

pub struct ActionRegistry {
    snapshot: gio::SimpleAction,
    groups: gio::SimpleAction,
    prepare: gio::SimpleAction,
    revision: Cell<Option<u64>>,
}

impl ActionRegistry {
    pub fn register(
        app: &adw::Application,
        handle: RuntimeHandle,
        callbacks: ActionCallbacks,
    ) -> Self {
        for (name, signature) in [
            ("switch-group", String::static_variant_type()),
            ("set-source-level", <(String, f64)>::static_variant_type()),
            ("toggle-source-mute", String::static_variant_type()),
            (
                "set-cell-level",
                <(String, String, f64)>::static_variant_type(),
            ),
            (
                "toggle-cell-mute",
                <(String, String)>::static_variant_type(),
            ),
            ("apply-scene", String::static_variant_type()),
            ("save-scene", String::static_variant_type()),
            ("delete-scene", String::static_variant_type()),
            ("toggle-fx", <(String, String)>::static_variant_type()),
            ("reset-device", <(u32, u32, bool)>::static_variant_type()),
            ("switch-output", String::static_variant_type()),
        ] {
            let action = gio::SimpleAction::new(name, Some(&signature));
            let runtime = handle.clone();
            action.connect_activate(move |_, parameter| {
                let result = parameter
                    .ok_or_else(|| OperationError::invalid("Missing action parameter"))
                    .and_then(|parameter| command(name, parameter));
                match result {
                    Ok(command) => {
                        if let Err(error) = runtime.submit(command) {
                            log::warn!("Remote {name}: {error}");
                        }
                    }
                    Err(error) => log::warn!("Remote {name}: {error}"),
                }
            });
            app.add_action(&action);
        }
        let snapshot = read_action(app, "snapshot", "{}".to_variant(), &handle);
        let groups = read_action(
            app,
            "source-groups",
            Vec::<String>::new().to_variant(),
            &handle,
        );
        read_action(app, "scenes", "{}".to_variant(), &handle);
        read_action(app, "levels", "{}".to_variant(), &handle);
        let uninstall = gio::SimpleAction::new("uninstall", None);
        uninstall.connect_activate(move |_, _| (callbacks.uninstall)());
        app.add_action(&uninstall);
        let prepare = gio::SimpleAction::new_stateful(
            "prepare-uninstall",
            Some(&String::static_variant_type()),
            &"idle".to_variant(),
        );
        prepare.connect_change_state(|_, _| {});
        prepare.connect_activate(move |_, parameter| {
            if let Some(identity) = parameter.and_then(|value| value.get::<String>()) {
                (callbacks.prepare_uninstall)(identity);
            }
        });
        app.add_action(&prepare);
        let registry = Self {
            snapshot,
            groups,
            prepare,
            revision: Cell::new(None),
        };
        registry.refresh(&handle.snapshot());
        registry
    }

    pub fn refresh(&self, snapshot: &AppSnapshot) {
        if self.revision.get() == Some(snapshot.revision) {
            return;
        }
        match snapshot.action_snapshot() {
            Ok(json) => {
                self.snapshot.set_state(&json.to_variant());
                self.groups
                    .set_state(&source_groups(&snapshot.desired.sources).to_variant());
                self.revision.set(Some(snapshot.revision));
            }
            Err(error) => log::warn!("Publishing remote snapshot: {error}"),
        }
    }

    pub fn set_uninstall_state(&self, state: &str) {
        self.prepare.set_state(&state.to_variant());
    }
}

fn read_action(
    app: &adw::Application,
    name: &'static str,
    initial: Variant,
    handle: &RuntimeHandle,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new_stateful(name, None, &initial);
    action.connect_change_state(|_, _| {});
    let handle = handle.clone();
    action.connect_activate(move |action, _| {
        let snapshot = handle.snapshot();
        if name == "source-groups" {
            action.set_state(&source_groups(&snapshot.desired.sources).to_variant());
            return;
        }
        let result = match name {
            "snapshot" => snapshot.action_snapshot(),
            "scenes" => snapshot.action_scenes(),
            "levels" => snapshot.action_levels(),
            _ => return,
        };
        match result {
            Ok(json) => action.set_state(&json.to_variant()),
            Err(error) => log::warn!("Reading remote {name}: {error}"),
        }
    });
    app.add_action(&action);
    action
}

fn parameter<T: glib::variant::FromVariant>(value: &Variant) -> Result<T> {
    value
        .get()
        .ok_or_else(|| OperationError::invalid("Wrong action parameter type"))
}

fn command(name: &str, value: &Variant) -> Result<AppCommand> {
    Ok(match name {
        "switch-group" => AppCommand::SwitchGroup {
            group: parameter(value)?,
        },
        "toggle-source-mute" => AppCommand::ToggleSourceMute {
            source: SourceId::new(parameter::<String>(value)?)?,
        },
        "set-source-level" => {
            let (source, level): (String, f64) = parameter(value)?;
            AppCommand::SetSourceLevel {
                source: SourceId::new(source)?,
                level,
            }
        }
        "set-cell-level" => {
            let (source, mix, level): (String, String, f64) = parameter(value)?;
            let source = SourceId::new(source)?;
            let mix = MixId::new(mix)?;
            // Resolve the current mute inside the controller, after any queued toggle.
            AppCommand::SetCellLevel { source, mix, level }
        }
        "toggle-cell-mute" => {
            let (source, mix): (String, String) = parameter(value)?;
            AppCommand::ToggleCellMute {
                source: SourceId::new(source)?,
                mix: MixId::new(mix)?,
            }
        }
        "toggle-fx" => {
            let (source, effect): (String, String) = parameter(value)?;
            AppCommand::ToggleFx {
                source: SourceId::new(source)?,
                effect,
            }
        }
        "save-scene" => AppCommand::SaveScene {
            name: parameter(value)?,
        },
        "apply-scene" => AppCommand::ApplyScene {
            scene: SceneId::new(parameter::<String>(value)?)?,
        },
        "delete-scene" => AppCommand::DeleteScene {
            scene: SceneId::new(parameter::<String>(value)?)?,
        },
        "reset-device" => {
            let (bus, address, only_if_unmuted): (u32, u32, bool) = parameter(value)?;
            let (Ok(bus), Ok(address)) = (u8::try_from(bus), u8::try_from(address)) else {
                return Err(OperationError::invalid(
                    "USB bus and address must be below 256",
                ));
            };
            AppCommand::ResetDevice {
                bus,
                address,
                only_if_unmuted,
            }
        }
        "switch-output" => AppCommand::SwitchOutput {
            side: OutputSide::parse(&parameter::<String>(value)?)?,
        },
        _ => return Err(OperationError::invalid("Unknown remote action")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_device_action_checks_type_and_usb_address_range() {
        let parsed = command("reset-device", &(5u32, 2u32, true).to_variant()).unwrap();
        assert!(matches!(
            parsed,
            AppCommand::ResetDevice {
                bus: 5,
                address: 2,
                only_if_unmuted: true
            }
        ));
        assert!(command("reset-device", &(256u32, 2u32, false).to_variant()).is_err());
        assert!(command("reset-device", &(5u32, 300u32, false).to_variant()).is_err());
        assert!(command("reset-device", &"5:2".to_variant()).is_err());
    }

    #[test]
    fn switch_output_action_takes_a_side_or_toggles() {
        for (text, side) in [
            ("toggle", None),
            ("headset", Some(OutputSide::Headset)),
            ("speakers", Some(OutputSide::Speakers)),
        ] {
            assert!(matches!(
                command("switch-output", &text.to_variant()).unwrap(),
                AppCommand::SwitchOutput { side: parsed } if parsed == side
            ));
        }
        assert!(command("switch-output", &"left".to_variant()).is_err());
        assert!(command("switch-output", &1u32.to_variant()).is_err());
    }

    #[test]
    fn every_remote_action_maps_to_its_command() {
        let level = |source: &str| (source, 0.5f64).to_variant();
        let cell = |source: &str, mix: &str| (source, mix, 0.25f64).to_variant();
        assert!(matches!(
            command("switch-group", &"Play".to_variant()).unwrap(),
            AppCommand::SwitchGroup { group } if group == "Play"
        ));
        assert!(matches!(
            command("toggle-source-mute", &"mic".to_variant()).unwrap(),
            AppCommand::ToggleSourceMute { source } if source.as_str() == "mic"
        ));
        assert!(matches!(
            command("set-source-level", &level("mic")).unwrap(),
            AppCommand::SetSourceLevel { source, level } if source.as_str() == "mic" && level == 0.5
        ));
        assert!(matches!(
            command("set-cell-level", &cell("mic", "chat")).unwrap(),
            AppCommand::SetCellLevel { source, mix, level }
                if source.as_str() == "mic" && mix.as_str() == "chat" && level == 0.25
        ));
        assert!(matches!(
            command("toggle-cell-mute", &("mic", "chat").to_variant()).unwrap(),
            AppCommand::ToggleCellMute { source, mix } if source.as_str() == "mic" && mix.as_str() == "chat"
        ));
        assert!(matches!(
            command("toggle-fx", &("mic", "gate").to_variant()).unwrap(),
            AppCommand::ToggleFx { source, effect } if source.as_str() == "mic" && effect == "gate"
        ));
        assert!(matches!(
            command("save-scene", &"Evening".to_variant()).unwrap(),
            AppCommand::SaveScene { name } if name == "Evening"
        ));
        assert!(matches!(
            command("apply-scene", &"evening".to_variant()).unwrap(),
            AppCommand::ApplyScene { scene } if scene.as_str() == "evening"
        ));
        assert!(matches!(
            command("delete-scene", &"evening".to_variant()).unwrap(),
            AppCommand::DeleteScene { scene } if scene.as_str() == "evening"
        ));

        // Wrong types, invalid identities and unknown names are refused.
        assert_eq!(
            command("set-source-level", &"mic".to_variant())
                .unwrap_err()
                .message,
            "Wrong action parameter type"
        );
        for (name, value) in [
            ("toggle-source-mute", "".to_variant()),
            ("set-cell-level", cell("mic", "")),
            ("apply-scene", "".to_variant()),
        ] {
            assert!(command(name, &value).is_err(), "{name}");
        }
        assert_eq!(
            command("format-disk", &"x".to_variant())
                .unwrap_err()
                .message,
            "Unknown remote action"
        );
    }
}
