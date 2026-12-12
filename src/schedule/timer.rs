//! An optional hourly systemd tick. The exact managed service file also
//! records the policy so there is no independent settings file to drift.
use super::Job;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};

const NAME: &str = "kokorobox-sync.timer";
const SERVICE: &str = "kokorobox-sync.service";
const TIMER_TEXT: &str = include_str!("../../scripts/starts/kokorobox-sync.timer");
const SERVICE_TEXT: &str = include_str!("../../scripts/starts/kokorobox-sync.service");
const ERROR: &str = "Could not configure the systemd sync timer.";
const OCCUPIED: &str = "The sync unit name is already in use or its files were modified.";
const RECOVERY: &str = "Automatic sync rollback failed. Check kokorobox-sync.timer and crontab.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct State {
    pub job: Job<'static>,
    pub active: bool,
    pub enabled: bool,
}
impl State {
    pub fn new(job: Job<'static>) -> Self {
        Self {
            job,
            active: true,
            enabled: true,
        }
    }
    pub fn running(&self) -> bool {
        self.active && self.enabled
    }
}

pub(super) struct Timer<'a> {
    pub dir: &'a Path,
    pub bin: &'a str,
}

fn service_text(job: Job) -> String {
    let option = match job {
        Job::Follow => "--follow".to_owned(),
        Job::Fixed(n) => format!("--hours {n}"),
        Job::Direct(_) => unreachable!("systemd requires an interval policy"),
    };
    SERVICE_TEXT.replace("--hours 1", &option)
}

fn parse(text: &str) -> Option<Job<'static>> {
    let prefix = SERVICE_TEXT.strip_suffix("--hours 1\n")?;
    let job = Job::parse_args(text.strip_prefix(prefix)?.trim_end())?;
    (service_text(job) == text).then_some(job)
}

fn read_unit(file: &Path) -> io::Result<Option<String>> {
    match file.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= 4096 => fs::read_to_string(file).map(Some),
        _ => Err(io::Error::other(OCCUPIED)),
    }
}

fn put(path: &Path, text: &str, new: bool) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(text.as_bytes())?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    tmp.as_file().sync_all()?;
    if new {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    Ok(())
}

impl Timer<'_> {
    fn ctl(&self, args: &[&str]) -> io::Result<String> {
        let output = Command::new(self.bin)
            .args(args)
            .env("LC_ALL", "C")
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success()
            || (args[0] == "show"
                && output.status.code() == Some(4)
                && text.lines().any(|s| s == "LoadState=not-found"))
        {
            Ok(text)
        } else {
            Err(io::Error::other(ERROR))
        }
    }

    fn files(&self) -> io::Result<Option<Job<'static>>> {
        let timer = read_unit(&self.dir.join(NAME))?;
        let service = read_unit(&self.dir.join(SERVICE))?;
        match (timer, service) {
            (None, None) => Ok(None),
            (Some(t), Some(s)) if t == TIMER_TEXT => parse(&s)
                .map(Some)
                .ok_or_else(|| io::Error::other(OCCUPIED)),
            _ => Err(io::Error::other(OCCUPIED)),
        }
    }

    // Check loaded unit paths and drop-ins before changing a unit, including
    // vendor units whose files may live outside /etc/systemd/system.
    fn inspect(&self, unit: &str, owned: bool) -> io::Result<String> {
        let result = self.ctl(&[
            "show",
            unit,
            "--property=LoadState,FragmentPath,DropInPaths,ActiveState,UnitFileState",
        ])?;
        let field = |name: &str| result.lines().find_map(|l| l.strip_prefix(name));
        let expected = self.dir.join(unit);
        let ok = if owned {
            field("LoadState=") == Some("loaded") && field("FragmentPath=") == expected.to_str()
        } else {
            field("LoadState=") == Some("not-found") && field("ActiveState=") == Some("inactive")
        };
        if !ok || field("DropInPaths=").is_some_and(|v| !v.is_empty()) {
            return Err(io::Error::other(OCCUPIED));
        }
        Ok(result)
    }

    pub fn state(&self) -> io::Result<Option<State>> {
        let Some(job) = self.files()? else {
            return Ok(None);
        };
        self.inspect(SERVICE, true)?;
        let status = self.inspect(NAME, true)?;
        Ok(Some(State {
            job,
            enabled: status.lines().any(|l| l == "UnitFileState=enabled"),
            active: status.lines().any(|l| l == "ActiveState=active"),
        }))
    }

    fn install(&self, job: Job<'static>, new: bool) -> io::Result<()> {
        let service = self.dir.join(SERVICE);
        put(&service, &service_text(job), new)?;
        if new {
            if let Err(e) = put(&self.dir.join(NAME), TIMER_TEXT, true) {
                fs::remove_file(service)?;
                return Err(e);
            }
        }
        let loaded = (|| {
            self.ctl(&["daemon-reload"])?;
            self.inspect(SERVICE, true)?;
            self.inspect(NAME, true)?;
            Ok(())
        })();
        // Neither unit is enabled yet. If the manager rejects them, do not
        // issue disable or stop commands against a possibly foreign unit.
        if loaded.is_err() && new && self.files()? == Some(job) {
            fs::remove_file(self.dir.join(NAME))?;
            fs::remove_file(service)?;
            self.ctl(&["daemon-reload"])?;
        }
        loaded
    }

    fn set(&self, target: Option<State>) -> io::Result<()> {
        let current = self.files()?;
        if let Some(state) = target {
            if current != Some(state.job) {
                self.install(state.job, current.is_none())?;
            }
            self.ctl(&[if state.enabled { "enable" } else { "disable" }, NAME])?;
            self.ctl(&[if state.active { "start" } else { "stop" }, NAME])?;
        } else if current.is_some() {
            self.ctl(&["disable", "--now", NAME])?;
            if self.state()?.is_none_or(|s| s.active || s.enabled) {
                return Err(io::Error::other(ERROR));
            }
            fs::remove_file(self.dir.join(NAME))?;
            fs::remove_file(self.dir.join(SERVICE))?;
            self.ctl(&["daemon-reload"])?;
        }
        if self.state()? != target {
            return Err(io::Error::other(ERROR));
        }
        Ok(())
    }

    pub fn change(&self, old: Option<State>, target: Option<State>) -> io::Result<()> {
        if old == target {
            return Ok(());
        }
        if old.is_none() {
            self.inspect(SERVICE, false)?;
            self.inspect(NAME, false)?;
            for unit in [NAME, SERVICE] {
                if self.dir.join(format!("{unit}.d")).try_exists()? {
                    return Err(io::Error::other(OCCUPIED));
                }
            }
        }
        if let Err(e) = self.set(target) {
            if self.state().ok() != Some(old) && self.set(old).is_err() {
                return Err(io::Error::other(RECOVERY));
            }
            return Err(e);
        }
        Ok(())
    }
}
