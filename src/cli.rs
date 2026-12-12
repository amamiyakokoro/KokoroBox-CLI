//! Public commands and the private entry points used by service managers.
use crate::{Locale, VERSION};
use clap::{
    builder::NonEmptyStringValueParser, value_parser, Arg, ArgAction, ArgGroup, ArgMatches, Command,
};
use serde_json::{json, Value};

pub(crate) fn command(l: &Locale, name: &'static str, about: &str) -> Command {
    Command::new(name)
        .about(l.tr(about).to_owned())
        .disable_help_subcommand(true)
        .disable_help_flag(true)
        .help_template(format!(
            "{{about-with-newline}}\n{} {{usage}}\n\n{{all-args}}{{after-help}}",
            l.tr("Usage:")
        ))
        .subcommand_help_heading(l.tr("Commands").to_owned())
        .next_help_heading(l.tr("Options").to_owned())
        .arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::Help)
                .help(l.tr("Show help").to_owned())
                .display_order(100),
        )
}

pub(crate) fn json_flag(l: &Locale) -> Arg {
    Arg::new("json")
        .long("json")
        .action(ArgAction::SetTrue)
        .help(l.tr("Output JSON").to_owned())
}

fn hours(id: &'static str) -> Arg {
    Arg::new(id)
        .long(id)
        .value_name("1..720")
        .value_parser(value_parser!(u16).range(1..=720))
}

const SETTINGS: [(&str, &str); 9] = [
    ("plan", "Plan"),
    ("protocol", "Protocol"),
    ("isp", "ISP (use default to reset)"),
    ("mode", "Connection mode"),
    ("rule-source", "Rule source"),
    ("final-route", "Final route"),
    ("rule-provider-auto-update", "Rule provider updates"),
    ("profile-auto-update", "Advertise a profile update interval"),
    ("profile-update-hours", "Update interval (hours)"),
];

fn set_command(l: &Locale) -> Command {
    let mut set = command(
        l,
        "set",
        "Change one or more account subscription settings and sync",
    )
    .override_usage("kokorobox subscription set [OPTIONS]")
    .group(ArgGroup::new("settings").required(true).multiple(true))
    .arg(json_flag(l));
    for (id, label) in SETTINGS {
        let arg = Arg::new(id).long(id);
        let arg = match id {
            "profile-update-hours" => hours(id),
            "rule-provider-auto-update" | "profile-auto-update" => {
                arg.value_parser(["on", "off"]).value_name("on|off")
            }
            "mode" => arg
                .value_parser(["relay", "direct"])
                .value_name("relay|direct"),
            _ => arg.value_parser(NonEmptyStringValueParser::new()),
        };
        set = set.arg(
            arg.group("settings")
                .hide_possible_values(true)
                .help(l.tr(label).to_owned()),
        );
    }
    set
}

/// Omit unspecified fields and preserve explicit false/null values.
pub fn patch(args: &ArgMatches) -> Value {
    let mut patch = json!({});
    for (id, _) in SETTINGS {
        if !args.contains_id(id) {
            continue;
        }
        patch[id.replace('-', "_")] = if id == "profile-update-hours" {
            json!(args.get_one::<u16>(id))
        } else {
            let value = args.get_one::<String>(id).unwrap().as_str();
            match id {
                "rule-provider-auto-update" | "profile-auto-update" => json!(value == "on"),
                "isp" if value == "default" => Value::Null,
                _ => json!(value),
            }
        };
    }
    patch
}

fn schedule(l: &Locale, internal: bool) -> Command {
    let scheduled = |name, help| {
        command(l, name, help)
            .arg(
                Arg::new("backend")
                    .long("backend")
                    .value_parser(["cron", "systemd"])
                    .help(l.tr("Scheduler to use (default cron)").to_owned()),
            )
            .arg(hours("hours").help(l.tr("Set a local interval in hours").to_owned()))
            .arg(
                Arg::new("follow")
                    .long("follow")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("hours")
                    .help(l.tr("Follow the subscription update interval").to_owned()),
            )
    };
    let public = command(l, "auto-sync", "Manage scheduled subscription sync")
        .subcommand(command(l, "show", "Show the local sync schedule").arg(json_flag(l)))
        .subcommand(command(l, "off", "Disable scheduled sync"))
        .subcommand(scheduled("on", "Enable scheduled sync (hourly by default)"));
    if !internal {
        return public;
    }
    public
        .subcommand(scheduled("run", "").hide(true))
        .subcommand(command(l, "migrate", "").hide(true))
        .subcommand(command(l, "upgrade", "").hide(true))
}

