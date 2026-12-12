use crate::{controller, preferences, proxy, service, subscription, Locale, ROOT, RUN};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
    time::Duration,
};

pub(crate) fn running() -> bool {
    core_pid().is_some()
}

/// Linux /proc stat field 22 counts clock ticks since boot. The command name
/// is enclosed in parentheses and can itself contain spaces or parentheses.
pub(crate) fn birth(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, tail) = stat.rsplit_once(')')?;
    let mut fields = tail.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

pub(crate) fn core_pid() -> Option<u32> {
    let stamp = fs::read_to_string(Path::new(RUN).join("core.pid")).ok()?;
    let mut fields = stamp.split_whitespace();
    let pid: u32 = fields.next()?.parse().ok()?;
    let expected: u64 = fields.next()?.parse().ok()?;
    if fields.next().is_some() || pid <= 1 || birth(pid)? != expected {
        return None;
    }
    let cmd = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    (cmd.split(|b| *b == 0).next()? == b"/etc/KokoroBox/mihomo").then_some(pid)
}

fn uptime(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string("/proc/uptime").ok()?;
    let elapsed: f64 = stat.split_whitespace().next()?.parse().ok()?;
    // sysconf provides the unit of the start time in /proc/<pid>/stat.
    let frequency = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if frequency <= 0 {
        return None;
    }
    Some((elapsed - birth(pid)? as f64 / frequency as f64).max(0.0) as u64)
}

struct Status {
    live: bool,
    session: &'static str,
    uptime: Option<u64>,
    autostart: Option<bool>,
    configured_mode: String,
    selection: Option<proxy::Selection>,
    version: Option<String>,
    port: u16,
    proxy: Option<(u16, String)>,
    transparent: bool,
    route: &'static str,
    rules: Option<(usize, usize)>,
    sub: Value,
}

impl Status {
    fn read(full: bool) -> io::Result<Self> {
        let local = controller::local()?;
        let port = local["port"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|p| *p != 0)
            .ok_or_else(|| io::Error::other("Invalid proxy port"))?;
        let pid = core_pid();
        let live = pid.is_some();
        let transparent = local["transparent"].as_bool() == Some(true);
        let route = if !live {
            if transparent {
                "pending"
            } else {
                "off"
            }
        } else if transparent || Path::new(RUN).join("host-route").exists() {
            if crate::routes::run("check").is_ok() {
                "active"
            } else {
                "incomplete"
            }
        } else {
            "off"
        };
        let version = if live {
            controller::version(&local, Duration::from_millis(500))
        } else {
            None
        };
        let configured_mode = preferences::configured(&local)?.to_owned();
        let proxy = version.as_ref().and_then(|_| controller::proxy(&local));
        let selection = proxy
            .as_ref()
            .and_then(|(_, mode)| proxy::overview(&local, mode));
        let details = full && version.is_some();
        Ok(Self {
            live,
            session: crate::auth::session_state(),
            uptime: pid.and_then(uptime),
            version,
            port,
            transparent,
            route,
            autostart: if full {
                service::autostart_enabled()
            } else {
                None
            },
            configured_mode,
            proxy,
            selection,
            rules: details
                .then(|| controller::provider_counts(&local))
                .flatten(),
            sub: if full {
                subscription::snapshot()?
            } else {
                crate::metadata::snapshot(Path::new(ROOT))?
            },
        })
    }

