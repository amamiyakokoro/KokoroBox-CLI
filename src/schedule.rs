//! Own only tagged root cron jobs and the two managed systemd sync units.
mod timer;

use crate::{metadata, Locale, ROOT, RUN};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Seek, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use timer::{State as TimerState, Timer};

const HOURLY: &str = "0 * * * * ";
const DIRECT: &str = "/usr/local/bin/kokorobox sync # kokorobox-sync";
const TICK: &str = "/usr/local/bin/kokorobox auto-sync run ";
const OLD_TICK: &str = "python3 /etc/KokoroBox/schedule.py run ";
const TAG: &str = " # kokorobox-sync";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Job<'a> {
    Direct(&'a str),
    Fixed(u16),
    Follow,
}

impl Job<'_> {
    fn line(self) -> String {
        match self {
            Self::Direct(when) => format!("{when}{DIRECT}"),
            Self::Fixed(hours) => format!("{HOURLY}{TICK}--hours {hours}{TAG}"),
            Self::Follow => format!("{HOURLY}{TICK}--follow{TAG}"),
        }
    }

    fn parse(line: &str) -> Option<Job<'_>> {
        let (when, cmd) = split_job(line)?;
        if cmd == DIRECT {
            return Some(Job::Direct(when));
        }
        if when != HOURLY {
            return None;
        }
        let args = cmd
            .strip_prefix(TICK)
            .or_else(|| cmd.strip_prefix(OLD_TICK))?
            .strip_suffix(TAG)?;
        Job::parse_args(args)
    }

    fn parse_args(args: &str) -> Option<Self> {
        if args == "--follow" {
            return Some(Job::Follow);
        }
        let raw = args.strip_prefix("--hours ")?;
        let hours = raw.parse::<u16>().ok()?;
        (raw == hours.to_string() && (1..=720).contains(&hours)).then_some(Job::Fixed(hours))
    }
}

// Preserve the exact schedule including tabs when migrating ShellCrash jobs.
fn split_job(line: &str) -> Option<(&str, &str)> {
    let mut rest = line;
    let fields = if line.starts_with('@') { 1 } else { 5 };
    for _ in 0..fields {
        let (field, tail) = rest.split_at(rest.find([' ', '\t'])?);
        if field.is_empty()
            || !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"*/,-~@".contains(&b))
        {
            return None;
        }
        rest = tail.trim_start_matches([' ', '\t']);
    }
    Some((&line[..line.len() - rest.len()], rest))
}

fn legacy_task(line: &str) -> Option<(&str, &str)> {
    let (when, cmd) = split_job(line)?;
    let mut words = cmd.split_ascii_whitespace();
    if words.next()? != "/etc/KokoroBox/task/task.sh" {
        return None;
    }
    let id = words.next()?;
    id.bytes().all(|b| b.is_ascii_digit()).then_some((when, id))
}

