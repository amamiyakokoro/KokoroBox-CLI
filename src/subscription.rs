use crate::api::{self, Body, Error, Format, Result, API};
use crate::{auth, metadata, status, Locale, ROOT};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};

pub(crate) fn lock(store: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(store.join("lock"))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(file)
}
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}
struct Edit {
    owner: String,
    before: Value,
    after: Value,
}
fn edit(l: &Locale, store: &Path, patch: Option<Value>) -> Result<Option<Edit>> {
    let (owner, before, options) = {
        let _lock = lock(store)?;
        let user = auth::account()?;
        let owner = user["osu_id"].as_str().ok_or(Error::Local)?.to_owned();
        let saved = metadata::read(&store.join("current/selections.json"))?;
        let before = saved.get(&owner).cloned().unwrap_or_else(|| json!({}));
        let options = fetch_options()?;
        (owner, before, options)
    };
    // Wait for the user without holding the subscription lock. update() rechecks
    // both the owner and the saved selection before publishing a new profile.
    let after = crate::selection::select(l, &options, &before, patch.as_ref())?;
    Ok(after.map(|after| Edit {
        owner,
        before,
        after,
    }))
}

fn query(url: &str) -> form_urlencoded::Parse<'_> {
    form_urlencoded::parse(url.split_once('?').map_or("", |(_, q)| q).as_bytes())
}
fn external(url: &str) -> Result<api::Response> {
    let mut uuid = query(url).filter(|(k, _)| k == "uuid");
    let mut client = query(url).filter(|(k, _)| k == "client");
    if !api::endpoint(url, "/api/config")
        || !uuid.next().is_some_and(|(_, v)| !v.is_empty())
        || uuid.next().is_some()
        || client.next().is_some_and(|(_, v)| v != "meta")
        || client.next().is_some()
    {
        return Err(Error::Message(
            "Use the Kokoro external Mihomo subscription URL.",
        ));
    }
    api::request(
        url,
        &Body::Get,
        None,
        Format::Profile,
        Duration::from_secs(30),
    )
}
fn account_profile(settings: Option<&Value>) -> Result<(api::Response, String)> {
    let mut params = settings.cloned().unwrap_or_else(|| json!({}));
    params
        .as_object_mut()
        .ok_or(Error::Local)?
        .insert("format".into(), json!("mihomo"));
    let resolved = match auth::authorized(
        &format!("{API}/subscription/resolve"),
        &Body::Json(&params),
        Format::Json,
    ) {
        Err(Error::Http { status: 422, .. }) if settings.is_some() => {
            return Err(Error::Message(
                "Subscription selection is no longer available. Run kokorobox select.",
            ))
        }
        other => api::object(&other?)?,
    };
    let url = resolved["authenticated_config_url"].as_str().unwrap_or("");
    if resolved["format"] != "mihomo"
        || !api::endpoint(url, "/api/app/subscription/config")
        || !api::yaml_type(resolved["content_type"].as_str().unwrap_or(""))
    {
        return Err(Error::Message(
            "Kokoro returned an incompatible profile or download address.",
        ));
    }
    Ok((
        auth::authorized(url, &Body::Get, Format::Profile)?,
        url.to_owned(),
    ))
}