    fn route_label(&self) -> &'static str {
        match self.route {
            "pending" => "On next start",
            "active" => "Active",
            "incomplete" => "Incomplete",
            _ => "Off",
        }
    }

    fn session_label(&self) -> &'static str {
        match self.session {
            "saved" => "Session saved",
            "signed_out" => "Signed out",
            "expired" => "Session expired",
            _ => "Unavailable",
        }
    }

    fn write_proxy(&self, l: &Locale, out: &mut impl Write) -> io::Result<()> {
        let mode = match &self.proxy {
            Some((_, mode)) => mode.to_string(),
            None if self.live => l.tr("Unavailable").to_string(),
            None => format!("{} ({})", self.configured_mode, l.tr("On next start")),
        };
        write!(out, "{}  {mode}", l.tr("Proxy mode"))?;
        if let Some(choice) = &self.selection {
            write!(out, " · {} → {}", choice.group, choice.selected)?;
            if let Some(leaf) = choice.node.as_deref().filter(|n| *n != choice.selected) {
                write!(out, " → {leaf}")?;
            }
            if let Some(ms) = choice.delay_ms {
                write!(out, "  {ms} ms")?;
            }
        }
        writeln!(out)
    }

    fn json(&self) -> Value {
        json!({
            "session":{"state":self.session},
            "service": {"running": self.live, "ready": self.version.is_some(),
                        "core": "mihomo", "version": self.version, "uptime_seconds": self.uptime, "autostart": self.autostart},
            "proxy": {"port": self.port, "mode": self.proxy.as_ref().map(|(_, m)| m),
                      "configured_mode": self.configured_mode,
                      "group": self.selection.as_ref().map(|v| &v.group),
                      "selected": self.selection.as_ref().map(|v| &v.selected),
                      "node": self.selection.as_ref().and_then(|v| v.node.as_deref()),
                      "delay_ms": self.selection.as_ref().and_then(|v| v.delay_ms),
                      "transparent": self.transparent, "transparent_state": self.route},
            "rules": self.rules.map(|(ready, total)| json!({"ready": ready, "total": total})),
            "subscription": self.sub
        })
    }
}

fn remote(sub: &Value) -> bool {
    matches!(sub["source"].as_str(), Some("account" | "external"))
}

fn source(sub: &Value) -> &'static str {
    match sub["source"].as_str() {
        Some("account") => "Kokoro account",
        Some("external") => "External link",
        Some("local") => "Local file",
        _ => "None",
    }
}

fn state(sub: &Value) -> &'static str {
    match sub["state"].as_str() {
        Some("active") => "Within limits",
        Some("expired") => "Expired",
        Some("exhausted") => "Quota exhausted",
        _ => "Unknown",
    }
}

pub(crate) fn bytes(n: u64) -> String {
    let mut size = n as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        format!("{n} B")
    } else {
        format!("{size:.1} {unit}")
    }
}

fn usage(sub: &Value, l: &Locale) -> String {
    match (sub["used_bytes"].as_u64(), sub["total_bytes"].as_u64()) {
        (Some(used), Some(0)) => format!("{} / {}", bytes(used), l.tr("Unlimited")),
        (Some(used), Some(limit)) => format!("{} / {}", bytes(used), bytes(limit)),
        _ => l.tr("Unknown").to_owned(),
    }
}

fn timestamp(value: &Value, fallback: &str) -> String {
    let Some(seconds) = value.as_u64().and_then(|n| libc::time_t::try_from(n).ok()) else {
        return fallback.to_owned();
    };
    let mut date = std::mem::MaybeUninit::uninit();
    // gmtime_r initializes date only on success. UTC is unambiguous across SSH hosts.
    let date = unsafe {
        if libc::gmtime_r(&seconds, date.as_mut_ptr()).is_null() {
            return fallback.to_owned();
        }
        date.assume_init()
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        i64::from(date.tm_year) + 1900,
        date.tm_mon + 1,
        date.tm_mday,
        date.tm_hour,
        date.tm_min
    )
}

