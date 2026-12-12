//! One set of server-driven choices for the interactive editor and subscription set.
use crate::{
    api::{Error, Result},
    metadata::FIELDS,
    Locale,
};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

const HOURS: &str = "profile_update_hours";

fn title(key: &str) -> &'static str {
    match key {
        "plan" => "Plan",
        "protocol" => "Protocol",
        "isp" => "ISP",
        "mode" => "Connection mode",
        "rule_source" => "Rule source",
        "final_route" => "Final route",
        "rule_provider_auto_update" => "Rule provider updates",
        "profile_auto_update" => "Advertise a profile update interval",
        HOURS => "Update interval (hours)",
        _ => unreachable!("subscription field"),
    }
}

fn invalid() -> Error {
    Error::Message("Invalid Kokoro subscription options.")
}

fn label(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty() && !s.chars().any(|c| {
                c.is_control()
                    || (c != ' ' && c.is_whitespace())
                    || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' |
                '\u{2060}'..='\u{206f}' | '\u{feff}')
            })
        })
        .ok_or_else(invalid)
}

struct Selection<'a> {
    l: &'a Locale,
    options: &'a Value,
    prefs: Value,
    low: u64,
    high: u64,
}

impl<'a> Selection<'a> {
    fn new(l: &'a Locale, options: &'a Value, saved: &Value) -> Result<Self> {
        let formats = options["formats"].as_array().ok_or_else(invalid)?;
        if !formats.iter().any(|row| row["value"] == "mihomo") {
            return Err(Error::Message("This account has no Mihomo format."));
        }
        let limits = &options["profile_update"];
        let low = limits["min_hours"].as_u64().ok_or_else(invalid)?;
        let high = limits["max_hours"].as_u64().ok_or_else(invalid)?;
        if low == 0
            || low > high
            || high > 720
            || !saved.is_object()
            || !options["defaults"].is_object()
        {
            return Err(invalid());
        }
        // Only the nine known settings may reach /subscription/resolve.
        let mut prefs = json!({});
        for key in FIELDS {
            if let Some(value) = saved.get(key).or_else(|| options["defaults"].get(key)) {
                prefs[key] = value.clone();
            }
        }
        Ok(Self {
            l,
            options,
            prefs,
            low,
            high,
        })
    }

    fn choices(&self, key: &str) -> Result<Vec<(Value, &'a str)>> {
        let rows = |name: &str| self.options[name].as_array().ok_or_else(invalid);
        let l = self.l;
        match key {
            "plan" => rows("plans")?
                .iter()
                .map(|row| {
                    let name = label(&row["name"])?;
                    Ok((json!(name), name))
                })
                .collect(),
            "protocol" => rows("protocols")?
                .iter()
                .map(|row| Ok((json!(label(&row["value"])?), label(&row["label"])?)))
                .collect(),
            "isp" => {
                let plan = rows("plans")?
                    .iter()
                    .find(|r| r["name"] == self.prefs["plan"])
                    .ok_or_else(invalid)?;
                let allowed = plan["supported_isps"].as_array().ok_or_else(invalid)?;
                let mut items = vec![(Value::Null, l.tr("Default"))];
                for row in rows("isps")? {
                    let value = &row["value"];
                    if value != "" && value != "all" && allowed.contains(value) {
                        items.push((json!(label(value)?), label(&row["label"])?));
                    }
                }
                Ok(items)
            }
            "mode" => {
                let protocol = rows("protocols")?
                    .iter()
                    .find(|r| r["value"] == self.prefs["protocol"])
                    .ok_or_else(invalid)?;
                let mut items = vec![(json!("relay"), l.tr("Relay"))];
                if protocol["supports_direct"].as_bool().ok_or_else(invalid)? {
                    items.push((json!("direct"), l.tr("Direct")));
                }
                Ok(items)
            }
            "rule_source" | "final_route" => rows(&format!("{key}s"))?
                .iter()
                .map(|v| Ok((v.clone(), label(v)?)))
                .collect(),
            "rule_provider_auto_update" | "profile_auto_update" => {
                Ok(vec![(json!(true), l.tr("On")), (json!(false), l.tr("Off"))])
            }
            _ => unreachable!("field with enumerated choices"),
        }
    }