fn proxy_commands(l: &Locale) -> Command {
    let group = || {
        Arg::new("group")
            .value_name("GROUP")
            .value_parser(NonEmptyStringValueParser::new())
    };
    let node = || {
        Arg::new("node")
            .value_name("NODE")
            .value_parser(NonEmptyStringValueParser::new())
    };
    let favorites = || {
        Arg::new("favorites")
            .long("favorites")
            .action(ArgAction::SetTrue)
            .help(l.tr("Only include favorite nodes").to_owned())
    };
    let reachable = || {
        Arg::new("reachable")
            .long("reachable")
            .action(ArgAction::SetTrue)
            .help(l.tr("Only show successful delay measurements").to_owned())
    };
    let sort = || {
        Arg::new("sort")
            .long("sort")
            .value_parser(["delay"])
            .value_name("delay")
            .hide_possible_values(true)
            .help(l.tr("Sort by measured delay").to_owned())
    };
    let list = |name, about| {
        command(l, name, about)
            .arg(group())
            .arg(json_flag(l))
            .arg(sort())
            .arg(if name == "show" {
                reachable().conflicts_with("group")
            } else {
                reachable()
            })
            .arg(if name == "show" {
                favorites().conflicts_with("group")
            } else {
                favorites()
            })
    };
    let scoped = || {
        group()
            .long("group")
            .help(l.tr("Limit to this group").to_owned())
    };
    command(l, "proxy", "View and select proxies")
        .subcommand_required(true)
        .subcommand(list("list", "List groups or the members of a group"))
        .subcommand(list("show", "Show current group selections"))
        .subcommand(
            command(l, "search", "Find nodes by name")
                .arg(
                    Arg::new("keyword")
                        .value_name("KEYWORD")
                        .required(true)
                        .value_parser(NonEmptyStringValueParser::new()),
                )
                .arg(scoped())
                .arg(json_flag(l))
                .arg(sort())
                .arg(reachable())
                .arg(favorites()),
        )
        .subcommand(
            command(l, "best", "Test nodes and report the lowest delay")
                .arg(scoped())
                .arg(json_flag(l))
                .arg(favorites())
                .arg(
                    Arg::new("apply")
                        .long("apply")
                        .action(ArgAction::SetTrue)
                        .help(
                            l.tr("Select the fastest reachable node in the group")
                                .to_owned(),
                        ),
                ),
        )
        .subcommand(
            command(l, "favorite", "Manage local favorite nodes")
                .alias("favorites")
                .arg(json_flag(l).global(true))
                .subcommand(command(l, "list", "List favorite nodes"))
                .subcommand(command(l, "add", "Save a favorite node").arg(node().required(true)))
                .subcommand(
                    command(l, "remove", "Remove a favorite node").arg(node().required(true)),
                ),
        )
        .subcommand(
            command(l, "select", "Select a node by name or interactively")
                .arg(group())
                .arg(node())
                .arg(json_flag(l)),
        )
        .subcommand(
            command(
                l,
                "delay",
                "Test one node, a group, or the current selections",
            )
            .arg(node())
            .arg(
                group()
                    .long("group")
                    .conflicts_with("node")
                    .help(l.tr("Test all members of this group").to_owned()),
            )
            .arg(reachable())
            .arg(json_flag(l)),
        )
}

pub(crate) fn build(l: &Locale) -> Command {
    commands(l, true)
}

