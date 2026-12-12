//! Only consume stable releases of this repository. Never accept URLs or
//! redirects from the release JSON as installer arguments.
use crate::{cli, Locale, ROOT, VERSION};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
};

const REPO: &str = "amamiyakokoro/KokoroBox-CLI";
const INVALID: &str = "Invalid KokoroBox release metadata.";
const CORRUPT: &str = "Package verification failed. No changes made.";
const NETWORK: &str = "Could not download the update. Check your network and try again.";
const NO_BACKUP: &str = "No previous version is available.";
const UNAVAILABLE: &str = "Automatic updates support Linux AMD64 and ARM64.";
const CANCELLED: &str = "Update cancelled.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PackageManager {
    Dpkg,
    Rpm,
}

impl PackageManager {
    pub(crate) fn detect(root: &Path) -> io::Result<Option<Self>> {
        for (marker, package) in [(".dpkg-managed", Self::Dpkg), (".rpm-managed", Self::Rpm)] {
            // Preserve package ownership even if a marker is a dangling symlink.
            match fs::symlink_metadata(root.join(marker)) {
                Ok(_) => return Ok(Some(package)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    fn guidance(self) -> &'static str {
        match self {
            Self::Dpkg => {
                "This installation is managed by dpkg. Update it through your package manager."
            }
            Self::Rpm => {
                "This installation is managed by RPM. Use dnf or zypper to update kokorobox-cli."
            }
        }
    }
}

pub fn command(l: &Locale) -> Command {
    let yes = || {
        Arg::new("yes")
            .long("yes")
            .short('y')
            .action(ArgAction::SetTrue)
            .help(l.tr("Apply without asking for confirmation").to_owned())
    };
    cli::command(l, "update", "Install the latest stable KokoroBox release")
        .arg(yes())
        .args_conflicts_with_subcommands(true)
        .subcommand(cli::command(l, "check", "Check for available updates").arg(cli::json_flag(l)))
        .subcommand(cli::command(l, "core", "Update only the approved Mihomo core").arg(yes()))
        .subcommand(cli::command(l, "rollback", "Restore the previous installation").arg(yes()))
}

type Version = [u32; 3];

fn version(value: &str) -> io::Result<Version> {
    let mut parts = value.split('.');
    let mut out = [0; 3];
    for n in &mut out {
        let p = parts.next().ok_or_else(|| io::Error::other(INVALID))?;
        *n = p.parse().map_err(|_| io::Error::other(INVALID))?;
        if p != n.to_string() {
            return Err(io::Error::other(INVALID));
        }
    }
    if parts.next().is_some() {
        return Err(io::Error::other(INVALID));
    }
    Ok(out)
}

fn tag(value: &str) -> io::Result<Version> {
    version(
        value
            .strip_prefix('v')
            .ok_or_else(|| io::Error::other(INVALID))?,
    )
}

fn digest(s: &str) -> io::Result<&str> {
    if s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        Ok(s)
    } else {
        Err(io::Error::other(CORRUPT))
    }
}

fn lookup<'a>(sums: &'a str, filename: &str) -> io::Result<&'a str> {
    let mut lines = sums
        .lines()
        .filter_map(|s| s.split_once("  "))
        .filter(|(_, n)| *n == filename);
    let (hash, _) = lines.next().ok_or_else(|| io::Error::other(CORRUPT))?;
    if lines.next().is_some() {
        return Err(io::Error::other(CORRUPT));
    }
    digest(hash)
}

fn verify(path: &Path, expected: &str) -> io::Result<()> {
    let hash = Process::new("sha256sum")
        .stdin(File::open(path)?)
        .output()?;
    if !hash.status.success()
        || !hash
            .stdout
            .starts_with(format!("{}  ", digest(expected)?).as_bytes())
    {
        return Err(io::Error::other(CORRUPT));
    }
    Ok(())
}

fn download(url: &str, path: &Path, limit: u64) -> io::Result<()> {
    let code = Process::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--retry",
            "2",
            "--connect-timeout",
            "10",
            "--max-time",
            "180",
            "--max-filesize",
        ])
        .arg(limit.to_string())
        .arg("--user-agent")
        .arg(format!("KokoroBox-CLI/{VERSION}"))
        .arg("--output")
        .arg(path)
        .arg(url)
        .status()?;
    if !code.success() || fs::metadata(path)?.len() > limit {
        return Err(io::Error::other(NETWORK));
    }
    Ok(())
}

