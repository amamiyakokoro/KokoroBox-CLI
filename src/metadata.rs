//! A local, non-secret subscription snapshot. A refresh can change quota even
//! when Mihomo's YAML is byte-for-byte unchanged.
use serde_json::{json, Value};
use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

struct Usage {
    used: u64,
    total: u64,
    expires: Option<u64>,
}

fn usage(value: &str) -> Option<Usage> {
    let (mut upload, mut download, mut total, mut expires) = (None, None, None, None);
    for pair in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, number) = pair.split_once('=')?;
        let field = match name.trim() {
            "upload" => &mut upload,
            "download" => &mut download,
            "total" => &mut total,
            "expire" => &mut expires,
            _ => continue,
        };
        if field.replace(number.trim().parse::<u64>().ok()?).is_some() {
            return None;
        }
    }
    Some(Usage {
        used: upload?.checked_add(download?)?,
        total: total?,
        expires: expires.filter(|t| *t > 0),
    })
}

#[derive(Default)]
pub(crate) struct Headers {
    usage: Option<Usage>,
    interval: Option<u64>,
}

impl Headers {
    pub(crate) fn parse(&mut self, name: &str, value: &str) {
        if name.eq_ignore_ascii_case("subscription-userinfo") {
            self.usage = usage(value);
        } else if name.eq_ignore_ascii_case("profile-update-interval") {
            self.interval = value.parse().ok().filter(|v| (1..=720).contains(v));
        }
    }

    fn values(&self) -> Value {
        let usage = self.usage.as_ref();
        json!({
            "used_bytes": usage.map(|v| v.used),
            "total_bytes": usage.map(|v| v.total),
            "expires_at": usage.and_then(|v| v.expires),
            "interval_hours": self.interval
        })
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn state(info: &Value, time: u64) -> &'static str {
    if info["expires_at"].as_u64().is_some_and(|t| t <= time) {
        return "expired";
    }
    match (info["used_bytes"].as_u64(), info["total_bytes"].as_u64()) {
        (Some(used), Some(total)) if total != 0 && used >= total => "exhausted",
        (Some(_), Some(_)) => "active",
        _ => "unknown",
    }
}

pub(crate) fn read(path: &Path) -> io::Result<Value> {
    match fs::File::open(path) {
        Ok(f) => {
            let data: Value = serde_json::from_reader(f)?;
            if !data.is_object() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid subscription metadata",
                ));
            }
            Ok(data)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e),
    }
}

// Keep observations separate from immutable profile generations. Ignore a
// previous generation's quota if interrupted between publication and recording.
pub(crate) fn record(store: &Path, result: Option<(&Headers, bool)>) -> io::Result<Value> {
    let dest = store.join("sync.json");
    let time = now();
    let generation = fs::read_link(store.join("current")).ok();
    let mut data = if let Some((headers, changed)) = result {
        let mut data = headers.values();
        data["generation"] = json!(generation);
        data["last_success_at"] = json!(time);
        data["last_result"] = json!(if changed { "updated" } else { "unchanged" });
        data
    } else {
        let mut data = read(&dest)?;
        if data["generation"] != json!(generation) {
            data = json!({"generation": generation});
        }
        data["last_result"] = json!("failed");
        data
    };
    data["last_attempt_at"] = json!(time);
    let mut tmp = tempfile::NamedTempFile::new_in(store)?;
    serde_json::to_writer(&mut tmp, &data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dest).map_err(|e| e.error)?;
    data["state"] = json!(state(&data, time));
    Ok(data)
}

pub(crate) const FIELDS: [&str; 9] = [
    "plan",
    "protocol",
    "isp",
    "mode",
    "rule_source",
    "final_route",
    "rule_provider_auto_update",
    "profile_auto_update",
    "profile_update_hours",
];