// clap_complete can enumerate hidden hooks, so omit them from its command tree.
pub(crate) fn commands(l: &Locale, internal: bool) -> Command {
    let select = command(l, "select", "Choose an account subscription interactively");
    let sync = command(l, "sync", "Refresh the active subscription").arg(json_flag(l));
    let import = "Import a Kokoro Mihomo link from a prompt or stdin";
    let version = "Show the CLI version";
    let hidden = |id: &'static str| Arg::new(id).exclusive(true).hide(true);
    let public = command(l, "kokorobox", "Interactive menu")
        .version(VERSION)
        .override_usage("kokorobox [COMMAND]")
        .disable_version_flag(true)
        .arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::Version)
                .help(l.tr(version).to_owned())
                .display_order(101),
        )
        .subcommand(
            command(
                l,
                "env",
                "Print shell commands to set or unset proxy variables",
            )
            .arg(
                Arg::new("shell")
                    .long("shell")
                    .value_parser(["bash", "zsh", "fish"])
                    .help(l.tr("Default to the current login shell").to_owned()),
            )
            .arg(
                Arg::new("unset")
                    .long("unset")
                    .action(ArgAction::SetTrue)
                    .help(
                        l.tr("Clear proxy variables even when the service is stopped")
                            .to_owned(),
                    ),
            ),
        )
        .subcommand(
            command(l, "exec", "Run a command with the local proxy environment").arg(
                Arg::new("command")
                    .last(true)
                    .required(true)
                    .num_args(1..)
                    .value_name("COMMAND")
                    .value_parser(clap::builder::OsStringValueParser::new()),
            ),
        )
        .subcommand(command(l, "login", "Sign in with a device code"))
        .subcommand(command(l, "whoami", "Show the signed-in account").arg(json_flag(l)))
        .subcommand(command(l, "logout", "Sign out of Kokoro"))
        .subcommand(
            command(l, "subscription", "Manage Kokoro subscriptions")
                .subcommand_required(true)
                .subcommand(command(l, "show", "Show the active subscription").arg(json_flag(l)))
                .subcommand(
                    command(l, "options", "List available account settings").arg(json_flag(l)),
                )
                .subcommand(set_command(l))
                .subcommand(select.clone())
                .subcommand(sync.clone())
                .subcommand(command(l, "import", import)),
        )
        .subcommand(select)
        .subcommand(command(l, "subscribe", import))
        .subcommand(sync)
        .subcommand(command(l, "start", "Start Mihomo"))
        .subcommand(command(l, "restart", "Restart Mihomo"))
        .subcommand(command(l, "stop", "Stop Mihomo"))
        .subcommand(command(l, "status", "Show service and subscription status").arg(json_flag(l)))
        .subcommand(command(l, "doctor", "Check local service health").arg(json_flag(l)))
        .subcommand(proxy_commands(l))
        .subcommand(
            command(
                l,
                "rules",
                "Inspect Mihomo rules and manage Kokoro cloud rules",
            )
            .subcommand_required(true)
            .subcommand(
                command(l, "list", "Show active rules in execution order").arg(json_flag(l)),
            )
            .subcommand(
                command(l, "providers", "Show loaded rule sets and update times").arg(json_flag(l)),
            )
            .subcommand(
                command(l, "refresh", "Update one or all HTTP rule providers")
                    .arg(
                        Arg::new("provider")
                            .value_name("PROVIDER")
                            .value_parser(NonEmptyStringValueParser::new()),
                    )
                    .arg(json_flag(l)),
            )
            .subcommand(crate::custom::command(l)),
        )
        .subcommand(
            command(
                l,
                "connections",
                "Show active connections and matching rules",
            )
            .arg(json_flag(l)),
        )
        .subcommand(
            command(l, "mode", "Show or set the Mihomo routing mode")
                .arg(
                    Arg::new("mode")
                        .value_parser(["rule", "global", "direct"])
                        .hide_possible_values(true)
                        .value_name("rule|global|direct"),
                )
                .arg(json_flag(l)),
        )
        .subcommand(
            command(l, "traffic", "Watch live upload and download rates")
                .arg(
                    Arg::new("once")
                        .long("once")
                        .action(ArgAction::SetTrue)
                        .help(l.tr("Print one sample and exit").to_owned()),
                )
                .arg(json_flag(l)),
        )
        .subcommand(
            command(l, "autostart", "Manage startup at boot")
                .subcommand(command(l, "show", "Show startup status").arg(json_flag(l)))
                .subcommand(command(l, "on", "Enable startup at boot"))
                .subcommand(command(l, "off", "Disable startup at boot")),
        )
        .subcommand(
            command(l, "logs", "Show recent Mihomo logs")
                .arg(
                    Arg::new("lines")
                        .short('n')
                        .long("lines")
                        .value_name("N")
                        .value_parser(value_parser!(u32))
                        .default_value("60")
                        .help(l.tr("Number of recent lines").to_owned()),
                )
                .arg(
                    Arg::new("follow")
                        .short('f')
                        .long("follow")
                        .action(ArgAction::SetTrue)
                        .help(l.tr("Follow new log entries").to_owned()),
                ),
        )
        .subcommand(crate::update::command(l))
        .subcommand(command(l, "test", "Test proxy connectivity"))
        .subcommand(
            command(l, "transparent", "Local transparent proxy")
                .subcommand_required(true)
                .subcommand(command(l, "on", "Enable local transparent proxying"))
                .subcommand(command(l, "off", "Disable local transparent proxying")),
        )
        .subcommand(schedule(l, internal))
        .subcommand(command(
            l,
            "uninstall",
            "Uninstall KokoroBox and delete its data",
        ))
        .subcommand(
            command(l, "completion", "Generate shell completions").arg(
                Arg::new("shell")
                    .required(true)
                    .value_parser(["bash", "zsh", "fish"]),
            ),
        )
        .subcommand(command(l, "version", version))
        .args_conflicts_with_subcommands(true);
    if !internal {
        return public;
    }
    public
        .arg(hidden("init").long("init").action(ArgAction::SetTrue))
        .arg(hidden("menu").short('l').action(ArgAction::SetTrue))
        .arg(hidden("remove").short('u').action(ArgAction::SetTrue))
        .arg(hidden("summary").long("summary").action(ArgAction::SetTrue))
        .arg(
            hidden("core-running")
                .long("core-running")
                .action(ArgAction::SetTrue),
        )
        .arg(hidden("service").long("service").value_parser([
            "prepare",
            "run-core",
            "supervise",
            "openrc-core",
        ]))
        .arg(
            hidden("host-route")
                .long("host-route")
                .value_parser(["start", "stop", "refresh", "check"]),
        )
}