fn write_overview(out: &mut Vec<u8>, l: &Locale, sub: &Value) -> io::Result<()> {
    let unknown = l.tr("Unknown");
    let kind = l.tr(source(sub));
    writeln!(out, "{}  {kind}", l.tr("Subscription source"))?;
    if remote(sub) {
        for (key, label) in [
            ("plan", "Plan"),
            ("protocol", "Protocol"),
            ("rule_source", "Rule source"),
        ] {
            let value = sub[key].as_str().unwrap_or(l.tr("Default"));
            writeln!(out, "{} {value}", l.tr(label))?;
        }
    }
    let mut row = |key: &str, value: &str| writeln!(out, "{}  {value}", l.tr(key));
    if remote(sub) {
        row("Subscription state", l.tr(state(sub)))?;
        row("Usage", &usage(sub, l))?;
        let expiry = if sub["expires_at"].is_null() && sub["total_bytes"].is_u64() {
            l.tr("No expiry")
        } else {
            unknown
        };
        row("Expires", &timestamp(&sub["expires_at"], expiry))?;
    }
    if let Some(result) = sub["last_result"].as_str() {
        let label = match result {
            "updated" => "Updated",
            "unchanged" => "Unchanged",
            "failed" => "Failed",
            _ => "Unknown",
        };
        let attempted = timestamp(&sub["last_attempt_at"], unknown);
        row("Last sync", &format!("{attempted} ({})", l.tr(label)))?;
        if result == "failed" && !sub["last_success_at"].is_null() {
            row(
                "Last successful sync",
                &timestamp(&sub["last_success_at"], unknown),
            )?;
        }
    }
    let schedule = &sub["schedule"];
    row("Automatic sync", &crate::schedule::label(schedule, l))?;
    if !schedule["next_sync_at"].is_null() {
        row("Next sync", &timestamp(&schedule["next_sync_at"], unknown))?;
    }
    Ok(())
}

pub(crate) fn write_subscription(out: &mut Vec<u8>, l: &Locale, sub: &Value) -> io::Result<()> {
    write_overview(out, l, sub)?;
    if !remote(sub) {
        return Ok(());
    }
    for (key, label) in [
        ("isp", "ISP"),
        ("mode", "Connection mode"),
        ("final_route", "Final route"),
        ("rule_provider_auto_update", "Rule provider updates"),
        ("profile_auto_update", "Advertise a profile update interval"),
        ("profile_update_hours", "Update interval (hours)"),
        ("interval_hours", "Suggested interval (hours)"),
    ] {
        let value = match &sub[key] {
            Value::Bool(b) => l.tr(if *b { "On" } else { "Off" }).to_owned(),
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ if key == "isp" => l.tr("Default").to_owned(),
            _ if key == "interval_hours" => l.tr("None").to_owned(),
            _ => l.tr("Unknown").to_owned(),
        };
        writeln!(out, "{}  {value}", l.tr(label))?;
    }
    Ok(())
}

pub(crate) fn show(l: &Locale, json: bool) -> io::Result<i32> {
    let status = Status::read(true)?;
    let mut out = Vec::new();
    if json {
        writeln!(out, "{}", status.json())?;
    } else {
        let word = if status.live { "running" } else { "stopped" };
        let word = if io::stdout().is_terminal() {
            l.tr(word)
        } else {
            word
        };
        writeln!(out, "{word}")?;
        if status.live {
            let version = status.version.as_deref().unwrap_or(l.tr("Unavailable"));
            writeln!(out, "Mihomo  {version}")?;
            if let Some(s) = status.uptime {
                writeln!(
                    out,
                    "{}  {}d {:02}:{:02}:{:02}",
                    l.tr("Uptime"),
                    s / 86400,
                    s / 3600 % 24,
                    s / 60 % 60,
                    s % 60
                )?;
            }
        }
        writeln!(
            out,
            "{}  {}",
            l.tr("Kokoro account"),
            l.tr(status.session_label())
        )?;
        if status.session != "saved" && status.sub["source"] == "account" {
            writeln!(
                out,
                "{}",
                l.tr("The saved account profile remains available locally. Sign in again to sync.")
            )?;
        }
        writeln!(out, "HTTP/SOCKS  127.0.0.1:{}", status.port)?;
        if let Some(on) = status.autostart {
            writeln!(
                out,
                "{}  {}",
                l.tr("Autostart"),
                l.tr(if on { "On" } else { "Off" })
            )?;
        }
        status.write_proxy(l, &mut out)?;
        let route = l.tr(status.route_label());
        writeln!(out, "{}  {route}", l.tr("Local transparent proxy"))?;
        write_overview(&mut out, l, &status.sub)?;
        if status.live {
            let label = l.tr("Rule sets with rules / total");
            match status.rules {
                Some((ready, total)) => writeln!(out, "{label}  {ready}/{total}"),
                None => writeln!(out, "{label}  {}", l.tr("Unavailable")),
            }?;
        }
    }
    io::stdout().lock().write_all(&out)?;
    Ok(if status.live { 0 } else { 3 })
}

