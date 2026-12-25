//! Proxy groups and explicit, bounded latency probes on the local Mihomo instance.
use crate::{controller, preferences, service, status, Locale, ROOT};
use curl::easy::Easy;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Write},
    path::Path,
    thread,
    time::Duration,
};

#[derive(PartialEq)]
pub(crate) struct Group {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) selected: String,
    pub(crate) members: Vec<String>,
}

impl Group {
    pub(crate) fn selectable(&self) -> bool {
        self.kind == "Selector"
    }

    fn label(&self, l: &Locale) -> String {
        let mode = if self.selectable() {
            l.tr("Manual")
        } else {
            l.tr("Automatic")
        };
        format!("{}  [{} · {mode}]", self.name, self.kind)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Delay {
    Ok(u64),
    Failed,
    Timeout,
    Unknown,
}

impl Delay {
    fn measured(n: u64) -> Self {
        if n > 0 {
            Self::Ok(n)
        } else {
            Self::Failed
        }
    }

    fn history(node: &Value) -> Self {
        if node["alive"] == false {
            return Self::Failed;
        }
        node["history"]
            .as_array()
            .and_then(|list| list.last())
            .and_then(|last| last["delay"].as_u64())
            .map_or(Self::Unknown, Self::measured)
    }

    fn ms(self) -> Option<u64> {
        if let Self::Ok(n) = self {
            Some(n)
        } else {
            None
        }
    }

    fn status(self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Unknown => "unknown",
        }
    }

    fn label(self, l: &Locale) -> String {
        match self {
            Self::Ok(ms) => format!("{ms} ms"),
            Self::Failed => l.tr("Failed").to_owned(),
            Self::Timeout => l.tr("Timed out").to_owned(),
            Self::Unknown => "—".to_owned(),
        }
    }

    fn json(self, name: &str) -> Value {
        json!({"name":name, "delay_ms":self.ms(), "status":self.status()})
    }
}

pub(crate) fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.chars().any(char::is_control)
        && !name.contains("://")
        && !name.contains("uuid=")
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[derive(Default)]
struct Catalog {
    groups: Vec<Group>,
    history: HashMap<String, Delay>,
    providers: HashMap<String, String>,
    nodes: HashSet<String>,
}

impl Catalog {
    // DIRECT, blocking actions and nested selectors can appear in GLOBAL and
    // user groups. Never pick them as the fastest outbound.
    fn register(&mut self, name: &str, node: &Value) {
        self.history.insert(name.to_owned(), Delay::history(node));
        let kind = node["type"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if node.get("all").is_none()
            && node["hidden"] != true
            && !matches!(
                kind.as_str(),
                "" | "DIRECT"
                    | "REJECT"
                    | "REJECTDROP"
                    | "REJECT-DROP"
                    | "PASS"
                    | "COMPATIBLE"
                    | "DNS"
                    | "SELECTOR"
                    | "URLTEST"
                    | "FALLBACK"
                    | "LOADBALANCE"
                    | "RELAY"
            )
            && !matches!(
                name,
                "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS" | "COMPATIBLE" | "DNS"
            )
        {
            self.nodes.insert(name.to_owned());
        }
    }

    fn parse(response: &Value) -> io::Result<Self> {
        let proxies = response["proxies"]
            .as_object()
            .ok_or_else(|| io::Error::other("Invalid proxy list."))?;
        let mut catalog = Self::default();
        for (name, node) in proxies {
            if !valid(name) {
                continue;
            }
            catalog.register(name, node);
            let (Some(all), Some(kind)) = (node["all"].as_array(), node["type"].as_str()) else {
                continue;
            };
            if node["hidden"] == true || !valid(kind) {
                continue;
            }
            let members: Vec<_> = all
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| valid(s))
                .map(str::to_owned)
                .collect();
            let selected = node["now"]
                .as_str()
                .filter(|s| valid(s))
                .unwrap_or_default();
            catalog.groups.push(Group {
                name: name.clone(),
                kind: kind.to_owned(),
                selected: selected.to_owned(),
                members,
            });
        }
        // Show user-defined groups before the built-in global selector.
        catalog.groups.sort_by_key(|g| g.name == "GLOBAL");
        Ok(catalog)
    }

