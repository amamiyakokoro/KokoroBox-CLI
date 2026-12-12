//! Read only the public fields needed for diagnostics. The raw controller data
//! also contains provider URLs, connection IDs, process paths and addresses.
use crate::{controller, service, status, Locale};
use curl::easy::Easy;
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    time::Duration,
};

fn text(value: &Value) -> &str {
    value
        .as_str()
        .filter(|s| !s.chars().any(char::is_control) && !s.contains("://") && !s.contains("uuid="))
        .unwrap_or("")
}

fn invalid() -> io::Error {
    io::Error::other("Invalid response from Mihomo.")
}

fn provider_rows(data: &Value) -> io::Result<Vec<Value>> {
    data["providers"]
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .filter(|(n, _)| crate::proxy::valid(n))
        .map(|(n, p)| {
            Ok(json!({"name":n, "behavior":text(&p["behavior"]),
            "type":text(&p["vehicleType"]), "count":p["ruleCount"].as_u64().ok_or_else(invalid)?,
            "updated_at":text(&p["updatedAt"])}))
        })
        .collect()
}

fn connections(data: &Value) -> io::Result<Vec<Value>> {
    // Mihomo emits a nil slice when there are no active connections.
    if data.get("connections") == Some(&Value::Null) {
        return Ok(Vec::new());
    }
    Ok(data["connections"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|c| {
            let meta = &c["metadata"];
            let host = text(&meta["host"]);
            let destination = if host.is_empty() {
                text(&meta["destinationIP"])
            } else {
                host
            };
            let chain: Vec<_> = c["chains"]
                .as_array()
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            json!({"destination":destination, "network":text(&meta["network"]),
               "rule":text(&c["rule"]), "payload":text(&c["rulePayload"]), "chains":chain})
        })
        .collect())
}

fn refresh(local: &Value, name: &str) -> io::Result<()> {
    let path = format!(
        "/providers/rules/{}",
        Easy::new().url_encode(name.as_bytes())
    );
    let mut easy = controller::connection(local, &path)?;
    easy.timeout(Duration::from_secs(30))?;
    easy.custom_request("PUT")?;
    easy.write_function(|chunk| Ok(chunk.len()))?;
    easy.perform()?;
    if easy.response_code()? != 204 {
        return Err(invalid());
    }
    Ok(())
}

pub fn run(l: &Locale, op: &str, name: Option<&str>, json: bool) -> io::Result<i32> {
    let _guard = if op == "refresh" {
        Some(service::service_lock()?)
    } else {
        None
    };
    if !status::running() {
        return Err(io::Error::other("Run kokorobox start to start Mihomo."));
    }
    let local = controller::local()?;
    let get = |path| controller::get(&local, path, Duration::from_secs(3));
    let mut out = io::stdout().lock();
    let mut failed = false;
    let rows: Vec<Value> = match op {
        "list" => {
            let data = get("/rules")?;
            data["rules"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|r| {
                    json!({
                        "type": text(&r["type"]),
                        "payload": text(&r["payload"]),
                        "target": text(&r["proxy"])
                    })
                })
                .collect()
        }
        "connections" => connections(&get("/connections")?)?,
        "providers" => provider_rows(&get("/providers/rules")?)?,
        "refresh" => {
            let mut rows = Vec::new();
            for p in provider_rows(&get("/providers/rules")?)? {
                let provider = text(&p["name"]);
                if !text(&p["type"]).eq_ignore_ascii_case("http")
                    || name.is_some_and(|n| n != provider)
                {
                    continue;
                }
                let ok = refresh(&local, provider).is_ok();
                failed |= !ok;
                rows.push(json!({"name":provider,"updated":ok}));
            }
            if name.is_some() && rows.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Unknown HTTP provider. Run kokorobox rules providers.",
                ));
            }
            rows
        }
        _ => unreachable!(),
    };
    if json {
        let key = match op {
            "list" => "rules",
            "refresh" => "results",
            _ => op,
        };
        writeln!(out, "{}", json!({(key):rows}))?;
    } else if rows.is_empty() {
        writeln!(out, "{}", l.tr("No matching entries."))?;
    } else {
        for (i, r) in rows.iter().enumerate() {
            match op {
                "list" => writeln!(
                    out,
                    "{}  {} {} → {}",
                    i + 1,
                    text(&r["type"]),
                    text(&r["payload"]),
                    text(&r["target"])
                )?,
                "providers" => writeln!(
                    out,
                    "{}  {} · {}  {}  {}",
                    text(&r["name"]),
                    text(&r["type"]),
                    text(&r["behavior"]),
                    r["count"],
                    text(&r["updated_at"])
                )?,
                "refresh" => writeln!(
                    out,
                    "{}  {}",
                    text(&r["name"]),
                    l.tr(if r["updated"] == true {
                        "Updated"
                    } else {
                        "Failed"
                    })
                )?,
                _ => writeln!(
                    out,
                    "{} {}  {} {} → {}",
                    text(&r["network"]),
                    text(&r["destination"]),
                    text(&r["rule"]),
                    text(&r["payload"]),
                    r["chains"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(text)
                        .collect::<Vec<_>>()
                        .join(" · ")
                )?,
            }
        }
    }
    Ok(i32::from(failed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_data_only_retains_routing_fields() {
        assert!(connections(&json!({"connections":null}))
            .unwrap()
            .is_empty());
        assert!(connections(&json!({})).is_err());
        let c=connections(&json!({"connections":[{"id":"private","metadata":{"sourceIP":"private",
            "host":"one.test","processPath":"private"},"chains":["Tokyo"],"rule":"Domain","rulePayload":"one.test"}]})).unwrap();
        assert_eq!(c[0]["destination"], "one.test");
        assert_eq!(c[0]["rule"], "Domain");
        assert!(!json!(c).to_string().contains("private"));
        let p = provider_rows(
            &json!({"providers":{"test":{"vehicleType":"HTTP","ruleCount":12,"url":"private"},
            "..":{}, "hidden\n":{}}}),
        )
        .unwrap();
        assert_eq!(p.len(), 1);
        assert!(!json!(p).to_string().contains("private"));
    }
}