pub(crate) fn summary(l: &Locale) -> io::Result<i32> {
    let status = Status::read(false)?;
    let sub = &status.sub;
    let core = match &status.version {
        Some(v) => format!("{} · Mihomo {v}", l.tr("running")),
        None if status.live => l.tr("Controller unavailable").to_owned(),
        None => l.tr("stopped").to_owned(),
    };
    println!(
        "  {core} · 127.0.0.1:{} · TUN {}",
        status.port,
        l.tr(status.route_label())
    );
    let name = (status.session == "saved")
        .then(crate::auth::cached_name)
        .flatten();
    println!(
        "  {}  {}",
        l.tr("Kokoro account"),
        name.as_deref().unwrap_or(l.tr(status.session_label()))
    );
    print!("  ");
    status.write_proxy(l, &mut io::stdout().lock())?;
    if remote(sub) {
        let plan = sub["plan"].as_str().unwrap_or(l.tr(source(sub)));
        let protocol = sub["protocol"].as_str().unwrap_or(l.tr("Default"));
        println!("  {plan} · {protocol} · {}", l.tr(state(sub)));
        let mut details = Vec::new();
        if sub["used_bytes"].is_u64() {
            details.push(format!("{}  {}", l.tr("Usage"), usage(sub, l)));
        }
        if !sub["expires_at"].is_null() {
            let expiry = timestamp(&sub["expires_at"], l.tr("Unknown"));
            details.push(format!("{}  {expiry}", l.tr("Expires")));
        }
        if !details.is_empty() {
            println!("  {}", details.join(" · "));
        }
        if sub["last_result"] == "failed" {
            println!("  {}  {}", l.tr("Last sync"), l.tr("Failed"));
        }
    } else {
        println!("  {}  {}", l.tr("Subscription source"), l.tr(source(sub)));
    }
    Ok(0)
}

// A missing measurement is different from an expired subscription. Local profiles
// have no quota, and a disabled transparent proxy does not need a TUN device.
fn subscription_ok(sub: &Value) -> Option<bool> {
    match sub["source"].as_str() {
        Some("local") => Some(true),
        Some("account" | "external") => match sub["state"].as_str() {
            Some("active") => Some(true),
            Some("expired" | "exhausted") => Some(false),
            _ => None,
        },
        _ => Some(false),
    }
}