    fn scripted(mut self, saved: &Value, patch: &Value) -> Result<Value> {
        // Validate parents first. Never replace a user's explicit request with a fallback.
        for key in FIELDS {
            if let Some(value) = patch.get(key) {
                self.prefs[key] = value.clone();
            }
            let value = &self.prefs[key];
            if key == HOURS {
                if value
                    .as_u64()
                    .is_some_and(|h| (self.low..=self.high).contains(&h))
                {
                    continue;
                }
            } else {
                let items = self.choices(key)?;
                if items.iter().any(|(v, _)| v == value) {
                    // Absence of an ISP means explicit default in the resolve request.
                    if value.is_null() {
                        self.prefs[key] = Value::Null;
                    }
                    continue;
                }
                if patch.get(key).is_none() && !items.is_empty() {
                    self.prefs[key] = match key {
                        "isp" if patch.get("plan").is_some() => Value::Null,
                        "mode" if patch.get("protocol").is_some() => json!("relay"),
                        "plan" if value.is_null() && saved.get(key).is_none() => items[0].0.clone(),
                        _ => return Err(self.rejected(key)),
                    };
                    continue;
                }
            }
            return Err(self.rejected(key));
        }
        Ok(self.prefs)
    }

    fn rejected(&self, key: &str) -> Error {
        eprintln!(
            "{}",
            self.l
                .tr("Invalid {field}. Run kokorobox subscription options.")
                .replace("{field}", self.l.tr(title(key)))
        );
        Error::InvalidSelection
    }

    fn edit(&mut self, prompt: &mut Prompt, key: &str, repair_only: bool) -> Result<bool> {
        let value = &self.prefs[key];
        let title = self.l.tr(title(key));
        if key == HOURS {
            let previous = value.as_u64().ok_or_else(invalid)?;
            let mut hours = previous.clamp(self.low, self.high);
            if self.prefs["profile_auto_update"] == true && (!repair_only || hours != previous) {
                loop {
                    let Some(raw) =
                        prompt.answer(&format!("{title} {}–{} [{hours}] ", self.low, self.high))?
                    else {
                        return Ok(false);
                    };
                    if raw.is_empty() {
                        break;
                    }
                    if let Some(n) = number(&raw).filter(|n| (self.low..=self.high).contains(n)) {
                        hours = n;
                        break;
                    }
                }
            }
            self.prefs[key] = json!(hours);
            return Ok(true);
        }
        let items = self.choices(key)?;
        let preferred = if items.iter().any(|(v, _)| v == value) {
            if repair_only && self.prefs.get(key).is_some() {
                return Ok(true);
            }
            value
        } else {
            &self.options["defaults"][key]
        };
        let Some(choice) = prompt.choose(self.l, title, &items, preferred)? else {
            return Ok(false);
        };
        self.prefs[key] = choice;
        Ok(true)
    }

    fn interactive(mut self, prompt: &mut Prompt, editing: bool) -> Result<Option<Value>> {
        let l = self.l;
        writeln!(
            prompt.out,
            "{}",
            l.tr("Choose a number. Enter accepts *; q cancels.")
        )?;
        for key in FIELDS {
            if !self.edit(prompt, key, editing)? {
                return Ok(None);
            }
        }
        if !editing {
            let save = prompt.choose(
                l,
                l.tr("Download and save this selection?"),
                &[(json!(true), l.tr("Save")), (json!(false), l.tr("Cancel"))],
                &json!(true),
            )?;
            return Ok((save == Some(json!(true))).then_some(self.prefs));
        }
        loop {
            let keys: Vec<_> = FIELDS
                .into_iter()
                .filter(|&k| k != HOURS || self.prefs["profile_auto_update"] == true)
                .collect();
            for (i, &key) in keys.iter().enumerate() {
                let value = &self.prefs[key];
                let text = if key == HOURS {
                    value.to_string()
                } else {
                    self.choices(key)?
                        .into_iter()
                        .find(|(v, _)| v == value)
                        .ok_or_else(invalid)?
                        .1
                        .to_owned()
                };
                writeln!(prompt.out, "  {}) {}  {text}", i + 1, l.tr(title(key)))?;
            }
            let Some(action) =
                prompt.answer(l.tr("Field number to edit, s to save, q to cancel: "))?
            else {
                return Ok(None);
            };
            if action.eq_ignore_ascii_case("s") {
                return Ok(Some(self.prefs));
            }
            if action.len() > 2 {
                continue;
            }
            let Some(index) = index(&action, keys.len()) else {
                continue;
            };
            let key = keys[index];
            if !self.edit(prompt, key, false)? {
                return Ok(None);
            }
            let dependent = match key {
                "plan" => "isp",
                "protocol" => "mode",
                _ => continue,
            };
            if !self.edit(prompt, dependent, true)? {
                return Ok(None);
            }
        }
    }
}

