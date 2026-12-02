use clap::Parser;
use openwave_core::model::UnitId;
use openwave_core::{
    model::{OperationError, Result},
    profiles::ProfileId,
};
use openwave_runtime::{
    probe::{Args, ProbeCommand, ProbeDevice, execute, reset},
    usb_reset::{ResetHost, ResetTarget},
};
use std::{cell::Cell, io::Cursor, rc::Rc, sync::atomic::AtomicBool, time::Duration};
struct Device {
    profile: ProfileId,
    selectors: Vec<u16>,
    config: Vec<u8>,
    writes: Vec<Vec<u8>>,
    reads: usize,
    short: bool,
    fail_read: bool,
    fail_write: bool,
    mismatch: bool,
}
impl Device {
    fn new() -> Self {
        Self {
            profile: ProfileId::Wave3,
            selectors: Vec::new(),
            config: vec![0; 16],
            writes: Vec::new(),
            reads: 0,
            short: false,
            fail_read: false,
            fail_write: false,
            mismatch: false,
        }
    }
}
impl ProbeDevice for Device {
    fn profile(&self) -> ProfileId {
        self.profile
    }
    fn read_raw(&mut self, selector: u16, buffer: &mut [u8]) -> Result<usize> {
        self.reads += 1;
        self.selectors.push(selector);
        if self.profile == ProfileId::XlrDockMk2 && selector != 4 {
            let count = match selector {
                5 => 2,
                1 => 6,
                _ => return Err(OperationError::invalid("unknown Dock block")),
            }
            .min(buffer.len());
            buffer[..count].fill(0);
            return Ok(count);
        }
        if self.fail_read {
            return Err(OperationError::unavailable("fixture transfer failed"));
        }
        let count = if self.short { 4 } else { self.config.len() }.min(buffer.len());
        buffer[..count].copy_from_slice(&self.config[..count]);
        if self.mismatch && !self.writes.is_empty() {
            buffer[0] ^= 1;
        }
        Ok(count)
    }
    fn write_config(&mut self, bytes: &[u8]) -> Result<()> {
        if self.fail_write {
            return Err(OperationError::unavailable("fixture write failed"));
        }
        self.config.copy_from_slice(bytes);
        self.writes.push(bytes.to_vec());
        Ok(())
    }
}
fn run(device: &mut Device, command: ProbeCommand, consent: &str) -> (Result<()>, String) {
    let mut output = Vec::new();
    let result = execute(
        device,
        &command,
        &mut Cursor::new(consent),
        &mut output,
        &AtomicBool::new(false),
    );
    (result, String::from_utf8(output).unwrap())
}
fn noop(yes: bool) -> ProbeCommand {
    ProbeCommand::Poke {
        offset: None,
        byte: None,
        noop: true,
        yes,
    }
}
#[test]
fn short_raw_dump_is_reported_but_cannot_be_replayed_as_a_production_config() {
    let mut device = Device::new();
    device.short = true;
    let (result, output) = run(
        &mut device,
        ProbeCommand::Dump {
            wvalue: None,
            len: 512,
        },
        "",
    );
    result.unwrap();
    assert!(output.contains("4 bytes"));
    assert!(output.contains("DEVIATION: expected 16 bytes, got 4"));
    let (result, _) = run(&mut device, noop(true), "");
    assert!(result.is_err());
    assert!(device.writes.is_empty());
}
#[test]
fn noop_warns_and_requires_consent_then_really_writes_and_verifies() {
    let mut device = Device::new();
    device.config[7] = 0xaa;
    let original = device.config.clone();
    let (result, output) = run(&mut device, noop(false), "n\n");
    result.unwrap();
    assert!(output.contains("REAL full config write"));
    assert!(output.contains("write? [y/N]"));
    assert!(device.writes.is_empty());
    assert_eq!(device.reads, 0);
    let (result, _) = run(&mut device, noop(false), "y\n");
    result.unwrap();
    assert_eq!(device.writes, vec![original]);
    assert_eq!(device.reads, 2);
}
#[test]
fn patch_preserves_every_other_byte_and_transfer_or_verification_failure_propagates() {
    let mut device = Device::new();
    device.config = (0..16).collect();
    let mut expected = device.config.clone();
    expected[10] = 0x55;
    run(
        &mut device,
        ProbeCommand::Poke {
            offset: Some(10),
            byte: Some(0x55),
            noop: false,
            yes: true,
        },
        "",
    )
    .0
    .unwrap();
    assert_eq!(device.writes, vec![expected]);
    device.mismatch = true;
    assert!(run(&mut device, noop(true), "").0.is_err());
    device.mismatch = false;
    device.fail_write = true;
    assert!(run(&mut device, noop(true), "").0.is_err());
    device.fail_read = true;
    assert!(
        run(
            &mut device,
            ProbeCommand::Dump {
                wvalue: Some(0),
                len: 512
            },
            ""
        )
        .0
        .is_err()
    );
}
#[test]
fn selected_short_profile_rejects_out_of_range_offsets_before_io() {
    let mut device = Device::new();
    assert!(
        run(
            &mut device,
            ProbeCommand::Poke {
                offset: Some(16),
                byte: Some(1),
                noop: false,
                yes: true
            },
            ""
        )
        .0
        .is_err()
    );
    assert_eq!(device.reads, 0);
    assert!(device.writes.is_empty());
}
#[test]
fn cli_rejects_invalid_ranges_conflicts_and_nonfinite_intervals_without_io() {
    for args in [
        vec!["dump", "--len", "0"],
        vec!["dump", "--len", "65536"],
        vec!["dump", "--wvalue", "0x10000"],
        vec!["watch", "--interval", "NaN"],
        vec!["watch", "--interval", "inf"],
        vec!["watch", "--interval", "0"],
        vec!["poke"],
        vec!["poke", "--offset", "3"],
        vec!["poke", "--offset", "38", "--byte", "1"],
        vec!["poke", "--offset", "0", "--byte", "256"],
        vec!["poke", "--noop", "--offset", "1", "--byte", "2"],
    ] {
        assert!(Args::try_parse_from(std::iter::once("openwave-probe").chain(args)).is_err());
    }
    let args = Args::try_parse_from(["openwave-probe", "dump", "--wvalue", "0xA", "--len", "512"])
        .unwrap();
    assert!(matches!(
        args.command,
        ProbeCommand::Dump {
            wvalue: Some(10),
            len: 512
        }
    ));
    let args = Args::try_parse_from(["openwave-probe", "watch"]).unwrap();
    assert!(
        matches!(args.command, ProbeCommand::Watch { interval } if interval == Duration::from_millis(100))
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_openwave-probe"))
        .env_clear()
        .args(["watch", "--interval", "NaN"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn dock_dump_uses_known_blocks_and_poke_preserves_primary_settings() {
    let mut device = Device::new();
    device.profile = ProfileId::XlrDockMk2;
    device.config = (0..38).collect();
    run(
        &mut device,
        ProbeCommand::Dump {
            wvalue: None,
            len: 512,
        },
        "",
    )
    .0
    .unwrap();
    assert_eq!(device.selectors, [4, 5, 1]);
    device.selectors.clear();
    let mut expected = device.config.clone();
    expected[37] = 0xa5;
    run(
        &mut device,
        ProbeCommand::Poke {
            offset: Some(37),
            byte: Some(0xa5),
            noop: false,
            yes: true,
        },
        "",
    )
    .0
    .unwrap();
    assert_eq!(device.writes, [expected]);
    assert_eq!(device.selectors, [4, 4]);
    let mut output = Vec::new();
    execute(
        &mut device,
        &ProbeCommand::Watch {
            interval: Duration::from_millis(1),
        },
        &mut Cursor::new(""),
        &mut output,
        &AtomicBool::new(true),
    )
    .unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("config: 38 bytes")
    );
    device.short = true;
    let writes = device.writes.clone();
    assert!(run(&mut device, noop(true), "").0.is_err());
    assert_eq!(device.writes, writes);
    assert!(
        run(
            &mut device,
            ProbeCommand::Watch {
                interval: Duration::from_millis(1),
            },
            ""
        )
        .0
        .is_err()
    );
}

struct Host {
    gui: bool,
    resets: Rc<Cell<usize>>,
}
struct Target(Rc<Cell<usize>>);
impl ResetTarget for Target {
    fn muted(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn reset(&mut self) -> Result<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}
impl ResetHost for Host {
    fn delegate(&self, _: UnitId, only_if_unmuted: bool) -> Result<bool> {
        assert!(!only_if_unmuted, "a manual reset must not depend on mute");
        Ok(self.gui)
    }
    fn open(&self, _: UnitId) -> Result<Box<dyn ResetTarget>> {
        Ok(Box::new(Target(self.resets.clone())))
    }
}

#[test]
fn reset_is_a_port_reset_not_a_vendor_transfer() {
    let mut device = Device::new();
    let (result, _) = run(&mut device, ProbeCommand::Reset, "");
    assert!(result.is_err(), "execute never treats reset as a transfer");
    assert!(device.writes.is_empty() && device.reads == 0);
    let unit = UnitId {
        profile: ProfileId::WaveXlr,
        bus: 5,
        address: 2,
        incarnation: 0,
    };
    for (gui, expected, resets) in [
        (false, "Wave XLR at 005/002: reset\n", 1),
        (
            true,
            "Wave XLR at 005/002: reset requested from OpenWave\n",
            0,
        ),
    ] {
        let host = Host {
            gui,
            resets: Rc::default(),
        };
        let mut output = Vec::new();
        reset(&host, unit, &mut output).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), expected);
        assert_eq!(
            host.resets.get(),
            resets,
            "muted units still reset manually"
        );
    }
    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let host = Host {
        gui: true,
        resets: Rc::default(),
    };
    assert!(
        reset(&host, unit, &mut Closed).is_err(),
        "a closed stdout is reported"
    );
}

#[test]
fn commands_built_outside_the_cli_are_validated_again() {
    let poke = |offset: Option<u16>, byte: Option<u8>, noop: bool| ProbeCommand::Poke {
        offset,
        byte,
        noop,
        yes: true,
    };
    for (command, message) in [
        (
            ProbeCommand::Dump {
                wvalue: None,
                len: 0,
            },
            "USB read length must be in 1..65535",
        ),
        (
            ProbeCommand::Watch {
                interval: Duration::ZERO,
            },
            "Watch interval must be positive",
        ),
        (
            poke(Some(1), None, true),
            "--noop excludes --offset and --byte",
        ),
        (
            poke(None, Some(1), false),
            "poke requires --offset and --byte, or --noop",
        ),
        (
            poke(Some(200), Some(1), false),
            "poke offset is outside the selected profile config, or byte is missing",
        ),
    ] {
        assert_eq!(
            command.validate(ProfileId::WaveXlr).unwrap_err().message,
            message
        );
        let mut device = Device::new();
        assert!(run(&mut device, command, "y\n").0.is_err());
        assert_eq!(device.reads, 0, "refused before any transfer");
    }
}

#[test]
fn dump_reports_each_failed_block_and_returns_the_first_error() {
    let mut device = Device::new();
    device.fail_read = true;
    let (result, output) = run(
        &mut device,
        ProbeCommand::Dump {
            wvalue: None,
            len: 64,
        },
        "",
    );
    assert_eq!(result.unwrap_err().message, "fixture transfer failed");
    assert_eq!(
        output.matches("fixture transfer failed").count(),
        3,
        "{output}"
    );
    // An explicit selector reads only that block.
    let (result, _) = run(
        &mut device,
        ProbeCommand::Dump {
            wvalue: Some(0x0004),
            len: 64,
        },
        "",
    );
    assert!(result.is_err());
    assert_eq!(device.reads, 4);
}

static WATCH_CANCEL: AtomicBool = AtomicBool::new(false);
/// A unit whose config changes once while watched, then the user stops.
struct Watched {
    config: Vec<u8>,
    reads: usize,
}
impl ProbeDevice for Watched {
    fn profile(&self) -> ProfileId {
        ProfileId::Wave3
    }
    fn read_raw(&mut self, _: u16, buffer: &mut [u8]) -> Result<usize> {
        self.reads += 1;
        if self.reads == 2 {
            self.config[3] = 0x7f;
        }
        if self.reads == 3 {
            WATCH_CANCEL.store(true, std::sync::atomic::Ordering::Release);
        }
        let count = self.config.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.config[..count]);
        Ok(count)
    }
    fn write_config(&mut self, _: &[u8]) -> Result<()> {
        panic!("watching never writes")
    }
}

#[test]
fn watch_prints_each_changed_offset_until_cancelled() {
    let mut device = Watched {
        config: vec![0; 16],
        reads: 0,
    };
    let mut output = Vec::new();
    execute(
        &mut device,
        &ProbeCommand::Watch {
            interval: Duration::from_millis(5),
        },
        &mut Cursor::new(""),
        &mut output,
        &WATCH_CANCEL,
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.starts_with("config: 16 bytes"), "{output}");
    assert!(output.contains("off  3: 00 -> 7f"), "{output}");
    assert_eq!(output.matches(" -> ").count(), 1, "only the changed byte");
}
