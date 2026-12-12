//! Edit the Kokoro account's default rule set as an ordered, revision-checked unit.
mod interactive;

use crate::{
    api::{self, Body, Error, Format, Result, API},
    auth,
    cli::{command as sub, json_flag},
    subscription, Locale, ROOT,
};
use clap::{value_parser, Arg, ArgMatches, Command};
use serde_json::{json, Value};
use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

pub fn command(l: &Locale) -> Command {
    let index = Arg::new("index")
        .required(true)
        .value_name("INDEX")
        .value_parser(value_parser!(u32).range(1..))
        .help(l.tr("Rule number, starting at 1").to_owned());
    let change = |name, label| {
        sub(l, name, label).arg(
            Arg::new("revision")
                .long("revision")
                .required(true)
                .value_name("REV")
                .value_parser(value_parser!(u64).range(1..))
                .help(l.tr("Revision shown by custom list").to_owned()),
        )
    };
    let rule = |command: Command| {
        command
            .arg(Arg::new("type").value_name("TYPE").required(true))
            .arg(
                Arg::new("payload")
                    .value_name("PAYLOAD")
                    .help(l.tr("Omit for MATCH").to_owned()),
            )
            .arg(
                Arg::new("target")
                    .long("target")
                    .value_name("TARGET")
                    .required(true),
            )
    };
    sub(l, "custom", "Manage the default Kokoro cloud rules")
        .arg(json_flag(l).global(true))
        .subcommand(sub(l, "list", "Show cloud rules in execution order"))
        .subcommand(sub(l, "interactive", "Edit cloud rules interactively"))
        .subcommand(sub(
            l,
            "options",
            "List allowed rule types, targets and providers",
        ))
        .subcommand(rule(
            change("add", "Insert a cloud rule").arg(
                Arg::new("at")
                    .long("at")
                    .value_name("INDEX")
                    .value_parser(value_parser!(u32).range(1..))
                    .help(
                        l.tr("Insert here, otherwise append before MATCH")
                            .to_owned(),
                    ),
            ),
        ))
        .subcommand(rule(
            change("edit", "Replace a cloud rule").arg(index.clone()),
        ))
        .subcommand(change("remove", "Delete a cloud rule").arg(index))
}

fn invalid_response() -> Error {
    Error::Message("Invalid Kokoro response.")
}

fn text(s: &str) -> bool {
    !s.is_empty() && s == s.trim() && !s.contains(',') && !s.chars().any(char::is_control)
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| text(s))
        .ok_or_else(invalid_response)
}

fn number(v: &Value, key: &str) -> Result<u64> {
    v[key]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(invalid_response)
}

fn array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    v[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(invalid_response)
}

fn fetch(suffix: &str) -> Result<Value> {
    let response = auth::authorized(
        &format!("{API}/custom-rules{suffix}"),
        &Body::Get,
        Format::Rules,
    )?;
    let value = api::object(&response)?;
    if value["schema_version"] != 1 {
        return Err(invalid_response());
    }
    Ok(value)
}

struct Options {
    types: Vec<String>,
    targets: Vec<String>,
    providers: Vec<String>,
    max_rules: u64,
    max_payload: u64,
}

