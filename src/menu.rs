//! Line-oriented SSH menu. Actions invoke the same public commands as shell users.
use crate::{service, status, Locale, ROOT, RUN, VERSION};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, IsTerminal, Write},
    os::fd::AsFd,
    path::Path,
    process::Command,
};

type Entry = (&'static str, &'static str, &'static str);
const MAIN: &[Entry] = &[
    ("1", "Kokoro subscriptions", "@subscriptions"),
    ("2", "Start / Restart Service", "@start"),
    ("3", "Proxy nodes", "@proxy"),
    ("4", "Proxy mode", "@mode"),
    ("5", "Rules and connections", "@rules"),
    ("6", "Settings", "@settings"),
    ("7", "Diagnostics and logs", "@diagnostics"),
    ("8", "Updates", "@updates"),
    ("9", "Stop service", "@stop"),
];
const SUB: &[Entry] = &[
    ("l", "Sign in to Kokoro", "login"),
    ("w", "Show Kokoro account", "whoami"),
    ("o", "Sign out of Kokoro", "logout"),
    ("v", "Show subscription settings", "subscription show"),
    ("p", "Select Kokoro account subscription", "select"),
    ("k", "Import Kokoro Mihomo subscription", "subscribe"),
    ("s", "Refresh Kokoro subscription", "sync"),
];
const SETTINGS: &[Entry] = &[
    ("1", "Enable local transparent proxying", "transparent on"),
    ("2", "Disable local transparent proxying", "transparent off"),
    ("3", "Sync every hour", "auto-sync on"),
    ("4", "Disable automatic sync", "auto-sync off"),
    ("5", "Follow subscription interval", "auto-sync on --follow"),
    ("6", "Custom sync interval", "@hours"),
    ("7", "Enable startup at boot", "autostart on"),
    ("8", "Disable startup at boot", "autostart off"),
    (
        "9",
        "Follow subscription interval with systemd",
        "auto-sync on --backend systemd --follow",
    ),
    ("b", "Language", "@language"),
];
const PROXY: &[Entry] = &[
    ("1", "Groups and selected nodes", "proxy list"),
    ("2", "Select a node", "proxy select"),
    ("3", "Test current selections", "proxy delay"),
    ("4", "Test a group", "@group"),
    ("5", "Search nodes", "@search"),
    ("6", "Favorites", "proxy favorite list"),
    ("7", "Find the fastest node", "proxy best"),
    (
        "8",
        "Test and switch to the fastest node",
        "proxy best --apply",
    ),
];
const MODE: &[Entry] = &[
    ("1", "Rule mode", "mode rule"),
    ("2", "Global mode", "mode global"),
    ("3", "Direct mode", "mode direct"),
];
const DIAGNOSTICS: &[Entry] = &[
    ("1", "Status", "status"),
    ("2", "Local diagnostics", "doctor"),
    ("3", "Test connection", "test"),
    ("4", "Live traffic (Ctrl+C)", "traffic"),
    ("5", "Local logs", "logs"),
    ("6", "Follow logs (Ctrl+C)", "logs -f"),
];
const UPDATES: &[Entry] = &[
    ("1", "Check for updates", "update check"),
    ("2", "Update KokoroBox-CLI", "update"),
    ("3", "Update Mihomo", "update core"),
    ("4", "Restore previous installation", "update rollback"),
];
const RULES: &[Entry] = &[
    ("1", "Active rules", "rules list"),
    ("2", "Rule providers", "rules providers"),
    ("3", "Refresh HTTP rule providers", "rules refresh"),
    ("4", "Connections and matched rules", "connections"),
    ("5", "Kokoro cloud rules", "rules custom list"),
    ("6", "Available rule options", "rules custom options"),
    (
        "7",
        "Edit cloud rules interactively",
        "rules custom interactive",
    ),
    ("8", "Cloud rule command help", "rules custom --help"),
];

// Do not prefetch piped input intended for a child command.
pub(crate) fn read(prompt: &str) -> io::Result<Option<String>> {
    print!("{prompt}");
    io::stdout().flush()?;
    let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut line = String::new();
    let count = BufReader::with_capacity(1, file).read_line(&mut line)?;
    Ok((count > 0).then(|| line.trim().to_owned()))
}

fn language(back: Option<&str>) -> io::Result<()> {
    println!("请选择语言 / 請選擇語言 / Choose a language\n1) 简体中文\n2) 繁體中文\n3) English");
    if let Some(label) = back {
        println!("0) {label}");
    }
    while let Some(n) = read("> ")? {
        let code = match n.as_str() {
            "1" => "chs\n",
            "2" => "cht\n",
            "3" => "en\n",
            "0" | "" if back.is_some() => return Ok(()),
            _ => {
                println!("请输入 1–3 / 請輸入 1–3 / Enter 1–3");
                continue;
            }
        };
        return service::atomic_write(&Path::new(ROOT).join("configs/i18n.cfg"), code.as_bytes());
    }
    Ok(())
}

extern "C" fn interrupt(_: libc::c_int) {}
fn invoke(args: &[&str]) -> io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(args);
    // The foreground child inherits the default SIGINT disposition at exec.
    // Keep the menu alive when Ctrl+C interrupts a stream or a login prompt.
    let old = unsafe { libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t) };
    if old == libc::SIG_ERR {
        return Err(io::Error::last_os_error());
    }
    let result = command.status();
    unsafe {
        libc::signal(libc::SIGINT, old);
    }
    if !result?.success() {
        println!();
    }
    Ok(())
}