pub fn parse(l: &Locale) -> ArgMatches {
    let mut argv: Vec<_> = std::env::args_os().collect();
    // Keep the original `help` spelling and reuse localized --help at every depth.
    if argv.get(1).is_some_and(|a| a == "help") {
        argv.remove(1);
        argv.push("--help".into());
    }
    // Parser diagnostics can quote unexpected values. Never echo a pasted subscription URL.
    // Everything after `exec --` belongs to the child, including its URLs.
    let child_args =
        argv.get(1).is_some_and(|a| a == "exec") && argv.get(2).is_some_and(|a| a == "--");
    if !child_args
        && argv.iter().skip(1).any(|arg| {
            let value = arg.to_string_lossy();
            value.contains("://") || value.contains("uuid=")
        })
    {
        eprintln!(
            "{}",
            l.tr("Pass the Kokoro link at the prompt or on stdin, never as an argument.")
        );
        std::process::exit(2);
    }
    build(l).get_matches_from(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser() -> Command {
        build(&Locale {
            code: "en",
            messages: Value::Null,
        })
    }

    #[test]
    fn proxy_actions_validate_arguments() {
        for invalid in [
            "proxy search",
            "proxy best --group",
            "proxy best --apply Tokyo",
            "proxy favorite add",
            "proxy favorite remove",
            "proxy favorite add Tokyo London",
            "proxy search Tokyo --sort unknown",
            "proxy show Tokyo --favorites",
        ] {
            let args = std::iter::once("kokorobox").chain(invalid.split_ascii_whitespace());
            assert!(parser().try_get_matches_from(args).is_err(), "{invalid}");
        }
        for valid in [
            "proxy search Tokyo --reachable --sort delay --favorites",
            "proxy best",
            "proxy best --apply --group Test --favorites --json",
            "proxy favorite add Tokyo --json",
        ] {
            let args = std::iter::once("kokorobox").chain(valid.split_ascii_whitespace());
            assert!(parser().try_get_matches_from(args).is_ok(), "{valid}");
        }
    }

    #[test]
    fn partial_edits_preserve_types_and_clear_isp() {
        let parsed = parser()
            .try_get_matches_from([
                "kokorobox",
                "subscription",
                "set",
                "--plan",
                "Basic",
                "--isp",
                "default",
                "--rule-source",
                "mirror",
                "--rule-provider-auto-update",
                "off",
                "--profile-auto-update",
                "on",
                "--profile-update-hours",
                "24",
                "--json",
            ])
            .unwrap();
        let set = parsed
            .subcommand_matches("subscription")
            .unwrap()
            .subcommand_matches("set")
            .unwrap();
        assert!(set.get_flag("json"));
        assert_eq!(
            patch(set),
            json!({"plan":"Basic","isp":null,"rule_source":"mirror","rule_provider_auto_update":false,"profile_auto_update":true,"profile_update_hours":24})
        );
    }

    #[test]
    fn service_and_menu_hooks_remain_exclusive() {
        for argv in [
            "-l",
            "-u",
            "--service prepare",
            "--service run-core",
            "--service supervise",
            "--service openrc-core",
            "--host-route check",
            "--core-running",
            "--summary",
        ] {
            let parsed = parser()
                .no_binary_name(true)
                .try_get_matches_from(argv.split_whitespace())
                .unwrap();
            assert!(parsed.subcommand().is_none());
        }
        for argv in ["--service start", "--service prepare --summary", "-u stop"] {
            assert!(parser()
                .no_binary_name(true)
                .try_get_matches_from(argv.split_whitespace())
                .is_err());
        }
    }
}