struct Release {
    tag: String,
    name: String,
    package_hash: String,
    manifest_hash: String,
}

impl Release {
    fn parse(data: &Value, arch: &str) -> io::Result<Self> {
        if data["draft"] != false || data["prerelease"] != false {
            return Err(io::Error::other(INVALID));
        }
        let tag_str = data["tag_name"]
            .as_str()
            .ok_or_else(|| io::Error::other(INVALID))?;
        tag(tag_str)?;
        let name = format!("KokoroBox-CLI-{tag_str}-linux-{arch}");
        let assets = data["assets"]
            .as_array()
            .ok_or_else(|| io::Error::other(INVALID))?;
        let hash = |filename: &str| -> io::Result<String> {
            let mut matching = assets.iter().filter(|a| a["name"] == filename);
            let asset = matching.next().ok_or_else(|| io::Error::other(INVALID))?;
            if matching.next().is_some() || asset["state"] != "uploaded" {
                return Err(io::Error::other(INVALID));
            }
            let d = asset["digest"]
                .as_str()
                .and_then(|s| s.strip_prefix("sha256:"))
                .ok_or_else(|| io::Error::other(INVALID))?;
            digest(d).map(str::to_owned)
        };
        Ok(Self {
            tag: tag_str.to_owned(),
            package_hash: hash(&format!("{name}.tar.gz"))?,
            name,
            manifest_hash: hash("SHA256SUMS")?,
        })
    }

    fn fetch(&self, dir: &Path) -> io::Result<PathBuf> {
        let base = format!("https://github.com/{REPO}/releases/download/{}", self.tag);
        let sums = dir.join("SHA256SUMS");
        download(&format!("{base}/SHA256SUMS"), &sums, 64 * 1024)?;
        verify(&sums, &self.manifest_hash)?;
        let filename = format!("{}.tar.gz", self.name);
        if lookup(&fs::read_to_string(sums)?, &filename)? != self.package_hash {
            return Err(io::Error::other(CORRUPT));
        }
        let archive = dir.join("package.tar.gz");
        download(&format!("{base}/{filename}"), &archive, 128 * 1024 * 1024)?;
        verify(&archive, &self.package_hash)?;
        extract(&archive, dir, &self.name, &self.tag)
    }
}

// Release archives contain only plain files and directories below one root.
// Validate all member names and types before extracting into a private directory.
fn extract(archive: &Path, dir: &Path, name: &str, expected: &str) -> io::Result<PathBuf> {
    let tar = || {
        let mut cmd = Process::new("tar");
        cmd.current_dir(dir)
            .env_remove("TAR_OPTIONS")
            .env("LC_ALL", "C");
        cmd
    };
    let listing = tar()
        .args([
            "--list",
            "--verbose",
            "--numeric-owner",
            "--quoting-style=escape",
            "--gzip",
            "--file",
        ])
        .arg(archive)
        .output()?;
    let prefix = format!("{name}/");
    if !listing.status.success() {
        return Err(io::Error::other(CORRUPT));
    }
    for line in String::from_utf8_lossy(&listing.stdout).lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        if fields.len() != 6
            || !line.starts_with(['-', 'd'])
            || !fields[5].starts_with(&prefix)
            || fields[5].split('/').any(|s| matches!(s, "." | ".."))
            || !fields[5]
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-./".contains(&c))
        {
            return Err(io::Error::other(CORRUPT));
        }
    }
    let success = tar()
        .args([
            "--extract",
            "--no-same-owner",
            "--no-same-permissions",
            "--keep-old-files",
            "--gzip",
            "--file",
        ])
        .arg(archive)
        .status()?
        .success();
    let root = dir.join(name);
    if !success || fs::read_to_string(root.join("version"))?.trim() != &expected[1..] {
        return Err(io::Error::other(CORRUPT));
    }
    let mut elf = [0; 20];
    File::open(root.join("kokorobox"))?.read_exact(&mut elf)?;
    let machine = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err(io::Error::other(UNAVAILABLE)),
    };
    if !elf.starts_with(b"\x7fELF\x02\x01") || u16::from_le_bytes([elf[18], elf[19]]) != machine {
        return Err(io::Error::other(CORRUPT));
    }
    Ok(root)
}

struct Pin {
    version: String,
    name: String,
    hash: String,
}