pub fn run() -> io::Result<i32> {
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    if tty
        && !Path::new(ROOT)
            .join("configs/i18n.cfg")
            .metadata()
            .is_ok_and(|m| m.len() > 0)
    {
        language(None)?;
    }
    let mut l = Locale::load();
    let mut page = "main";
    loop {
        let (title, entries) = match page {
            "@subscriptions" => ("Kokoro subscriptions", SUB),
            "@settings" => ("Settings", SETTINGS),
            "@proxy" => ("Proxy nodes", PROXY),
            "@diagnostics" => ("Diagnostics and logs", DIAGNOSTICS),
            "@mode" => ("Proxy mode", MODE),
            "@updates" => ("Updates", UPDATES),
            "@rules" => ("Rules and connections", RULES),
            _ => ("", MAIN),
        };
        if page == "main" {
            println!("\nKokoroBox-CLI v{VERSION}");
            if tty {
                println!("  ──────────────────────────────────");
                if let Err(e) = status::summary(&l) {
                    eprintln!("{}", l.tr(&e.to_string()));
                }
                println!("  ──────────────────────────────────");
            }
        } else {
            println!("\n{}", l.tr(title));
            if page == "@settings" {
                println!(
                    "{}  {}",
                    l.tr("Language"),
                    match l.code {
                        "cht" => "繁體中文",
                        "chs" => "简体中文",
                        _ => "English",
                    }
                );
            }
            if page == "@mode" {
                invoke(&["mode"])?;
            }
        }
        for &(key, name, _) in entries {
            println!("{key}) {}", l.tr(name));
        }
        println!("0) {}", l.tr(if page == "main" { "Exit" } else { "Back" }));
        let Some(key) = read("> ")? else {
            break;
        };
        if matches!(key.as_str(), "0" | "") {
            if page == "main" {
                break;
            }
            page = "main";
            continue;
        }
        let Some(&(_, _, action)) = entries.iter().find(|e| e.0 == key) else {
            continue;
        };
        match action {
            "@start"
                if !Path::new(ROOT)
                    .join("yamls/config.yaml")
                    .metadata()
                    .is_ok_and(|m| m.len() > 0) =>
            {
                page = "@subscriptions"
            }
            "@start" => invoke(&["restart"])?,
            "@stop" => {
                let confirm = read(&format!("{} ", l.tr("Stop the local service? [y/N]")))?;
                if confirm.is_some_and(|s| s.eq_ignore_ascii_case("y")) {
                    invoke(&["stop"])?;
                }
            }
            "@search" => {
                if let Some(term) = read(&format!("{} > ", l.tr("Search nodes")))? {
                    if !term.is_empty() {
                        invoke(&["proxy", "search", "--", &term])?;
                    }
                }
            }
            "@language" => {
                language(Some(l.tr("Back")))?;
                l = Locale::load();
            }
            "@group" | "@hours" => {
                let label = if action == "@group" {
                    "Group name (Enter to cancel)"
                } else {
                    "Interval in hours (1–720, Enter to cancel)"
                };
                let Some(input) = read(&format!("{} > ", l.tr(label)))? else {
                    break;
                };
                if !input.is_empty() {
                    if action == "@group" {
                        invoke(&["proxy", "delay", "--group", &input])?;
                    } else {
                        invoke(&["auto-sync", "on", "--hours", &input])?;
                    }
                }
            }
            s if s.starts_with('@') => page = s,
            _ => invoke(&action.split_whitespace().collect::<Vec<_>>())?,
        }
    }
    Ok(0)
}

