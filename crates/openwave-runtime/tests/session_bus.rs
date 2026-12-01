// One process, one test: it owns the session-bus environment it rewrites.
use gio::prelude::*;
use openwave_core::{
    model::{ErrorCode, UnitId},
    profiles::ProfileId,
};
use openwave_runtime::{
    paths::Lease,
    usb_reset::{ResetHost, ResetOutcome, SessionHost, reset_silent_card, reset_unit},
};
use std::{
    cell::RefCell,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

struct PrivateBus(Child);
impl PrivateBus {
    fn start() -> Option<(Self, String)> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        BufReader::new(child.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        Some((Self(child), address.trim().to_owned()))
    }
}
impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn set_bus(address: Option<&str>) {
    // SAFETY: this test binary runs a single test, so no other thread reads
    // the environment while it changes.
    unsafe {
        match address {
            Some(address) => std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address),
            None => std::env::remove_var("DBUS_SESSION_BUS_ADDRESS"),
        }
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

/// Pretend to be the running GUI: own its name, without any actions yet.
fn gui_name(address: &str) -> gio::DBusConnection {
    let connection = gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap();
    connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&("com.github.openwave", 4u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .unwrap();
    connection
}

/// Export the GUI's reset action and record every activation.
fn export_reset(connection: &gio::DBusConnection) -> Rc<RefCell<Vec<(u32, u32, bool)>>> {
    let received = Rc::new(RefCell::new(Vec::new()));
    let group = gio::SimpleActionGroup::new();
    let action =
        gio::SimpleAction::new("reset-device", Some(glib::VariantTy::new("(uub)").unwrap()));
    let log = received.clone();
    action.connect_activate(move |_, parameter| {
        log.borrow_mut()
            .push(parameter.unwrap().get::<(u32, u32, bool)>().unwrap());
    });
    group.add_action(&action);
    connection
        .export_action_group("/com/github/openwave", &group)
        .unwrap();
    received
}

/// Runs `request` on another thread while this thread serves the exported actions.
fn served<T: Send + 'static>(request: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || done.send(request()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        glib::MainContext::default().iteration(false);
        if let Ok(result) = finished.try_recv() {
            break result;
        }
        assert!(Instant::now() < deadline, "GUI request deadline");
        thread::sleep(Duration::from_millis(5));
    };
    worker.join().unwrap().ok();
    result
}

#[test]
fn the_session_bus_finds_and_asks_a_running_gui() {
    let runtime = tempfile::tempdir().unwrap();
    // SAFETY: as in set_bus.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", runtime.path()) };

    set_bus(None);
    assert!(SessionHost.delegate(xlr(), true).is_err(), "no session bus");
    set_bus(Some("autolaunch:"));
    assert!(
        SessionHost.delegate(xlr(), true).is_err(),
        "an autolaunch address is refused"
    );
    let missing = runtime.path().join("no-bus");
    set_bus(Some(&format!("unix:path={}", missing.display())));
    assert!(
        SessionHost.delegate(xlr(), true).is_err(),
        "unreachable bus"
    );

    let Some((_bus, address)) = PrivateBus::start() else {
        eprintln!("dbus-daemon is unavailable; skipping the live session-bus part");
        return;
    };
    set_bus(Some(&address));
    assert!(!SessionHost.delegate(xlr(), true).unwrap(), "no GUI yet");
    drop(Lease::vendor_control(None).expect("no GUI owns vendor control"));

    let gui = gui_name(&address);
    let busy = Lease::vendor_control(None).unwrap_err();
    assert_eq!(busy.code, ErrorCode::Busy);
    assert!(
        served(|| SessionHost.delegate(xlr(), true)).is_err(),
        "a GUI without the action reports failure"
    );

    let received = export_reset(&gui);
    assert!(served(|| SessionHost.delegate(xlr(), true)).unwrap());
    assert_eq!(
        served(|| reset_unit(xlr(), false)).unwrap(),
        ResetOutcome::Delegated
    );
    assert_eq!(*received.borrow(), vec![(5, 2, true), (5, 2, false)]);
    assert!(reset_silent_card(u32::MAX).is_err(), "no such ALSA card");
}
