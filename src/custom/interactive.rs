//! Lock each authenticated read or write, never the terminal interaction in between.
use super::{auth, fetch, field, subscription, text, Error, Locale, Options, Result, RuleSet};
use crate::menu::read;
use serde_json::{json, Value};
use std::path::Path;

struct View {
    owner: String,
    set: RuleSet,
    options: Options,
}

fn account(expected: Option<&str>) -> Result<String> {
    let user = auth::account()?;
    let id = field(&user, "osu_id")?;
    if expected.is_some_and(|owner| owner != id) {
        return Err(Error::Message(
            "The signed-in account changed. Reopen the rule editor.",
        ));
    }
    Ok(id.to_owned())
}

impl View {
    fn load(store: &Path, expected: Option<&str>) -> Result<Self> {
        let _lock = subscription::lock(store)?;
        Ok(Self {
            owner: account(expected)?,
            set: RuleSet::load()?,
            options: Options::parse(&fetch("/options")?)?,
        })
    }

    fn save(&self, store: &Path, rules: &[Value]) -> Result<u64> {
        let _lock = subscription::lock(store)?;
        account(Some(&self.owner))?;
        let current = RuleSet::load()?;
        if current.id != self.set.id
            || current.revision != self.set.revision
            || current.rules != self.set.rules
        {
            return Err(Error::RulesChanged(Some(current.revision)));
        }
        Options::parse(&fetch("/options")?)?.validate(rules)?;
        current.save(rules)
    }

    fn draft(&self, l: &Locale, action: usize) -> Result<Vec<Value>> {
        let mut rules = self.set.rules.clone();
        let end = rules.len() - usize::from(rules.last().is_some_and(|r| r["type"] == "MATCH"));
        let index = |count| number(l, l.tr("Rule number, starting at 1"), count, None);
        match action {
            0 => {
                if rules.len() as u64 >= self.options.max_rules {
                    return Err(Error::InvalidRules);
                }
                let row = self.options.rule(l, &Value::Null, end == rules.len())?;
                let at = if row["type"] == "MATCH" || end == 0 {
                    end
                } else {
                    number(l, l.tr("Insert at position"), end + 1, Some(end))?
                };
                rules.insert(at, row);
            }
            1 => {
                let i = index(rules.len())?;
                rules[i] = self.options.rule(l, &rules[i], i + 1 == rules.len())?;
            }
            2 => {
                let i = index(rules.len())?;
                rules.remove(i);
            }
            3 => {
                let i = index(end)?;
                let to = number(l, l.tr("Move to position"), end, None)?;
                let row = rules.remove(i);
                rules.insert(to, row);
            }
            _ => return Err(Error::InvalidSelection),
        }
        self.options.validate(&rules)?;
        Ok(rules)
    }
}

// Return zero-based indices. Cancellation unwinds the entire draft without a write.
fn number(l: &Locale, title: &str, count: usize, default: Option<usize>) -> Result<usize> {
    if count == 0 {
        eprintln!(
            "{}",
            l.tr("No choices available for {title}.")
                .replace("{title}", title)
        );
        return Err(Error::InvalidSelection);
    }
    print!("{title} (1–{count}) ");
    if let Some(n) = default {
        print!("[{}] ", n + 1);
    }
    while let Some(line) = read("> ")? {
        if line.eq_ignore_ascii_case("q") || line == "0" {
            break;
        }
        if line.is_empty() {
            if let Some(n) = default {
                return Ok(n);
            }
        }
        if let Ok(n) = line.parse::<usize>() {
            if (1..=count).contains(&n) {
                return Ok(n - 1);
            }
        }
        println!("{}", l.tr("Choose a number or 0 to cancel"));
    }
    Err(Error::InvalidSelection)
}

fn choose<'a>(l: &Locale, title: &str, choices: &[&'a str], previous: &Value) -> Result<&'a str> {
    for (i, name) in choices.iter().enumerate() {
        println!("  {}) {name}", i + 1);
    }
    let default = choices.iter().position(|name| previous == *name);
    let i = number(l, title, choices.len(), default)?;
    Ok(choices[i])
}

