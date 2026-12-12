//! HTTPS transport for the Kokoro API. Response bodies and credentials never enter diagnostics.
use crate::{metadata::Headers, Locale, VERSION};
use curl::easy::{Easy, List};
use serde_json::Value;
use std::{env, io, time::Duration};

pub const ORIGIN: &str = "https://amamiyakoko.ro";
pub const API: &str = "https://amamiyakoko.ro/api/app";
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Message(&'static str),
    Session(&'static str),
    InvalidSelection,
    InvalidRules,
    RulesChanged(Option<u64>),
    UnknownWrite,
    Http {
        status: u32,
        code: String,
        retry: u64,
    },
    Timeout,
    Transport(u32),
    Local,
    Reported,
}

impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidSelection | Self::InvalidRules => 2,
            Self::Session(_) | Self::Http { status: 401, .. } => 4,
            Self::Timeout
            | Self::Transport(_)
            | Self::Http { .. }
            | Self::RulesChanged(_)
            | Self::UnknownWrite => 5,
            _ => 1,
        }
    }
    pub fn show(&self, l: &Locale) {
        match self {
            Self::Reported | Self::InvalidSelection => (),
            Self::InvalidRules => eprintln!("{}", l.tr("Invalid rule or position. Check kokorobox rules custom options.")),
            Self::RulesChanged(revision) => {
                eprintln!("{}", l.tr("Cloud rules changed. Review kokorobox rules custom list before saving again."));
                if let Some(revision) = revision {
                    eprintln!("{}  {revision}", l.tr("Revision"));
                }
            }
            Self::UnknownWrite => eprintln!("{}", l.tr("Could not confirm the change. Check kokorobox rules custom list before trying again.")),
            Self::Http { status: 429, retry, .. } if *retry > 0 => {
                eprintln!("{}", l.tr("Too many Kokoro requests. Try again after {seconds} seconds.").replace("{seconds}", &retry.to_string()));
            }
            Self::Transport(code) => {
                let detail=match code {
                    5 | 6=>"Could not resolve the host. Check DNS and proxy settings.",
                    7=>"Could not connect to Kokoro. Check your network or proxy.",
                    35 | 51 | 60 | 77=>"TLS verification failed. Check the system clock and CA certificates.",
                    _=>"Unable to contact Kokoro."
                };
                eprintln!("{} (libcurl {code})", l.tr(detail))
            }
            Self::Http { status:401, .. } => eprintln!("{}", l.tr("Kokoro rejected the session. Run kokorobox logout and kokorobox login.")),
            Self::Http { status:500..=599, .. } => eprintln!("{}",l.tr("Kokoro is temporarily unavailable. Try again later.")),
            Self::Http { status, .. } => eprintln!(
                "{}",
                l.tr("Kokoro returned HTTP {status}.")
                    .replace("{status}", &status.to_string())
            ),
            Self::Session(key) | Self::Message(key) => eprintln!("{}", l.tr(key)),
            Self::Timeout => eprintln!("{}", l.tr("Kokoro request timed out.")),
            Self::Local => eprintln!("{}", l.tr("Could not read or save local data.")),
        }
    }
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Local
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Local
    }
}
impl From<curl::Error> for Error {
    fn from(e: curl::Error) -> Self {
        if e.is_operation_timedout() {
            Self::Timeout
        } else {
            Self::Transport(e.code())
        }
    }
}

