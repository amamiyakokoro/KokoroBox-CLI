//! Access the local mixed proxy as an ordinary user. Never expose the controller,
//! credentials or a subscription to a non-privileged invocation.
use crate::{controller, status, Locale};
use clap::ArgMatches;
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, IsTerminal, Write},
    net::Ipv4Addr,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::Path,
    process::Command,
};

const PUBLIC: &str = "/run/kokorobox-proxy.json";
const BYPASS: &str = "localhost,.localhost,127.0.0.1,127.0.0.0/8,::1";
const UNAVAILABLE: &str = "Cannot verify the local proxy. Run sudo kokorobox doctor.";

fn invalid() -> io::Error {
    io::Error::other(UNAVAILABLE)
}

fn port(value: &Value) -> io::Result<u16> {
    value["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| *p != 0)
        .ok_or_else(invalid)
}

// Called by the service hooks with the route lock held. The directory containing
// actual runtime data stays private, even for users in the service group.
pub(crate) fn publish() -> io::Result<()> {
    let pid = status::core_pid().ok_or_else(invalid)?;
    let birth = status::birth(pid).ok_or_else(invalid)?;
    let local = controller::local()?;
    let authenticated = match local.get("authentication") {
        None => false,
        Some(v) => !v.as_str().ok_or_else(invalid)?.is_empty(),
    };
    let public =
        json!({"pid":pid,"birth":birth,"port":port(&local)?,"authenticated":authenticated});
    let mut tmp = tempfile::NamedTempFile::new_in("/run")?;
    serde_json::to_writer(&mut tmp, &public)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    tmp.persist(PUBLIC)?;
    Ok(())
}

pub(crate) fn clear() {
    let _ = fs::remove_file(PUBLIC);
}

struct Endpoint {
    port: u16,
    authenticated: bool,
    listening: bool,
}

// A live Mihomo process alone doesn't guarantee it secured the mixed port.
// Check the IPv4 listener address, TCP_LISTEN state and socket owner.
fn listening(table: impl BufRead, port: u16) -> io::Result<bool> {
    let ip = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
    let addr = format!("{ip:08X}:{port:04X}");
    for line in table.lines() {
        let line = line?;
        let mut fields = line.split_whitespace();
        if fields.nth(1) == Some(&addr) && fields.nth(1) == Some("0A") {
            return Ok(fields.nth(3) == Some("0"));
        }
    }
    Ok(false)
}

fn endpoint() -> io::Result<Option<Endpoint>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(PUBLIC)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    let info = file.metadata()?;
    if !info.is_file() || info.uid() != 0 || info.mode() & 0o022 != 0 || info.len() > 1024 {
        return Err(invalid());
    }
    let data: Value = serde_json::from_reader(file).map_err(|_| invalid())?;
    let pid = data["pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 1)
        .ok_or_else(invalid)?;
    let birth = data["birth"].as_u64().ok_or_else(invalid)?;
    // A stale record must never redirect requests after a crash or PID reuse.
    if status::birth(pid) != Some(birth)
        || !fs::metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == 0)
    {
        return Ok(None);
    }
    let port = port(&data)?;
    let listening = listening(
        BufReader::new(File::open("/proc/net/tcp").map_err(|_| invalid())?),
        port,
    )?;
    Ok(Some(Endpoint {
        port,
        authenticated: data["authenticated"].as_bool().ok_or_else(invalid)?,
        listening,
    }))
}

pub(crate) fn status(l: &Locale, as_json: bool) -> io::Result<i32> {
    let current = endpoint()?;
    let running = current.is_some();
    let mut out = io::stdout().lock();
    if as_json {
        let proxy = current.as_ref().map(
            |e| json!({"port":e.port, "listening":e.listening, "authenticated":e.authenticated}),
        );
        writeln!(
            out,
            "{}",
            json!({"limited":true, "service":{"running":running}, "proxy":proxy})
        )?;
    } else {
        let label = if running { "running" } else { "stopped" };
        writeln!(
            out,
            "{}",
            if out.is_terminal() {
                l.tr(label)
            } else {
                label
            }
        )?;
        if let Some(e) = current {
            writeln!(out, "HTTP/SOCKS  127.0.0.1:{}", e.port)?;
            if !e.listening {
                writeln!(out, "{}", l.tr(UNAVAILABLE))?;
            }
        }
        writeln!(
            out,
            "{}",
            l.tr("Run sudo kokorobox status for full details.")
        )?;
    }
    Ok(if running { 0 } else { 3 })
}

fn active_port() -> io::Result<u16> {
    let e = endpoint()?
        .ok_or_else(|| io::Error::other("Start the proxy with sudo kokorobox start."))?;
    if e.authenticated {
        return Err(io::Error::other(
            "The proxy requires authentication. Configure credentials in the application.",
        ));
    }
    if !e.listening {
        return Err(invalid());
    }
    Ok(e.port)
}

