//! Local listener settings and the runtime overlay on a downloaded Mihomo profile.
use crate::{controller, preferences, service, Locale, ROOT};
use curl::easy::Easy;
use serde_json::{json, Value};
use serde_yaml_ng::{self as yaml, Mapping, Value as Yaml};
use std::{
    collections::HashMap,
    fmt::Write,
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};

fn new_secret() -> io::Result<String> {
    let mut bytes = [0u8; 24];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut secret = String::with_capacity(48);
    for byte in bytes {
        write!(secret, "{byte:02x}").unwrap();
    }
    Ok(secret)
}

pub(crate) fn init() -> io::Result<()> {
    let _lock = service::service_lock()?;
    init_at(&Path::new(ROOT).join("configs"))
}

fn init_at(dir: &Path) -> io::Result<()> {
    let config = dir.join("client.json");
    if config.try_exists()? {
        return Ok(());
    }
    let legacy = match fs::read_to_string(dir.join("KokoroBox.cfg")) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    // Treat legacy settings as data. Never execute them as shell code.
    let fields: HashMap<_, _> = legacy.lines().filter_map(|s| s.split_once('=')).collect();
    let get = |key| fields.get(key).copied().unwrap_or("");
    let port = |key, default| {
        let s = get(key);
        s.parse::<u16>()
            .ok()
            .filter(|p| *p != 0 && s.bytes().all(|c| c.is_ascii_digit()))
            .unwrap_or(default)
    };
    let secret = match get("secret") {
        "" => new_secret()?,
        saved => saved.to_owned(),
    };
    let settings = json!({
        "port": port("mix_port", 7890), "controller": port("db_port", 9999),
        "secret": secret, "authentication": get("authentication"),
        "transparent": matches!(get("firewall_area"), "2" | "3")
    });
    service::atomic_write(&config, &serde_json::to_vec(&settings)?)
}

fn invalid() -> io::Error {
    io::Error::other("Mihomo rejected the downloaded configuration.")
}

fn settings_error() -> io::Error {
    io::Error::other("Invalid client settings. Check /etc/KokoroBox/configs/client.json.")
}

fn port(value: &Value) -> io::Result<u16> {
    value
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(settings_error)
}

fn authentication(local: &Value) -> io::Result<Option<&str>> {
    match local.get("authentication") {
        None => Ok(None),
        Some(value) => {
            let auth = value
                .as_str()
                .filter(|s| !s.contains(['\n', '\r', '\0']))
                .ok_or_else(settings_error)?;
            Ok((!auth.is_empty()).then_some(auth))
        }
    }
}

fn section<'a>(config: &'a mut Mapping, key: &str) -> io::Result<&'a mut Mapping> {
    config
        .entry(key.into())
        .or_insert_with(|| Mapping::new().into())
        .as_mapping_mut()
        .ok_or_else(invalid)
}

// Resolve children first. A merge can itself inherit another mapping with
// listener settings, and no unexpanded merge must reach the final overlay.
fn expand(value: &mut Yaml) -> io::Result<()> {
    match value {
        Yaml::Mapping(map) => {
            for child in map.values_mut() {
                expand(child)?;
            }
            if map.contains_key("<<") {
                value.apply_merge().map_err(|_| invalid())?;
            }
        }
        Yaml::Sequence(sequence) => {
            for child in sequence {
                expand(child)?;
            }
        }
        Yaml::Tagged(tag) => expand(&mut tag.value)?,
        _ => (),
    }
    Ok(())
}

