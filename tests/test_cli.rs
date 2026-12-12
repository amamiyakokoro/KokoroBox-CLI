//! Public CLI contracts that can run before installation and without root.
use std::process::{Command, Output};

fn invoke(command: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kokorobox"))
        .args(command.split_whitespace())
        .output()
        .unwrap()
}

#[test]
fn help_and_version_are_available_without_installation() {
    let root = invoke("--help");
    assert!(root.status.success());
    let help = String::from_utf8(root.stdout).unwrap();
    for name in [
        "subscription",
        "status",
        "doctor",
        "auto-sync",
        "mode",
        "proxy",
        "autostart",
        "traffic",
        "rules",
        "connections",
        "completion",
    ] {
        assert!(help.contains(name));
    }
    for hook in ["--host-route", "--service", "--summary", "--core-running"] {
        assert!(!help.contains(hook));
    }
    for command in ["subscription set --help", "help subscription set"] {
        let output = invoke(command);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("--rule-source") && help.contains("--json"));
    }
    for command in ["--version", "version"] {
        let output = invoke(command);
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            concat!("kokorobox ", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn usage_errors_go_to_stderr_before_any_privileged_work() {
    for command in [
        "unknown",
        "completion sh",
        "subscription set --json",
        "subscription set --mode invalid",
        "subscription set --profile-update-hours 0",
        "rules",
        "rules custom remove 2",
        "rules custom edit 0 MATCH --target DIRECT --revision 1",
        "rules custom add DOMAIN hello --revision 3",
        "mode relay",
        "proxy",
        "proxy delay Tokyo --group Group",
        "proxy list --sort invalid",
        "autostart now",
        "logs -n -1",
        "traffic --follow",
        "auto-sync on --hours 721",
        "auto-sync on --hours 12 --follow",
        "subscribe https://example.invalid/api/config?uuid=private-value",
    ] {
        let output = invoke(command);
        assert_eq!(output.status.code(), Some(2), "{command}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-value"));
    }
}

#[test]
fn completions_work_before_installation() {
    for shell in ["bash", "zsh", "fish"] {
        let result = invoke(&format!("completion {shell}"));
        assert!(result.status.success());
        let body = String::from_utf8(result.stdout).unwrap();
        for private in [
            "--service",
            "--host-route",
            "--init",
            "migrate",
            "--summary",
            "--core-running",
        ] {
            assert!(!body.contains(private), "{shell} offered an internal hook");
        }
        assert!(
            body.contains("kokorobox") && body.contains("subscription") && body.contains("proxy")
        );
    }
}
