//! GNU/Linux entry point. Service and subscription backends inherit the original TTY and exit status.
mod api;
mod auth;
mod cli;
mod config;
mod controller;
mod custom;
mod menu;
mod metadata;
mod preferences;
mod proxy;
mod routes;
mod rules;
mod runtime;
mod schedule;
mod selection;
mod service;
mod shell;
mod status;
mod subscription;
mod traffic;
mod update;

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
    if let Some(m) = args.subcommand_matches("completion") {
        use clap_complete::Shell;
        let shell = match m.get_one::<String>("shell").unwrap().as_str() {
            "bash" => Shell::Bash,
            "fish" => Shell::Fish,
            _ => Shell::Zsh,
        };
        clap_complete::generate(
            shell,
            &mut cli::commands(l, false),
            "kokorobox",
            &mut io::stdout(),
        );
        return Ok(0);
    }
    match args.subcommand() {
        Some(("env", m)) => return shell::environment(m),
        Some(("exec", m)) => return shell::execute(m, l),
        _ => {}
    }
    if unsafe { libc::geteuid() } != 0 {
        if let Some(m) = args.subcommand_matches("status") {
            return shell::status(l, m.get_flag("json"));
        }
        eprintln!("{}", l.tr("Run with sudo to manage KokoroBox-CLI."));
        return Ok(1);
    }
    // Keep privileged files private, but preserve the user's umask for exec.
    unsafe { libc::umask(0o077) };
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(RUN)?;

    if args.get_flag("init") {
        config::init()?;
        return Ok(0);
    }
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
            if args.get_flag("remove") || args.subcommand_name() == Some("uninstall") {
                return menu::uninstall(l);
            }
            return menu::run();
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
            let (op, sub) = m.subcommand().unwrap_or(("show", m));
            let (hours, follow) = if matches!(op, "on" | "run") {
                (sub.get_one::<u16>("hours").copied(), sub.get_flag("follow"))
            } else {
                (None, false)
            };
            let json = m
                .subcommand_matches("show")
                .is_some_and(|a| a.get_flag("json"));
            let systemd = matches!(op, "on" | "run")
                && sub
                    .get_one::<String>("backend")
                    .is_some_and(|s| s == "systemd");
            return schedule::run(l, op, hours, follow, json, systemd);
        }
        Some(("update", m)) => return update::run(l, m),
        Some(("test", _)) => return config::probe(l),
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
            let json = args.get_flag("json");
            if op == "favorite" {
                let (action, a) = args.subcommand().unwrap_or(("list", args));
                let name = if action == "list" {
                    None
                } else {
                    a.get_one::<String>("node").map(String::as_str)
                };
                return proxy::favorite(l, action, name, json);
            }
            let group = args.get_one::<String>("group").map(String::as_str);
            let node = || args.get_one::<String>("node").map(String::as_str);
            let filter = || proxy::Filter {
                sort: args.contains_id("sort"),
                reachable: args.get_flag("reachable"),
                favorites: args.get_flag("favorites"),
            };
            return match op {
                "list" | "show" => proxy::list(l, group, json, filter(), op == "show"),
                "search" => proxy::search(
                    l,
                    args.get_one::<String>("keyword").unwrap(),
                    group,
                    json,
                    filter(),
                ),
                "best" => proxy::best(
                    l,
                    group,
                    json,
                    args.get_flag("favorites"),
                    args.get_flag("apply"),
                ),
                "select" => preferences::select(l, group, node(), json),
                "delay" => proxy::delay(l, node(), group, json, args.get_flag("reachable")),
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
    Err(cmd.current_dir(ROOT).exec())
}

fn main() {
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