    fn load(local: &Value) -> io::Result<Self> {
        let data = controller::get(local, "/proxies", Duration::from_secs(2))
            .map_err(|_| io::Error::other("Could not read Mihomo proxy groups."))?;
        let mut catalog = Self::parse(&data)?;
        // Provider-only members may be missing from /proxies.
        let missing: HashSet<String> = catalog
            .groups
            .iter()
            .flat_map(|g| &g.members)
            .filter(|name| !catalog.history.contains_key(*name))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(catalog);
        }
        // A provider outage should not hide the available proxy groups.
        let Ok(data) = controller::get(local, "/providers/proxies", Duration::from_secs(2)) else {
            return Ok(catalog);
        };
        let Some(providers) = data["providers"].as_object() else {
            return Ok(catalog);
        };
        for (provider, entry) in providers {
            if !valid(provider) {
                continue;
            }
            for node in entry["proxies"].as_array().into_iter().flatten() {
                if let Some(name) = node["name"].as_str().filter(|n| missing.contains(*n)) {
                    catalog.register(name, node);
                    catalog.providers.insert(name.to_owned(), provider.clone());
                }
            }
        }
        Ok(catalog)
    }

    fn group(&self, name: &str) -> io::Result<&Group> {
        self.groups
            .iter()
            .find(|g| g.name == name)
            .ok_or_else(|| invalid("Unknown proxy group. Run kokorobox proxy list."))
    }

    fn delay(&self, name: &str) -> Delay {
        self.history.get(name).copied().unwrap_or(Delay::Unknown)
    }

    fn leaf(&self, group: &Group) -> Option<String> {
        // GLOBAL may select a group which itself selects an automatic group.
        let mut next = group.selected.as_str();
        let mut visited = HashSet::new();
        while !next.is_empty() && visited.insert(next) {
            match self.groups.iter().find(|g| g.name == next) {
                Some(nested) => next = &nested.selected,
                None => return Some(next.to_owned()),
            }
        }
        None
    }

    fn candidates(
        &self,
        group: Option<&str>,
        global: bool,
        favorites: Option<&Favorites>,
    ) -> io::Result<(&Group, Vec<&str>)> {
        let eligible = |name: &String| {
            self.nodes.contains(name) && favorites.is_none_or(|saved| saved.contains(name))
        };
        let group = match group {
            Some(name) => self.group(name)?,
            None if global => self.group("GLOBAL")?,
            None => self
                .groups
                .iter()
                .filter(|g| g.selectable() && g.members.iter().any(eligible))
                .min_by_key(|g| (g.name == "GLOBAL", !g.name.eq_ignore_ascii_case("proxy")))
                .ok_or_else(|| io::Error::other("No matching nodes in a manual group."))?,
        };
        let mut seen = HashSet::new();
        let targets = group
            .members
            .iter()
            .filter(|n| eligible(n) && seen.insert(*n))
            .map(String::as_str)
            .collect();
        Ok((group, targets))
    }

    fn targets<'a>(
        &'a self,
        target: Option<&'a str>,
        group: Option<&str>,
    ) -> io::Result<Vec<&'a str>> {
        if let Some(name) = target {
            if !self.history.contains_key(name) {
                return Err(invalid("Unknown proxy. Run kokorobox proxy list."));
            }
            return Ok(vec![name]);
        }
        let mut seen = HashSet::new();
        let targets = match group {
            Some(name) => self
                .group(name)?
                .members
                .iter()
                .map(String::as_str)
                .filter(|s| seen.insert(*s))
                .collect(),
            None => self
                .groups
                .iter()
                .map(|g| g.selected.as_str())
                .filter(|s| !s.is_empty() && seen.insert(*s))
                .collect(),
        };
        Ok(targets)
    }
}

fn local() -> io::Result<Value> {
    if !status::running() {
        return Err(io::Error::other("Run kokorobox start to start Mihomo."));
    }
    controller::local()
}

pub(crate) fn groups() -> io::Result<Vec<Group>> {
    Ok(Catalog::load(&local()?)?.groups)
}

pub(crate) struct Selection {
    pub(crate) group: String,
    pub(crate) selected: String,
    pub(crate) node: Option<String>,
    pub(crate) delay_ms: Option<u64>,
}