pub(crate) fn snapshot(root: &Path) -> io::Result<Value> {
    let store = root.join("yamls/.kokoro");
    let profile = root.join("yamls/config.yaml");
    let mut data = json!({"source":"none","state":"unknown"});
    const METRICS: [&str; 7] = [
        "used_bytes",
        "total_bytes",
        "expires_at",
        "interval_hours",
        "last_success_at",
        "last_attempt_at",
        "last_result",
    ];
    for key in FIELDS.into_iter().chain(METRICS) {
        data[key] = Value::Null;
    }
    if !profile.is_file() {
        return Ok(data);
    }
    if !fs::read_link(&profile).is_ok_and(|p| p == Path::new(".kokoro/current/config.yaml")) {
        data["source"] = json!("local");
        return Ok(data);
    }
    let generation = fs::read_link(store.join("current"))?;
    let current = store.join(&generation);
    let info = read(&current.join("active.json"))?;
    data["source"] = json!(if current.join("url").is_file() {
        "external"
    } else {
        "account"
    });
    // v0.3.1 stored just plan, protocol and rule_source in active.json.
    // Only consult the matching account's preferences on an older installation.
    let mut settings = Value::Null;
    if data["source"] == "account" && info.get("mode").is_none() {
        if let Some(owner) = info["account_id"].as_str() {
            settings = read(&current.join("selections.json"))?[owner].take();
        }
    }
    for key in FIELDS {
        data[key] = info.get(key).unwrap_or(&settings[key]).clone();
    }
    let observed = read(&store.join("sync.json"))?;
    if observed["generation"] == json!(generation) {
        for key in METRICS {
            data[key] = observed[key].clone();
        }
        data["state"] = json!(state(&data, now()));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn quota_is_distinct_from_expiry_and_unknown() {
        let mut h = Headers::default();
        assert_eq!(state(&h.values(), 10), "unknown");
        h.parse(
            "Subscription-Userinfo",
            "upload=2; download=8; total=10; expire=100",
        );
        h.parse("Profile-Update-Interval", "24");
        assert_eq!(h.interval, Some(24));
        assert_eq!(state(&h.values(), 99), "exhausted");
        assert_eq!(state(&h.values(), 100), "expired");
        h.parse("subscription-userinfo", "upload=1;download=100;total=0");
        assert_eq!(state(&h.values(), 101), "active");
        h.parse("profile-update-interval", "721");
        assert_eq!(h.interval, None);
        for bad in [
            "upload=1;download=1",
            "total=2;upload=0;download=4;download=0",
            "upload=18446744073709551615;download=1;total=0",
        ] {
            assert!(usage(bad).is_none());
        }
    }

    #[test]
    fn failed_sync_keeps_usage_but_switching_generation_never_inherits_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let store = root.join("yamls/.kokoro");
        fs::create_dir_all(store.join("profile-one")).unwrap();
        fs::write(store.join("profile-one/config.yaml"), "rules: []").unwrap();
        symlink("profile-one", store.join("current")).unwrap();
        symlink(
            ".kokoro/current/config.yaml",
            root.join("yamls/config.yaml"),
        )
        .unwrap();
        fs::write(
            store.join("profile-one/active.json"),
            br#"{"account_id":"123","plan":"Basic"}"#,
        )
        .unwrap();
        fs::write(
            store.join("profile-one/selections.json"),
            br#"{"123":{"mode":"relay","plan":"old"},"456":{"isp":"private"}}"#,
        )
        .unwrap();
        let mut h = Headers::default();
        h.parse("subscription-userinfo", "upload=1; download=20; total=100");
        record(&store, Some((&h, true))).unwrap();
        record(&store, None).unwrap();
        let s = snapshot(root).unwrap();
        assert_eq!(s["used_bytes"], 21);
        assert_eq!(s["mode"], "relay");
        assert_eq!(s["plan"], "Basic");
        assert!(s["isp"].is_null() && s.get("account_id").is_none());
        assert_eq!(s["last_result"], "failed");
        fs::rename(store.join("profile-one"), store.join("profile-two")).unwrap();
        fs::remove_file(store.join("current")).unwrap();
        symlink("profile-two", store.join("current")).unwrap();
        assert_eq!(snapshot(root).unwrap()["state"], "unknown");
    }
}
