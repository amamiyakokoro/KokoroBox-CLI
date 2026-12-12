//! Only a validated profile may become current. Keep the old generation and
//! the running core in sync even if a controller request or a rename fails.
use crate::{config, controller, routes, service, status, ROOT, RUN};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::symlink,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn validate(data: &[u8]) -> io::Result<()> {
    let mut candidate = tempfile::NamedTempFile::new_in(RUN)?;
    candidate.write_all(data)?;
    let mut child = Command::new(Path::new(ROOT).join("mihomo"))
        .args(["-t", "-d", ROOT, "-f"])
        .arg(candidate.path())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(
                    "Mihomo rejected the downloaded configuration.",
                ))
            };
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err(io::Error::other("Mihomo configuration check timed out."));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

pub fn prepare() -> io::Result<()> {
    let run = Path::new(RUN);
    let log = run.join("core.log");
    if log.metadata().is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
        fs::rename(log, run.join("core.log.1"))?;
    }
    let path = Path::new(ROOT).join("yamls/config.yaml");
    if !path.is_file() {
        return Err(io::Error::other(
            "Run kokorobox login or kokorobox subscribe first.",
        ));
    }
    let local = controller::local()?;
    let transparent = local["transparent"] == true;
    if transparent
        && Command::new("ip")
            .args(["link", "show", "dev", "kbox0"])
            .output()?
            .status
            .success()
    {
        return Err(io::Error::other(
            "The TUN interface kbox0 is already in use.",
        ));
    }
    let data = config::render(&fs::read(path)?, &local)?;
    validate(&data)?;
    service::atomic_write(&run.join("config.yaml"), &data)?;
    let marker = run.join("transparent");
    if transparent {
        service::atomic_write(&marker, b"")?;
    } else if marker.try_exists()? {
        fs::remove_file(marker)?;
    }
    Ok(())
}

fn reload(local: &Value, data: &[u8]) -> io::Result<()> {
    let mut easy = controller::connection(local, "/configs?force=true")?;
    let text = std::str::from_utf8(data)
        .map_err(|_| io::Error::other("Invalid runtime configuration. Run kokorobox restart."))?;
    easy.custom_request("PUT")?;
    easy.post_fields_copy(&serde_json::to_vec(&json!({"payload":text}))?)?;
    easy.timeout(Duration::from_secs(30))?;
    easy.write_function(|chunk| Ok(chunk.len()))?;
    easy.perform()?;
    if easy.response_code()? != 204 {
        return Err(io::Error::other("Invalid response from Mihomo."));
    }
    routes::run("refresh")
}

fn link(path: &Path, target: &Path, stage: &Path) -> io::Result<()> {
    let tmp = stage.join("next-link");
    symlink(target, &tmp)?;
    let result = fs::rename(&tmp, path);
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// A live mode PATCH does not rewrite the last startup YAML.
fn previous(mut data: Vec<u8>, local: &Value) -> io::Result<Vec<u8>> {
    if let Some(mode) = local["mode"].as_str() {
        let invalid = || io::Error::other("Invalid runtime configuration. Run kokorobox restart.");
        let mut cfg: serde_yaml_ng::Value =
            serde_yaml_ng::from_slice(&data).map_err(|_| invalid())?;
        if !cfg.is_mapping() {
            return Err(invalid());
        }
        if cfg["mode"].as_str() != Some(mode) {
            cfg["mode"] = mode.into();
            data = serde_yaml_ng::to_string(&cfg)
                .map_err(|_| invalid())?
                .into_bytes();
        }
    }
    Ok(data)
}

// The CLI performs a sync on its main thread. Defer signals only for the
// live switch and rollback, so a disconnected SSH session cannot split state.
struct PendingSignals(libc::sigset_t);

impl PendingSignals {
    fn defer() -> io::Result<Self> {
        // SAFETY: POSIX initializes both sets here. The old mask is restored
        // on the same thread when the transaction ends.
        unsafe {
            let mut old = std::mem::zeroed();
            let mut mask = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            for signal in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM] {
                libc::sigaddset(&mut mask, signal);
            }
            let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut old);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }
            Ok(Self(old))
        }
    }
}
impl Drop for PendingSignals {
    fn drop(&mut self) {
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut());
        }
    }
}