pub fn endpoint(url: &str, path: &str) -> bool {
    url.len() <= 8192
        && url
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
        && url
            .split('?')
            .next()
            .and_then(|base| base.strip_prefix(ORIGIN))
            == Some(path)
}
pub fn yaml_type(s: &str) -> bool {
    matches!(
        s.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "text/yaml" | "application/yaml" | "application/x-yaml"
    )
}
pub enum Body<'a> {
    Get,
    Json(&'a Value),
    Put(&'a Value),
    Form(&'a [(&'a str, &'a str)]),
}
#[derive(Clone, Copy)]
pub enum Format {
    Json,
    Rules,
    Profile,
    Empty,
}

pub struct Response {
    pub body: Vec<u8>,
    pub headers: Headers,
}

pub fn request(
    url: &str,
    body: &Body,
    token: Option<&str>,
    format: Format,
    timeout: Duration,
) -> Result<Response> {
    let mut easy = Easy::new();
    easy.url(url)?;
    easy.useragent(&format!("KokoroBox-CLI/{VERSION} (mihomo)"))?;
    easy.timeout(timeout)?;
    if let Some(ca) = env::var_os("SSL_CERT_FILE").filter(|v| !v.is_empty()) {
        easy.cainfo(std::path::Path::new(&ca))?;
    }
    let mut headers = List::new();
    if let Some(token) = token {
        if !opaque(token) {
            return Err(Error::Local);
        }
        headers.append(&format!("Authorization: Bearer {token}"))?;
    }
    match body {
        Body::Get => (),
        Body::Json(value) | Body::Put(value) => {
            if matches!(body, Body::Put(_)) {
                easy.custom_request("PUT")?;
            }
            headers.append("Content-Type: application/json")?;
            easy.post_fields_copy(&serde_json::to_vec(value)?)?;
        }
        Body::Form(fields) => {
            let encoded = form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields.iter().copied())
                .finish();
            headers.append("Content-Type: application/x-www-form-urlencoded")?;
            easy.post_fields_copy(encoded.as_bytes())?;
        }
    }
    easy.http_headers(headers)?;
    let limit = match format {
        Format::Profile => 16 * 1024 * 1024,
        // Five sets with up to 200 Unicode payloads each.
        Format::Rules => 8 * 1024 * 1024,
        _ => 256 * 1024,
    };
    let mut bytes = Vec::new();
    let mut oversized = false;
    let mut metadata = Headers::default();
    let mut retry = 0;
    let result = {
        let mut transfer = easy.transfer();
        transfer.header_function(|line| {
            if let Ok(line) = std::str::from_utf8(line) {
                if line.starts_with("HTTP/") {
                    // Ignore headers from a proxy CONNECT or interim response.
                    metadata = Headers::default();
                    retry = 0;
                } else if let Some((name, value)) = line.split_once(':') {
                    if matches!(format, Format::Profile) {
                        metadata.parse(name, value.trim());
                    }
                    if name.eq_ignore_ascii_case("Retry-After") {
                        let value = value.trim();
                        if value.len() <= 9 {
                            retry = value.parse().unwrap_or(0);
                        }
                    }
                }
            }
            true
        })?;
        transfer.write_function(|chunk| {
            if bytes.len() + chunk.len() > limit {
                oversized = true;
                return Ok(0);
            }
            bytes.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        transfer.perform()
    };
    if oversized {
        return Err(Error::Message(if matches!(format, Format::Profile) {
            "Invalid or oversized Kokoro profile."
        } else {
            "Invalid Kokoro response."
        }));
    }
    result?;
    let status = easy.response_code()?;
    if status >= 400 {
        let error = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
        return Err(Error::Http {
            status,
            code: error["error"].as_str().unwrap_or("").into(),
            retry,
        });
    }
    if status
        != if matches!(format, Format::Empty) {
            204
        } else {
            200
        }
    {
        return Err(Error::Message("Unexpected Kokoro response."));
    }
    if matches!(format, Format::Profile) {
        if !yaml_type(easy.content_type()?.unwrap_or("")) {
            return Err(Error::Message("Expected a Mihomo YAML subscription."));
        }
        if !bytes
            .split(|b| *b == b'\n')
            .any(|l| l.starts_with(b"proxies:") || l.starts_with(b"proxy-providers:"))
        {
            return Err(Error::Message("Invalid or oversized Kokoro profile."));
        }
    }
    Ok(Response {
        body: bytes,
        headers: metadata,
    })
}
pub fn object(response: &Response) -> Result<Value> {
    serde_json::from_slice::<Value>(&response.body)
        .ok()
        .filter(Value::is_object)
        .ok_or(Error::Message("Invalid Kokoro response."))
}
pub fn opaque(s: &str) -> bool {
    (1..=4096).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}
