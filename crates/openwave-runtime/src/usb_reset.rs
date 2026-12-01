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
use std::{collections::HashMap, fs, path::Path, sync::Arc};

/// The GUI's "Reset silent microphone" preference, read at decision time so a
/// toggle applies without restarting the service. Unreadable means disabled.
pub fn preference_enabled() -> bool {
    config_dir().is_ok_and(|directory| preference_in(&directory))
}

/// Whether the capture service may reset a silent unit: always with the
/// daemon's flag, otherwise as the GUI setting says at that moment.
pub fn policy(forced: bool) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || forced || preference_enabled())
}

fn preference_in(directory: &Path) -> bool {
    let read = || -> Result<bool> {
        let text = fs::read_to_string(directory.join("ui-state.json"))?;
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

/// The session and USB side effects of a reset.
pub trait ResetHost {
    /// Asks a running GUI to reset `unit`; false when no GUI is running.
    fn delegate(&self, unit: UnitId, only_if_unmuted: bool) -> Result<bool>;
    /// Opens `unit` for this process alone.
    fn open(&self, unit: UnitId) -> Result<Box<dyn ResetTarget>>;
}
pub trait ResetTarget {
    fn muted(&mut self) -> Result<bool>;
    fn reset(&mut self) -> Result<()>;
}

/// The desktop session bus and the real USB device.
pub struct SessionHost;
impl ResetHost for SessionHost {
    fn delegate(&self, unit: UnitId, only_if_unmuted: bool) -> Result<bool> {
        let connection = session_bus()?;
        if gui_owner(&connection)?.is_none() {
            return Ok(false);
        }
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
                        HashMap::<String, glib::Variant>::new(),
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
        Ok(true)
    }
    // LCOV_EXCL_START: opening the unit needs a physical Wave device
    fn open(&self, unit: UnitId) -> Result<Box<dyn ResetTarget>> {
        let lease = Lease::vendor_control(None)?;
        Ok(Box::new(LeasedDevice {
            device: VendorDevice::open(unit)?,
            _lease: lease,
        }))
    }
}
/// Holds the vendor-control lease for as long as the device is open.
struct LeasedDevice {
    device: VendorDevice,
    _lease: Lease,
}
impl ResetTarget for LeasedDevice {
    fn muted(&mut self) -> Result<bool> {
        Ok(self.device.read_config()?.state().muted)
    }
    fn reset(&mut self) -> Result<()> {
        self.device.reset()
    }
}
// LCOV_EXCL_STOP

/// Resolve the USB unit behind ALSA card `card` and reset it if unmuted.
pub fn reset_silent_card(card: u32) -> Result<ResetOutcome> {
    reset_card_with(&SessionHost, Path::new("/proc/asound"), card)
}

fn reset_card_with(host: &dyn ResetHost, root: &Path, card: u32) -> Result<ResetOutcome> {
    let identity = card_identity(root, card)?;
    let profile = profile_for_usb(identity.usb.vid, identity.usb.pid).ok_or_else(|| {
        OperationError::new(
            ErrorCode::Unsupported,
            format!("ALSA card {card} is not a supported Wave unit"),
        )
    })?;
    reset_unit_with(
        host,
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
    reset_unit_with(&SessionHost, unit, only_if_unmuted)
}

pub fn reset_unit_with(
    host: &dyn ResetHost,
    unit: UnitId,
    only_if_unmuted: bool,
) -> Result<ResetOutcome> {
    if host.delegate(unit, only_if_unmuted)? {
        return Ok(ResetOutcome::Delegated);
    }
    let mut device = host.open(unit)?;
    if only_if_unmuted && device.muted()? {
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
    use openwave_core::profiles::ProfileId;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Log {
        delegated: Vec<(UnitId, bool)>,
        opened: Vec<UnitId>,
        resets: usize,
    }
    struct FakeHost {
        gui: bool,
        muted: Result<bool>,
        absent: bool,
        log: Rc<RefCell<Log>>,
    }
    struct FakeDevice {
        muted: Result<bool>,
        log: Rc<RefCell<Log>>,
    }
    impl ResetHost for FakeHost {
        fn delegate(&self, unit: UnitId, only_if_unmuted: bool) -> Result<bool> {
            self.log
                .borrow_mut()
                .delegated
                .push((unit, only_if_unmuted));
            Ok(self.gui)
        }
        fn open(&self, unit: UnitId) -> Result<Box<dyn ResetTarget>> {
            if self.absent {
                return Err(OperationError::unavailable("Captured USB device is absent"));
            }
            self.log.borrow_mut().opened.push(unit);
            Ok(Box::new(FakeDevice {
                muted: self.muted.clone(),
                log: self.log.clone(),
            }))
        }
    }
    impl ResetTarget for FakeDevice {
        fn muted(&mut self) -> Result<bool> {
            self.muted.clone()
        }
        fn reset(&mut self) -> Result<()> {
            self.log.borrow_mut().resets += 1;
            Ok(())
        }
    }
    fn host(gui: bool, muted: Result<bool>) -> FakeHost {
        FakeHost {
            gui,
            muted,
            absent: false,
            log: Rc::default(),
        }
    }
    fn xlr() -> UnitId {
        UnitId {
            profile: ProfileId::WaveXlr,
            bus: 5,
            address: 2,
            incarnation: 0,
        }
    }
    fn proc_card(root: &Path, card: u32, usbid: &str) {
        let directory = root.join(format!("card{card}"));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("usbid"), format!("{usbid}\n")).unwrap();
        fs::write(directory.join("usbbus"), "005/002\n").unwrap();
    }

    #[test]
    fn card_identity_reads_proc_usb_attributes() {
        let root = tempfile::tempdir().unwrap();
        proc_card(root.path(), 4, "0fd9:007d");
        let identity = card_identity(root.path(), 4).unwrap();
        assert_eq!((identity.usb.vid, identity.usb.pid), (0x0fd9, 0x007d));
        assert_eq!((identity.usb.bus, identity.usb.address), (5, 2));
        assert!(card_identity(root.path(), 5).is_err());
    }

    #[test]
    fn a_running_gui_takes_the_request_with_its_mute_condition() {
        let host = host(true, Ok(false));
        assert_eq!(
            reset_unit_with(&host, xlr(), true).unwrap(),
            ResetOutcome::Delegated
        );
        let log = host.log.borrow();
        assert_eq!(log.delegated, vec![(xlr(), true)]);
        assert!(log.opened.is_empty() && log.resets == 0);
    }

    #[test]
    fn without_a_gui_only_a_known_unmuted_unit_is_reset() {
        let unmuted = host(false, Ok(false));
        assert_eq!(
            reset_unit_with(&unmuted, xlr(), true).unwrap(),
            ResetOutcome::Reset
        );
        assert_eq!(unmuted.log.borrow().resets, 1);
        let muted = host(false, Ok(true));
        assert_eq!(
            reset_unit_with(&muted, xlr(), true).unwrap(),
            ResetOutcome::Muted
        );
        assert_eq!(muted.log.borrow().resets, 0);
        let unknown = host(false, Err(OperationError::unavailable("short read")));
        assert!(reset_unit_with(&unknown, xlr(), true).is_err());
        assert_eq!(unknown.log.borrow().resets, 0);
    }

    #[test]
    fn a_manual_reset_ignores_mute_but_not_absence() {
        let muted = host(false, Ok(true));
        assert_eq!(
            reset_unit_with(&muted, xlr(), false).unwrap(),
            ResetOutcome::Reset
        );
        let mut absent = host(false, Ok(false));
        absent.absent = true;
        assert!(reset_unit_with(&absent, xlr(), false).is_err());
    }

    #[test]
    fn a_silent_card_resolves_to_its_usb_unit_and_requires_unmuted() {
        let root = tempfile::tempdir().unwrap();
        proc_card(root.path(), 4, "0fd9:007d");
        proc_card(root.path(), 6, "046d:0a78");
        let host = host(false, Ok(false));
        assert_eq!(
            reset_card_with(&host, root.path(), 4).unwrap(),
            ResetOutcome::Reset
        );
        assert_eq!(host.log.borrow().delegated, vec![(xlr(), true)]);
        assert_eq!(
            reset_card_with(&host, root.path(), 6).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert!(reset_card_with(&host, root.path(), 9).is_err());
    }

    #[test]
    fn the_daemon_flag_forces_resets_regardless_of_the_setting() {
        assert!(policy(true)());
        assert_eq!(policy(false)(), preference_enabled());
    }

    #[test]
    fn the_preference_is_read_from_the_saved_ui_state() {
        let directory = tempfile::tempdir().unwrap();
        assert!(!preference_in(directory.path()), "no file means disabled");
        let state = directory.path().join("ui-state.json");
        fs::write(&state, r#"{"usb_reset_on_silence": true}"#).unwrap();
        assert!(preference_in(directory.path()));
        fs::write(&state, r#"{"usb_reset_on_silence": false}"#).unwrap();
        assert!(!preference_in(directory.path()));
        fs::write(&state, "not json").unwrap();
        assert!(
            !preference_in(directory.path()),
            "unreadable means disabled"
        );
    }
}
