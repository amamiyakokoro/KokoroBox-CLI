//! GNU/Linux entry point. Service and subscription backends inherit the original TTY and exit status.
mod api;
mod auth;
mod cli;
mod controller;
mod custom;
mod metadata;
mod preferences;
mod proxy;
mod routes;
mod rules;
mod service;
mod status;
mod subscription;
mod traffic;

use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::{
    env, fs, io,
    path::Path,
    process::{self, Command},
};

const ROOT: &str = "/etc/KokoroBox";
const RUN: &str = "/run/kokorobox";
const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Locale {
    code: &'static str,
    messages: Value,
}

impl Locale {
    fn load() -> Self {
        let raw = fs::read_to_string(format!("{ROOT}/configs/i18n.cfg"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                ["KOKOROBOX_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
                    .iter()
                    .find_map(|k| env::var(k).ok().filter(|s| !s.is_empty()))
            })
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .replace('-', "_");
        let (code, catalog) = if raw == "cht"
            || ["zh_tw", "zh_hk", "zh_mo", "zh_hant"]
                .iter()
                .any(|s| raw.starts_with(s))
        {
            ("cht", include_str!("../scripts/lang/cht/kokoro.json"))
        } else if raw == "chs" || raw == "zh" || raw.starts_with("zh_") {
            ("chs", include_str!("../scripts/lang/chs/kokoro.json"))
        } else {
            ("en", "{}")
        };
        Self {
            code,
            messages: serde_json::from_str(catalog).expect("invalid built-in catalog"),
        }
    }
    fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.messages[key].as_str().unwrap_or(key)
    }
}

fn dispatch(args: &clap::ArgMatches, l: &Locale) -> io::Result<i32> {
    if args.subcommand_name() == Some("version") {
        println!("kokorobox {VERSION}");
        return Ok(0);
    }
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{}", l.tr("Run with sudo to manage KokoroBox-CLI."));
        return Ok(1);
    }
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(RUN)?;

    if let Some(hook) = args.get_one::<String>("service") {
        return service::dispatch(&["--service", hook], l);
    }
    if let Some(op) = args.get_one::<String>("host-route") {
        routes::run(op)?;
        return Ok(0);
    }
    if args.get_flag("core-running") {
        return Ok(if status::running() { 0 } else { 1 });
    }
    if args.get_flag("summary") {
        return status::summary(l);
    }

    let mut cmd = match args.subcommand() {
        None | Some(("uninstall", _)) => {
            let mut c = Command::new("./menu.sh");
            if args.get_flag("remove") || args.subcommand_name() == Some("uninstall") {
                c.arg("uninstall");
            } else if args.get_flag("menu") {
                c.arg("-l");
            }
            c
        }
        Some((
            op @ ("login" | "whoami" | "logout" | "select" | "subscribe" | "sync" | "subscription"),
            m,
        )) => {
            let (op, m) = if op == "subscription" {
                m.subcommand().unwrap()
            } else {
                (op, m)
            };
            let op = if op == "import" { "subscribe" } else { op };
            let json =
                matches!(op, "whoami" | "show" | "set" | "options" | "sync") && m.get_flag("json");
            let patch = (op == "set").then(|| cli::patch(m));
            return Ok(match subscription::run(op, l, json, patch) {
                Ok(()) => 0,
                Err(e) => {
                    e.show(l);
                    e.exit_code()
                }
            });
        }
        Some((op @ ("start" | "stop" | "restart"), _)) => return service::dispatch(&[op], l),
        Some(("transparent", m)) => {
            return service::dispatch(&["transparent", m.subcommand_name().unwrap()], l)
        }
        Some(("auto-sync", m)) => {
            let mut c = Command::new("python3");
            c.args(["schedule.py", m.subcommand_name().unwrap_or("show")]);
            match m.subcommand() {
                Some(("on", on)) => {
                    if let Some(hours) = on.get_one::<u16>("hours") {
                        c.arg("--hours").arg(hours.to_string());
                    } else if on.get_flag("follow") {
                        c.arg("--follow");
                    }
                }
                Some(("show", show)) if show.get_flag("json") => {
                    c.arg("--json");
                }
                _ => {}
            }
            c
        }
        Some(("test", _)) => {
            let mut c = Command::new("python3");
            c.args(["runtime.py", "probe"]);
            c
        }
        Some(("rules", m)) => {
            let (op, args) = m.subcommand().unwrap();
            if op == "custom" {
                return Ok(match custom::run(l, args) {
                    Ok(()) => 0,
                    Err(e) => {
                        e.show(l);
                        e.exit_code()
                    }
                });
            }
            let name = if op == "refresh" {
                args.get_one::<String>("provider").map(String::as_str)
            } else {
                None
            };
            return rules::run(l, op, name, args.get_flag("json"));
        }
        Some(("connections", m)) => return rules::run(l, "connections", None, m.get_flag("json")),
        Some(("proxy", m)) => {
            let (op, args) = m.subcommand().unwrap();
            let group = args.get_one::<String>("group").map(String::as_str);
            let node = || args.get_one::<String>("node").map(String::as_str);
            let json = args.get_flag("json");
            return match op {
                "list" | "show" => {
                    proxy::list(l, group, json, args.contains_id("sort"), op == "show")
                }
                "select" => preferences::select(l, group, node(), json),
                "delay" => proxy::delay(l, node(), group, json),
                _ => unreachable!("clap validated the proxy command"),
            };
        }
        Some(("mode", m)) => {
            return preferences::mode(
                l,
                m.get_one::<String>("mode").map(String::as_str),
                m.get_flag("json"),
            )
        }
        Some(("traffic", m)) => return traffic::show(l, m.get_flag("once"), m.get_flag("json")),
        Some(("autostart", m)) => {
            let action = m.subcommand_name().unwrap_or("show");
            let json = m
                .subcommand_matches("show")
                .is_some_and(|args| args.get_flag("json"));
            return service::autostart(action, l, json);
        }
        Some(("logs", m)) => {
            let log = Path::new(RUN).join("core.log");
            let follow = m.get_flag("follow");
            if !log.exists() && !follow {
                println!("{}", l.tr("No local log yet."));
                return Ok(0);
            }
            let mut c = Command::new("tail");
            c.arg("-n")
                .arg(m.get_one::<u32>("lines").unwrap().to_string());
            if follow {
                // Follow the file name across core restarts and log rotation.
                c.arg("-F");
            }
            c.arg(log);
            c
        }
        Some(("status", m)) => return status::show(l, m.get_flag("json")),
        Some(("doctor", m)) => return status::doctor(l, m.get_flag("json")),
        _ => unreachable!("clap validated the command"),
    };
    Err(cmd
        .current_dir(ROOT)
        .env("KOKOROBOX_UI_LANG", l.code)
        .exec())
}

fn main() {
    // Runtime files and credentials created by the CLI and its children are private.
    unsafe { libc::umask(0o077) };
    let locale = Locale::load();
    let args = cli::parse(&locale);
    let code = dispatch(&args, &locale).unwrap_or_else(|e| {
        eprintln!("kokorobox: {}", locale.tr(&e.to_string()));
        if e.kind() == io::ErrorKind::InvalidInput {
            2
        } else {
            1
        }
    });
    process::exit(code);
}