// Show the named group, not a claim about every connection in rule mode.
// The overview only reads cached history. Opening the menu never runs probes.
pub(crate) fn overview(local: &Value, mode: &str) -> Option<Selection> {
    if mode == "direct" {
        return None;
    }
    let data = controller::get(local, "/proxies", Duration::from_millis(500)).ok()?;
    let catalog = Catalog::parse(&data).ok()?;
    let group = if mode == "global" {
        catalog.group("GLOBAL").ok()?
    } else {
        catalog
            .groups
            .iter()
            .filter(|g| g.name != "GLOBAL" && !g.selected.is_empty())
            .min_by_key(|g| (!g.name.eq_ignore_ascii_case("proxy"), !g.selectable()))?
    };
    let node = catalog.leaf(group);
    Some(Selection {
        group: group.name.clone(),
        selected: group.selected.clone(),
        delay_ms: node.as_deref().and_then(|n| catalog.delay(n).ms()),
        node,
    })
}

pub(crate) fn list(
    l: &Locale,
    group: Option<&str>,
    json: bool,
    filter: Filter,
    summary: bool,
) -> io::Result<i32> {
    let catalog = Catalog::load(&local()?)?;
    let mut out = io::stdout().lock();
    let saved = filter.saved()?;
    let describe = |g: &Group| {
        let node = catalog.leaf(g);
        let d = catalog.delay(node.as_deref().unwrap_or(&g.selected));
        json!({"name":g.name,"type":g.kind,"selected":g.selected,"selectable":g.selectable(),"node":node,
               "delay_ms":d.ms(),"status":d.status()})
    };
    let show = |out: &mut dyn Write, g: &Group| -> io::Result<()> {
        let node = catalog.leaf(g);
        let label = if summary { g.name.clone() } else { g.label(l) };
        write!(out, "{label} → {}", g.selected)?;
        if let Some(leaf) = node.as_deref().filter(|n| *n != g.selected) {
            write!(out, " → {leaf}")?;
        }
        let delay = catalog.delay(node.as_deref().unwrap_or(&g.selected));
        writeln!(out, "  {}", delay.label(l))
    };
    if let Some(name) = group {
        let g = catalog.group(name)?;
        if summary {
            if json {
                writeln!(out, "{}", describe(g))?;
            } else {
                show(&mut out, g)?;
            }
            return Ok(0);
        }
        let members = filter.members(&catalog, g, &saved, "");
        if json {
            let mut item = describe(g);
            item["members"] = members
                .iter()
                .map(|name| catalog.delay(name).json(name))
                .collect();
            writeln!(out, "{item}")?;
        } else {
            writeln!(out, "{}", g.label(l))?;
            for name in members {
                let marker = if name == g.selected { "*" } else { " " };
                writeln!(out, "  {marker} {name}  {}", catalog.delay(name).label(l))?;
            }
        }
    } else {
        let mut groups: Vec<_> = catalog
            .groups
            .iter()
            .filter(|g| {
                !filter.reachable && !filter.favorites
                    || catalog
                        .leaf(g)
                        .is_some_and(|node| filter.matches(&catalog, &saved, &node))
            })
            .collect();
        if filter.sort {
            groups.sort_by_cached_key(|g| {
                catalog
                    .leaf(g)
                    .and_then(|n| catalog.delay(&n).ms())
                    .unwrap_or(u64::MAX)
            });
        }
        if json {
            let items: Vec<_> = groups.into_iter().map(describe).collect();
            writeln!(out, "{}", json!({"groups": items}))?;
        } else {
            if groups.is_empty() {
                writeln!(out, "{}", l.tr("No proxy groups available."))?;
            }
            for g in groups {
                show(&mut out, g)?;
            }
        }
    }
    Ok(0)
}

fn prompt(l: &Locale, count: usize) -> io::Result<Option<usize>> {
    let mut input = String::new();
    loop {
        eprint!(
            "{} (1–{count}, 0) > ",
            l.tr("Choose a number or 0 to cancel")
        );
        io::stderr().flush()?;
        input.clear();
        if io::stdin().read_line(&mut input)? == 0 {
            return Err(io::Error::other("Proxy selection ended before saving."));
        }
        match input.trim() {
            "0" | "q" | "Q" | "" => return Ok(None),
            s => {
                if let Ok(i) = s.parse::<usize>() {
                    if (1..=count).contains(&i) {
                        return Ok(Some(i - 1));
                    }
                }
            }
        }
    }
}