impl Pin {
    fn parse(metadata: &str, sums: &str, arch: &str) -> io::Result<Self> {
        let mut versions = metadata
            .lines()
            .filter_map(|line| line.strip_prefix("mihomo_version="));
        let value = versions.next().ok_or_else(|| io::Error::other(INVALID))?;
        tag(value)?;
        if versions.next().is_some() {
            return Err(io::Error::other(INVALID));
        }
        let name = format!("mihomo-linux-{arch}-{value}.gz");
        Ok(Self {
            version: value.to_owned(),
            hash: lookup(sums, &name)?.to_owned(),
            name,
        })
    }

    fn fetch(&self, dir: &Path) -> io::Result<PathBuf> {
        let path = dir.join(&self.name);
        let url = format!(
            "https://github.com/MetaCubeX/mihomo/releases/download/{}/{}",
            self.version, self.name
        );
        download(&url, &path, 128 * 1024 * 1024)?;
        verify(&path, &self.hash)?;
        Ok(path)
    }
}

fn core_version(path: &Path) -> io::Result<String> {
    let result = Process::new(path).arg("-v").output()?;
    let text = String::from_utf8_lossy(&result.stdout);
    let value = text.split_ascii_whitespace().find(|s| tag(s).is_ok());
    value
        .filter(|_| result.status.success())
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("Unable to read the installed Mihomo version."))
}

fn confirm(l: &Locale, m: &ArgMatches) -> io::Result<bool> {
    if m.get_flag("yes") {
        return Ok(true);
    }
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "Use --yes to confirm an unattended update.",
        ));
    }
    eprint!("{} [y/N] ", l.tr("Apply this change?"));
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let ok = matches!(line.trim().to_ascii_lowercase().as_str(), "yes" | "y");
    if !ok {
        println!("{}", l.tr(CANCELLED));
    }
    Ok(ok)
}

fn install(mut command: Process) -> io::Result<i32> {
    // The installer acquires the install lock then rechecks the running CLI.
    let status = command
        .env("KOKOROBOX_UPDATE_FROM", VERSION)
        .env_remove("KOKOROBOX_DPKG")
        .env_remove("KOKOROBOX_RPM")
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .env_remove("TAR_OPTIONS")
        .stdin(Stdio::null())
        .status()?;
    Ok(if status.success() { 0 } else { 1 })
}

