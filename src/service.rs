//! Service managers run the hooks below without acquiring the command lock.
//! A public command holds that lock while the manager starts or stops the unit.
use crate::{routes, status, Locale, ROOT, RUN};
use fs2::FileExt;
use serde_json::Value;
use std::{
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::unix::{
        fs::{FileTypeExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::Path,
    process::{self, Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const SERVICE: &str = "kokorobox";
const UNIT: &str = "kokorobox.service";

fn log_file() -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(Path::new(RUN).join("core.log"))
}

pub(crate) fn service_lock() -> io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(Path::new(RUN).join("service.lock"))?;
    lock.lock_exclusive()?;
    Ok(lock)
}

pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub(crate) fn group_id() -> io::Result<u32> {
    let group = Command::new("getent").args(["group", SERVICE]).output()?;
    if group.status.success() {
        if let Some(id) = std::str::from_utf8(&group.stdout)
            .ok()
            .and_then(|s| s.trim_end().split(':').nth(2))
            .and_then(|s| s.parse::<u32>().ok())
        {
            return Ok(id);
        }
    }
    Err(io::Error::other("Cannot resolve the kokorobox group"))
}

fn check(command: &mut Command) -> io::Result<()> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{}: {status}",
            command.get_program().to_string_lossy()
        )))
    }
}

fn run_core() -> io::Result<()> {
    let pid = process::id();
    let birth =
        status::birth(pid).ok_or_else(|| io::Error::other("Cannot identify core process"))?;
    let gid = group_id()?;
    let log = log_file()?;
    let mut cmd = Command::new(Path::new(ROOT).join("mihomo"));
    cmd.current_dir(ROOT)
        .args(["-d", ROOT, "-f"])
        .arg(Path::new(RUN).join("config.yaml"))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // nftables excludes this effective GID from capture, including DNS upstream sockets.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setgroups(0, std::ptr::null()) == -1 || libc::setgid(gid) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    atomic_write(
        &Path::new(RUN).join("core.pid"),
        format!("{pid} {birth}\n").as_bytes(),
    )?;
    Err(cmd.exec())
}

static OPENRC_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_: libc::c_int) {
    OPENRC_STOP.store(true, Ordering::Relaxed);
}

// OpenRC executes start_post only once, while supervise-daemon may launch
// multiple generations. Each generation needs a fresh route after TUN recreation.
fn openrc_core() -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.args(["--service", "run-core"]);
    unsafe {
        if libc::signal(
            libc::SIGTERM,
            request_stop as *const () as libc::sighandler_t,
        ) == libc::SIG_ERR
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let parent = process::id();
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn()?;
    if let Err(error) = routes::run("start") {
        let _ = child.kill();
        child.wait()?;
        routes::run("stop")?;
        return Err(error);
    }
    let exit = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if OPENRC_STOP.load(Ordering::Relaxed) {
            // The tracked child is unreaped, so this PID cannot have been reused.
            signal_result(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) } != -1)?;
            break child.wait()?;
        }
        thread::sleep(Duration::from_millis(100));
    };
    routes::run("stop")?;
    if exit.success() || OPENRC_STOP.load(Ordering::Relaxed) {
        Ok(())
    } else {
        Err(io::Error::other(format!("Mihomo: {exit}")))
    }
}