pub(crate) fn choose(
    l: &Locale,
    group: Option<&str>,
    target: Option<&str>,
) -> io::Result<Option<(String, String)>> {
    choose_from(l, &Catalog::load(&local()?)?, group, target)
}

fn choose_from(
    l: &Locale,
    catalog: &Catalog,
    group: Option<&str>,
    target: Option<&str>,
) -> io::Result<Option<(String, String)>> {
    let g = if let Some(name) = group {
        catalog.group(name)?
    } else {
        let options: Vec<_> = catalog
            .groups
            .iter()
            .filter(|g| g.selectable() && !g.members.is_empty())
            .collect();
        if options.is_empty() {
            return Err(io::Error::other("No manually selectable proxy groups."));
        }
        for (i, g) in options.iter().enumerate() {
            eprintln!("  {}) {}  {}", i + 1, g.name, g.selected);
        }
        let Some(i) = prompt(l, options.len())? else {
            return Ok(None);
        };
        options[i]
    };
    if !g.selectable() || g.members.is_empty() {
        return Err(invalid(
            "This proxy group does not support manual selection.",
        ));
    }
    let selected = match target {
        Some(name) if g.members.iter().any(|m| m == name) => name.to_owned(),
        Some(_) => return Err(invalid("The proxy is not a member of this group.")),
        None => {
            let Some(name) = pick_node(l, catalog, g)? else {
                return Ok(None);
            };
            name
        }
    };
    Ok(Some((g.name.clone(), selected)))
}

fn delay_path(name: &str, provider: Option<&str>) -> String {
    let mut encoder = Easy::new();
    let name = encoder.url_encode(name.as_bytes());
    let path = match provider {
        Some(p) => format!(
            "/providers/proxies/{}/{name}/healthcheck",
            encoder.url_encode(p.as_bytes())
        ),
        None => format!("/proxies/{name}/delay"),
    };
    format!("{path}?url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204&timeout=5000")
}

fn probe(local: &Value, name: &str, provider: Option<&str>) -> Delay {
    match controller::get(local, &delay_path(name, provider), Duration::from_secs(7)) {
        Ok(data) => data["delay"]
            .as_u64()
            .map_or(Delay::Failed, Delay::measured),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => Delay::Timeout,
        Err(_) => Delay::Failed,
    }
}

fn measure<'a>(local: &Value, catalog: &Catalog, targets: Vec<&'a str>) -> Vec<(&'a str, Delay)> {
    let mut results: Vec<_> = targets.into_iter().map(|n| (n, Delay::Unknown)).collect();
    let batch = results.len().div_ceil(8).max(1);
    thread::scope(|scope| {
        for rows in results.chunks_mut(batch) {
            scope.spawn(|| {
                for (name, result) in rows {
                    *result = probe(
                        local,
                        name,
                        catalog.providers.get(*name).map(String::as_str),
                    );
                }
            });
        }
    });
    results.sort_by_key(|(_, d)| d.ms().unwrap_or(u64::MAX));
    results
}

pub(crate) fn delay(
    l: &Locale,
    target: Option<&str>,
    group: Option<&str>,
    json: bool,
    reachable: bool,
) -> io::Result<i32> {
    let local = local()?;
    let catalog = Catalog::load(&local)?;
    let mut results = measure(&local, &catalog, catalog.targets(target, group)?);
    if results.is_empty() {
        return Err(io::Error::other("No proxies available for testing."));
    }
    if reachable {
        results.retain(|(_, d)| d.ms().is_some());
    }

    let mut out = io::stdout().lock();
    if json {
        let rows: Vec<_> = results.iter().map(|(name, d)| d.json(name)).collect();
        writeln!(out, "{}", json!({"results":rows}))?;
    } else if results.is_empty() {
        eprintln!("{}", l.tr("No reachable node. Selection unchanged."));
    } else {
        for (name, d) in &results {
            writeln!(out, "{name}  {}", d.label(l))?;
        }
    }
    Ok(i32::from(!results.iter().any(|(_, d)| d.ms().is_some())))
}

// Favorites are local names, never copies of entries from the subscription.
type Favorites = BTreeSet<String>;

fn read_favorites(path: &Path) -> io::Result<Favorites> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Favorites::new()),
        other => other?,
    };
    serde_json::from_slice::<Favorites>(&bytes)
        .ok()
        .filter(|names| names.iter().all(|n| valid(n)))
        .ok_or_else(|| io::Error::other("Invalid favorites file. Check configs/favorites.json."))
}