impl Options {
    fn rule(&self, l: &Locale, old: &Value, allow_match: bool) -> Result<Value> {
        let types: Vec<_> = self
            .types
            .iter()
            .map(String::as_str)
            .filter(|kind| match *kind {
                "MATCH" => allow_match,
                "RULE-SET" => !self.providers.is_empty(),
                _ => true,
            })
            .collect();
        let kind = choose(l, l.tr("Rule types"), &types, &old["type"])?;
        let payload = match kind {
            "MATCH" => None,
            "RULE-SET" => {
                let providers: Vec<_> = self.providers.iter().map(String::as_str).collect();
                Some(choose(l, l.tr("Domain providers"), &providers, &old["payload"])?.to_owned())
            }
            _ => {
                let default = old["payload"]
                    .as_str()
                    .filter(|_| old["type"] == kind)
                    .unwrap_or("");
                loop {
                    print!("{} [{default}] ", l.tr("Rule payload (q to cancel)"));
                    let raw = read("> ")?.ok_or(Error::InvalidSelection)?;
                    if raw.eq_ignore_ascii_case("q") {
                        return Err(Error::InvalidSelection);
                    }
                    let value = if raw.is_empty() { default } else { &raw };
                    if text(value) && value.chars().count() as u64 <= self.max_payload {
                        break Some(value.to_owned());
                    }
                    eprintln!("{}  {}", l.tr("Maximum payload length"), self.max_payload);
                    Error::InvalidRules.show(l);
                }
            }
        };
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(String::as_str)
            .filter(|target| kind != "MATCH" || *target != "REJECT")
            .collect();
        let target = choose(l, l.tr("Targets"), &targets, &old["target"])?;
        Ok(json!({"type":kind,"payload":payload,"target":target}))
    }
}

fn confirm(question: &str) -> Result<bool> {
    Ok(read(question)?
        .is_some_and(|s| s.eq_ignore_ascii_case("y") || s.eq_ignore_ascii_case("yes")))
}

pub(super) fn run(l: &Locale, store: &Path) -> Result<()> {
    let mut view = View::load(store, None)?;
    let actions = [
        l.tr("Insert a cloud rule"),
        l.tr("Replace a cloud rule"),
        l.tr("Delete a cloud rule"),
        l.tr("Move a cloud rule"),
        l.tr("Reload cloud rules"),
    ];
    loop {
        println!("\n{}  {}", l.tr("Kokoro account"), view.owner);
        view.set.show(l, false);
        println!();
        for (i, action) in actions.iter().enumerate() {
            println!("{}) {action}", i + 1);
        }
        println!("0) {}", l.tr("Back"));
        let action = match number(l, l.tr("Kokoro cloud rules"), actions.len(), None) {
            Err(Error::InvalidSelection) => return Ok(()),
            result => result?,
        };
        if action == 4 {
            view = View::load(store, Some(&view.owner))?;
            continue;
        }
        let rules = match view.draft(l, action) {
            Err(Error::InvalidSelection) => continue,
            Err(Error::InvalidRules) => {
                Error::InvalidRules.show(l);
                continue;
            }
            result => result?,
        };
        if rules == view.set.rules {
            println!("{}", l.tr("No changes."));
            continue;
        }
        println!("{} ({})", l.tr("Proposed rule order"), rules.len());
        RuleSet::show_rules(&rules);
        if !confirm(l.tr("Save cloud rules? [y/N] "))? {
            continue;
        }
        match view.save(store, &rules) {
            Ok(revision) => {
                view.set.rules = rules;
                view.set.revision = revision;
                println!(
                    "{}  {} {revision}",
                    l.tr("Cloud rules saved."),
                    l.tr("Revision")
                );
            }
            Err(Error::RulesChanged(_) | Error::InvalidRules) => {
                eprintln!(
                    "{}",
                    l.tr("Draft discarded. Review the latest rules and edit again.")
                );
                view = View::load(store, Some(&view.owner))?;
                continue;
            }
            Err(e) => return Err(e),
        }
        let active = {
            let _lock = subscription::lock(store)?;
            subscription::active_account(store, &view.owner)?
        };
        if active && confirm(l.tr("Sync the active account subscription now? [y/N] "))? {
            subscription::sync_after_rule_change(l, store, &view.owner)?;
        }
    }
}