pub(crate) fn doctor(l: &Locale, json: bool) -> io::Result<i32> {
    let status = Status::read(true)?;
    let local = (Ipv4Addr::LOCALHOST, status.port).into();
    let listening = status
        .proxy
        .as_ref()
        .is_some_and(|(port, _)| *port == status.port)
        && TcpStream::connect_timeout(&local, Duration::from_millis(500)).is_ok();
    let sub = &status.sub;
    let checks = [
        (
            "session",
            "Account sync access",
            (sub["source"] == "account").then_some(status.session == "saved"),
        ),
        ("core", "Mihomo", Some(status.live)),
        ("controller", "Controller", Some(status.version.is_some())),
        ("subscription", "Subscription", subscription_ok(sub)),
        ("proxy", "HTTP/SOCKS", Some(listening)),
        (
            "rules",
            "Rule providers",
            Some(status.rules.is_some_and(|(n, total)| n == total)),
        ),
        (
            "transparent",
            "Local transparent proxy",
            Some(matches!(
                (status.transparent, status.route),
                (true, "active") | (false, "off")
            )),
        ),
        (
            "sync",
            "Last sync",
            sub["last_result"].as_str().map(|result| result != "failed"),
        ),
    ];
    let healthy = !checks.iter().any(|(_, _, ok)| *ok == Some(false));
    let mut fixes = Vec::new();
    match sub["source"].as_str() {
        Some("none") if status.session == "saved" => {
            fixes.push(("select", "Run kokorobox select to choose a subscription."))
        }
        Some("none") => fixes.push(("setup", "Run kokorobox login or kokorobox subscribe first.")),
        Some("account") if status.session == "unavailable" => fixes.push((
            "reauthenticate",
            "Kokoro rejected the session. Run kokorobox logout and kokorobox login.",
        )),
        Some("account") if status.session != "saved" => fixes.push((
            "login",
            "Sign in with kokorobox login to refresh this account profile.",
        )),
        _ => (),
    }
    match sub["state"].as_str() {
        Some("expired") => {
            fixes.push(("renew", "Renew your subscription, then run kokorobox sync."))
        }
        Some("exhausted") => fixes.push((
            "quota",
            "Check the quota reset date or change plans with kokorobox select.",
        )),
        _ if sub["last_result"] == "failed" && fixes.is_empty() => {
            fixes.push(("sync", "Check your subscription and run kokorobox sync."))
        }
        _ => (),
    }
    if !status.live {
        if sub["source"] != "none" {
            fixes.push(("start", "Run kokorobox start to start Mihomo."));
        }
    } else if status.version.is_none() {
        fixes.push(("controller","Controller unavailable. Check kokorobox logs and the controller port before restarting."));
    } else {
        if !listening {
            fixes.push((
                "listener",
                "Check the mixed port for conflicts, then run kokorobox restart.",
            ));
        }
        if !status.rules.is_some_and(|(n, total)| n == total) {
            fixes.push((
                "rules",
                "Inspect kokorobox rules providers and run kokorobox rules refresh.",
            ));
        }
    }
    if status.route == "incomplete" {
        fixes.push((
            "transparent",
            "Check /dev/net/tun and nftables. Run kokorobox transparent off to disable capture.",
        ));
    }
    let mut out = Vec::new();
    if json {
        let mut results = json!({});
        for (name, _, ok) in checks {
            results[name] = json!(ok);
        }
        writeln!(
            out,
            "{}",
            json!({"healthy":healthy, "checks":results, "actions":fixes.iter().map(|item|item.0).collect::<Vec<_>>(), "subscription_state":sub["state"]})
        )?;
    } else {
        for (name, label, ok) in checks {
            let marker = match ok {
                Some(true) => "[OK]",
                Some(false) => "[!!]",
                None => "[--]",
            };
            write!(out, "{marker} {}", l.tr(label))?;
            if name == "subscription" {
                let detail = if remote(sub) { state(sub) } else { source(sub) };
                write!(out, "  {}", l.tr(detail))?;
            } else if name == "transparent" {
                write!(out, "  {}", l.tr(status.route_label()))?;
            }
            writeln!(out)?;
        }
        for (_, hint) in fixes {
            writeln!(out, "{}", l.tr(hint))?;
        }
    }
    io::stdout().lock().write_all(&out)?;
    Ok(i32::from(!healthy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_quota_is_neither_unlimited_nor_expired() {
        let l = Locale {
            code: "en",
            messages: json!({}),
        };
        let mut sub = json!({"source":"external","state":"unknown"});
        assert_eq!(subscription_ok(&sub), None);
        assert_eq!(usage(&sub, &l), "Unknown");
        sub["state"] = json!("active");
        sub["used_bytes"] = json!(1_073_741_824);
        sub["total_bytes"] = json!(0);
        assert_eq!(subscription_ok(&sub), Some(true));
        assert_eq!(usage(&sub, &l), "1.0 GiB / Unlimited");
        for state in ["exhausted", "expired"] {
            sub["state"] = json!(state);
            assert_eq!(subscription_ok(&sub), Some(false));
        }
    }

    #[test]
    fn requested_and_effective_intervals_are_distinct() {
        let l = Locale {
            code: "en",
            messages: json!({}),
        };
        let sub = json!({"source":"account","profile_update_hours":12,"interval_hours":24,
                         "schedule":{"mode":"fixed","interval_hours":6,"next_sync_at":86400}});
        let mut out = Vec::new();
        write_subscription(&mut out, &l, &sub).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Update interval (hours)  12"));
        assert!(text.contains("Suggested interval (hours)  24"));
        assert!(text.contains("Automatic sync  Every 6 h"));
        assert!(text.contains("Next sync  1970-01-02 00:00 UTC"));
        assert!(text.contains("Expires  Unknown"));
    }
}