pub fn apply(stage: &Path) -> io::Result<()> {
    let _lock = service::service_lock()?;
    let local = controller::local()?;
    let data = config::render(&fs::read(stage.join("config.yaml"))?, &local)?;
    validate(&data)?;
    let runtime = Path::new(RUN).join("config.yaml");
    let old = if status::running() {
        Some(previous(fs::read(&runtime)?, &local)?)
    } else {
        None
    };
    let _signals = PendingSignals::defer()?;
    publish(stage, &runtime, &data, old.as_deref(), |bytes| {
        reload(&local, bytes)
    })
}

fn publish(
    stage: &Path,
    runtime: &Path,
    data: &[u8],
    old: Option<&[u8]>,
    mut load: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let store = stage.parent().unwrap();
    let profiles = store.parent().unwrap();
    let profile = profiles.join("config.yaml");
    let active = Path::new(".kokoro/current/config.yaml");
    let current = store.join("current");
    let prior = if current.is_symlink() {
        Some(fs::read_link(&current)?)
    } else {
        None
    };
    let next = Path::new(stage.file_name().unwrap());
    if profile.is_file() && !profile.is_symlink() {
        service::atomic_write(&profiles.join("config.yaml.bak"), &fs::read(&profile)?)?;
    }
    let restore = old.filter(|last| *last != data);
    let mut update = || -> io::Result<()> {
        if restore.is_some() {
            load(data)?;
            service::atomic_write(runtime, data)?;
        }
        link(&current, next, stage)?;
        if !fs::read_link(&profile).is_ok_and(|p| p == active) {
            link(&profile, active, stage)?;
        }
        Ok(())
    };
    if let Err(error) = update() {
        let link_result = if fs::read_link(&current).is_ok_and(|p| p == next) {
            match prior.as_ref() {
                Some(p) => link(&current, p, stage),
                None => fs::remove_file(&current),
            }
        } else {
            Ok(())
        };
        let restored = if let Some(last) = restore {
            load(last).and_then(|_| service::atomic_write(runtime, last))
        } else {
            Ok(())
        };
        if link_result.is_err() || restored.is_err() {
            return Err(io::Error::other(
                "Reload failed. Restart to recover the saved profile.",
            ));
        }
        if restore.is_some() {
            return Err(io::Error::other(
                "Could not apply the new profile. Previous profile restored.",
            ));
        }
        return Err(error);
    }
    if let Some(p) = prior.filter(|p| {
        p != next
            && p.parent() == Some(Path::new(""))
            && p.to_str()
                .and_then(|s| s.strip_prefix("profile-"))
                .is_some_and(|s| {
                    !s.is_empty()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
    }) {
        let _ = fs::remove_dir_all(store.join(p));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_reload_or_publication_restores_links_and_live_mode() {
        for fail_reload in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let store = root.path().join(".kokoro");
            let stage = store.join("profile-new");
            let current = store.join("current");
            let runtime = root.path().join("running.yaml");
            fs::create_dir_all(&stage).unwrap();
            symlink("profile-old", &current).unwrap();
            if !fail_reload {
                fs::create_dir(root.path().join("config.yaml")).unwrap();
            }
            let old = previous(
                b"mode: rule\nrules: []\n".to_vec(),
                &json!({"mode":"direct"}),
            )
            .unwrap();
            assert!(String::from_utf8_lossy(&old).contains("mode: direct"));
            let mut calls = Vec::new();
            assert!(publish(&stage, &runtime, b"new", Some(&old), |buf| {
                calls.push(buf.to_vec());
                if fail_reload && calls.len() == 1 {
                    Err(io::Error::other("offline"))
                } else {
                    Ok(())
                }
            })
            .is_err());
            assert_eq!(calls, [b"new".to_vec(), old.clone()]);
            assert_eq!(fs::read(&runtime).unwrap(), old);
            assert_eq!(fs::read_link(&current).unwrap(), Path::new("profile-old"));
        }
    }

    #[test]
    fn unchanged_runtime_skips_reload_and_keeps_legacy_backup() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join(".kokoro/profile-new");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("config.yaml"), b"saved").unwrap();
        let profile = root.path().join("config.yaml");
        fs::write(&profile, b"legacy").unwrap();
        publish(
            &stage,
            &root.path().join("runtime"),
            b"same",
            Some(b"same"),
            |_| panic!("unexpected reload"),
        )
        .unwrap();
        assert_eq!(fs::read(profile).unwrap(), b"saved");
        assert_eq!(
            fs::read(root.path().join("config.yaml.bak")).unwrap(),
            b"legacy"
        );
    }
}