pub fn run(l: &Locale, m: &ArgMatches) -> io::Result<i32> {
    let (op, args) = m.subcommand().unwrap_or(("update", m));
    let root = Path::new(ROOT);
    let manager = PackageManager::detect(root)?;
    if let Some(package) = manager.filter(|_| op != "check") {
        return Err(io::Error::other(package.guidance()));
    }
    let mut local = Process::new("bash");
    local.arg(root.join("install.sh"));
    if op == "rollback" {
        let backup = root.join(".rollback");
        if !backup.join("SHA256SUMS").is_file() {
            return Err(io::Error::other(NO_BACKUP));
        }
        let previous = fs::read_to_string(backup.join("version"))?;
        if version(previous.trim())? < [1, 3, 0]
            && Path::new("/etc/systemd/system/kokorobox-sync.timer").try_exists()?
        {
            return Err(io::Error::other("Disable the systemd timer with kokorobox auto-sync off before rolling back to this version."));
        }
        if previous.trim() == VERSION {
            println!("{}", l.tr("Restore the previous Mihomo core"));
        } else {
            println!(
                "{}  v{VERSION} → v{}",
                l.tr("Restore previous installation"),
                previous.trim()
            );
        }
        if !confirm(l, args)? {
            return Ok(0);
        }
        local.arg("--rollback");
        return install(local);
    }
    let (arch, core_arch) = match std::env::consts::ARCH {
        "x86_64" => ("amd64", "amd64-v1"),
        "aarch64" => ("arm64", "arm64"),
        _ => return Err(io::Error::other(UNAVAILABLE)),
    };
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let path = dir.join("release.json");
    download(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        &path,
        1024 * 1024,
    )?;
    let release = Release::parse(&serde_json::from_slice(&fs::read(path)?)?, arch)?;
    let newer = tag(&release.tag)? > version(VERSION)?;
    let core = core_version(&root.join("mihomo"))?;
    let package = if newer {
        Some(release.fetch(dir)?)
    } else {
        None
    };
    // A local development build may be newer than the published release.
    let pin = match &package {
        Some(path) => Pin::parse(
            &fs::read_to_string(path.join("bin/version"))?,
            &fs::read_to_string(path.join("bin/mihomo.sha256"))?,
            core_arch,
        )?,
        None => Pin::parse(
            include_str!("../bin/version"),
            include_str!("../bin/mihomo.sha256"),
            core_arch,
        )?,
    };
    let core_newer = tag(&pin.version)? > tag(&core)?;
    let backup = manager.is_none() && root.join(".rollback/SHA256SUMS").is_file();
    if op == "check" && args.get_flag("json") {
        println!(
            "{}",
            json!({"arch":arch,"managed":manager.is_some(),"rollback_available":backup,
            "cli":{"installed":format!("v{VERSION}"),"latest":release.tag,"update_available":newer},
            "core":{"installed":core,"approved":pin.version,"update_available":core_newer}})
        );
        return Ok(0);
    }
    println!(
        "KokoroBox-CLI  v{VERSION}   {} {}",
        l.tr("Latest release"),
        release.tag
    );
    println!(
        "Mihomo         {core}   {} {}",
        l.tr("Approved core"),
        pin.version
    );
    if let Some(package) = manager {
        println!("{}", l.tr(package.guidance()));
    }
    if op == "check" {
        return Ok(0);
    }
    if !core_newer && (op == "core" || !newer) {
        println!("{}", l.tr("Already up to date."));
        return Ok(0);
    }
    if !confirm(l, args)? {
        return Ok(0);
    }
    let archive = pin.fetch(dir)?;
    if op == "update" && newer {
        let path = package.unwrap();
        let mut cmd = Process::new("bash");
        cmd.arg(path.join("install.sh"))
            .env("KOKOROBOX_CLI_BIN", path.join("kokorobox"))
            .env("KOKOROBOX_MIHOMO_ARCHIVE", archive);
        install(cmd)
    } else {
        local
            .arg("--core")
            .arg(&pin.version)
            .arg(&pin.hash)
            .env("KOKOROBOX_MIHOMO_ARCHIVE", archive);
        install(local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_markers_also_guard_broken_links() {
        let root = tempfile::tempdir().unwrap();
        let detect = || PackageManager::detect(root.path()).unwrap();
        assert_eq!(detect(), None);
        let rpm = root.path().join(".rpm-managed");
        std::os::unix::fs::symlink("missing", &rpm).unwrap();
        assert_eq!(detect(), Some(PackageManager::Rpm));
        fs::remove_file(&rpm).unwrap();
        fs::write(rpm, "kokorobox-cli").unwrap();
        assert_eq!(detect(), Some(PackageManager::Rpm));
        fs::write(root.path().join(".dpkg-managed"), "kokorobox-cli").unwrap();
        assert!(detect().is_some());
    }

    #[test]
    fn stable_numeric_tags_only() {
        assert!(tag("v1.10.0").unwrap() > tag("v1.9.9").unwrap());
        for invalid in [
            "v1",
            "1.0.0",
            "v1.0.0-beta",
            "v1.02.3",
            "v1.2.3/..",
            "v1.+1.0",
            "v1.2.3.4",
        ] {
            assert!(tag(invalid).is_err());
        }
    }

    #[test]
    fn requires_complete_uploaded_assets_from_a_stable_release() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let mut release = json!({"draft":false,"prerelease":false,"tag_name":"v2.0.0","assets":[
            {"name":"KokoroBox-CLI-v2.0.0-linux-arm64.tar.gz","state":"uploaded","digest":hash},
            {"name":"SHA256SUMS","state":"uploaded","digest":hash}
        ]});
        assert!(Release::parse(&release, "arm64").is_ok());
        assert!(Release::parse(&release, "amd64").is_err());
        for flag in ["draft", "prerelease"] {
            release[flag] = json!(true);
            assert!(Release::parse(&release, "arm64").is_err());
            release[flag] = json!(false);
        }
        release["assets"][0]["digest"] = json!("sha256:abc");
        assert!(Release::parse(&release, "arm64").is_err());
    }

    #[test]
    fn exact_core_pin_required() {
        let line = format!("{}  mihomo-linux-amd64-v1-v1.19.35.gz\n", "b".repeat(64));
        assert!(Pin::parse("mihomo_version=v1.19.35", &line, "amd64-v1").is_ok());
        assert!(Pin::parse("mihomo_version=v1.19.35", &line, "arm64").is_err());
        assert!(Pin::parse("mihomo_version=v1.19.35", &line.repeat(2), "amd64-v1").is_err());
        assert!(Pin::parse("mihomo_version=v1.19.35; echo x", &line, "amd64-v1").is_err());
    }
}