fn number(raw: &str) -> Option<u64> {
    if raw.len() > 6 || !raw.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn index(raw: &str, len: usize) -> Option<usize> {
    let i = number(raw)? as usize;
    (1..=len).contains(&i).then(|| i - 1)
}

struct Prompt<'a> {
    input: &'a mut dyn BufRead,
    out: &'a mut dyn Write,
}

impl Prompt<'_> {
    fn answer(&mut self, question: &str) -> Result<Option<String>> {
        write!(self.out, "{question}")?;
        self.out.flush()?;
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            return Err(Error::Message(
                "Input ended before saving. Use kokorobox subscription set for scripts.",
            ));
        }
        let raw = line.trim();
        Ok((!raw.eq_ignore_ascii_case("q")).then(|| raw.to_owned()))
    }

    fn choose(
        &mut self,
        l: &Locale,
        title: &str,
        items: &[(Value, &str)],
        preferred: &Value,
    ) -> Result<Option<Value>> {
        if items.is_empty() {
            eprintln!(
                "{}",
                l.tr("No choices available for {title}.")
                    .replace("{title}", title)
            );
            return Err(Error::Reported);
        }
        let default = items.iter().position(|(v, _)| v == preferred).unwrap_or(0);
        writeln!(self.out, "{title}")?;
        for (i, (_, text)) in items.iter().enumerate() {
            let star = if i == default { " *" } else { "" };
            writeln!(self.out, "  {}. {text}{star}", i + 1)?;
        }
        if items.len() == 1 {
            return Ok(Some(items[0].0.clone()));
        }
        while let Some(raw) = self.answer(&format!("[{}] ", default + 1))? {
            if raw.is_empty() {
                return Ok(Some(items[default].0.clone()));
            }
            if let Some(i) = index(&raw, items.len()) {
                return Ok(Some(items[i].0.clone()));
            }
        }
        Ok(None)
    }
}