pub fn uninstall(l: &Locale) -> io::Result<i32> {
    use crate::update::PackageManager;
    if let Some(package) = PackageManager::detect(Path::new(ROOT))? {
        return Err(io::Error::other(match package {
            PackageManager::Dpkg => "Use apt remove kokorobox-cli to uninstall this package.",
            PackageManager::Rpm => "Use dnf remove kokorobox-cli or zypper remove kokorobox-cli to uninstall this package.",
        }));
    }
    if read(l.tr("Uninstall KokoroBox-CLI and delete its subscriptions? [y/N] "))?.as_deref()
        != Some("y")
    {
        return Ok(0);
    }
    service::dispatch(&["stop"], l)?;
    crate::schedule::run(l, "off", None, false, false, false)?;
    let systemd = Path::new("/run/systemd/system").is_dir();
    if systemd {
        let _ = Command::new("systemctl")
            .args(["disable", "kokorobox.service"])
            .status();
    } else if Path::new("/etc/init.d/kokorobox").exists() {
        let _ = Command::new("rc-update")
            .args(["del", "kokorobox", "default"])
            .status();
    }
    for file in [
        "/etc/systemd/system/kokorobox.service",
        "/etc/init.d/kokorobox",
        "/usr/local/bin/kokorobox",
    ] {
        if let Err(e) = fs::remove_file(file) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
        }
    }
    // Remove only the exact standalone completions installed by install.sh.
    for (shell, file) in [
        (
            "bash",
            "/usr/local/share/bash-completion/completions/kokorobox",
        ),
        ("zsh", "/usr/local/share/zsh/site-functions/_kokorobox"),
        (
            "fish",
            "/usr/local/share/fish/vendor_completions.d/kokorobox.fish",
        ),
    ] {
        let original = Path::new(ROOT).join(".completions").join(shell);
        let path = Path::new(file);
        if path.canonicalize().is_ok_and(|p| p == path)
            && path.is_file()
            && original.is_file()
            && original.canonicalize().is_ok_and(|p| p == original)
            && fs::metadata(path)?.len() == fs::metadata(&original)?.len()
            && fs::read(path)? == fs::read(original)?
        {
            fs::remove_file(path)?;
        }
    }
    fs::remove_dir_all(ROOT)?;
    fs::remove_dir_all(RUN)?;
    if systemd {
        Command::new("systemctl").arg("daemon-reload").status()?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_actions_use_public_commands() {
        let l = Locale::load();
        let cli = crate::cli::build(&l);
        for page in [
            MAIN,
            SUB,
            SETTINGS,
            PROXY,
            MODE,
            DIAGNOSTICS,
            UPDATES,
            RULES,
        ] {
            for &(_, _, action) in page {
                if !action.starts_with('@') {
                    let result = cli.clone().try_get_matches_from(
                        std::iter::once("kokorobox").chain(action.split_whitespace()),
                    );
                    assert!(
                        result.is_ok()
                            || result.unwrap_err().kind() == clap::error::ErrorKind::DisplayHelp,
                        "{action}"
                    );
                }
            }
        }
    }
}
