//! HTTP access to the local Mihomo controller.
use crate::{status, ROOT};
use curl::easy::{Easy, List};
use serde_json::Value;
use std::{
    fs::File,
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(crate) fn local() -> io::Result<Value> {
    Ok(serde_json::from_reader(File::open(
        Path::new(ROOT).join("configs/client.json"),
    )?)?)
}

pub(crate) fn connection(local: &Value, path: &str) -> io::Result<Easy> {
    if !path.starts_with('/') {
        return Err(io::Error::other("Invalid controller path"));
    }
    let port = local["controller"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| io::Error::other("Invalid controller port"))?;
    let token = local["secret"]
        .as_str()
        .filter(|s| !s.contains(['\r', '\n', '\0']))
        .ok_or_else(|| io::Error::other("Invalid controller secret"))?;
    let mut headers = List::new();
    headers.append(&format!("Authorization: Bearer {token}"))?;
    headers.append("Content-Type: application/json")?;
    let mut easy = Easy::new();
    easy.url(&format!("http://127.0.0.1:{port}{path}"))?;
    easy.proxy("")?;
    easy.http_headers(headers)?;
    easy.fail_on_error(true)?;
    Ok(easy)
}

pub(crate) fn get(local: &Value, path: &str, timeout: Duration) -> io::Result<Value> {
    let mut easy = connection(local, path)?;
    easy.timeout(timeout)?;
    let mut bytes = Vec::new();
    let result = {
        let mut transfer = easy.transfer();
        transfer.write_function(|chunk| {
            if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                return Ok(0);
            }
            bytes.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        transfer.perform()
    };
    let status = easy.response_code()?;
    if matches!(status, 408 | 504) || result.as_ref().is_err_and(|e| e.is_operation_timedout()) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    result?;
    if status != 200 {
        return Err(io::Error::other("Unexpected controller response"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn version(local: &Value, timeout: Duration) -> Option<String> {
    let response = get(local, "/version", timeout).ok()?;
    let version = response["version"].as_str()?;
    (!version.is_empty() && version.len() <= 128 && !version.chars().any(char::is_control))
        .then(|| version.to_owned())
}

// Only expose operational fields. /configs also contains credentials and network settings.
pub(crate) fn proxy(local: &Value) -> Option<(u16, String)> {
    let response = get(local, "/configs", Duration::from_millis(500)).ok()?;
    let port = u16::try_from(response["mixed-port"].as_u64()?).ok()?;
    let mode = response["mode"].as_str()?.to_ascii_lowercase();
    matches!(mode.as_str(), "rule" | "global" | "direct").then_some((port, mode))
}

pub(crate) fn wait_ready() -> io::Result<()> {
    let local = local()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(1) {
            break;
        }
        if status::running() && version(&local, remaining.min(Duration::from_millis(500))).is_some()
        {
            return Ok(());
        }
        thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err(io::Error::other(
        "Mihomo did not start. Check the local log.",
    ))
}

pub(crate) fn provider_counts(local: &Value) -> Option<(usize, usize)> {
    let json = get(local, "/providers/rules", Duration::from_secs(2)).ok()?;
    let providers = json["providers"].as_object()?;
    let mut populated = 0;
    for provider in providers.values() {
        if provider["ruleCount"].as_u64()? > 0 {
            populated += 1;
        }
    }
    Some((populated, providers.len()))
}