fn update(
    l: &Locale,
    store: &Path,
    imported: Option<String>,
    edit: Option<Edit>,
) -> Result<(metadata::Headers, bool)> {
    let profile = Path::new(ROOT).join("yamls/config.yaml");
    let active =
        fs::read_link(&profile).is_ok_and(|v| v == Path::new(".kokoro/current/config.yaml"));
    let current = store.join("current");
    let old_info = if active {
        metadata::read(&current.join("active.json"))?
    } else {
        json!({})
    };
    let old_url = if active && current.join("url").try_exists()? {
        Some(fs::read_to_string(current.join("url"))?.trim().to_owned())
    } else {
        None
    };
    let mut url = imported;
    if url.is_none() && edit.is_none() {
        url.clone_from(&old_url);
        if url.is_none() && old_info["source"] == "external" {
            return Err(Error::Message(
                "Use the Kokoro external Mihomo subscription URL.",
            ));
        }
    }
    let mut saved = metadata::read(&current.join("selections.json"))?;
    let mut changed_selection = false;
    let (response, resolved, mut info) = if let Some(link) = &url {
        (external(link)?, link.clone(), json!({"source":"external"}))
    } else {
        if !Path::new(ROOT).join(auth::SESSION).try_exists()? {
            return Err(Error::Session(if active {
                "Sign in with kokorobox login to refresh this account profile."
            } else {
                "Run kokorobox login or kokorobox subscribe first."
            }));
        }
        let user = auth::account()?;
        let owner = user["osu_id"].as_str().ok_or(Error::Local)?;
        let expected = edit
            .as_ref()
            .map(|e| e.owner.as_str())
            .or_else(|| old_info["account_id"].as_str());
        if expected.is_some_and(|id| id != owner) {
            return Err(Error::Message(
                "The signed-in account changed. Run kokorobox select again.",
            ));
        }
        if let Some(edit) = edit {
            let before = saved.get(owner).cloned().unwrap_or_else(|| json!({}));
            if before != edit.before {
                return Err(Error::Message(
                    "Subscription settings changed. Run kokorobox select again.",
                ));
            }
            changed_selection = before != edit.after;
            saved[owner] = edit.after;
        }
        let (response, resolved) = account_profile(saved.get(owner))?;
        (
            response,
            resolved,
            json!({"source":"account","account_id":owner}),
        )
    };
    let settings = info["account_id"].as_str().and_then(|id| saved.get(id));
    for key in metadata::FIELDS {
        if let Some(value) = settings.and_then(|s| s.get(key)) {
            info[key] = value.clone();
        }
    }
    // URLs can carry credentials. Persist only recognized preference fields.
    for (field, value) in query(&resolved) {
        if value.is_empty() || value.chars().any(char::is_control) {
            continue;
        }
        let value = value.as_ref();
        match field.as_ref() {
            key @ ("plan" | "protocol" | "isp" | "mode" | "rule_source" | "final_route") => {
                info[key] = json!(value)
            }
            "rule" if url.is_some() => info["rule_source"] = json!(value),
            "match" if url.is_some() => {
                info["final_route"] = json!(if value == "direct" { "direct" } else { "proxy" })
            }
            "rule_update" if url.is_some() => {
                info["rule_provider_auto_update"] = json!(value == "enable")
            }
            "rule_provider_auto_update" | "profile_update" => {
                if let Ok(toggle) = value.parse::<bool>() {
                    let key = if field == "profile_update" {
                        "profile_auto_update"
                    } else {
                        "rule_provider_auto_update"
                    };
                    info[key] = json!(toggle);
                }
            }
            "update" if url.is_some() && value == "off" => {
                info["profile_auto_update"] = json!(false)
            }
            "profile_update_hours" | "update" => {
                if let Some(hours) = value.parse::<u16>().ok().filter(|n| (1..=720).contains(n)) {
                    info["profile_update_hours"] = json!(hours);
                    if field == "update" {
                        info["profile_auto_update"] = json!(true);
                    }
                }
            }
            _ => (),
        }
    }
    if active
        && !changed_selection
        && old_url == url
        && old_info == info
        && fs::read(&profile)? == response.body
    {
        return Ok((response.headers, false));
    }
    let stage = tempfile::Builder::new()
        .prefix("profile-")
        .tempdir_in(store)?;
    write_private(&stage.path().join("config.yaml"), &response.body)?;
    write_private(
        &stage.path().join("active.json"),
        &serde_json::to_vec(&info)?,
    )?;
    if saved != json!({}) {
        write_private(
            &stage.path().join("selections.json"),
            &serde_json::to_vec(&saved)?,
        )?;
    }
    if let Some(link) = url {
        write_private(&stage.path().join("url"), link.as_bytes())?;
    }
    // The service backend validates, reloads and publishes together under its service lock.
    let result = crate::runtime::apply(stage.path());
    if result.is_ok()
        || fs::read_link(&current)
            .is_ok_and(|target| Some(target.as_os_str()) == stage.path().file_name())
    {
        let _ = stage.keep();
    }
    if let Err(e) = result {
        eprintln!("{}", l.tr(&e.to_string()));
        return Err(Error::Reported);
    }
    Ok((response.headers, true))
}

fn fetch_options() -> Result<Value> {
    api::object(&auth::authorized(
        &format!("{API}/subscription/options"),
        &Body::Get,
        Format::Json,
    )?)
}

