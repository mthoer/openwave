//! Daemon remedy for a Wave capture that streams only digital silence.
//!
//! Some units return from another host (typically Wave Link on Windows/macOS)
//! in a state where USB capture runs but every sample is zero. Restarting the
//! PipeWire client does not help; a USB port reset does, like a replug.
//!
//! Hardware mute also produces exact zeros, so a reset requires the unit to be
//! known unmuted. A running GUI owns vendor control and knows the hardware mute:
//! it performs the reset through its own unit worker. Without a GUI, the daemon
//! takes the vendor-control lease, reads the mute itself and resets directly.
use crate::{
    device::VendorDevice,
    paths::{Lease, config_dir, gui_owner, session_bus},
};
use glib::variant::ToVariant;
use openwave_core::{
    model::{ErrorCode, OperationError, Preferences, Result, UnitId},
    profiles::profile_for_usb,
    protocol::AlsaCardIdentity,
};
use std::{fs, path::Path};

/// The GUI's "Reset silent microphone" preference, read at decision time so a
/// toggle applies without restarting the service. Unreadable means disabled.
pub fn preference_enabled() -> bool {
    let read = || -> Result<bool> {
        let text = fs::read_to_string(config_dir()?.join("ui-state.json"))?;
        Ok(Preferences::from_value(serde_json::from_str(&text)?)?.usb_reset_on_silence)
    };
    read().unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetOutcome {
    /// The running GUI accepted the request; it rechecks mute before acting.
    Delegated,
    Reset,
    /// The hardware reports mute, so silence is expected.
    Muted,
}

/// Resolve the USB unit behind ALSA card `card` and reset it if unmuted.
pub fn reset_silent_card(card: u32) -> Result<ResetOutcome> {
    let identity = card_identity(Path::new("/proc/asound"), card)?;
    let profile = profile_for_usb(identity.usb.vid, identity.usb.pid).ok_or_else(|| {
        OperationError::new(
            ErrorCode::Unsupported,
            format!("ALSA card {card} is not a supported Wave unit"),
        )
    })?;
    reset_unit(
        UnitId {
            profile: profile.id,
            bus: identity.usb.bus,
            address: identity.usb.address,
            incarnation: 0,
        },
        true,
    )
}

/// Reset `unit`, through the running GUI when there is one. With
/// `only_if_unmuted`, a hardware-muted (or, in the GUI, unknown) unit is left alone.
pub fn reset_unit(unit: UnitId, only_if_unmuted: bool) -> Result<ResetOutcome> {
    let connection = session_bus()?;
    if gui_owner(&connection)?.is_some() {
        let parameter = (
            u32::from(unit.bus),
            u32::from(unit.address),
            only_if_unmuted,
        )
            .to_variant();
        connection
            .call_sync(
                Some("com.github.openwave"),
                "/com/github/openwave",
                "org.gtk.Actions",
                "Activate",
                Some(
                    &(
                        "reset-device",
                        vec![parameter],
                        std::collections::HashMap::<String, glib::Variant>::new(),
                    )
                        .to_variant(),
                ),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                2000,
                gio::Cancellable::NONE,
            )
            .map_err(|error| {
                OperationError::unavailable(format!("Asking the GUI to reset: {error}"))
            })?;
        return Ok(ResetOutcome::Delegated);
    }
    let _vendor = Lease::vendor_control(None)?;
    let mut device = VendorDevice::open(unit)?;
    if only_if_unmuted && device.read_config()?.state().muted {
        return Ok(ResetOutcome::Muted);
    }
    device.reset()?;
    Ok(ResetOutcome::Reset)
}

fn card_identity(root: &Path, card: u32) -> Result<AlsaCardIdentity> {
    let directory = root.join(format!("card{card}"));
    let usbid = fs::read_to_string(directory.join("usbid"))?;
    let usbbus = fs::read_to_string(directory.join("usbbus"))?;
    AlsaCardIdentity::parse(card, &usbid, &usbbus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_identity_reads_proc_usb_attributes() {
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card4");
        fs::create_dir(&card).unwrap();
        fs::write(card.join("usbid"), "0fd9:007d\n").unwrap();
        fs::write(card.join("usbbus"), "005/002\n").unwrap();
        let identity = card_identity(root.path(), 4).unwrap();
        assert_eq!((identity.usb.vid, identity.usb.pid), (0x0fd9, 0x007d));
        assert_eq!((identity.usb.bus, identity.usb.address), (5, 2));
        assert!(card_identity(root.path(), 5).is_err());
    }
}