fn migrate(root: &Path, old: &str, legacy: bool) -> io::Result<Vec<String>> {
    let mut lines = Vec::new();
    for line in old.lines() {
        let mut job = Job::parse(line);
        if legacy {
            if let Some((when, id)) = legacy_task(line) {
                if !matches!(id, "104" | "105") {
                    continue;
                }
                job = Some(Job::Direct(when));
            } else if line
                .strip_prefix("* * * * * /bin/sh /etc/KokoroBox/starts/start_legacy_wd.sh ")
                .is_some_and(|args| {
                    matches!(
                        args.split_ascii_whitespace().next(),
                        Some("kokorobox" | "bot_tg")
                    )
                })
            {
                continue;
            }
        }
        if let Some(job) = job {
            let converted = job.line();
            if !lines.contains(&converted) {
                lines.push(converted);
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    if legacy {
        // Jobs kept by the old service may not be loaded while it is stopped.
        for name in ["cron", "running"] {
            let path = root.join("configs/task").join(name);
            if path.is_file() {
                for (when, id) in fs::read_to_string(path)?.lines().filter_map(legacy_task) {
                    let line = Job::Direct(when).line();
                    if matches!(id, "104" | "105") && !lines.contains(&line) {
                        lines.push(line);
                    }
                }
            }
        }
    }
    Ok(lines)
}

fn hour_start(stamp: u64) -> u64 {
    // Cron uses local time, which may have a fractional-hour UTC offset.
    let Ok(raw) = libc::time_t::try_from(stamp) else {
        return stamp;
    };
    let mut local = std::mem::MaybeUninit::uninit();
    // localtime_r initializes the output only on success.
    let time = unsafe {
        if libc::localtime_r(&raw, local.as_mut_ptr()).is_null() {
            return stamp;
        }
        local.assume_init()
    };
    stamp.saturating_sub((time.tm_min * 60 + time.tm_sec) as u64)
}

fn timing(root: &Path, job: Job, now: u64) -> io::Result<Option<(u64, u64)>> {
    let store = root.join("yamls/.kokoro");
    let mut record = metadata::read(&store.join("sync.json"))
        .map_err(|_| io::Error::other("Invalid sync history."))?;
    // A profile may have been published before its new sync record was saved.
    if !record["generation"].is_null()
        && record["generation"] != json!(fs::read_link(store.join("current")).ok())
    {
        record = Value::Null;
    }
    let hours = match job {
        Job::Fixed(n) => u64::from(n),
        Job::Follow => match record["interval_hours"].as_u64() {
            Some(n @ 1..=720) => n,
            _ => return Ok(None),
        },
        Job::Direct(_) => return Ok(None),
    };
    let due = match record["last_success_at"].as_u64() {
        Some(t) if t > 0 && t <= now => hour_start(t) + hours * 3600,
        _ => 0,
    };
    Ok(Some((hours, due)))
}

fn state(root: &Path, jobs: &[Job], now: u64) -> io::Result<Value> {
    let next = hour_start(now) + 3600;
    let (mode, interval, at) = match jobs {
        [] => ("off", None, None),
        [Job::Direct(HOURLY)] => ("fixed", Some(1), Some(next)),
        [job @ (Job::Fixed(_) | Job::Follow)] => {
            let mode = if *job == Job::Follow {
                "follow"
            } else {
                "fixed"
            };
            let due = timing(root, *job, now)?;
            (mode, due.map(|(h, _)| h), due.map(|(_, t)| next.max(t)))
        }
        _ => ("legacy", None, None),
    };
    Ok(
        json!({"enabled": !jobs.is_empty(), "mode": mode, "interval_hours": interval, "next_sync_at": at}),
    )
}

pub(crate) fn label(schedule: &Value, l: &Locale) -> String {
    if schedule["backend"] == "systemd" && schedule["enabled"] == false {
        return l.tr("Inactive systemd timer.").to_owned();
    }
    let hours = schedule["interval_hours"].as_u64();
    let text = match schedule["mode"].as_str() {
        Some("fixed") => "Every {hours} h",
        Some("follow") if hours.is_none() => "Paused until a subscription interval is available.",
        Some("follow") => "Follow subscription (every {hours} h)",
        Some("legacy") => "Custom cron",
        Some("off") => "Off",
        _ => "Unavailable",
    };
    let text = l
        .tr(text)
        .replace("{hours}", &hours.unwrap_or_default().to_string());
    if let Some(backend) = schedule["backend"].as_str() {
        format!("{text} ({backend})")
    } else {
        text
    }
}

fn ready(root: &Path, jobs: &[Job], expected: Option<Job>, now: u64) -> io::Result<bool> {
    for job in jobs {
        // Ignore ticks queued before a policy change or disabling automatic sync.
        if !matches!(job, Job::Direct(_))
            && expected.is_none_or(|e| e == *job)
            && timing(root, *job, now)?.is_some_and(|(_, due)| now >= due)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_cron(bin: &str) -> io::Result<Option<String>> {
    let result = match Command::new(bin).arg("-l").env("LC_ALL", "C").output() {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let error = || io::Error::other("Unable to read crontab.");
    if result.status.success() {
        String::from_utf8(result.stdout)
            .map(Some)
            .map_err(|_| error())
    } else if result.status.code() == Some(1)
        && String::from_utf8_lossy(&result.stderr).trim() == "no crontab for root"
    {
        Ok(Some(String::new()))
    } else {
        Err(error())
    }
}

fn write_cron(bin: &str, old: &str, lines: &[String]) -> io::Result<()> {
    if old.lines().eq(lines.iter().map(String::as_str)) {
        return Ok(());
    }
    // Complete the replacement before invoking crontab so a short write cannot
    // install only a prefix of the user's existing jobs.
    let mut input = tempfile::tempfile()?;
    for line in lines {
        writeln!(input, "{line}")?;
    }
    input.rewind()?;
    if !Command::new(bin).arg("-").stdin(input).status()?.success() {
        return Err(io::Error::other("Unable to write crontab."));
    }
    Ok(())
}

fn locked() -> io::Result<(File, Option<String>, u64)> {
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(Path::new(RUN).join("schedule.lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let old = read_cron("crontab")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Ok((lock, old, now))
}

fn jobs(old: &str) -> Vec<Job<'_>> {
    old.lines().filter_map(Job::parse).collect()
}

fn manager() -> Timer<'static> {
    Timer {
        dir: Path::new("/etc/systemd/system"),
        bin: "systemctl",
    }
}

fn summary(root: &Path, old: &str, timer: Option<TimerState>, now: u64) -> io::Result<Value> {
    if let Some(timer) = timer {
        let mut data = state(root, &[timer.job], now)?;
        data["backend"] = json!("systemd");
        if !timer.running() {
            data["enabled"] = json!(false);
            data["next_sync_at"] = Value::Null;
        }
        return Ok(data);
    }
    let mut data = state(root, &jobs(old), now)?;
    data["backend"] = if data["enabled"] == true {
        json!("cron")
    } else {
        Value::Null
    };
    Ok(data)
}

pub(crate) fn snapshot() -> io::Result<Value> {
    let (_lock, old, now) = locked()?;
    summary(
        Path::new(ROOT),
        &old.unwrap_or_default(),
        manager().state()?,
        now,
    )
}

fn policy(hours: Option<u16>, follow: bool) -> io::Result<Option<Job<'static>>> {
    match (hours, follow) {
        (Some(h @ 1..=720), false) => Ok(Some(Job::Fixed(h))),
        (None, true) => Ok(Some(Job::Follow)),
        (None, false) => Ok(None),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose an interval of 1 to 720 hours.",
        )),
    }
}

fn replace(old: &str, target: Option<Job>) -> Vec<String> {
    let mut lines: Vec<_> = old
        .lines()
        .filter(|s| Job::parse(s).is_none())
        .map(str::to_owned)
        .collect();
    if let Some(new) = target {
        lines.push(new.line());
    }
    lines
}

// The schedule lock serializes the entire switch, including a tick already
// queued by either backend. A broken crontab write must not leave a timer
// active alongside the old jobs.
fn switch(
    timer: &Timer,
    bin: &str,
    old: &str,
    desired: Option<Job<'static>>,
    systemd: bool,
) -> io::Result<()> {
    let previous = timer.state()?;
    let target = if systemd {
        desired.map(TimerState::new)
    } else {
        None
    };
    let lines = replace(old, if systemd { None } else { desired });
    timer.change(previous, target)?;
    if old.lines().eq(lines.iter().map(String::as_str)) {
        return Ok(());
    }
    let verify = || -> io::Result<()> {
        write_cron(bin, old, &lines)?;
        let current = read_cron(bin)?.unwrap_or_default();
        if !current.lines().eq(lines.iter().map(String::as_str)) {
            return Err(io::Error::other("Unable to write crontab."));
        }
        Ok(())
    };
    if let Err(e) = verify() {
        // A crontab install is atomic. Roll it back only when it contains
        // the exact replacement, to preserve edits made outside the CLI.
        let undo = || -> io::Result<()> {
            let current = read_cron(bin)?.unwrap_or_default();
            if current.lines().eq(old.lines()) {
                return Ok(());
            }
            if !current.lines().eq(lines.iter().map(String::as_str)) {
                return Err(io::Error::other("Unable to write crontab."));
            }
            write_cron(
                bin,
                &current,
                &old.lines().map(str::to_owned).collect::<Vec<_>>(),
            )
        };
        let restored_cron = undo();
        let restored_timer = timer.change(target, previous);
        if restored_cron.is_err() || restored_timer.is_err() {
            return Err(io::Error::other(
                "Automatic sync rollback failed. Check kokorobox-sync.timer and crontab.",
            ));
        }
        return Err(e);
    }
    Ok(())
}

fn tick_due(
    root: &Path,
    old: &str,
    timer: Option<TimerState>,
    expected: Option<Job>,
    systemd: bool,
    now: u64,
) -> io::Result<bool> {
    match (systemd, timer) {
        (true, Some(t)) if t.running() && expected == Some(t.job) => {
            ready(root, &[t.job], expected, now)
        }
        (false, None) => ready(root, &jobs(old), expected, now),
        _ => Ok(false),
    }
}

pub(crate) fn run(
    l: &Locale,
    op: &str,
    hours: Option<u16>,
    follow: bool,
    json: bool,
    systemd: bool,
) -> io::Result<i32> {
    let root = Path::new(ROOT);
    let target = policy(hours, follow)?;
    let (lock, cron, now) = locked()?;
    if op == "on" && systemd && !Path::new("/run/systemd/system").is_dir() {
        return Err(io::Error::other(
            "The systemd scheduler requires a running systemd manager.",
        ));
    }
    if cron.is_none() && op == "on" && !systemd {
        return Err(io::Error::other("Install cron to enable automatic sync."));
    }
    let installed = cron.is_some();
    let old = cron.unwrap_or_default();
    match op {
        "show" => {
            let entries = jobs(&old);
            let data = summary(root, &old, manager().state()?, now)?;
            if json {
                println!("{data}");
            } else if data["mode"] == "legacy"
                || (data["backend"] == "cron" && matches!(entries.as_slice(), [Job::Direct(_)]))
            {
                for job in entries {
                    let when = if let Job::Direct(s) = job { s } else { HOURLY };
                    println!("{}", when.trim());
                }
            } else {
                println!("{}", label(&data, l));
            }
        }
        "run" => {
            if !tick_due(root, &old, manager().state()?, target, systemd, now)? {
                return Ok(0);
            }
            // Skip a duplicate tick that would otherwise wait and sync twice.
            let tick = OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(Path::new(RUN).join("schedule-run.lock"))?;
            if let Err(e) = fs2::FileExt::try_lock_exclusive(&tick) {
                return if e.kind() == io::ErrorKind::WouldBlock {
                    Ok(0)
                } else {
                    Err(e)
                };
            }
            // Release before taking a subscription lock or waiting on network I/O.
            drop(lock);
            return Ok(Command::new("/usr/local/bin/kokorobox")
                .arg("sync")
                .status()?
                .code()
                .unwrap_or(1));
        }
        "migrate" | "upgrade" => {
            if installed {
                write_cron("crontab", &old, &migrate(root, &old, op == "migrate")?)?;
            }
        }
        "on" | "off" => {
            let desired = (op == "on").then_some(target.unwrap_or(Job::Fixed(1)));
            switch(&manager(), "crontab", &old, desired, systemd)?;
        }
        _ => return Ok(2),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const OTHERS: &str = "SHELL=/bin/bash\n@daily /bin/echo hello\n0 * * * * /bin/other # kokorobox-sync\n# 0 * * * * /usr/local/bin/kokorobox sync # kokorobox-sync\n";
    const STAMP: u64 = 1_750_000_000;

    #[test]
    fn hourly_and_off_preserve_unrelated_jobs_and_are_idempotent() {
        let target = Some(Job::Direct(HOURLY));
        let updated = replace(OTHERS, target);
        let cron = updated.join("\n") + "\n";
        assert_eq!(cron, format!("{OTHERS}{HOURLY}{DIRECT}\n"));
        assert_eq!(replace(&cron, target), updated);
        assert_eq!(
            state(Path::new("."), &jobs(&cron), STAMP).unwrap(),
            json!({"enabled":true,"mode":"fixed","interval_hours":1,"next_sync_at":hour_start(STAMP)+3600})
        );
        assert_eq!(replace(&cron, None).join("\n") + "\n", OTHERS);
        assert_eq!(replace(&cron, None), replace(OTHERS, None));
        assert_eq!(
            state(Path::new("."), &jobs(OTHERS), STAMP).unwrap()["enabled"],
            false
        );
    }

    #[test]
    fn invalid_intervals_are_rejected() {
        assert!(policy(Some(0), false).is_err());
        assert!(policy(Some(721), false).is_err());
        assert!(policy(Some(12), true).is_err());
    }

    #[test]
    fn fixed_interval_observes_local_hour_and_ignores_stale_ticks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let now = hour_start(STAMP);
        let store = root.join("yamls/.kokoro");
        fs::create_dir_all(&store).unwrap();
        fs::write(
            store.join("sync.json"),
            json!({"last_success_at":now-719*3600+10, "interval_hours":1}).to_string(),
        )
        .unwrap();
        let job = Job::Fixed(720);
        assert_eq!(
            state(root, &[job], now).unwrap()["next_sync_at"],
            now + 3600
        );
        assert!(!ready(root, &[job], Some(job), now).unwrap());
        assert!(ready(root, &[job], Some(job), now + 3600).unwrap());
        assert!(!ready(root, &[Job::Follow], Some(job), now + 3600).unwrap());
        assert!(!ready(root, &[], Some(job), now + 3600).unwrap());
    }

    #[test]
    fn follow_consults_latest_interval_only_for_active_generation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let store = root.join("yamls/.kokoro");
        fs::create_dir_all(&store).unwrap();
        let now = hour_start(STAMP);
        let set = |interval: Value| {
            fs::write(store.join("sync.json"), json!({"generation":"profile-new","last_success_at":now-3600,"interval_hours":interval}).to_string()).unwrap();
        };
        let entries = &[Job::Follow];
        assert_eq!(
            state(root, entries, now).unwrap()["next_sync_at"],
            Value::Null
        );
        set(json!(24));
        symlink("profile-old", store.join("current")).unwrap();
        assert!(!ready(root, entries, None, now).unwrap());
        assert_eq!(
            state(root, entries, now).unwrap()["next_sync_at"],
            Value::Null
        );
        fs::remove_file(store.join("current")).unwrap();
        symlink("profile-new", store.join("current")).unwrap();
        assert_eq!(
            state(root, entries, now).unwrap(),
            json!({"enabled":true,"mode":"follow","interval_hours":24,"next_sync_at": now+23*3600})
        );
        assert!(!ready(root, entries, None, now).unwrap());
        set(json!(1));
        assert!(ready(root, entries, Some(Job::Follow), now).unwrap());
        for interval in [Value::Null, json!(0), json!(true), json!(721), json!("24")] {
            set(interval);
            assert!(!ready(root, entries, None, now).unwrap());
            assert_eq!(
                state(root, entries, now).unwrap()["interval_hours"],
                Value::Null
            );
        }
    }

    #[test]
    fn migration_preserves_existing_and_stored_times_only_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let tasks = root.join("configs/task");
        fs::create_dir_all(&tasks).unwrap();
        let legacy = "30\t4 * * * /etc/KokoroBox/task/task.sh 104\n";
        let old = format!("{OTHERS}{legacy}* * * * * /bin/sh /etc/KokoroBox/starts/start_legacy_wd.sh bot_tg\n@daily /etc/KokoroBox/task/task.sh 102\n");
        fs::write(
            tasks.join("running"),
            format!("{legacy}@daily /etc/KokoroBox/task/task.sh 105\n"),
        )
        .unwrap();
        let updated = migrate(root, &old, true).unwrap().join("\n") + "\n";
        assert_eq!(
            updated,
            format!("{OTHERS}30\t4 * * * {DIRECT}\n@daily {DIRECT}\n")
        );
        assert_eq!(
            migrate(root, &updated, true).unwrap().join("\n") + "\n",
            updated
        );
        assert_eq!(
            state(root, &jobs(&updated), STAMP).unwrap()["mode"],
            "legacy"
        );
        assert_eq!(replace(&updated, None).join("\n") + "\n", OTHERS);
        assert_eq!(
            migrate(root, OTHERS, false).unwrap().join("\n") + "\n",
            OTHERS
        );
    }

    #[test]
    fn upgrade_preserves_python_policies_without_duplicating_jobs() {
        for job in [Job::Follow, Job::Fixed(24)] {
            let old = job.line().replace(TICK, OLD_TICK);
            let duplicate = format!("{old}\n{}\n", job.line());
            assert_eq!(jobs(&old), vec![job]);
            assert_eq!(
                migrate(Path::new("."), &duplicate, false).unwrap(),
                vec![job.line()]
            );
            assert!(replace(&old, None).is_empty());
        }
    }

    #[test]
    fn missing_cron_empty_crontab_and_permission_denied_are_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("fake-crontab");
        let path = bin.to_str().unwrap();
        assert_eq!(read_cron(path).unwrap(), None);
        fs::write(&bin, "#!/bin/sh\necho 'no crontab for root' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read_cron(path).unwrap(), Some(String::new()));
        fs::write(&bin, "#!/bin/sh\necho denied >&2\nexit 1\n").unwrap();
        assert!(read_cron(path).is_err());
        assert!(write_cron(path, "", &[Job::Follow.line()]).is_err());
        write_cron(path, OTHERS, &replace(OTHERS, None)).unwrap();
    }

    #[test]
    fn timer_timing_and_stale_ticks_use_backend_policy_and_local_clock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fixed = TimerState::new(Job::Fixed(12));
        let disabled = TimerState {
            active: false,
            ..fixed
        };
        let old = Job::Fixed(12).line();
        let now = hour_start(STAMP);
        assert!(tick_due(root, "", Some(fixed), Some(Job::Fixed(12)), true, now).unwrap());
        assert!(!tick_due(root, "", Some(fixed), Some(Job::Fixed(2)), true, now).unwrap());
        assert!(!tick_due(root, "", Some(disabled), Some(Job::Fixed(12)), true, now).unwrap());
        assert!(!tick_due(root, &old, Some(fixed), Some(Job::Fixed(12)), false, now).unwrap());
        assert!(!tick_due(root, &old, None, Some(Job::Fixed(12)), true, now).unwrap());
        assert!(tick_due(root, &old, None, Some(Job::Fixed(12)), false, now).unwrap());
        assert_eq!(
            summary(root, "", Some(disabled), now).unwrap()["next_sync_at"],
            Value::Null
        );
        assert_eq!(summary(root, &old, None, now).unwrap()["backend"], "cron");
        let follow = TimerState::new(Job::Follow);
        assert!(!tick_due(root, "", Some(follow), Some(Job::Follow), true, now).unwrap());
        let path = root.join("yamls/.kokoro");
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("sync.json"),
            json!({"interval_hours":2,"last_success_at":now-3555}).to_string(),
        )
        .unwrap();
        let data = summary(root, "", Some(follow), now).unwrap();
        assert_eq!(data["backend"], "systemd");
        assert_eq!(data["next_sync_at"], now + 3600);
        assert!(tick_due(root, "", Some(follow), Some(Job::Follow), true, now + 3600).unwrap());
    }

    #[test]
    fn timer_switch_rolls_back_on_failed_commands_and_keeps_foreign_units() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let systemctl = root.join("systemctl");
        let cron = root.join("crontab");
        fs::write(
            &systemctl,
            r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
cd "$dir"
if [ -f "fail-$1" ]; then rm "fail-$1"; exit 1; fi
case "$1" in
show)
    if [ ! -e "$2" ]; then
        printf 'LoadState=not-found\nActiveState=inactive\n'
        exit 4
    fi
    echo LoadState=loaded
    echo "FragmentPath=$dir/$2"
    if [ -f active ]; then echo ActiveState=active; else echo ActiveState=inactive; fi
    if [ -f enabled ]; then echo UnitFileState=enabled; else echo UnitFileState=disabled; fi
    ;;