pub(crate) fn select(
    l: &Locale,
    options: &Value,
    saved: &Value,
    patch: Option<&Value>,
) -> Result<Option<Value>> {
    let selection = Selection::new(l, options, saved)?;
    if let Some(patch) = patch {
        return selection.scripted(saved, patch).map(Some);
    }
    selection.interactive(
        &mut Prompt {
            input: &mut io::stdin().lock(),
            out: &mut io::stdout().lock(),
        },
        saved != &json!({}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale() -> Locale {
        Locale {
            code: "en",
            messages: json!({}),
        }
    }

    fn options() -> Value {
        json!({
            "formats":[{"value":"mihomo"}],
            "defaults":{
                "plan":"Premium", "protocol":"anytls", "isp":"ct", "mode":"direct",
                "rule_source":"mirror", "final_route":"direct", "rule_provider_auto_update":true,
                "profile_auto_update":true, "profile_update_hours":24
            },
            "plans":[{"name":"Basic", "supported_isps":["all"]}, {"name":"Premium", "supported_isps":["ct"]}],
            "protocols":[{"value":"vmess","label":"VMess","supports_direct":false},
                         {"value":"anytls","label":"AnyTLS","supports_direct":true}],
            "isps":[{"value":"","label":"Default"}, {"value":"ct","label":"CT"}],
            "rule_sources":["mirror"], "final_routes":["direct"],
            "profile_update":{"min_hours":1,"max_hours":72}
        })
    }

    fn edit(opts: &Value, saved: &Value, inputs: &str) -> Result<Option<Value>> {
        Selection::new(&locale(), opts, saved)?.interactive(
            &mut Prompt {
                input: &mut inputs.as_bytes(),
                out: &mut io::sink(),
            },
            saved != &json!({}),
        )
    }

    fn set(opts: &Value, saved: &Value, patch: Value) -> Result<Value> {
        select(&locale(), opts, saved, Some(&patch))?.ok_or(Error::Local)
    }

    #[test]
    fn editing_parents_reconciles_only_incompatible_dependents() {
        let opts = options();
        let saved = &opts["defaults"];
        let mut expected = saved.clone();
        expected["plan"] = json!("Basic");
        expected["protocol"] = json!("vmess");
        expected["isp"] = Value::Null;
        expected["mode"] = json!("relay");
        let interactive = edit(&opts, saved, "1\n1\n2\n1\ns\n").unwrap().unwrap();
        let scripted = set(&opts, saved, json!({"plan":"Basic","protocol":"vmess"})).unwrap();
        assert_eq!(interactive, expected);
        assert_eq!(scripted, expected);
    }

    #[test]
    fn stale_values_prefer_available_server_defaults() {
        let mut opts = options();
        opts["rule_sources"] = json!(["origin", "mirror"]);
        let mut saved = opts["defaults"].clone();
        saved["isp"] = Value::Null;
        saved["rule_provider_auto_update"] = json!(false);
        saved["profile_auto_update"] = json!(false);
        let expected = saved.clone();
        for key in ["plan", "protocol", "rule_source"] {
            saved[key] = json!("retired");
        }
        assert_eq!(edit(&opts, &saved, "\n\n\ns\n").unwrap(), Some(expected));
    }

    #[test]
    fn missing_server_default_falls_back_to_first_allowed_value() {
        let mut opts = options();
        let mut saved = opts["defaults"].clone();
        opts["defaults"]["protocol"] = json!("removed");
        saved["protocol"] = json!("retired");
        let selection = edit(&opts, &saved, "\ns\n").unwrap().unwrap();
        assert_eq!(selection["protocol"], "vmess");
        assert_eq!(selection["mode"], "relay");
    }

    #[test]
    fn scripted_edit_preserves_saved_fields_and_explicit_resets() {
        let opts = options();
        let saved = &opts["defaults"];
        let mut expected = saved.clone();
        expected["profile_auto_update"] = json!(false);
        expected["isp"] = Value::Null;
        assert_eq!(
            set(
                &opts,
                saved,
                json!({"profile_auto_update":false,"isp":null})
            )
            .unwrap(),
            expected
        );
    }

    #[test]
    fn scripted_initial_selection_uses_first_assigned_plan_and_omits_extras() {
        let mut opts = options();
        opts["defaults"]["plan"] = Value::Null;
        opts["defaults"]["isp"] = Value::Null;
        opts["defaults"]["format"] = json!("mihomo");
        let selection = set(&opts, &json!({}), json!({"protocol":"vmess"})).unwrap();
        assert_eq!(selection["plan"], "Basic");
        assert_eq!(selection["mode"], "relay");
        assert!(selection.get("format").is_none());
    }

    #[test]
    fn invalid_explicit_or_unrelated_stale_values_are_rejected() {
        let opts = options();
        let mut saved = opts["defaults"].clone();
        for patch in [
            json!({"plan":"Basic","isp":"ct"}),
            json!({"protocol":"vmess","mode":"direct"}),
            json!({"profile_update_hours":73}),
            json!({"rule_source":"origin"}),
            json!({"plan":"removed"}),
            json!({"profile_auto_update":1}),
            json!({"profile_auto_update":false,"profile_update_hours":true}),
        ] {
            assert!(matches!(
                set(&opts, &saved, patch),
                Err(Error::InvalidSelection)
            ));
        }
        saved["protocol"] = json!("retired");
        assert!(matches!(
            set(&opts, &saved, json!({"plan":"Basic"})),
            Err(Error::InvalidSelection)
        ));
    }

    #[test]
    fn eof_is_an_error_while_cancel_discards_changes() {
        let opts = options();
        let saved = &opts["defaults"];
        assert!(matches!(edit(&opts, saved, ""), Err(Error::Message(_))));
        assert!(edit(&opts, saved, "1\n1\nQ\n").unwrap().is_none());
        assert_eq!(saved["plan"], "Premium");
    }

    #[test]
    fn initial_wizard_checks_numbers_and_confirms_before_save() {
        let opts = options();
        let form = "0\n+2\n2\n2\n2\n2\n1\n1\n-1\n73\n0\n24\n";
        for (action, expected) in [("2", None), ("1", Some(opts["defaults"].clone()))] {
            assert_eq!(
                edit(&opts, &json!({}), &format!("{form}{action}\n")).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn malformed_options_fail_without_showing_untrusted_labels() {
        let mut opts = options();
        opts["protocols"][0]["label"] = json!("\u{1b}[2J");
        assert!(matches!(
            edit(&opts, &opts["defaults"], "s\n"),
            Err(Error::Message(_))
        ));
        opts["profile_update"]["max_hours"] = json!(0);
        assert!(matches!(
            Selection::new(&locale(), &opts, &json!({})),
            Err(Error::Message(_))
        ));
    }
}