pub(crate) fn render(content: &[u8], local: &Value) -> io::Result<Vec<u8>> {
    // Keep the YAML value tree intact. JSON conversion can change scalar types
    // and diagnostics from a YAML parser can include subscription secrets.
    let mut doc: Yaml = yaml::from_slice(content).map_err(|_| invalid())?;
    expand(&mut doc)?;
    let config = doc.as_mapping_mut().ok_or_else(invalid)?;
    // Kokoro supplies routing policy. The local installation owns all listeners.
    for key in [
        "port",
        "socks-port",
        "redir-port",
        "tproxy-port",
        "listeners",
        "external-ui",
        "external-ui-url",
        "external-controller-tls",
        "external-controller-unix",
        "external-controller-pipe",
        "external-doh-server",
        "tunnels",
        "ss-config",
        "vmess-config",
        "authentication",
        "skip-auth-prefixes",
    ] {
        config.shift_remove(key);
    }
    let secret = local["secret"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(['\n', '\r', '\0']))
        .ok_or_else(settings_error)?;
    let controller = port(&local["controller"])?;
    section(config, "profile")?.insert("store-selected".into(), true.into());
    config.insert("mixed-port".into(), port(&local["port"])?.into());
    config.insert("allow-lan".into(), false.into());
    config.insert("bind-address".into(), "127.0.0.1".into());
    config.insert(
        "external-controller".into(),
        format!("127.0.0.1:{controller}").into(),
    );
    config.insert("secret".into(), secret.into());
    config.insert("mode".into(), preferences::configured(local)?.into());
    if let Some(auth) = authentication(local)? {
        config.insert("authentication".into(), vec![auth].into());
    }
    let transparent = local["transparent"].as_bool().ok_or_else(settings_error)?;
    let tun = if transparent {
        config.entry("ipv6".into()).or_insert(true.into());
        config.insert("routing-mark".into(), 0x4B43.into());
        let dns = section(config, "dns")?;
        dns.insert("enable".into(), true.into());
        dns.entry("nameserver".into())
            .or_insert_with(|| vec!["1.1.1.1", "8.8.8.8"].into());
        json!({
            "enable":true, "device":"kbox0", "stack":"system",
            "auto-route":false, "auto-redirect":false, "auto-detect-interface":true,
            "dns-hijack":["any:53","tcp://any:53"]
        })
    } else {
        json!({"enable":false})
    };
    config.insert("tun".into(), yaml::to_value(tun).map_err(|_| invalid())?);
    if let Some(dns) = config.get_mut("dns").and_then(Yaml::as_mapping_mut) {
        dns.shift_remove("listen");
    }
    Ok(yaml::to_string(&doc).map_err(|_| invalid())?.into_bytes())
}

fn probe_proxy(local: &Value) -> io::Result<bool> {
    let port = port(&local["port"])?;
    let mut easy = Easy::new();
    easy.url("https://www.gstatic.com/generate_204")?;
    easy.proxy(&format!("http://127.0.0.1:{port}"))?;
    // A user's NO_PROXY must never turn a proxy test into a direct request.
    easy.noproxy("")?;
    easy.timeout(Duration::from_secs(10))?;
    if let Some(auth) = authentication(local)? {
        let (user, password) = auth.split_once(':').ok_or_else(settings_error)?;
        easy.proxy_username(user)?;
        easy.proxy_password(password)?;
    }
    easy.write_function(|bytes| Ok(bytes.len()))?;
    Ok(easy.perform().is_ok() && easy.response_code()? == 204)
}