daemon-reload) ;;
enable) touch enabled ;;
disable) rm -f enabled; if [ "$2" = --now ]; then rm -f active; fi ;;
start) touch active ;;
stop) rm -f active ;;
*) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::write(
            &cron,
            r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "$1" in
-l) cat jobs ;;
-)
    if [ -e fail-write ]; then rm fail-write; exit 1; fi
    cat > jobs
    if [ -e fail-after-write ]; then rm fail-after-write; exit 1; fi
    ;;
*) exit 2 ;;
esac
"#,
        )
        .unwrap();
        for name in [&systemctl, &cron] {
            fs::set_permissions(name, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let bin = cron.to_str().unwrap();
        let timer = Timer {
            dir: root,
            bin: systemctl.to_str().unwrap(),
        };
        let old = format!("{OTHERS}{}\n", Job::Fixed(24).line());
        fs::write(root.join("jobs"), &old).unwrap();
        let follow = Some(Job::Follow);
        for failure in ["daemon-reload", "start", "enable", "write", "after-write"] {
            fs::write(root.join(format!("fail-{failure}")), "").unwrap();
            assert!(switch(&timer, bin, &old, follow, true).is_err());
            assert_eq!(read_cron(bin).unwrap().unwrap(), old);
            assert_eq!(timer.state().unwrap(), None);
            assert!(!root.join("active").exists() && !root.join("enabled").exists());
        }
        switch(&timer, bin, &old, follow, true).unwrap();
        assert_eq!(read_cron(bin).unwrap().unwrap(), OTHERS);
        assert_eq!(timer.state().unwrap(), Some(TimerState::new(Job::Follow)));
        let desired = Some(Job::Fixed(720));
        switch(&timer, bin, OTHERS, desired, true).unwrap();
        assert_eq!(
            timer.state().unwrap(),
            Some(TimerState::new(Job::Fixed(720)))
        );
        for failure in ["disable", "write"] {
            fs::write(root.join(format!("fail-{failure}")), "").unwrap();
            assert!(switch(&timer, bin, OTHERS, desired, false).is_err());
            assert_eq!(read_cron(bin).unwrap().unwrap(), OTHERS);
            assert_eq!(
                timer.state().unwrap(),
                Some(TimerState::new(Job::Fixed(720)))
            );
        }
        switch(&timer, bin, OTHERS, desired, false).unwrap();
        assert_eq!(timer.state().unwrap(), None);
        let current = read_cron(bin).unwrap().unwrap();
        assert_eq!(jobs(&current), vec![Job::Fixed(720)]);
        switch(&timer, bin, &current, None, false).unwrap();
        assert_eq!(read_cron(bin).unwrap().unwrap(), OTHERS);
        let file = root.join("kokorobox-sync.service");
        fs::write(&file, "foreign").unwrap();
        assert!(switch(&timer, bin, OTHERS, desired, true).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "foreign");
    }
}
