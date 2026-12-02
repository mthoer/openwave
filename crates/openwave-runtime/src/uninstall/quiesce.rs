use super::*;
use glib::variant::ToVariant;
use std::os::unix::ffi::OsStrExt;
use std::{
    collections::HashMap,
    io::Read,
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
    thread,
    time::Instant,
};
fn error(message: impl Into<String>) -> OperationError {
    OperationError::new(ErrorCode::Identity, message)
}
pub(super) fn request_app_stop(identity: &Path) -> Result<()> {
    request_app_stop_at(
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        identity,
        Duration::from_secs(30),
    )
}
fn request_app_stop_at(
    address: Option<&std::ffi::OsStr>,
    identity: &Path,
    drain: Duration,
) -> Result<()> {
    let Some(address) = address.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let address = address
        .to_str()
        .ok_or_else(|| error("Session bus address is not UTF-8"))?;
    if address
        .split(';')
        .any(|a| !a.starts_with("unix:") && !a.starts_with("tcp:") && !a.starts_with("nonce-tcp:"))
    {
        return Err(error("Refusing autolaunch-capable session bus address"));
    }
    let connection = gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .map_err(|e| {
        OperationError::unavailable(format!("Cannot inspect existing GUI session: {e}"))
    })?;
    let owner = || -> Result<Option<String>> {
        match connection.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&("com.github.openwave",).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
        ) {
            Ok(v) => v
                .get::<(String,)>()
                .map(|v| Some(v.0))
                .ok_or_else(|| error("Malformed existing GUI owner response")),
            Err(e)
                if gio::DBusError::remote_error(&e).as_deref()
                    == Some("org.freedesktop.DBus.Error.NameHasNoOwner") =>
            {
                Ok(None)
            }
            Err(e) => Err(OperationError::unavailable(format!(
                "Cannot determine existing GUI owner: {e}"
            ))),
        }
    };
    let Some(accepted) = owner()? else {
        return Ok(());
    };
    // A unique destination cannot activate a different replacement GUI.
    let parameters = (
        "prepare-uninstall",
        vec![service::text_path(identity)?.to_variant()],
        HashMap::<String, glib::Variant>::new(),
    )
        .to_variant();
    connection
        .call_sync(
            Some(&accepted),
            "/com/github/openwave",
            "org.gtk.Actions",
            "Activate",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            3000,
            gio::Cancellable::NONE,
        )
        .map_err(|e| {
            OperationError::unavailable(format!(
                "Close the matching OpenWave window and tray before removal: {e}"
            ))
        })?;
    let deadline = Instant::now() + drain;
    loop {
        match owner()? {
            None => return Ok(()),
            Some(current) if current != accepted => {
                return Err(error(
                    "GUI owner changed during drain; close the new owner before retry",
                ));
            }
            _ => (),
        }
        if Instant::now() >= deadline {
            return Err(OperationError::new(
                ErrorCode::Busy,
                "OpenWave has not finished draining; no application files removed",
            ));
        }
        let reply = connection.call_sync(
            Some(&accepted),
            "/com/github/openwave",
            "org.gtk.Actions",
            "Describe",
            Some(&("prepare-uninstall",).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
        );
        match reply {
            Ok(v) => {
                if v.n_children() != 1 {
                    return Err(error("Malformed prepare-uninstall action description"));
                }
                let description = v.child_value(0);
                if description.n_children() != 3 {
                    return Err(error("Malformed prepare-uninstall action description"));
                }
                let states = description.child_value(2);
                if states.n_children() != 1 {
                    return Err(error("Missing prepare-uninstall state"));
                }
                let state = states
                    .child_value(0)
                    .as_variant()
                    .and_then(|v| v.get::<String>())
                    .ok_or_else(|| error("Invalid prepare-uninstall state"))?;
                if let Some(problem) = state.strip_prefix("error:") {
                    return Err(OperationError::unavailable(problem));
                }
                if state != "stopping" && state != "idle" {
                    return Err(error("Unknown prepare-uninstall state"));
                }
            }
            Err(e) => {
                if owner()?.is_none() {
                    return Ok(());
                }
                return Err(OperationError::unavailable(format!(
                    "GUI drain status unavailable: {e}"
                )));
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn missing(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound) || error.raw_os_error() == Some(3)
}
fn cmdline(path: &Path) -> Result<Vec<String>> {
    let bytes = fs::read(path)?;
    if bytes.len() > 1024 * 1024 {
        return Err(error("Process command line exceeds inspection bound"));
    }
    bytes
        .split(|b| *b == 0)
        .filter(|b| !b.is_empty())
        .map(|v| {
            String::from_utf8(v.to_vec()).map_err(|_| error("Process arguments are not UTF-8"))
        })
        .collect()
}
pub(super) fn python_interpreter(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(version) = name.strip_prefix("python") else {
        return false;
    };
    version.is_empty()
        || (version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
}
fn legacy_invocation(args: &[String], executable: &Path) -> bool {
    if args.len() < 3 || !python_interpreter(executable) {
        return false;
    }
    (args[1] == "-m"
        && matches!(
            args[2].as_str(),
            "wavexlr" | "wavexlr.daemon" | "wavexlr.probe" | "wavexlr.uninstall"
        ))
        || (args[1] == "-c"
            && matches!(
                args[2].trim(),
                "from wavexlr.daemon import main; main()"
                    | "from wavexlr.daemon import main;main()"
            ))
}
/// A procfs observation binds the PID to its birth time and executable inode.
/// Parent links are kernel observations, never caller-supplied exemption IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CallerIdentity {
    pid: u32,
    parent: u32,
    start: u64,
    uid: u32,
    executable: PathBuf,
    device: u64,
    inode: u64,
}
fn observe_process(pid: u32) -> Result<CallerIdentity> {
    let root = PathBuf::from(format!("/proc/{pid}"));
    let stat = fs::read_to_string(root.join("stat"))?;
    let (_, fields) = stat
        .rsplit_once(") ")
        .ok_or_else(|| error("Malformed process identity"))?;
    let fields: Vec<_> = fields.split_whitespace().collect();
    let parent = fields
        .get(1)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error("Missing process parent"))?;
    let start = fields
        .get(19)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error("Missing process start identity"))?;
    let status = fs::read_to_string(root.join("status"))?;
    let uids: Vec<u32> = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .ok_or_else(|| error("Missing process credentials"))?
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| error("Malformed process credentials"))?;
    if uids.len() != 4 || uids.iter().any(|uid| *uid != uids[0]) {
        return Err(error("Process has transitional credentials"));
    }
    let executable = fs::read_link(root.join("exe"))?;
    let file = fs::File::open(root.join("exe"))?;
    let metadata = file.metadata()?;
    Ok(CallerIdentity {
        pid,
        parent,
        start,
        uid: uids[0],
        executable,
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

pub(super) fn initiating_caller(
    paths: &RuntimePaths,
    snapshot: &InstallationSnapshot,
    uid: u32,
) -> Result<Option<CallerIdentity>> {
    let mut chain = Vec::new();
    let mut pid = std::process::id();
    let caller = loop {
        if chain.len() == 32 || pid == 0 {
            return Err(error("Cannot authenticate bounded initiating ancestry"));
        }
        let observed = observe_process(pid)?;
        pid = observed.parent;
        chain.push(observed.clone());
        if observed.uid != 0 {
            // Only the nearest login-user ancestor may qualify. Shells,
            // another user's process, deleted binaries and other installs
            // never receive an exemption.
            if observed.uid != uid {
                return Err(error(
                    "Recorded login UID does not match initiating ancestry",
                ));
            }
            if snapshot.format != InstallationFormat::RustV2
                || observed.executable != paths.executable
            {
                break None;
            }
            let expected = fs::metadata(&paths.executable)?;
            if observed.device != expected.dev() || observed.inode != expected.ino() {
                return Err(error("Initiating executable identity changed"));
            }
            break Some(observed);
        }
        if pid == 0 {
            break None;
        }
    };
    for observed in &chain {
        if observe_process(observed.pid)? != *observed {
            return Err(error("Initiating ancestry changed during authentication"));
        }
    }
    Ok(caller)
}

fn process_owners(
    paths: &RuntimePaths,
    snapshot: Option<&InstallationSnapshot>,
    uid: u32,
    drained_parent: Option<&CallerIdentity>,
) -> Result<Vec<u32>> {
    let mut owners = Vec::new();
    let bins = ["openwave", "openwave-daemon", "openwave-probe"];
    let expected: Vec<PathBuf> = bins
        .into_iter()
        .map(|name| {
            paths
                .prefix
                .as_ref()
                .map(|p| p.join("bin").join(name))
                .unwrap_or_else(|| paths.executable.with_file_name(name))
        })
        .collect();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let root = entry.path();
        let meta = match fs::metadata(&root) {
            Ok(m) => m,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        if meta.uid() != uid {
            continue;
        }
        let args = match cmdline(&root.join("cmdline")) {
            Ok(v) => v,
            Err(_) if !root.exists() => continue,
            Err(e) => return Err(e),
        };
        if args.is_empty() {
            continue;
        }
        let exe = match fs::read_link(root.join("exe")) {
            Ok(exe) => exe,
            Err(e) if missing(&e) && !root.exists() => continue,
            Err(e) => {
                return Err(error(format!(
                    "Cannot verify same-user PID {pid} executable: {e}"
                )));
            }
        };
        if let Some(caller) = drained_parent.filter(|caller| caller.pid == pid) {
            if observe_process(pid)? != *caller {
                return Err(error("Initiating caller identity changed before removal"));
            }
            continue;
        }
        // Readlink's deleted suffix is accepted only for an exact expected path;
        // it blocks deletion rather than authorizing action on that process.
        let exact = expected.iter().any(|path| {
            exe == *path
                || exe.as_os_str() == format!("{} (deleted)", path.display()).as_str()
                || fs::canonicalize(path).is_ok_and(|p| p == exe)
        });
        if exact {
            owners.push(pid);
            continue;
        }
        if let Some(snapshot) = snapshot.filter(|s| s.format != InstallationFormat::RustV2) {
            if legacy_invocation(&args, &exe) {
                let module = snapshot
                    .module_dir
                    .as_ref()
                    .ok_or_else(|| error("Missing legacy module identity"))?;
                let cwd = fs::read_link(root.join("cwd")).map_err(|e| {
                    error(format!(
                        "Cannot establish legacy PID {pid} working directory: {e}"
                    ))
                })?;
                if module.parent() == Some(cwd.as_path()) {
                    owners.push(pid);
                    continue;
                }
                // An exact Python module invocation with other/unknown import
                // paths is ambiguous, never proof that this install is idle.
                let environment = fs::read(root.join("environ")).map_err(|e| {
                    error(format!(
                        "Cannot establish legacy PID {pid} import identity: {e}"
                    ))
                })?;
                let pythonpath = environment
                    .split(|b| *b == 0)
                    .find_map(|p| p.strip_prefix(b"PYTHONPATH="));
                if pythonpath.is_some_and(|p| {
                    p.split(|b| *b == b':').any(|p| {
                        module
                            .parent()
                            .is_some_and(|m| m.as_os_str().as_bytes() == p)
                    })
                }) {
                    owners.push(pid);
                } else {
                    return Err(error(format!(
                        "Legacy PID {pid} import identity is ambiguous; close it before retirement"
                    )));
                }
            }
        }
    }
    Ok(owners)
}
pub(super) fn assert_stopped(
    paths: &RuntimePaths,
    snapshot: Option<&InstallationSnapshot>,
    uid: u32,
) -> Result<()> {
    assert_stopped_except_parent(paths, snapshot, uid, None)
}
pub(super) fn assert_stopped_except_parent(
    paths: &RuntimePaths,
    snapshot: Option<&InstallationSnapshot>,
    uid: u32,
    drained_parent: Option<&CallerIdentity>,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let owners = process_owners(paths, snapshot, uid, drained_parent)?;
        if owners.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(OperationError::new(
                ErrorCode::Busy,
                format!(
                    "Same-install workers remain at PID(s) {:?}; close them and retry. No process-name kill is performed",
                    owners
                ),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}
fn legacy_daemon(args: &[String], workdir: &str, snapshot: &InstallationSnapshot) -> bool {
    if let [binary] = args {
        return Path::new(binary) == snapshot.prefix.join("bin/openwave-daemon");
    }
    let Some(module) = &snapshot.module_dir else {
        return false;
    };
    args.len() == 3
        && Path::new(&args[0]).is_absolute()
        && python_interpreter(Path::new(&args[0]))
        && module.parent() == Some(Path::new(workdir))
        && ((args[1] == "-m" && args[2] == "wavexlr.daemon")
            || (args[1] == "-c"
                && matches!(
                    args[2].trim(),
                    "from wavexlr.daemon import main; main()"
                        | "from wavexlr.daemon import main;main()"
                )))
}
fn legacy_service(snapshot: &InstallationSnapshot, host: &HostContext, stop: bool) -> Result<()> {
    host.require_native()?;
    if host.commands.available("systemctl") {
        let output=host.command("systemctl",&["--user","show",service::SYSTEMD_UNIT,"--property=LoadState,ActiveState,UnitFileState,FragmentPath,ExecStart,WorkingDirectory"],Duration::from_secs(5))?;
        let values = service::parse_show(
            std::str::from_utf8(&output.stdout)
                .map_err(|_| error("Non-UTF8 service properties"))?,
        )?;
        if values["LoadState"] == "not-found" {
            if host
                .config_home
                .join("systemd/user/openwave.service")
                .try_exists()?
            {
                return Err(error("Local legacy service has unknown effective identity"));
            }
            return Ok(());
        }
        if values["LoadState"] != "loaded" {
            return Err(error("Legacy service is not inspectable"));
        }
        let fragment = Path::new(&values["FragmentPath"]);
        if !fragment.is_absolute() {
            return Err(error("Missing legacy service fragment identity"));
        }
        let text = service::read_optional(&fs::canonicalize(fragment)?)?
            .ok_or_else(|| error("Legacy service fragment disappeared"))?;
        let ini = service::ini_section(&text, "Service")?;
        if ini
            .keys()
            .any(|key| key.starts_with("Exec") && key != "ExecStart")
        {
            return Err(error(
                "Legacy service contains unproven executable directives",
            ));
        }
        let args = service::split_words(
            ini.get("ExecStart")
                .ok_or_else(|| error("Missing legacy ExecStart"))?,
        )?;
        let workdir = ini
            .get("WorkingDirectory")
            .map(String::as_str)
            .unwrap_or("");
        if !legacy_daemon(&args, workdir, snapshot)
            || !legacy_daemon(
                &service::effective_args(&values["ExecStart"])?,
                &values["WorkingDirectory"],
                snapshot,
            )
        {
            return Err(error(
                "Capture service belongs to another or unproven installation; preserved",
            ));
        }
        if stop {
            host.command(
                "systemctl",
                &["--user", "stop", service::SYSTEMD_UNIT],
                Duration::from_secs(30),
            )?;
            let output = host.command(
                "systemctl",
                &[
                    "--user",
                    "show",
                    service::SYSTEMD_UNIT,
                    "--property=ActiveState",
                    "--value",
                ],
                Duration::from_secs(5),
            )?;
            if !matches!(
                std::str::from_utf8(&output.stdout).unwrap_or("").trim(),
                "inactive" | "failed"
            ) {
                return Err(OperationError::new(
                    ErrorCode::Busy,
                    "Legacy service did not stop",
                ));
            }
        }
    } else if host.commands.available("sv") {
        match fs::symlink_metadata(&host.runit_link) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(_) => (),
        }
        let target = fs::canonicalize(&host.runit_link)?;
        if target != fs::canonicalize(&host.runit_definition)? {
            return Err(error("Foreign runit activation target"));
        }
        let script = service::read_optional(&target.join("run"))?
            .ok_or_else(|| error("Missing runit definition"))?;
        let mut commands = Vec::new();
        for line in script
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && *l != "exec 2>&1")
        {
            commands.push(service::split_words(line)?);
        }
        if commands.len() != 1 {
            return Err(error("Unproven runit script"));
        }
        let args = &commands[0];
        if args.len() != 5
            || args[..3] != ["exec", "chpst", "-u"]
            || (args[3] != host.username && args[3] != host.uid.to_string())
            || !legacy_daemon(&args[4..], "", snapshot)
        {
            return Err(error("Unproven legacy runit command/user"));
        }
        if stop {
            host.command(
                "sv",
                &["-w", "15", "down", service::text_path(&host.runit_link)?],
                Duration::from_secs(20),
            )?;
        }
    } else if host
        .config_home
        .join("systemd/user/openwave.service")
        .try_exists()?
        || host.runit_link.try_exists()?
    {
        return Err(OperationError::unavailable(
            "Cannot inspect the configured capture service; configure its manager before removal",
        ));
    }
    Ok(())
}
pub(super) fn remove_legacy_service(
    snapshot: &InstallationSnapshot,
    host: &HostContext,
) -> Result<()> {
    legacy_service(snapshot, host, true)?;
    if host.commands.available("systemctl") {
        let output=host.command("systemctl",&["--user","show",service::SYSTEMD_UNIT,"--property=LoadState,ActiveState,UnitFileState,FragmentPath,ExecStart,WorkingDirectory"],Duration::from_secs(5))?;
        let values = service::parse_show(
            std::str::from_utf8(&output.stdout)
                .map_err(|_| error("Non-UTF8 service properties"))?,
        )?;
        if values["LoadState"] == "not-found" {
            return Ok(());
        }
        if !matches!(values["ActiveState"].as_str(), "inactive" | "failed") {
            return Err(OperationError::new(
                ErrorCode::Busy,
                "Legacy capture service has not stopped",
            ));
        }
        let fragment = PathBuf::from(&values["FragmentPath"]);
        let local = host.config_home.join("systemd/user/openwave.service");
        if !service::same_location(&fragment, &local)
            || recovery::managed_path(&local)?
            || host.commands.package_owner(&[fragment.clone()])?.is_some()
        {
            return Ok(());
        }
        // Revalidate effective identity immediately before disabling the unit.
        legacy_service(snapshot, host, false)?;
        // The same file, reached without the links above the home directory.
        let text = service::read_optional(&local)?
            .ok_or_else(|| error("Legacy service fragment disappeared"))?;
        host.command(
            "systemctl",
            &["--user", "disable", service::SYSTEMD_UNIT],
            Duration::from_secs(30),
        )?;
        recovery::remove_unchanged(&local, text.as_bytes())?;
        host.command(
            "systemctl",
            &["--user", "daemon-reload"],
            Duration::from_secs(30),
        )?;
    } else if host.commands.available("sv") {
        let link = &host.runit_link;
        let meta = match fs::symlink_metadata(link) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if host
            .commands
            .package_owner(&[link.clone(), host.runit_definition.join("run")])?
            .is_some()
        {
            return Ok(());
        }
        if !meta.file_type().is_symlink()
            || fs::canonicalize(link)? != fs::canonicalize(&host.runit_definition)?
        {
            return Err(error("Runit activation identity changed"));
        }
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(error(
                "The administrator-owned runit activation remains; ask its administrator to remove the exact wavexlr-audio link",
            ));
        }
        let before = fs::read_link(link)?;
        if fs::symlink_metadata(link)?.ino() != meta.ino() || fs::read_link(link)? != before {
            return Err(error("Runit activation changed before removal"));
        }
        fs::remove_file(link)?;
    }
    Ok(())
}
pub(super) fn inspect_service(
    paths: &RuntimePaths,
    snapshot: Option<&InstallationSnapshot>,
    host: &HostContext,
) -> Result<()> {
    if let Some(snapshot) = snapshot.filter(|s| s.format != InstallationFormat::RustV2) {
        return legacy_service(snapshot, host, false);
    }
    if !host.commands.available("systemctl") && !host.commands.available("sv") {
        if host
            .config_home
            .join("systemd/user/openwave.service")
            .try_exists()?
            || host.runit_link.try_exists()?
        {
            return Err(error("Service manager unavailable for existing service"));
        }
        return Ok(());
    }
    service::status_with(paths, host)?;
    Ok(())
}
pub(super) fn stop_service(
    paths: &RuntimePaths,
    snapshot: Option<&InstallationSnapshot>,
    host: &HostContext,
) -> Result<()> {
    if let Some(snapshot) = snapshot.filter(|s| s.format != InstallationFormat::RustV2) {
        return legacy_service(snapshot, host, true);
    }
    inspect_service(paths, snapshot, host)?;
    if host.commands.available("systemctl") || host.commands.available("sv") {
        service::stop_owned_with(paths, host)?;
        if service::status_with(paths, host)?.running {
            return Err(OperationError::new(
                ErrorCode::Busy,
                "Capture service remains running",
            ));
        }
    }
    Ok(())
}
pub(super) fn as_login_user(helper: &Path, snapshot: &InstallationSnapshot) -> Result<()> {
    paths::trusted_for_root(helper)?;
    let uid = recovery::login_uid()?;
    let original = paths::original_user_environment(uid)?;
    let mut command = Command::new(helper);
    command
        .arg("quiesce-legacy")
        .arg("--prefix")
        .arg(&snapshot.prefix);
    if let Some(module) = &snapshot.module_dir {
        command.arg("--module-dir").arg(module);
    }
    command
        .arg("--login-uid")
        .arg(uid.to_string())
        .arg("--login-gid")
        .arg(original.gid.to_string());
    original.configure(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::process::configure_supervised_child(&mut command)?;
    let mut child = command.spawn()?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| error("Missing quiescence error pipe"))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stderr.take(1024 * 1024).read_to_end(&mut bytes);
        (result, bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(OperationError::unavailable(
                "Login-user quiescence deadline expired",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let (_, bytes) = reader
        .join()
        .map_err(|_| error("Quiescence stderr reader failed"))?;
    if !status.success() {
        return Err(OperationError::unavailable(format!(
            "Login-user quiescence failed: {}",
            String::from_utf8_lossy(&bytes)
        )));
    }
    Ok(())
}

#[cfg(test)]
mod legacy_service_tests {
    use super::*;
    use std::{
        os::unix::{fs::symlink, process::ExitStatusExt},
        process::{ExitStatus, Output},
        sync::{Arc, Mutex},
    };

    /// systemctl/sv stand-in with a scripted unit observation.
    #[derive(Default)]
    struct Manager {
        available: &'static str,
        show: Mutex<String>,
        /// What `--value` reports after a stop.
        settled: Mutex<String>,
        /// Whether a stop also updates the full observation.
        stop_settles_show: bool,
        owned_by_package: bool,
        calls: Mutex<Vec<Vec<String>>>,
    }
    impl service::HostCommands for Manager {
        fn available(&self, program: &str) -> bool {
            program == self.available
        }
        fn run(&self, _: &str, args: &[String], _: Duration) -> Result<Output> {
            self.calls.lock().unwrap().push(args.to_vec());
            let stdout = if args.iter().any(|a| a == "--value") {
                self.settled.lock().unwrap().clone()
            } else if args.iter().any(|a| a == "show") {
                self.show.lock().unwrap().clone()
            } else {
                if args.iter().any(|a| a == "stop") && self.stop_settles_show {
                    let mut show = self.show.lock().unwrap();
                    *show = show.replace("ActiveState=active", "ActiveState=inactive");
                }
                String::new()
            };
            Ok(Output {
                status: ExitStatus::from_raw(0),
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
            })
        }
        fn package_owner(&self, _: &[PathBuf]) -> Result<Option<InstallMethod>> {
            Ok(self.owned_by_package.then_some(InstallMethod::Rpm))
        }
    }
    impl Manager {
        fn ran(&self, verb: &str) -> bool {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .any(|call| call.iter().any(|a| a == verb))
        }
    }

    struct Legacy {
        root: tempfile::TempDir,
        snapshot: InstallationSnapshot,
        host: HostContext,
        manager: Arc<Manager>,
    }
    impl Legacy {
        fn new(manager: Manager) -> Self {
            // Removal refuses world-writable ancestors such as /tmp.
            let build = std::env::current_exe().unwrap();
            let root = tempfile::tempdir_in(build.parent().unwrap()).unwrap();
            let base = root.path();
            let manager = Arc::new(manager);
            let snapshot = InstallationSnapshot {
                format: InstallationFormat::PythonLegacy,
                method: InstallMethod::Manual,
                prefix: base.join("prefix"),
                module_dir: Some(base.join("prefix/lib/wavexlr")),
                receipt: None,
                files: vec![],
                directories: vec![],
                identities: vec![],
            };
            let host = HostContext {
                home: base.join("home"),
                config_home: base.join("config"),
                data_home: base.join("data"),
                udev_directory: base.join("udev"),
                runit_link: base.join("runit/service/wavexlr-audio"),
                runit_definition: base.join("runit/sv/wavexlr-audio"),
                username: "fixture".into(),
                uid: 1000,
                durable_bins: vec![],
                sandboxed: false,
                commands: manager.clone(),
            };
            Self {
                root,
                snapshot,
                host,
                manager,
            }
        }
        fn daemon(&self) -> String {
            self.snapshot
                .prefix
                .join("bin/openwave-daemon")
                .display()
                .to_string()
        }
        fn local_unit(&self) -> PathBuf {
            self.host.config_home.join("systemd/user/openwave.service")
        }
        /// Writes a unit file and has systemctl report it as loaded.
        fn unit(&self, fragment: &Path, service: &str, active: &str) {
            fs::create_dir_all(fragment.parent().unwrap()).unwrap();
            fs::write(
                fragment,
                format!("[Unit]\nDescription=x\n[Service]\n{service}\n"),
            )
            .unwrap();
            let daemon = self.daemon();
            *self.manager.show.lock().unwrap() = format!(
                "LoadState=loaded\nActiveState={active}\nUnitFileState=enabled\nFragmentPath={}\n\
                 ExecStart={{ path={daemon} ; argv[]={daemon} ; ignore_errors=no }}\nWorkingDirectory=\n",
                fragment.display()
            );
        }
        fn run_script(&self, script: &str) {
            let definition = &self.host.runit_definition;
            fs::create_dir_all(definition).unwrap();
            fs::write(definition.join("run"), script).unwrap();
        }
        fn link(&self, target: &Path) {
            fs::create_dir_all(self.host.runit_link.parent().unwrap()).unwrap();
            symlink(target, &self.host.runit_link).unwrap();
        }
    }
    fn systemd() -> Manager {
        Manager {
            available: "systemctl",
            settled: Mutex::new("inactive\n".into()),
            stop_settles_show: true,
            ..Manager::default()
        }
    }
    fn runit() -> Manager {
        Manager {
            available: "sv",
            ..Manager::default()
        }
    }
    fn message(result: Result<()>) -> String {
        result.unwrap_err().message
    }

    #[test]
    fn systemd_units_are_stopped_only_when_they_run_this_installation() {
        let legacy = Legacy::new(systemd());
        let (snapshot, host) = (&legacy.snapshot, &legacy.host);
        let check = || legacy_service(snapshot, host, false);
        *legacy.manager.show.lock().unwrap() = "LoadState=not-found\n".into();
        assert!(check().is_ok(), "no unit, nothing to stop");
        fs::create_dir_all(legacy.local_unit().parent().unwrap()).unwrap();
        fs::write(legacy.local_unit(), "").unwrap();
        assert_eq!(
            message(check()),
            "Local legacy service has unknown effective identity"
        );

        let fragment = legacy.local_unit();
        let start = format!("ExecStart={}", legacy.daemon());
        legacy.unit(&fragment, &start, "active");
        {
            let mut show = legacy.manager.show.lock().unwrap();
            *show = show.replace("LoadState=loaded", "LoadState=masked");
        }
        assert_eq!(message(check()), "Legacy service is not inspectable");
        legacy.unit(&fragment, &start, "active");
        {
            let mut show = legacy.manager.show.lock().unwrap();
            *show = show.replace(
                &format!("FragmentPath={}", fragment.display()),
                "FragmentPath=",
            );
        }
        assert_eq!(message(check()), "Missing legacy service fragment identity");
        legacy.unit(
            &fragment,
            &format!("{start}\nExecStartPre=/bin/true"),
            "active",
        );
        assert_eq!(
            message(check()),
            "Legacy service contains unproven executable directives"
        );
        legacy.unit(&fragment, "Restart=always", "active");
        assert_eq!(message(check()), "Missing legacy ExecStart");
        legacy.unit(&fragment, "ExecStart=/usr/bin/other-daemon", "active");
        assert_eq!(
            message(check()),
            "Capture service belongs to another or unproven installation; preserved"
        );

        legacy.unit(&fragment, &start, "active");
        assert!(check().is_ok());
        assert!(!legacy.manager.ran("stop"), "inspection never stops");
        assert!(legacy_service(snapshot, host, true).is_ok());
        assert!(legacy.manager.ran("stop"));
        *legacy.manager.settled.lock().unwrap() = "active\n".into();
        let stuck = legacy_service(snapshot, host, true).unwrap_err();
        assert_eq!(
            (stuck.code, stuck.message.as_str()),
            (ErrorCode::Busy, "Legacy service did not stop")
        );

        let mut sandboxed = Legacy::new(systemd());
        sandboxed.host.sandboxed = true;
        let refused = legacy_service(&sandboxed.snapshot, &sandboxed.host, false).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
    }

    #[test]
    fn only_an_unchanged_local_legacy_unit_is_disabled_and_removed() {
        let legacy = Legacy::new(systemd());
        let start = format!("ExecStart={}", legacy.daemon());
        *legacy.manager.show.lock().unwrap() = "LoadState=not-found\n".into();
        assert!(remove_legacy_service(&legacy.snapshot, &legacy.host).is_ok());

        // A unit outside the user's own configuration is stopped but kept.
        let vendor = legacy.root.path().join("vendor/openwave.service");
        legacy.unit(&vendor, &start, "active");
        assert!(remove_legacy_service(&legacy.snapshot, &legacy.host).is_ok());
        assert!(vendor.is_file() && !legacy.manager.ran("disable"));

        legacy.unit(&legacy.local_unit(), &start, "active");
        remove_legacy_service(&legacy.snapshot, &legacy.host).unwrap();
        assert!(!legacy.local_unit().exists());
        assert!(legacy.manager.ran("disable") && legacy.manager.ran("daemon-reload"));

        // systemd may report the unit through a link above the home directory.
        let linked = Legacy::new(systemd());
        let start = format!("ExecStart={}", linked.daemon());
        let alias = linked.root.path().with_extension("alias");
        symlink(linked.root.path(), &alias).unwrap();
        let reported = alias.join(
            linked
                .local_unit()
                .strip_prefix(linked.root.path())
                .unwrap(),
        );
        linked.unit(&linked.local_unit(), &start, "active");
        {
            let mut show = linked.manager.show.lock().unwrap();
            *show = show.replace(
                &format!("FragmentPath={}", linked.local_unit().display()),
                &format!("FragmentPath={}", reported.display()),
            );
        }
        let removed = remove_legacy_service(&linked.snapshot, &linked.host);
        fs::remove_file(&alias).unwrap();
        removed.unwrap();
        assert!(!linked.local_unit().exists(), "the local unit is removed");

        let packaged = Legacy::new(Manager {
            owned_by_package: true,
            ..systemd()
        });
        let start = format!("ExecStart={}", packaged.daemon());
        packaged.unit(&packaged.local_unit(), &start, "active");
        remove_legacy_service(&packaged.snapshot, &packaged.host).unwrap();
        assert!(packaged.local_unit().is_file(), "package files stay");

        let lingering = Legacy::new(Manager {
            stop_settles_show: false,
            ..systemd()
        });
        let start = format!("ExecStart={}", lingering.daemon());
        lingering.unit(&lingering.local_unit(), &start, "active");
        let busy = remove_legacy_service(&lingering.snapshot, &lingering.host).unwrap_err();
        assert_eq!(busy.message, "Legacy capture service has not stopped");
    }

    #[test]
    fn runit_services_must_run_this_daemon_as_this_user() {
        let legacy = Legacy::new(runit());
        let (snapshot, host) = (&legacy.snapshot, &legacy.host);
        assert!(
            legacy_service(snapshot, host, true).is_ok(),
            "no activation link"
        );
        let foreign = legacy.root.path().join("runit/sv/other");
        fs::create_dir_all(&foreign).unwrap();
        fs::create_dir_all(&host.runit_definition).unwrap();
        legacy.link(&foreign);
        assert_eq!(
            message(legacy_service(snapshot, host, false)),
            "Foreign runit activation target"
        );
        fs::remove_file(&host.runit_link).unwrap();
        legacy.link(&host.runit_definition);
        assert_eq!(
            message(legacy_service(snapshot, host, false)),
            "Missing runit definition"
        );
        let daemon = legacy.daemon();
        legacy.run_script(&format!(
            "#!/bin/sh\nexec 2>&1\nexec chpst -u fixture {daemon}\nsleep 1\n"
        ));
        assert_eq!(
            message(legacy_service(snapshot, host, false)),
            "Unproven runit script"
        );
        legacy.run_script(&format!("exec chpst -u root {daemon}\n"));
        assert_eq!(
            message(legacy_service(snapshot, host, false)),
            "Unproven legacy runit command/user"
        );
        legacy.run_script(&format!(
            "#!/bin/sh\nexec 2>&1\nexec chpst -u 1000 {daemon}\n"
        ));
        assert!(legacy_service(snapshot, host, true).is_ok());
        assert!(legacy.manager.ran("down"));

        remove_legacy_service(snapshot, host).unwrap();
        assert!(
            fs::symlink_metadata(&host.runit_link).is_err(),
            "own link removed"
        );
        assert!(
            remove_legacy_service(snapshot, host).is_ok(),
            "already gone"
        );

        let packaged = Legacy::new(Manager {
            owned_by_package: true,
            ..runit()
        });
        packaged.run_script(&format!("exec chpst -u fixture {}\n", packaged.daemon()));
        packaged.link(&packaged.host.runit_definition);
        remove_legacy_service(&packaged.snapshot, &packaged.host).unwrap();
        assert!(
            fs::symlink_metadata(&packaged.host.runit_link).is_ok(),
            "package link stays"
        );

        // A definition directory in place of the link is not an activation link.
        let mut direct = Legacy::new(runit());
        direct.run_script(&format!("exec chpst -u fixture {}\n", direct.daemon()));
        direct.host.runit_link = direct.host.runit_definition.clone();
        assert_eq!(
            message(remove_legacy_service(&direct.snapshot, &direct.host)),
            "Runit activation identity changed"
        );
    }

    #[test]
    fn services_without_a_reachable_manager_block_removal() {
        let legacy = Legacy::new(Manager::default());
        let (snapshot, host) = (&legacy.snapshot, &legacy.host);
        let paths = RuntimePaths {
            executable: snapshot.prefix.join("bin/openwave"),
            maintenance: snapshot.prefix.join("libexec/openwave-maintenance"),
            data: snapshot.prefix.join("share/openwave"),
            identity: snapshot.prefix.join("share/openwave"),
            prefix: Some(snapshot.prefix.clone()),
            source: None,
        };
        let current = InstallationSnapshot {
            format: InstallationFormat::RustV2,
            ..snapshot.clone()
        };
        assert!(legacy_service(snapshot, host, true).is_ok());
        assert!(inspect_service(&paths, Some(&current), host).is_ok());
        assert!(stop_service(&paths, Some(&current), host).is_ok());
        assert!(inspect_service(&paths, Some(snapshot), host).is_ok());
        assert!(stop_service(&paths, Some(snapshot), host).is_ok());

        fs::create_dir_all(legacy.local_unit().parent().unwrap()).unwrap();
        fs::write(legacy.local_unit(), "").unwrap();
        assert_eq!(
            legacy_service(snapshot, host, false).unwrap_err().code,
            ErrorCode::Unavailable
        );
        assert_eq!(
            message(inspect_service(&paths, None, host)),
            "Service manager unavailable for existing service"
        );
    }
}

#[cfg(test)]
#[path = "../../tests/fixtures/private_proc.rs"]
mod private_proc;

#[cfg(test)]
mod caller_tests {
    use super::*;

    fn target() -> (RuntimePaths, InstallationSnapshot) {
        let executable = std::env::current_exe().unwrap();
        let prefix = executable.parent().unwrap().to_owned();
        let paths = RuntimePaths {
            executable: executable.clone(),
            maintenance: executable,
            data: prefix.clone(),
            identity: prefix.clone(),
            prefix: None,
            source: None,
        };
        let snapshot = InstallationSnapshot {
            format: InstallationFormat::RustV2,
            method: InstallMethod::Manual,
            prefix,
            module_dir: None,
            receipt: None,
            files: vec![],
            directories: vec![],
            identities: vec![],
        };
        (paths, snapshot)
    }

    #[test]
    fn initiating_identity_requires_exact_executable_and_login_uid() {
        let uid = rustix::process::geteuid().as_raw();
        assert_ne!(uid, 0, "Use the ordinary-user isolated runner");
        let (mut paths, snapshot) = target();
        assert_eq!(
            initiating_caller(&paths, &snapshot, uid)
                .unwrap()
                .unwrap()
                .pid,
            std::process::id()
        );
        assert!(initiating_caller(&paths, &snapshot, uid + 1).is_err());
        paths.executable = paths.executable.with_file_name("other-install-openwave");
        assert!(initiating_caller(&paths, &snapshot, uid).unwrap().is_none());
    }

    #[test]
    fn owned_caller_fixture() {
        if std::env::var_os("OPENWAVE_CALLER_FIXTURE").is_some() {
            fs::write(
                std::env::var_os("OPENWAVE_CALLER_FIXTURE_READY").expect("fixture readiness path"),
                b"ready",
            )
            .unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn stale_start_identity_cannot_exempt_an_independent_owner() {
        if std::env::var_os("OPENWAVE_CALLER_IDENTITY_FIXTURE").is_none() {
            let temporary = tempfile::tempdir().unwrap();
            let output = super::private_proc::fixture_command(temporary.path())
                .args([
                    "--exact",
                    "uninstall::quiesce::caller_tests::stale_start_identity_cannot_exempt_an_independent_owner",
                    "--nocapture",
                ])
                .env("OPENWAVE_CALLER_IDENTITY_FIXTURE", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "caller identity fixture: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        super::private_proc::require_private_proc();
        struct Owned(std::process::Child);
        impl Drop for Owned {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temporary = tempfile::tempdir().unwrap();
        let (mut paths, mut snapshot) = target();
        let executable = temporary.path().join("bin/openwave");
        fs::create_dir(executable.parent().unwrap()).unwrap();
        fs::copy(&paths.executable, &executable).unwrap();
        paths.executable = executable;
        paths.prefix = Some(temporary.path().to_owned());
        snapshot.prefix = temporary.path().to_owned();
        let caller_ready = temporary.path().join("caller-ready");
        let independent_ready = temporary.path().join("independent-ready");
        let child = Owned(
            Command::new(&paths.executable)
                .args([
                    "--exact",
                    "uninstall::quiesce::caller_tests::owned_caller_fixture",
                ])
                .env("OPENWAVE_CALLER_FIXTURE", "1")
                .env("OPENWAVE_CALLER_FIXTURE_READY", &caller_ready)
                .spawn()
                .unwrap(),
        );
        let independent = Owned(
            Command::new(&paths.executable)
                .args([
                    "--exact",
                    "uninstall::quiesce::caller_tests::owned_caller_fixture",
                ])
                .env("OPENWAVE_CALLER_FIXTURE", "1")
                .env("OPENWAVE_CALLER_FIXTURE_READY", &independent_ready)
                .spawn()
                .unwrap(),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !caller_ready.is_file() || !independent_ready.is_file() {
            assert!(
                std::time::Instant::now() < deadline,
                "owned fixture startup deadline"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let uid = rustix::process::geteuid().as_raw();
        let identity = observe_process(child.0.id()).unwrap();
        let owners = process_owners(&paths, Some(&snapshot), uid, None).unwrap();
        assert!(owners.contains(&child.0.id()));
        assert!(owners.contains(&independent.0.id()));
        let mut stale = identity.clone();
        stale.start += 1;
        assert!(process_owners(&paths, Some(&snapshot), uid, Some(&stale)).is_err());
        assert!(
            !process_owners(&paths, Some(&snapshot), uid, Some(&identity))
                .unwrap()
                .contains(&child.0.id())
        );
        assert!(
            process_owners(&paths, Some(&snapshot), uid, Some(&identity))
                .unwrap()
                .contains(&independent.0.id())
        );
    }
}

#[cfg(test)]
mod drain_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    const GUI: &str = "com.github.openwave";

    struct PrivateBus(std::process::Child, String);
    impl PrivateBus {
        fn start() -> Option<Self> {
            use std::io::BufRead;
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            io::BufReader::new(child.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self(child, address.trim().into()))
        }
    }
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }
    fn bus(connection: &gio::DBusConnection, method: &str, flags: Option<u32>) {
        let parameters = match flags {
            Some(flags) => (GUI, flags).to_variant(),
            None => (GUI,).to_variant(),
        };
        connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .unwrap();
    }

    #[derive(Clone, Copy)]
    enum Activate {
        Accept,
        Refuse,
        /// Another process takes over the name while the first one drains.
        HandOver,
    }
    /// One Describe answer; `release` gives up the name before answering.
    struct Answer {
        release: bool,
        reply: Option<&'static str>,
    }
    fn state(text: &'static str) -> Answer {
        Answer {
            release: false,
            reply: Some(text),
        }
    }

    /// A GUI that owns the application name and answers the drain protocol.
    fn gui(
        address: &str,
        activate: Activate,
        describe_out: &[&str],
        answers: Vec<Answer>,
    ) -> (Arc<AtomicBool>, thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::channel();
        let outs: String = describe_out
            .iter()
            .map(|t| format!(r#"<arg type="{t}" direction="out"/>"#))
            .collect();
        let xml = format!(
            r#"<node><interface name="org.gtk.Actions">
<method name="Activate"><arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{{sv}}" direction="in"/></method>
<method name="Describe"><arg type="s" direction="in"/>{outs}</method>
</interface></node>"#
        );
        let (address, halt) = (address.to_owned(), stop.clone());
        let worker = thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let connection = connect(&address);
                    let successor = connect(&address);
                    let info = gio::DBusNodeInfo::for_xml(&xml)
                        .unwrap()
                        .lookup_interface("org.gtk.Actions")
                        .unwrap();
                    let answers = std::cell::RefCell::new(answers.into_iter());
                    let (owner, closing) = (connection.clone(), successor.clone());
                    let _object = connection
                        .register_object("/com/github/openwave", &info)
                        .method_call(move |_, _, _, _, method, _, invocation| {
                            if method == "Activate" {
                                match activate {
                                    Activate::Refuse => invocation.return_dbus_error(
                                        "org.freedesktop.DBus.Error.AccessDenied",
                                        "busy",
                                    ),
                                    Activate::HandOver => {
                                        bus(&successor, "RequestName", Some(2));
                                        invocation.return_value(None);
                                    }
                                    Activate::Accept => invocation.return_value(None),
                                }
                                return;
                            }
                            let Some(answer) = answers.borrow_mut().next() else {
                                invocation.return_value(Some(
                                    &glib::Variant::parse(None, "((true, @g '', [<'stopping'>]),)")
                                        .unwrap(),
                                ));
                                return;
                            };
                            if answer.release {
                                bus(&owner, "ReleaseName", None);
                            }
                            match answer.reply {
                                Some(text) => invocation
                                    .return_value(Some(&glib::Variant::parse(None, text).unwrap())),
                                None => invocation
                                    .return_dbus_error("org.freedesktop.DBus.Error.Failed", "gone"),
                            }
                        })
                        .build()
                        .unwrap();
                    // Allow replacement so a successor can take over.
                    bus(&connection, "RequestName", Some(1));
                    ready.send(()).unwrap();
                    while !halt.load(Ordering::Relaxed) {
                        while context.iteration(false) {}
                        thread::sleep(Duration::from_millis(2));
                    }
                    // The handler keeps both connections alive; close them so
                    // the next GUI can own the name.
                    for connection in [&connection, &closing] {
                        let _ = connection.close_sync(gio::Cancellable::NONE);
                    }
                })
                .unwrap();
        });
        started.recv().unwrap();
        (stop, worker)
    }

    const DESCRIPTION: &[&str] = &["(bgav)"];

    fn drain(
        bus: &PrivateBus,
        activate: Activate,
        describe_out: &[&str],
        answers: Vec<Answer>,
        within: Duration,
    ) -> Result<()> {
        let (stop, worker) = gui(&bus.1, activate, describe_out, answers);
        let result = request_app_stop_at(
            Some(std::ffi::OsStr::new(&bus.1)),
            Path::new("/opt/openwave"),
            within,
        );
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        result
    }
    fn message(result: Result<()>) -> String {
        result.unwrap_err().message
    }

    #[test]
    fn sessions_without_a_safe_reachable_bus_are_handled_first() {
        let stop = |address: &[u8]| {
            request_app_stop_at(
                Some(std::ffi::OsStr::from_bytes(address)),
                Path::new("/opt/openwave"),
                Duration::ZERO,
            )
        };
        assert!(request_app_stop_at(None, Path::new("/"), Duration::ZERO).is_ok());
        assert!(stop(b"").is_ok(), "an empty address means no session bus");
        assert_eq!(message(stop(b"\xff")), "Session bus address is not UTF-8");
        assert_eq!(
            message(stop(b"autolaunch:")),
            "Refusing autolaunch-capable session bus address"
        );
        assert!(
            message(stop(b"unix:path=/nonexistent/openwave-bus"))
                .starts_with("Cannot inspect existing GUI session")
        );
    }

    #[test]
    fn a_running_gui_is_asked_to_drain_and_followed_until_it_leaves() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("dbus-daemon is unavailable; skipping");
            return;
        };
        let within = Duration::from_secs(10);
        let session = Some(std::ffi::OsStr::new(&bus.1));
        assert!(request_app_stop_at(session, Path::new("/opt/openwave"), within).is_ok());

        let idle = "((true, @g '', [<'idle'>]),)";
        let leaves = |reply| Answer {
            release: true,
            reply,
        };
        let answers = vec![
            state("((true, @g '', [<'stopping'>]),)"),
            leaves(Some(idle)),
        ];
        assert!(drain(&bus, Activate::Accept, DESCRIPTION, answers, within).is_ok());
        assert!(
            drain(
                &bus,
                Activate::Accept,
                DESCRIPTION,
                vec![leaves(None)],
                within
            )
            .is_ok()
        );

        let failing =
            |answer: Answer| drain(&bus, Activate::Accept, DESCRIPTION, vec![answer], within);
        assert_eq!(
            message(failing(state("((true, @g '', [<'error:still saving'>]),)"))),
            "still saving"
        );
        assert_eq!(
            message(failing(state("((true, @g '', [<'paused'>]),)"))),
            "Unknown prepare-uninstall state"
        );
        assert_eq!(
            message(failing(state("((true, @g '', [<7>]),)"))),
            "Invalid prepare-uninstall state"
        );
        assert_eq!(
            message(failing(state("((true, @g '', @av []),)"))),
            "Missing prepare-uninstall state"
        );
        assert!(
            message(failing(Answer {
                release: false,
                reply: None
            }))
            .starts_with("GUI drain status unavailable")
        );
        let shape = |out: &[&str], reply| {
            message(drain(
                &bus,
                Activate::Accept,
                out,
                vec![state(reply)],
                within,
            ))
        };
        assert_eq!(
            shape(&["(bg)"], "((true, @g ''),)"),
            "Malformed prepare-uninstall action description"
        );
        assert_eq!(
            shape(&["b", "g", "av"], "(true, @g '', @av [])"),
            "Malformed prepare-uninstall action description"
        );

        assert!(
            message(drain(&bus, Activate::Refuse, DESCRIPTION, vec![], within))
                .starts_with("Close the matching OpenWave window and tray before removal")
        );
        assert_eq!(
            message(drain(&bus, Activate::HandOver, DESCRIPTION, vec![], within)),
            "GUI owner changed during drain; close the new owner before retry"
        );
        let slow = drain(&bus, Activate::Accept, DESCRIPTION, vec![], Duration::ZERO).unwrap_err();
        assert_eq!(slow.code, ErrorCode::Busy);
    }
}