impl Options {
    fn parse(data: &Value) -> Result<Self> {
        let names = |key| {
            array(data, key)?
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| text(s))
                        .map(str::to_owned)
                        .ok_or_else(invalid_response)
                })
                .collect::<Result<Vec<_>>>()
        };
        let mut providers = Vec::new();
        for provider in array(data, "rule_providers")? {
            if field(provider, "behavior")? == "domain" {
                providers.push(field(provider, "name")?.to_owned());
            }
        }
        Ok(Self {
            types: names("rule_types")?,
            targets: names("targets")?,
            providers,
            max_rules: number(&data["limits"], "max_rules_per_set")?,
            max_payload: number(&data["limits"], "max_payload_length")?,
        })
    }

    fn show(&self, l: &Locale, json: bool) {
        if json {
            println!(
                "{}",
                json!({
                    "rule_types":self.types, "targets":self.targets, "rule_providers":self.providers,
                    "limits":{"max_rules_per_set":self.max_rules, "max_payload_length":self.max_payload}
                })
            );
        } else {
            println!("{}  {}", l.tr("Rule types"), self.types.join(", "));
            println!("{}  {}", l.tr("Targets"), self.targets.join(", "));
            println!(
                "{}  {}",
                l.tr("Domain providers"),
                self.providers.join(", ")
            );
            println!("{}  {}", l.tr("Maximum rules"), self.max_rules);
            println!("{}  {}", l.tr("Maximum payload length"), self.max_payload);
        }
    }

    fn validate(&self, rules: &[Value]) -> Result<()> {
        if rules.len() as u64 > self.max_rules {
            return Err(Error::InvalidRules);
        }
        for (i, rule) in rules.iter().enumerate() {
            if !self.types.iter().any(|t| rule["type"] == *t)
                || !self
                    .targets
                    .iter()
                    .any(|t| rule["target"] == *t && t.chars().count() <= 128)
            {
                return Err(Error::InvalidRules);
            }
            if rule["type"] == "MATCH" {
                if i + 1 != rules.len() || rule["target"] == "REJECT" || !rule["payload"].is_null()
                {
                    return Err(Error::InvalidRules);
                }
            } else {
                let payload = field(rule, "payload").map_err(|_| Error::InvalidRules)?;
                if payload.chars().count() as u64 > self.max_payload
                    || (rule["type"] == "RULE-SET"
                        && !self.providers.iter().any(|name| name == payload))
                {
                    return Err(Error::InvalidRules);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct RuleSet {
    id: u64,
    revision: u64,
    rules: Vec<Value>,
}

impl RuleSet {
    fn load() -> Result<Self> {
        let state = fetch("")?;
        let mut sets = array(&state, "sets")?
            .iter()
            .filter(|s| s["name"] == "default");
        let set = sets
            .next()
            .ok_or(Error::Message("No default rule set found in this account."))?;
        if sets.next().is_some() {
            return Err(invalid_response());
        }
        Self::parse(set)
    }

    fn parse(set: &Value) -> Result<Self> {
        if set["name"] != "default" {
            return Err(invalid_response());
        }
        // Never serialize database IDs, timestamps or server priority into a replacement.
        let mut rules = Vec::new();
        for rule in array(set, "rules")? {
            let kind = field(rule, "type")?;
            let payload = if kind == "MATCH" && (rule["payload"].is_null() || rule["payload"] == "")
            {
                None
            } else {
                Some(field(rule, "payload")?)
            };
            rules.push(json!({"type":kind, "payload":payload, "target":field(rule, "target")?}));
        }
        Ok(Self {
            id: number(set, "id")?,
            revision: number(set, "revision")?,
            rules,
        })
    }

    fn show(&self, l: &Locale, json: bool) {
        if json {
            println!(
                "{}",
                json!({"name":"default","revision":self.revision,"rules":self.rules})
            );
        } else {
            println!("default · {} {}", l.tr("Revision"), self.revision);
            Self::show_rules(&self.rules);
        }
    }

    fn show_rules(rules: &[Value]) {
        for (i, rule) in rules.iter().enumerate() {
            let payload = rule["payload"].as_str().unwrap_or("");
            println!(
                "{}) {} {} → {}",
                i + 1,
                rule["type"].as_str().unwrap(),
                payload,
                rule["target"].as_str().unwrap()
            );
        }
    }

    fn edit(&self, op: &str, args: &ArgMatches) -> Result<Vec<Value>> {
        let mut rules = self.rules.clone();
        let input = || {
            json!({
                "type":args.get_one::<String>("type").unwrap().to_ascii_uppercase(),
                "payload":args.get_one::<String>("payload"),
                "target":args.get_one::<String>("target").unwrap()
            })
        };
        let index = || *args.get_one::<u32>("index").unwrap() as usize - 1;
        match op {
            "add" => {
                let end =
                    rules.len() - usize::from(rules.last().is_some_and(|r| r["type"] == "MATCH"));
                let at = args.get_one::<u32>("at").map_or(end, |n| *n as usize - 1);
                if at > rules.len() {
                    return Err(Error::InvalidRules);
                }
                rules.insert(at, input());
            }
            "edit" => *rules.get_mut(index()).ok_or(Error::InvalidRules)? = input(),
            "remove" if index() < rules.len() => {
                rules.remove(index());
            }
            _ => return Err(Error::InvalidRules),
        }
        Ok(rules)
    }

    fn save(&self, rules: &[Value]) -> Result<u64> {
        let url = format!("{API}/custom-rules/sets/{}/rules", self.id);
        let body = json!({"expected_revision":self.revision,"rules":rules});
        let confirms = |s: &Self| s.id == self.id && s.revision > self.revision && s.rules == rules;
        let result = auth::authorized(&url, &Body::Put(&body), Format::Rules)
            .and_then(|r| Self::parse(&api::object(&r)?));
        match result {
            Ok(saved) if confirms(&saved) => Ok(saved.revision),
            Err(Error::Http {
                status: 404 | 409, ..
            }) => Err(Error::RulesChanged(Self::load().ok().map(|s| s.revision))),
            Err(Error::Http {
                status: 400 | 422, ..
            }) => {
                let _ = fetch("/options");
                Err(Error::InvalidRules)
            }
            Err(
                e @ (Error::Session(_)
                | Error::Http {
                    status: 400..=499, ..
                }),
            ) => Err(e),
            // The write may have reached Kokoro even if the reply was lost.
            // Read once to reconcile the exact ordered contents. Never replay.
            _ => match Self::load() {
                Ok(s) if confirms(&s) => Ok(s.revision),
                Ok(s) if s.id != self.id || s.revision != self.revision => {
                    Err(Error::RulesChanged(Some(s.revision)))
                }
                _ => Err(Error::UnknownWrite),
            },
        }
    }
}

pub fn run(l: &Locale, m: &ArgMatches) -> Result<()> {
    let store = Path::new(ROOT).join("yamls/.kokoro");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&store)?;
    let (op, args) = m.subcommand().unwrap_or(("list", m));
    let json = args.get_flag("json");
    if op == "interactive" {
        if json {
            eprintln!(
                "{}",
                l.tr("The interactive rule editor does not support --json.")
            );
            return Err(Error::InvalidSelection);
        }
        return interactive::run(l, &store);
    }
    // Serialize refreshes, logout and account changes with the rest of the client.
    let _lock = subscription::lock(&store)?;
    if op == "options" {
        Options::parse(&fetch("/options")?)?.show(l, json);
        return Ok(());
    }
    let current = RuleSet::load()?;
    if op == "list" {
        current.show(l, json);
        return Ok(());
    }
    if args.get_one::<u64>("revision") != Some(&current.revision) {
        return Err(Error::RulesChanged(Some(current.revision)));
    }
    let next = current.edit(op, args)?;
    Options::parse(&fetch("/options")?)?.validate(&next)?;
    let changed = next != current.rules;
    let revision = if changed {
        current.save(&next)?
    } else {
        current.revision
    };
    if json {
        println!(
            "{}",
            json!({"changed":changed, "revision":revision, "count":next.len()})
        );
    } else {
        println!("{}  {revision}", l.tr("Revision"));
        if changed {
            println!(
                "{}",
                l.tr("Cloud rules saved. Run kokorobox sync to refresh the account subscription.")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_incomplete_rule_sets_before_replacement() {
        let mut state = json!({"id": 12, "name": "default", "revision": 1, "rules": [
            {"type":"DOMAIN","payload":"private.test","target":"DIRECT","id":123}
        ]});
        let set = RuleSet::parse(&state).unwrap();
        assert!(set.rules[0].get("id").is_none());
        state["rules"][0]["payload"] = json!("bad\nname");
        assert!(RuleSet::parse(&state).is_err());
        state["rules"] = Value::Null;
        assert!(RuleSet::parse(&state).is_err());
        state["rules"] = json!([]);
        assert!(RuleSet::parse(&state).is_ok());
        state["revision"] = json!(0);
        assert!(RuleSet::parse(&state).is_err());
    }

    #[test]
    fn validates_unicode_character_limit_and_last_match() {
        let options = Options::parse(&json!({
            "rule_types":["DOMAIN","MATCH"], "targets":["DIRECT"],
            "rule_providers":[], "limits":{"max_rules_per_set":3,"max_payload_length":2}
        }))
        .unwrap();
        let mut rules = vec![
            json!({"type":"DOMAIN","payload":"台北","target":"DIRECT"}),
            json!({"type":"MATCH","payload":null,"target":"DIRECT"}),
        ];
        assert!(options.validate(&rules).is_ok());
        rules[0]["payload"] = json!("台北市");
        assert!(options.validate(&rules).is_err());
        rules[0]["payload"] = json!("台北");
        rules.swap(0, 1);
        assert!(options.validate(&rules).is_err());
    }
}