fn favorites_path() -> std::path::PathBuf {
    Path::new(ROOT).join("configs/favorites.json")
}

fn edit_favorites(path: &Path, name: &str, add: bool) -> io::Result<bool> {
    if !valid(name) {
        return Err(invalid("Unknown proxy. Run kokorobox proxy list."));
    }
    let mut saved = read_favorites(path)?;
    let changed = if add {
        saved.insert(name.to_owned())
    } else {
        saved.remove(name)
    };
    if changed {
        service::atomic_write(path, &serde_json::to_vec(&saved)?)?;
    }
    Ok(changed)
}

fn change_favorite(name: &str, add: bool) -> io::Result<bool> {
    let _lock = service::service_lock()?;
    // Allow removal while stopped, and after nodes disappear on a profile sync.
    if add && !Catalog::load(&local()?)?.nodes.contains(name) {
        return Err(invalid("Choose a node from kokorobox proxy search."));
    }
    edit_favorites(&favorites_path(), name, add)
}

pub(crate) fn favorite(
    l: &Locale,
    action: &str,
    name: Option<&str>,
    json: bool,
) -> io::Result<i32> {
    let mut out = io::stdout().lock();
    if let Some(name) = name {
        let add = action == "add";
        let changed = change_favorite(name, add)?;
        if json {
            writeln!(
                out,
                "{}",
                json!({"name":name,"favorite":add,"changed":changed})
            )?;
        } else {
            writeln!(
                out,
                "{}  {name}",
                l.tr(if add { "Favorite" } else { "Not a favorite" })
            )?;
        }
    } else {
        let saved = read_favorites(&favorites_path())?;
        if json {
            writeln!(out, "{}", json!({"favorites":saved}))?;
        } else if saved.is_empty() {
            writeln!(out, "{}", l.tr("No favorites yet."))?;
        } else {
            for n in saved {
                writeln!(out, "★ {n}")?;
            }
        }
    }
    Ok(0)
}

#[derive(Default)]
pub(crate) struct Filter {
    pub sort: bool,
    pub reachable: bool,
    pub favorites: bool,
}

impl Filter {
    fn saved(&self) -> io::Result<Favorites> {
        if self.favorites {
            read_favorites(&favorites_path())
        } else {
            Ok(Favorites::new())
        }
    }
    fn matches(&self, catalog: &Catalog, saved: &Favorites, name: &str) -> bool {
        (!self.reachable || catalog.delay(name).ms().is_some())
            && (!self.favorites || saved.contains(name))
    }
    fn members<'a>(
        &self,
        catalog: &Catalog,
        group: &'a Group,
        saved: &Favorites,
        keyword: &str,
    ) -> Vec<&'a str> {
        let mut rows: Vec<_> = group
            .members
            .iter()
            .map(String::as_str)
            .filter(|n| {
                self.matches(catalog, saved, n)
                    && (keyword.is_empty() || n.to_lowercase().contains(keyword))
            })
            .collect();
        if self.sort {
            rows.sort_by_key(|n| catalog.delay(n).ms().unwrap_or(u64::MAX));
        }
        rows
    }
}