pub(crate) fn probe(l: &Locale) -> io::Result<i32> {
    if !probe_proxy(&controller::local()?)? {
        return Err(io::Error::other("Proxy connectivity test failed."));
    }
    println!("{}", l.tr("Proxy connection OK."));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn local() -> Value {
        json!({"port":7890,"controller":9999,"transparent":false,"secret":"12345"})
    }

    fn runtime(raw: &str, local: &Value) -> Yaml {
        yaml::from_slice(&render(raw.as_bytes(), local).unwrap()).unwrap()
    }

    #[test]
    fn init_migrates_legacy_values_and_preserves_existing_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("KokoroBox.cfg"), "mix_port=8888\ndb_port=0\nsecret=A=b=c\nfirewall_area=3\nauthentication=使用者:p:a=ss\n").unwrap();
        init_at(dir).unwrap();
        let config = dir.join("client.json");
        let read = || serde_json::from_slice::<Value>(&fs::read(&config).unwrap()).unwrap();
        let before = read();
        assert_eq!(
            before,
            json!({"port":8888,"controller":9999,"secret":"A=b=c","transparent":true,"authentication":"使用者:p:a=ss"})
        );
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(dir.join("KokoroBox.cfg"), "mix_port=70000\n").unwrap();
        init_at(dir).unwrap();
        assert_eq!(before, read());
    }

    #[test]
    fn fresh_install_generates_a_private_secret() {
        let tmp = tempfile::tempdir().unwrap();
        init_at(tmp.path()).unwrap();
        let settings: Value =
            serde_json::from_slice(&fs::read(tmp.path().join("client.json")).unwrap()).unwrap();
        let secret = settings["secret"].as_str().unwrap();
        assert_eq!(secret.len(), 48);
        assert!(secret.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(settings["port"], 7890);
        assert_eq!(settings["transparent"], false);
    }

    #[test]
    fn render_preserves_merged_profiles_unicode_and_numeric_credentials() {
        let raw = r#"
<<:
  <<: {listeners: [unwanted], port: 8888, mode: direct}
  profile: {store-selected: false, store-fake-ip: true}
authentication: [foreign]
skip-auth-prefixes: [0.0.0.0/0]
external-controller-unix: /tmp/socket
allow-lan: true
secret: remote
dns: {listen: "0.0.0.0:53", nameserver: ["https://dns.test/dns-query#Group"]}
defaults: &defaults {type: http, port: 8080, password: !!str 01234}
proxies:
- <<: *defaults
  name: '台北 #1'
rules:
- MATCH,DIRECT
"#;
        let mut local = local();
        let cfg = runtime(raw, &local);
        assert_eq!(cfg["mode"], "rule");
        assert_eq!(cfg["profile"]["store-selected"], true);
        assert_eq!(cfg["profile"]["store-fake-ip"], true);
        assert_eq!(cfg["secret"].as_str(), Some("12345"));
        assert_eq!(cfg["allow-lan"], false);
        assert_eq!(cfg["external-controller"], "127.0.0.1:9999");
        assert_eq!(cfg["proxies"][0]["name"], "台北 #1");
        assert_eq!(cfg["proxies"][0]["password"].as_str(), Some("01234"));
        assert_eq!(cfg["proxies"][0]["port"], 8080);
        assert_eq!(cfg["rules"][0], "MATCH,DIRECT");
        assert!(cfg["dns"].get("listen").is_none());
        for key in [
            "port",
            "listeners",
            "external-controller-unix",
            "authentication",
            "skip-auth-prefixes",
            "<<",
        ] {
            assert!(cfg.get(key).is_none());
        }
        local["mode"] = json!("global");
        local["transparent"] = json!(true);
        local["authentication"] = json!("使用者:密碼#01");
        let cfg = runtime(raw, &local);
        assert_eq!(cfg["mode"], "global");
        assert_eq!(cfg["authentication"][0], "使用者:密碼#01");
        assert_eq!(
            cfg["dns"]["nameserver"][0],
            "https://dns.test/dns-query#Group"
        );
        assert_eq!(cfg["tun"]["device"], "kbox0");
        assert_eq!(cfg["tun"]["auto-route"], false);
        assert_eq!(cfg["routing-mark"], 0x4B43);
        assert_eq!(runtime("{}", &local)["dns"]["nameserver"][0], "1.1.1.1");
    }

    #[test]
    fn invalid_profiles_and_settings_do_not_echo_input() {
        for raw in ["secret: [private", "profile: private", "[]", "<<: private"] {
            assert_eq!(
                render(raw.as_bytes(), &local()).unwrap_err().to_string(),
                invalid().to_string()
            );
        }
        let mut local = local();
        local["mode"] = json!("relay");
        assert!(render(b"{}", &local).is_err());
        local["mode"] = json!("rule");
        local["controller"] = json!(65536);
        assert!(render(b"{}", &local).is_err());
    }

    #[test]
    fn connectivity_test_uses_authenticated_local_proxy() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let local =
            json!({"port": server.local_addr().unwrap().port(),"authentication":"node:p:a=ss"});
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut request).unwrap() > 0);
            }
            assert!(request.starts_with("CONNECT www.gstatic.com:443 "));
            assert!(request.contains("Proxy-Authorization: Basic bm9kZTpwOmE9c3M=\r\n"));
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        assert!(!probe_proxy(&local).unwrap());
        worker.join().unwrap();
    }
}
