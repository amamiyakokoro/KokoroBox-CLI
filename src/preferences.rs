//! Change live Mihomo preferences without restarting the process or closing connections.
use crate::{controller, proxy, service, status, Locale, ROOT};
use curl::easy::Easy;
use serde_json::{json, Value};
use std::{io, path::Path, time::Duration};

fn change(local: &Value, method: &str, path: &str, body: Value) -> io::Result<()> {
    let mut easy = controller::connection(local, path)?;
    easy.timeout(Duration::from_secs(3))?;
    easy.custom_request(method)?;
    easy.post_fields_copy(&serde_json::to_vec(&body)?)?;
    // Never send the controller's response body to stdout, including on errors.
    easy.write_function(|data| Ok(data.len()))?;
    if easy.perform().is_err() || easy.response_code()? != 204 {
        return Err(io::Error::other(
            "Mihomo rejected the change. Run kokorobox doctor.",
        ));
    }
    Ok(())
}

pub(crate) fn select(
    l: &Locale,
    group: Option<&str>,
    node: Option<&str>,
    json: bool,
) -> io::Result<i32> {
    // Never hold the service lock while waiting for terminal input.
    let Some((name, target)) = proxy::choose(l, group, node)? else {
        if json {
            println!("{}", json!({"cancelled":true}));
        }
        return Ok(0);
    };
    let _lock = service::service_lock()?;
    let current = proxy::groups()?
        .into_iter()
        .find(|g| g.name == name)
        .ok_or_else(|| io::Error::other("Proxy group changed. Select a node again."))?;
    let changed = activate(&current, &target)?;
    if json {
        println!(
            "{}",
            json!({"group":name, "selected":target, "changed":changed})
        );
    } else {
        println!("{name} → {target}");
    }
    Ok(0)
}

// Caller holds the service lock and has just reread the live selector.
pub(crate) fn activate(group: &proxy::Group, target: &str) -> io::Result<bool> {
    if !group.selectable() || !group.members.iter().any(|m| m == target) {
        return Err(io::Error::other(
            "Proxy group changed. Select a node again.",
        ));
    }
    let changed = group.selected != target;
    if changed {
        let local = controller::local()?;
        let path = format!("/proxies/{}", Easy::new().url_encode(group.name.as_bytes()));
        change(&local, "PUT", &path, json!({"name":target}))?;
        // Mihomo persists valid selector choices in its own cache (store-selected).
        let selected = controller::get(&local, &path, Duration::from_secs(2))?;
        if selected["now"] != target {
            return Err(io::Error::other("Could not confirm proxy selection."));
        }
    }
    Ok(changed)
}

pub(crate) fn configured(local: &Value) -> io::Result<&str> {
    match local.get("mode") {
        None => Ok("rule"),
        Some(value) => value
            .as_str()
            .filter(|s| matches!(*s, "rule" | "global" | "direct"))
            .ok_or_else(|| io::Error::other("Invalid routing mode.")),
    }
}

fn patch_mode(local: &Value, mode: &str) -> io::Result<()> {
    change(local, "PATCH", "/configs", json!({"mode":mode}))?;
    if !controller::proxy(local).is_some_and(|(_, active)| active == mode) {
        return Err(io::Error::other("Could not confirm the routing mode."));
    }
    Ok(())
}

pub(crate) fn mode(l: &Locale, target: Option<&str>, json: bool) -> io::Result<i32> {
    let _lock = service::service_lock()?;
    let mut local = controller::local()?;
    let saved = configured(&local)?.to_owned();
    let live = status::running();
    let active = if live {
        Some(
            controller::proxy(&local)
                .ok_or_else(|| io::Error::other("Controller unavailable"))?
                .1,
        )
    } else {
        None
    };
    let mode = target.or(active.as_deref()).unwrap_or(&saved);
    if let Some(requested) = target {
        let path = Path::new(ROOT).join("configs/client.json");
        let changed = active.as_deref().filter(|old| *old != requested);
        let mut apply = || -> io::Result<()> {
            if changed.is_some() {
                patch_mode(&local, requested)?;
            }
            if saved != requested {
                local["mode"] = json!(requested);
                service::atomic_write(&path, &serde_json::to_vec(&local)?)?;
            }
            Ok(())
        };
        if let Err(error) = apply() {
            if let Some(previous) = changed {
                patch_mode(&local, previous).map_err(|_| {
                    io::Error::other("Could not restore the previous mode. Run kokorobox restart.")
                })?;
            }
            return Err(error);
        }
    }
    if json {
        println!(
            "{}",
            json!({"mode": mode, "configured":target.unwrap_or(&saved), "running":live})
        );
    } else if live {
        println!("{}  {mode}", l.tr("Proxy mode"));
    } else {
        println!("{}  {mode} ({})", l.tr("Proxy mode"), l.tr("On next start"));
    }
    Ok(0)
}