// The only dynamic input emitted into shell source is a validated numeric port.
// Do not interpolate the caller's existing proxy variables or credentials.
fn variables(port: u16) -> impl Iterator<Item = (String, String)> {
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5h://127.0.0.1:{port}");
    [
        ("http_proxy", http.clone()),
        ("https_proxy", http),
        ("all_proxy", socks.clone()),
        ("socks_proxy", socks),
        ("no_proxy", BYPASS.to_string()),
    ]
    .into_iter()
    .flat_map(|(key, value)| {
        [
            (key.to_owned(), value.clone()),
            (key.to_ascii_uppercase(), value),
        ]
    })
}

fn emit(out: &mut impl Write, fish: bool, port: Option<u16>) -> io::Result<()> {
    for (key, value) in variables(port.unwrap_or_default()) {
        match (fish, port.is_some()) {
            (false, true) => writeln!(out, "export {key}='{value}'")?,
            (true, true) => writeln!(out, "set -gx {key} '{value}'")?,
            (false, false) => writeln!(out, "unset {key}")?,
            (true, false) => writeln!(out, "set -eg {key}; or true")?,
        }
    }
    Ok(())
}

pub(crate) fn environment(m: &ArgMatches) -> io::Result<i32> {
    let fish = m.get_one::<String>("shell").map_or_else(
        || {
            env::var_os("SHELL")
                .is_some_and(|s| Path::new(&s).file_name().is_some_and(|s| s == "fish"))
        },
        |s| s == "fish",
    );
    let port = if m.get_flag("unset") {
        None
    } else {
        Some(active_port()?)
    };
    emit(&mut io::stdout().lock(), fish, port)?;
    Ok(0)
}

pub(crate) fn execute(m: &ArgMatches, l: &Locale) -> io::Result<i32> {
    // Keep sudo policies for service management from granting command execution.
    let (uid, euid) = unsafe { (libc::getuid(), libc::geteuid()) };
    if uid != euid || euid == 0 && env::var_os("SUDO_UID").is_some_and(|id| id != "0") {
        return Err(io::Error::other(
            "Run kokorobox exec as your own user without sudo.",
        ));
    }
    let mut words = m.get_many::<OsString>("command").unwrap();
    let program = words.next().unwrap();
    if program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Specify a command after --.",
        ));
    }
    // Replace this process directly. Preserve cwd, arguments, UID, stdio,
    // signals and exit status, without an intermediate shell.
    let err = Command::new(program)
        .args(words)
        .envs(variables(active_port()?))
        .exec();
    eprintln!(
        "kokorobox: {}",
        l.tr("Could not execute the requested command.")
    );
    Ok(if err.kind() == io::ErrorKind::NotFound {
        127
    } else {
        126
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_must_be_local_listening_and_owned_by_root() {
        let ip = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
        let row = |port, state, uid| {
            format!("0: {ip:08X}:{port:04X} 00000000:0000 {state} 0:0 0:0 0 {uid} 0 1")
        };
        for (port, state, uid, accepted) in [
            (7890, "0A", 0, true),
            (7889, "0A", 0, false),
            (7890, "01", 0, false),
            (7890, "0A", 1000, false),
        ] {
            assert_eq!(
                listening(row(port, state, uid).as_bytes(), 7890).unwrap(),
                accepted
            );
        }
        assert!(!listening(b"0: 00000000:1ED2 0:0 0A 0 0 0 0".as_slice(), 7890).unwrap());
    }

    #[test]
    fn uses_only_validated_numeric_ports() {
        for value in [
            json!(-1),
            json!(0),
            json!(65536),
            json!("7890;echo private"),
            Value::Null,
        ] {
            assert!(port(&json!({"port":value})).is_err());
        }
        assert_eq!(port(&json!({"port":17890})).unwrap(), 17890);
    }

    #[test]
    fn consistent_proxy_environment_and_cleanup() {
        for fish in [true, false] {
            let mut set = Vec::new();
            let mut clear = Vec::new();
            emit(&mut set, fish, Some(7800)).unwrap();
            emit(&mut clear, fish, None).unwrap();
            let set = String::from_utf8(set).unwrap();
            let clear = String::from_utf8(clear).unwrap();
            assert_eq!(set.lines().count(), 10);
            assert_eq!(clear.lines().count(), 10);
            for (key, value) in variables(7800) {
                assert!(set.contains(&key) && set.contains(&value));
                assert!(clear.contains(&key) && !clear.contains(&value));
            }
            assert!(set.contains("http://127.0.0.1:7800"));
            assert!(set.contains("socks5h://127.0.0.1:7800"));
        }
    }
}