fn label(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

// Expose only the fields needed for "subscription set", never arbitrary API data.
fn options(l: &Locale, json: bool) -> Result<()> {
    let opts = fetch_options()?;
    let invalid = || Error::Message("Invalid Kokoro subscription options.");
    let array = |key: &str| opts[key].as_array().ok_or_else(invalid);
    if !array("formats")?.iter().any(|row| row["value"] == "mihomo") {
        return Err(Error::Message("This account has no Mihomo format."));
    }
    let plans = array("plans")?
        .iter()
        .map(|plan| {
            let name = label(&plan["name"]).ok_or_else(invalid)?;
            let isps: Vec<_> = plan["supported_isps"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .filter_map(label)
                .collect();
            Ok(json!({"name":name, "supported_isps": isps}))
        })
        .collect::<Result<Vec<_>>>()?;
    let protocols = array("protocols")?
        .iter()
        .map(|row| {
            let key = label(&row["value"]).ok_or_else(invalid)?;
            Ok(json!({"value": key, "supports_direct": row["supports_direct"] == true}))
        })
        .collect::<Result<Vec<_>>>()?;
    let isps: Vec<_> = array("isps")?
        .iter()
        .filter_map(|v| label(&v["value"]))
        .collect();
    let sources: Vec<_> = array("rule_sources")?.iter().filter_map(label).collect();
    let routes: Vec<_> = array("final_routes")?.iter().filter_map(label).collect();
    let min = opts["profile_update"]["min_hours"]
        .as_u64()
        .ok_or_else(invalid)?;
    let max = opts["profile_update"]["max_hours"]
        .as_u64()
        .ok_or_else(invalid)?;
    if json {
        println!(
            "{}",
            json!({
                "plans": plans, "protocols": protocols, "isps":isps,
                "rule_sources": sources, "final_routes":routes,
                "profile_update":{"min_hours":min,"max_hours":max}
            })
        );
    } else {
        for plan in plans {
            let supported = plan["supported_isps"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(label)
                .filter(|v| *v != "all")
                .collect::<Vec<_>>();
            let extra = if supported.is_empty() {
                String::new()
            } else {
                format!(", {}", supported.join(", "))
            };
            println!(
                "{}  {}  (ISP: default{extra})",
                l.tr("Plan"),
                plan["name"].as_str().unwrap()
            );
        }
        for protocol in protocols {
            let modes = if protocol["supports_direct"] == true {
                "relay, direct"
            } else {
                "relay"
            };
            println!(
                "{}  {}  ({modes})",
                l.tr("Protocol"),
                protocol["value"].as_str().unwrap()
            );
        }
        println!("{}  {}", l.tr("Rule source"), sources.join(", "));
        println!("{}  {}", l.tr("Final route"), routes.join(", "));
        println!("{}  {min}–{max}", l.tr("Update interval (hours)"));
    }
    Ok(())
}

pub(crate) fn snapshot() -> io::Result<Value> {
    let mut data = metadata::snapshot(Path::new(ROOT))?;
    data["schedule"] = crate::schedule::snapshot().unwrap_or(Value::Null);
    Ok(data)
}

fn whoami(json: bool) -> Result<()> {
    let user = auth::account()?;
    let id = user["osu_id"].as_str().ok_or(Error::Local)?;
    let name = label(&user["username"]);
    if json {
        println!("{}", json!({"osu_id": id, "username": name}));
    } else if let Some(name) = name {
        println!("{name} (osu! {id})");
    } else {
        println!("osu! {id}");
    }
    Ok(())
}

fn offer(l: &Locale, key: &str) -> Result<bool> {
    print!("{} ", l.tr(key));
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub fn run(command: &str, l: &Locale, json: bool, patch: Option<Value>) -> Result<()> {
    if command == "show" {
        let data = snapshot()?;
        if json {
            println!("{data}");
        } else {
            let mut out = Vec::new();
            status::write_subscription(&mut out, l, &data)?;
            io::stdout().lock().write_all(&out)?;
        }
        return Ok(());
    }

    let store = Path::new(ROOT).join("yamls/.kokoro");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&store)?;
    let mut imported = None;
    let mut selected = None;
    match command {
        "login" => {
            auth::login(l, &store)?;
            println!(
                "{}",
                l.tr("Signed in. Use kokorobox select to switch to an account subscription.")
            );
            if io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && !Path::new(ROOT).join("yamls/config.yaml").try_exists()?
                && offer(l, "Choose your first subscription now? [y/N]")?
            {
                run("select", l, false, None)?;
                let sub = metadata::snapshot(Path::new(ROOT))?;
                if sub["source"] == "account"
                    && !matches!(sub["state"].as_str(), Some("expired" | "exhausted"))
                    && !status::running()
                    && offer(l, "Start Mihomo now? [y/N]")?
                {
                    if let Err(e) = crate::service::dispatch(&["start"], l) {
                        eprintln!("{}", l.tr(&e.to_string()));
                        return Err(Error::Reported);
                    }
                }
            }
            return Ok(());
        }
        "subscribe" => {
            let input = if io::stdin().is_terminal() {
                rpassword::prompt_password(l.tr("Kokoro Mihomo subscription URL: "))?
            } else {
                let mut s = String::new();
                io::stdin().read_line(&mut s)?;
                s.trim_end_matches(['\r', '\n']).to_owned()
            };
            imported = Some(input);
        }
        "select" | "set" => {
            selected = edit(l, &store, patch)?;
            if selected.is_none() {
                if command == "set" {
                    return Err(Error::Local);
                }
                println!("{}", l.tr("Selection cancelled."));
                return Ok(());
            }
        }
        "sync" => (),
        _ => {
            let _lock = lock(&store)?;
            return match command {
                "logout" => {
                    auth::logout(&store)?;
                    println!("{}", l.tr("Signed out."));
                    if metadata::snapshot(Path::new(ROOT))
                        .is_ok_and(|sub| sub["source"] == "account")
                    {
                        println!("{}",l.tr("The saved account profile remains available locally. Sign in again to sync."));
                    }
                    Ok(())
                }
                "whoami" => whoami(json),
                "options" => options(l, json),
                _ => Err(Error::Message("Unknown Kokoro command.")),
            };
        }
    }
    let _lock = lock(&store)?;
    apply(l, &store, imported, selected, json)
}

pub(crate) fn active_account(store: &Path, owner: &str) -> Result<bool> {
    let profile = Path::new(ROOT).join("yamls/config.yaml");
    if !profile.is_file()
        || !fs::read_link(profile).is_ok_and(|p| p == Path::new(".kokoro/current/config.yaml"))
        || store.join("current/url").try_exists()?
    {
        return Ok(false);
    }
    let info = metadata::read(&store.join("current/active.json"))?;
    Ok(info["source"] == "account" && info["account_id"] == owner)
}

// A cloud editor may be left open while another terminal changes subscriptions.
pub(crate) fn sync_after_rule_change(l: &Locale, store: &Path, owner: &str) -> Result<()> {
    let _lock = lock(store)?;
    if !active_account(store, owner)? || auth::account()?["osu_id"] != owner {
        return Err(Error::Message(
            "The active account subscription changed. Sync skipped.",
        ));
    }
    apply(l, store, None, None, false)
}

fn apply(
    l: &Locale,
    store: &Path,
    imported: Option<String>,
    selected: Option<Edit>,
    json: bool,
) -> Result<()> {
    let sync = imported.is_none() && selected.is_none();
    let (headers, changed) = match update(l, store, imported, selected) {
        Ok(result) => result,
        Err(e) => {
            // A rejected edit/import says nothing about the previously active subscription.
            if sync {
                let _ = metadata::record(store, None);
            }
            return Err(e);
        }
    };
    let observation = metadata::record(store, Some((&headers, changed)))?;
    let state = &observation["state"];
    if json {
        println!(
            "{}",
            json!({"changed": changed, "state": state, "last_success_at":observation["last_success_at"]})
        );
    } else {
        println!(
            "{}",
            l.tr(if changed {
                "Subscription updated."
            } else {
                "Profile is current."
            })
        );
        match state.as_str() {
            Some("expired") => eprintln!("{}", l.tr("Subscription expired.")),
            Some("exhausted") => eprintln!("{}", l.tr("Subscription quota exhausted.")),
            _ => (),
        }
    }
    Ok(())
}