fn pick_node(l: &Locale, catalog: &Catalog, g: &Group) -> io::Result<Option<String>> {
    let mut filter = Filter::default();
    let mut keyword = String::new();
    let mut saved = read_favorites(&favorites_path())?;
    loop {
        let names = filter.members(catalog, g, &saved, &keyword);
        eprintln!("{}", g.label(l));
        for (i, name) in names.iter().enumerate() {
            let marker = if name == &g.selected { "*" } else { " " };
            let favorite = if saved.contains(*name) { "★" } else { " " };
            eprintln!(
                "  {}) {marker}{favorite} {name}  {}",
                i + 1,
                catalog.delay(name).label(l)
            );
        }
        if names.is_empty() {
            eprintln!("{}", l.tr("No matching entries."));
        }
        eprintln!(
            "{}",
            l.tr("Number to select · /text to search · / to clear · 0 to cancel")
        );
        eprint!(
            "{} > ",
            l.tr("f favorites · r reachable · s delay sort · +N/-N favorite/unfavorite")
        );
        io::stderr().flush()?;
        let mut raw = String::new();
        if io::stdin().read_line(&mut raw)? == 0 {
            return Err(io::Error::other("Proxy selection ended before saving."));
        }
        let choice = raw.trim();
        let at = |s: &str| names.get(s.parse::<usize>().ok()?.checked_sub(1)?).copied();
        match choice {
            "" | "0" | "q" | "Q" => return Ok(None),
            "f" => filter.favorites = !filter.favorites,
            "r" => filter.reachable = !filter.reachable,
            "s" => filter.sort = !filter.sort,
            s if s.starts_with('/') => keyword = s[1..].trim().to_lowercase(),
            s if s.starts_with(['+', '-']) => {
                if let Some(name) = at(&s[1..]) {
                    if !catalog.nodes.contains(name) {
                        eprintln!("{}", l.tr("Choose a node from kokorobox proxy search."));
                        continue;
                    }
                    change_favorite(name, s.starts_with('+'))?;
                    saved = read_favorites(&favorites_path())?;
                }
            }
            s => {
                if let Some(name) = at(s) {
                    return Ok(Some(name.to_owned()));
                }
            }
        }
    }
}

pub(crate) fn search(
    l: &Locale,
    keyword: &str,
    group: Option<&str>,
    json: bool,
    filter: Filter,
) -> io::Result<i32> {
    let catalog = Catalog::load(&local()?)?;
    let saved = read_favorites(&favorites_path())?;
    let groups = match group {
        Some(name) => std::slice::from_ref(catalog.group(name)?),
        None => catalog.groups.as_slice(),
    };
    let keyword = keyword.to_lowercase();
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for g in groups {
        for name in &g.members {
            if catalog.nodes.contains(name)
                && name.to_lowercase().contains(&keyword)
                && filter.matches(&catalog, &saved, name)
            {
                let seen = by_name.entry(name).or_default();
                if seen.last().copied() != Some(&g.name) {
                    seen.push(&g.name);
                }
            }
        }
    }
    let mut rows: Vec<_> = by_name.into_iter().collect();
    if filter.sort {
        rows.sort_by_key(|(n, _)| catalog.delay(n).ms().unwrap_or(u64::MAX));
    }
    let mut out = io::stdout().lock();
    if json {
        let items: Vec<_> = rows
            .iter()
            .map(|(n, groups)| {
                let mut row = catalog.delay(n).json(n);
                row["groups"] = json!(groups);
                row["favorite"] = json!(saved.contains(*n));
                row
            })
            .collect();
        writeln!(out, "{}", json!({"nodes":items}))?;
    } else if rows.is_empty() {
        writeln!(out, "{}", l.tr("No matching entries."))?;
    } else {
        for (name, groups) in rows {
            let star = if saved.contains(name) { "★ " } else { "" };
            writeln!(
                out,
                "{star}{name}  {}  [{}]",
                catalog.delay(name).label(l),
                groups.join(", ")
            )?;
        }
    }
    Ok(0)
}

fn fastest<'a>(results: &[(&'a str, Delay)], selected: &str) -> Option<(&'a str, u64)> {
    results
        .iter()
        .filter_map(|(n, d)| Some((*n, d.ms()?)))
        .min_by_key(|(n, ms)| (*ms, *n != selected))
}

