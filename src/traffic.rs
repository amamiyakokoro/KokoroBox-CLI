//! Stream live byte rates from the local Mihomo controller.
use crate::{controller, status, Locale};
use serde_json::{json, Value};
use std::{
    cell::Cell,
    io::{self, IsTerminal, Write},
    time::{Duration, Instant},
};

const INVALID: &str = "Invalid traffic data from Mihomo.";
const INTERRUPTED: &str = "Traffic stream interrupted. Run kokorobox doctor.";

// A libcurl callback can split a sample or include several JSON objects.
// Only forward the two public rates. Never print a raw controller response.
fn samples(
    pending: &mut Vec<u8>,
    chunk: &[u8],
    mut emit: impl FnMut(u64, u64) -> io::Result<bool>,
) -> io::Result<bool> {
    pending.extend_from_slice(chunk);
    let mut frames = serde_json::Deserializer::from_slice(pending).into_iter::<Value>();
    let mut consumed = 0;
    while let Some(item) = frames.next() {
        let frame = match item {
            Ok(frame) => frame,
            Err(e) if e.is_eof() => break,
            Err(_) => return Err(io::Error::other(INVALID)),
        };
        let up = frame["up"]
            .as_u64()
            .ok_or_else(|| io::Error::other(INVALID))?;
        let down = frame["down"]
            .as_u64()
            .ok_or_else(|| io::Error::other(INVALID))?;
        if emit(up, down)? {
            return Ok(true);
        }
        consumed = frames.byte_offset();
    }
    pending.drain(..consumed);
    if pending.len() > 4096 {
        return Err(io::Error::other(INVALID));
    }
    Ok(false)
}

pub(crate) fn show(l: &Locale, once: bool, json: bool) -> io::Result<i32> {
    if !status::running() {
        return Err(io::Error::other("Run kokorobox start to start Mihomo."));
    }
    let mut easy = controller::connection(&controller::local()?, "/traffic")?;
    easy.connect_timeout(Duration::from_secs(2))?;
    easy.progress(true)?;
    let mut out = io::stdout().lock();
    let redraw = !json && !once && out.is_terminal();
    let mut pending = Vec::new();
    let mut done = None;
    let last = Cell::new(Instant::now());
    {
        let mut transfer = easy.transfer();
        // Bound time to the first complete sample and each subsequent sample.
        transfer.progress_function(|_, _, _, _| last.get().elapsed() < Duration::from_secs(6))?;
        transfer.header_function(|line| {
            !line.starts_with(b"HTTP/") || line.split(|&b| b == b' ').nth(1) == Some(b"200")
        })?;
        transfer.write_function(|chunk| {
            let result = samples(&mut pending, chunk, |up, down| {
                if json {
                    writeln!(out, "{}", json!({"up": up, "down": down}))?;
                } else {
                    if redraw {
                        write!(out, "\r")?;
                    }
                    write!(
                        out,
                        "{} {:>12}/s   {} {:>12}/s",
                        l.tr("Upload"),
                        status::bytes(up),
                        l.tr("Download"),
                        status::bytes(down)
                    )?;
                    if !redraw {
                        writeln!(out)?;
                    }
                }
                out.flush()?;
                last.set(Instant::now());
                Ok(once)
            });
            if matches!(result, Ok(false)) {
                return Ok(chunk.len());
            }
            // Stop libcurl immediately after --once, a parse error or a closed pipe.
            done = Some(result);
            Ok(0)
        })?;
        // A live stream has no normal EOF. Only the callback may declare success.
        let _ = transfer.perform();
    }
    if redraw {
        writeln!(out)?;
    }
    match done {
        Some(Ok(true)) => Ok(0),
        Some(Err(e)) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        Some(Err(e)) => Err(e),
        _ => Err(io::Error::other(INTERRUPTED)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_split_and_coalesced_samples() {
        let mut pending = Vec::new();
        let mut rates = Vec::new();
        let mut emit = |u, d| {
            rates.push((u, d));
            Ok(false)
        };
        for chunk in [
            r#"{"up":12"#,
            "3,\"down\":0,\"other\":\"ignore\"}\n{\"up\":",
            "4,\"down\":678}",
        ] {
            assert!(!samples(&mut pending, chunk.as_bytes(), &mut emit).unwrap());
        }
        assert_eq!(rates, [(123, 0), (4, 678)]);
        assert!(pending.is_empty());
    }

    #[test]
    fn once_stops_after_first_complete_sample() {
        let chunk = br#"{"up":0,"down":0}{"unexpected":"hidden"}"#;
        assert!(samples(&mut vec![], chunk, |_, _| Ok(true)).unwrap());
    }

    #[test]
    fn rejects_missing_or_invalid_rates_and_unbounded_partial_frames() {
        for chunk in [
            r#"{"up":2}"#,
            r#"{"up":-1,"down":2}"#,
            r#"{"up":1,"down":"private"}"#,
        ] {
            let e = samples(&mut vec![], chunk.as_bytes(), |_, _| unreachable!()).unwrap_err();
            assert_eq!(e.to_string(), INVALID);
        }
        assert!(samples(&mut vec![], &[b' '; 4097], |_, _| unreachable!()).is_err());
    }
}