fn supervise() -> io::Result<()> {
    let mut child = Command::new(env::current_exe()?)
        .args(["--service", "run-core"])
        .spawn()?;
    let pid = child.id();
    let birth = status::birth(pid);
    child.wait()?;
    // A rapid restart can already have installed a different core and routes.
    let _lock = service_lock()?;
    let stamp = Path::new(RUN).join("core.pid");
    if let Some(birth) = birth {
        if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == format!("{pid} {birth}")) {
            routes::run("stop")?;
            fs::remove_file(stamp)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Manager {
    Systemd,
    OpenRc,
    Direct,
}

impl Manager {
    fn detect() -> Self {
        if Path::new("/run/systemd/system").is_dir() {
            Self::Systemd
        } else if Command::new("rc-status")
            .arg("-r")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            Self::OpenRc
        } else {
            Self::Direct
        }
    }

    fn start(self) -> io::Result<()> {
        if status::running() {
            return Ok(());
        }
        if !Path::new(ROOT).join("yamls/config.yaml").is_file() {
            return Err(io::Error::other(
                "Run kokorobox login or kokorobox subscribe first.",
            ));
        }
        match self {
            Self::Systemd => check(Command::new("systemctl").args(["start", UNIT]))
                .map_err(|_|io::Error::other("Service startup failed. Check kokorobox logs and journalctl -u kokorobox.")),
            Self::OpenRc => check(Command::new("rc-service").args([SERVICE, "start"]))
                .map_err(|_|io::Error::other("Service startup failed. Check kokorobox logs and rc-service kokorobox status.")),
            Self::Direct => {
                // Recover routes left by an abruptly terminated supervisor before preparing a new TUN.
                routes::run("stop")?;
                crate::runtime::prepare()?;
                let log = log_file()?;
                let mut cmd = Command::new(env::current_exe()?);
                cmd.args(["--service", "supervise"])
                    .current_dir(ROOT)
                    .stdin(Stdio::null())
                    .stdout(log.try_clone()?)
                    .stderr(log);
                // Give the detached supervisor and core their own session for SSH and startup rollback.
                unsafe {
                    cmd.pre_exec(|| {
                        if libc::setsid() == -1 {
                            return Err(io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                let mut supervisor = cmd.spawn()?;
                if let Err(error) = routes::run("start") {
                    // We still own this unreaped child, so its session ID cannot be recycled.
                    let group = -(supervisor.id() as i32);
                    unsafe {
                        libc::kill(group, libc::SIGTERM);
                    }
                    // Core termination is asynchronous; wait before a mode rollback can launch another.
                    for _ in 0..80 {
                        if !status::running() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    unsafe {
                        libc::kill(group, libc::SIGKILL);
                    }
                    supervisor.wait()?;
                    routes::run("stop")?;
                    return Err(error);
                }
                Ok(())
            }
        }
    }

    fn stop(self) -> io::Result<()> {
        match self {
            Self::Systemd => check(Command::new("systemctl").args(["stop", UNIT])),
            Self::OpenRc => check(Command::new("rc-service").args([SERVICE, "stop"])),
            Self::Direct => {
                routes::run("stop")?;
                if let Some(pid) = status::core_pid() {
                    signal_core(pid)?;
                    for _ in 0..80 {
                        if status::core_pid() != Some(pid) {
                            return Ok(());
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    return Err(io::Error::other("Timed out stopping Mihomo"));
                }
                Ok(())
            }
        }
    }

    fn restart(self) -> io::Result<()> {
        self.stop()?;
        self.start()
    }

    fn set_transparent(self, enabled: bool, l: &Locale) -> io::Result<()> {
        let path = Path::new(ROOT).join("configs/client.json");
        let old = fs::read(&path)?;
        let mut config: Value = serde_json::from_slice(&old)?;
        let mode = config
            .get_mut("transparent")
            .filter(|v| v.is_boolean())
            .ok_or_else(|| io::Error::other("Invalid transparent proxy setting"))?;
        if mode.as_bool() == Some(enabled) {
            return Ok(());
        }
        if enabled
            && !(fs::metadata("/dev/net/tun").is_ok_and(|m| m.file_type().is_char_device())
                && Command::new("nft")
                    .arg("--version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success()))
        {
            return Err(io::Error::other(
                l.tr("Local transparent proxy requires nftables and /dev/net/tun.")
                    .to_owned(),
            ));
        }
        *mode = Value::Bool(enabled);
        let live = status::running();
        atomic_write(&path, &serde_json::to_vec(&config)?)?;
        if live && self.restart().is_err() {
            atomic_write(&path, &old)?;
            self.restart()?;
            return Err(io::Error::other(
                l.tr("Could not change proxy mode. Previous settings restored.")
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

// Use the service manager as the source of truth. Neither manager command
// here starts or stops the currently running proxy.
fn boot_command(program: &str, args: &[&str]) -> io::Result<Output> {
    Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .env("RC_COLOR", "NO")
        .output()
}

impl Manager {
    fn autostart(
        self,
        target: Option<bool>,
        mut run: impl FnMut(&str, &[&str]) -> io::Result<Output>,
    ) -> io::Result<Option<bool>> {
        if matches!(self, Self::Direct) {
            return if target.is_none() {
                Ok(None)
            } else {
                Err(io::Error::other("Autostart requires systemd or OpenRC."))
            };
        }
        let mut command = |change: Option<bool>| match (self, change) {
            (Self::Systemd, None) => run("systemctl", &["is-enabled", UNIT]),
            (Self::Systemd, Some(on)) => {
                run("systemctl", &[if on { "enable" } else { "disable" }, UNIT])
            }
            (Self::OpenRc, None) => run("rc-update", &["show", "default"]),
            (Self::OpenRc, Some(on)) => run(
                "rc-update",
                &[if on { "add" } else { "del" }, SERVICE, "default"],
            ),
            (Self::Direct, _) => unreachable!(),
        };
        let read = |out: Output| {
            let text = String::from_utf8_lossy(&out.stdout);
            match self {
                // is-enabled also succeeds for runtime-only and static units.
                Self::Systemd => match text.trim() {
                    "enabled" if out.status.success() => return Ok(true),
                    "disabled" | "enabled-runtime" | "linked" | "linked-runtime" | "masked"
                    | "masked-runtime" | "static" | "indirect" => return Ok(false),
                    _ => (),
                },
                Self::OpenRc if out.status.success() => {
                    return Ok(text.lines().any(|line| {
                        line.split_once('|').is_some_and(|(name, levels)| {
                            name.trim() == SERVICE
                                && levels.split_whitespace().any(|level| level == "default")
                        })
                    }));
                }
                _ => (),
            }
            Err(io::Error::other("Cannot read the autostart setting."))
        };
        let before = read(command(None)?)?;
        let Some(on) = target.filter(|on| *on != before) else {
            return Ok(Some(before));
        };
        let result = command(Some(on))?;
        let after = read(command(None)?)?;
        if !result.status.success() || after != on {
            // A manager may have changed links before failing a reload.
            if after != before {
                command(Some(before))?;
                if read(command(None)?)? != before {
                    return Err(io::Error::other(
                        "Could not restore the previous autostart setting.",
                    ));
                }
            }
            return Err(io::Error::other("Could not change the autostart setting."));
        }
        Ok(Some(after))
    }
}

pub(crate) fn autostart_enabled() -> Option<bool> {
    Manager::detect()
        .autostart(None, boot_command)
        .ok()
        .flatten()
}

pub(crate) fn autostart(action: &str, l: &Locale, json: bool) -> io::Result<i32> {
    let target = match action {
        "on" => Some(true),
        "off" => Some(false),
        "show" => None,
        _ => return Ok(2),
    };
    let _lock = target.map(|_| service_lock()).transpose()?;
    let manager = Manager::detect();
    let enabled = manager.autostart(target, boot_command)?;
    let name = match manager {
        Manager::Systemd => "systemd",
        Manager::OpenRc => "openrc",
        Manager::Direct => "direct",
    };
    if json {
        println!(
            "{}",
            serde_json::json!({"manager": name, "supported": enabled.is_some(), "enabled": enabled})
        );
    } else {
        let state = match enabled {
            Some(true) => "On",
            Some(false) => "Off",
            None => "Unsupported",
        };
        println!("{}  {} ({name})", l.tr("Autostart"), l.tr(state));
    }
    Ok(0)
}

fn signal_core(pid: u32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // Pin the process before rechecking its start time and executable. A recycled
        // numeric PID cannot redirect the signal delivered through the descriptor.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
        if fd >= 0 {
            let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
            if status::core_pid() != Some(pid) {
                return Ok(());
            }
            let result = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0u32,
                )
            };
            return signal_result(result != -1);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => return Ok(()),
            Some(libc::ENOSYS | libc::EPERM) => (),
            _ => return Err(error),
        }
    }
    if status::core_pid() != Some(pid) {
        return Ok(());
    }
    signal_result(unsafe { libc::kill(pid as i32, libc::SIGTERM) } != -1)
}

fn signal_result(success: bool) -> io::Result<()> {
    if success {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(e)
    }
}

pub(crate) fn dispatch(args: &[&str], l: &Locale) -> io::Result<i32> {
    if let ["--service", hook] = args {
        match *hook {
            "prepare" => crate::runtime::prepare()?,
            "run-core" => run_core()?,
            "openrc-core" => openrc_core()?,
            "supervise" => supervise()?,
            _ => return Ok(2),
        };
    } else {
        let _lock = service_lock()?;
        let manager = Manager::detect();
        match args {
            ["start"] => manager.start()?,
            ["stop"] => manager.stop()?,
            ["restart"] => manager.restart()?,
            ["transparent", "on"] => manager.set_transparent(true, l)?,
            ["transparent", "off"] => manager.set_transparent(false, l)?,
            _ => return Ok(2),
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    // Script only the manager responses, without touching host services or PATH.
    fn exercise(
        manager: Manager,
        target: Option<bool>,
        steps: &[(&str, i32, &str)],
    ) -> io::Result<Option<bool>> {
        let mut steps = steps.iter();
        let result = manager.autostart(target, |program, args| {
            let (expected, code, stdout) = steps.next().expect("unexpected manager call");
            assert_eq!(format!("{program} {}", args.join(" ")), *expected);
            Ok(Output {
                status: process::ExitStatus::from_raw(code << 8),
                stdout: stdout.as_bytes().to_vec(),
                stderr: vec![],
            })
        });
        assert!(steps.next().is_none());
        result
    }

    #[test]
    fn persistent_systemd_enablement_is_verified_and_idempotent() {
        let query = "systemctl is-enabled kokorobox.service";
        let enabled = (query, 0, "enabled\n");
        let disabled = (query, 1, "disabled\n");
        let apply = |on, steps: &[(&str, i32, &str)]| exercise(Manager::Systemd, Some(on), steps);
        let enable = ("systemctl enable kokorobox.service", 0, "");
        let disable = ("systemctl disable kokorobox.service", 0, "");
        let runtime = (query, 0, "enabled-runtime\n");
        assert_eq!(
            apply(true, &[runtime, enable, enabled]).unwrap(),
            Some(true)
        );
        assert_eq!(apply(true, &[enabled]).unwrap(), Some(true));
        assert_eq!(apply(false, &[disabled]).unwrap(), Some(false));
        assert!(apply(true, &[(query, 1, "not-found")]).is_err());
        assert!(apply(false, &[enabled, disable, enabled]).is_err());
        let failed = (enable.0, 1, "");
        assert!(apply(true, &[disabled, failed, enabled, disable, disabled]).is_err());
        let err = apply(true, &[disabled, failed, enabled, disable, enabled]).unwrap_err();
        assert!(err.to_string().contains("restore"));
    }

    #[test]
    fn openrc_only_manages_the_exact_service_in_default() {
        let query = "rc-update show default";
        let disabled = (query, 0, " kokorobox-other | default\n kokorobox | boot\n");
        let enabled = (query, 0, "    kokorobox |    default\n");
        let add = ("rc-update add kokorobox default", 0, "");
        let del = ("rc-update del kokorobox default", 0, "");
        let on = exercise(Manager::OpenRc, Some(true), &[disabled, add, enabled]);
        let off = exercise(Manager::OpenRc, Some(false), &[enabled, del, disabled]);
        assert_eq!(on.unwrap(), Some(true));
        assert_eq!(off.unwrap(), Some(false));
        assert!(exercise(Manager::OpenRc, None, &[(query, 1, "")]).is_err());
        assert_eq!(exercise(Manager::Direct, None, &[]).unwrap(), None);
        assert!(exercise(Manager::Direct, Some(true), &[]).is_err());
    }
}