pub(crate) fn best(
    l: &Locale,
    name: Option<&str>,
    json: bool,
    only_saved: bool,
    apply: bool,
) -> io::Result<i32> {
    let prefs = local()?;
    let pid = status::core_pid();
    let profile = || fs::read_link(Path::new(ROOT).join("yamls/.kokoro/current")).ok();
    let generation = profile();
    let catalog = Catalog::load(&prefs)?;
    let saved = only_saved
        .then(|| read_favorites(&favorites_path()))
        .transpose()?;
    let global = name.is_none() && preferences::configured(&prefs)? == "global";
    let (group, targets) = catalog.candidates(name, global, saved.as_ref())?;
    if apply && !group.selectable() {
        return Err(invalid(
            "This proxy group does not support manual selection.",
        ));
    }
    let results = measure(&prefs, &catalog, targets);
    let winner = fastest(&results, &group.selected);
    let mut changed = false;
    if let (true, Some((node, _))) = (apply, winner) {
        // Never hold the service lock while probing. Refuse to overwrite
        // another choice or a new subscription that arrived during the test.
        let _lock = service::service_lock()?;
        let fresh = local()?;
        let current = Catalog::load(&fresh)?;
        if status::core_pid() != pid
            || profile() != generation
            || fresh != prefs
            || current.group(&group.name).ok() != Some(group)
            || !current.nodes.contains(node)
            || (only_saved && !read_favorites(&favorites_path())?.contains(node))
        {
            return Err(io::Error::other(
                "Proxy group changed. Select a node again.",
            ));
        }
        changed = preferences::activate(group, node)?;
    }
    if json {
        println!(
            "{}",
            json!({"group":group.name,"node":winner.map(|(n,_)|n),"delay_ms":winner.map(|(_,ms)|ms),
            "tested":results.len(),"applied":apply && winner.is_some(),"changed":changed})
        );
    } else if let Some((node, ms)) = winner {
        let label = l.tr(if apply { "Selected" } else { "Preview only" });
        println!("{} → {node}  {ms} ms  ({label})", group.name);
    } else {
        eprintln!(
            "{}  {}",
            group.name,
            l.tr("No reachable node. Selection unchanged.")
        );
    }
    Ok(i32::from(winner.is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_selectors_are_manual_and_probe_targets_are_unique() {
        let catalog = Catalog::parse(&json!({"proxies":{
            "GLOBAL":{"type":"Selector", "all":["東京 A","Auto"], "now":"東京 A"},
            "台北":{"type":"Selector", "all":["東京 A","東京 B","東京 A"], "now":"東京 A"},
            "Auto":{"type":"URLTest", "all":["東京 A","東京 B"], "now":"東京 B"},
            "東京 A":{"history":[{"delay":99},{"delay":7}], "server":"private", "uuid":"secret"},
            "東京 B":{"history":[{"delay":0}]},
            "Hidden":{"type":"Selector","all":["東京 A"],"hidden":true},
        }}))
        .unwrap();
        assert_eq!(catalog.groups.len(), 3);
        assert_eq!(catalog.groups.last().unwrap().name, "GLOBAL");
        assert!(catalog.group("台北").unwrap().selectable());
        assert!(!catalog.group("Auto").unwrap().selectable());
        assert!(catalog.group("Hidden").is_err());
        assert_eq!(
            catalog.delay("東京 A").json("東京 A"),
            json!({"name":"東京 A","status":"ok","delay_ms":7})
        );
        assert_eq!(catalog.delay("東京 B"), Delay::Failed);
        assert_eq!(catalog.delay("Auto"), Delay::Unknown);
        assert_eq!(catalog.targets(None, None).unwrap().len(), 2);
        assert_eq!(
            catalog.targets(None, Some("台北")).unwrap(),
            ["東京 A", "東京 B"]
        );
        assert_eq!(catalog.targets(Some("東京 A"), None).unwrap(), ["東京 A"]);
        assert!(catalog.targets(Some("missing"), None).is_err());
    }

    #[test]
    fn group_overview_follows_nested_selections_and_stops_at_cycles() {
        let catalog = Catalog::parse(&json!({"proxies":{
            "GLOBAL":{"type":"Selector", "all":["Auto"], "now":"Auto"},
            "Auto":{"type":"URLTest", "all":["Tokyo"], "now":"Tokyo"},
            "Cycle":{"type":"Selector", "all":["Cycle"], "now":"Cycle"}
        }}))
        .unwrap();
        assert_eq!(
            catalog.leaf(catalog.group("GLOBAL").unwrap()).as_deref(),
            Some("Tokyo")
        );
        assert!(catalog.leaf(catalog.group("Cycle").unwrap()).is_none());
    }

    #[test]
    fn manual_selection_requires_the_exact_member_of_a_selector() {
        let locale = Locale {
            code: "en",
            messages: json!({}),
        };
        let node = "東京 / E + 1";
        for kind in ["Selector", "URLTest", "Fallback", "LoadBalance", "Relay"] {
            let data = json!({"proxies":{
                "出口 / A":{"all":[node,"DIRECT"],"type":kind,"now":"DIRECT"}
            }});
            let catalog = Catalog::parse(&data).unwrap();
            let result = choose_from(&locale, &catalog, Some("出口 / A"), Some(node));
            if kind == "Selector" {
                assert_eq!(
                    result.unwrap(),
                    Some(("出口 / A".to_owned(), node.to_owned()))
                );
                assert!(choose_from(&locale, &catalog, Some("出口 / A"), Some("東京")).is_err());
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            }
        }
    }

    #[test]
    fn probe_reads_only_latency_and_distinguishes_controller_timeouts() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = json!({"controller":server.local_addr().unwrap().port(),"secret":"test-token"});
        let worker = thread::spawn(move || {
            for code in ["200 OK", "504 Gateway Timeout"] {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut request).unwrap() > 0);
                }
                assert!(request.starts_with("GET /proxies/Node%20%2F%201/delay?"));
                assert!(request.contains("Authorization: Bearer test-token\r\n"));
                let body = r#"{"delay":39,"other":"private"}"#;
                // libcurl can close as soon as it sees the 504. Send the entire
                // response together so the fixture doesn't race that close.
                let response = format!(
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).unwrap();
            }
        });
        assert_eq!(probe(&local, "Node / 1", None), Delay::Ok(39));
        assert_eq!(probe(&local, "Node / 1", None), Delay::Timeout);
        worker.join().unwrap();
    }

    #[test]
    fn best_only_probes_real_nodes_and_preserves_equal_speed_choices() {
        let catalog=Catalog::parse(&json!({"proxies":{
            "Proxy":{"type":"Selector","all":["DIRECT","Alias","Auto","Fast","Slow","Fast","Blocked"],"now":"Slow"},
            "GLOBAL":{"type":"Selector","all":["Slow"],"now":"Slow"},
            "Alias":{"type":"Direct"},
            "Auto":{"type":"URLTest","all":["Fast"]},
            "Blocked":{"type":"RejectDrop"},
            "Fast":{"type":"Vmess","history":[{"delay":12}]},
            "Slow":{"type":"Vless","history":[{"delay":9}],"alive":false},
            "DIRECT":{"type":"Direct"}
        }})).unwrap();
        assert_eq!(
            catalog.candidates(None, false, None).unwrap().1,
            ["Fast", "Slow"]
        );
        assert_eq!(catalog.candidates(None, true, None).unwrap().1, ["Slow"]);
        let saved = Favorites::from(["Fast".to_string()]);
        assert_eq!(
            catalog.candidates(None, false, Some(&saved)).unwrap().1,
            ["Fast"]
        );
        assert_eq!(catalog.delay("Slow"), Delay::Failed);
        let results = [
            ("Bad", Delay::Failed),
            ("Lost", Delay::Timeout),
            ("Fast", Delay::Ok(4)),
            ("Slow", Delay::Ok(4)),
        ];
        assert_eq!(fastest(&results, "Slow"), Some(("Slow", 4)));
        assert_eq!(fastest(&results[..2], "Slow"), None);
    }

    #[test]
    fn favorites_keep_only_names_and_do_not_replace_invalid_data() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("favorites.json");
        let name = "東京 / B + 1";
        assert!(edit_favorites(&path, name, true).unwrap());
        assert!(!edit_favorites(&path, name, true).unwrap());
        assert!(read_favorites(&path).unwrap().contains(name));
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(edit_favorites(&path, name, false).unwrap());
        assert!(!edit_favorites(&path, name, false).unwrap());
        assert!(edit_favorites(&path, "https://hidden", true).is_err());
        fs::write(&path, b"[bad").unwrap();
        assert!(edit_favorites(&path, name, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"[bad");
    }

    #[test]
    fn sensitive_labels_are_filtered_and_delay_names_stay_in_one_url_segment() {
        let data = json!({"proxies":{
            "Group":{"all":["ok", "bad\u{001b}",".","..","https://private","uuid=hidden"],"type":"Selector","now":"bad\u{001b}"}
        }});
        let catalog = Catalog::parse(&data).unwrap();
        assert_eq!(catalog.groups[0].members, ["ok"]);
        assert_eq!(catalog.groups[0].selected, "");
        let path = delay_path("台 / #?%+", Some("Provider & 2"));
        assert!(path.starts_with(
            "/providers/proxies/Provider%20%26%202/%E5%8F%B0%20%2F%20%23%3F%25%2B/healthcheck?"
        ));
        assert!(delay_path("x/y", None).starts_with("/proxies/x%2Fy/delay?"));
    }
}
