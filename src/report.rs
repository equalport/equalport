//! Turns what was found into something a person can read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::time::Duration;

use serde_json::json;

use crate::contract::{members, Contract};
use crate::engine::{function_of, Coverage, Outcome, ENDED, LEFT_OUT, NEEDS, NO_LONGER_NEEDS};
use crate::upgrade::{replaces_code, Plan, Step};

pub struct Finding {
    pub what: String,
    /// None when no history was needed to find it.
    pub seed: Option<u64>,
    pub steps: Vec<Step>,
    /// (read, old, new)
    pub reads: Vec<[String; 3]>,
}

/// Everything found about one function, or about the upgrade itself. The most
/// serious example is told in full.
struct Group {
    title: String,
    main: Finding,
    also: Vec<String>,
}

/// Lower is worse.
fn severity(what: &str) -> usize {
    let order = [": old ok, new ", ", new ok", "different signatures", "different return value"];
    match what.split_once(": ") {
        Some(("upgrade", _)) => 0,
        _ if what.contains(": old ") && !what.contains(": old ok") && !what.contains(", new ok") => 9,
        _ if what.ends_with("different events") => 8,
        // Who may replace the code decides about everything else.
        Some((function, _)) if function.ends_with("()") => 0,
        _ => 1 + order.iter().position(|o| what.contains(o)).unwrap_or(order.len()),
    }
}

fn group(mut findings: Vec<Finding>, upgrade_reads: &BTreeSet<String>) -> Vec<Group> {
    // A value that the upgrade itself already changed also differs after later
    // calls. That is the same news again.
    findings.retain(|f| {
        let (function, rest) = f.what.split_once(": different ").unwrap_or(("upgrade", ""));
        function == "upgrade" || !rest.split(", ").all(|read| upgrade_reads.contains(read))
    });
    findings.sort_by_key(|f| (severity(&f.what), f.steps.len(), f.what.clone()));
    let mut out: Vec<(String, Vec<Finding>)> = vec![];
    for f in findings {
        let function = f.what.split(": ").next().unwrap_or_default().to_string();
        match out.iter_mut().find(|(name, _)| *name == function) {
            Some((_, list)) => list.push(f),
            None => out.push((function, vec![f])),
        }
    }
    let make = |(function, mut list): (String, Vec<Finding>)| {
        if function != "upgrade" || list.iter().any(|f| !f.what.contains(": different ")) {
            let main = list.remove(0);
            return Group { title: main.what.clone(), main, also: list.into_iter().map(|f| f.what).collect() };
        }
        // Several sets of reads, all changed by the same upgrade. Tell about the
        // plainest one, a value without arguments.
        let changed: BTreeSet<_> =
            list.iter().flat_map(|f| f.reads.iter().map(|r| function_of(&r[0]).to_string())).collect();
        let plain = |f: &Finding| f.reads.iter().any(|r| r[0].ends_with("()"));
        let best = list.iter().position(plain).unwrap_or(0);
        let mut main = list.remove(best);
        main.reads.sort_by_key(|r| (!r[0].ends_with("()"), r[0].clone()));
        let names: Vec<_> = changed.into_iter().collect();
        Group { title: format!("upgrade: different {}", names.join(", ")), main, also: vec![] }
    };
    out.into_iter().map(make).collect()
}

/// How a changing function did: calls, and how often the old version accepted.
struct Tried {
    calls: u64,
    accepted: u64,
    /// Accepted by both versions after the upgrade.
    after: u64,
    /// Average processor instructions after the upgrade.
    cost: Option<[i64; 2]>,
}

/// What was tried, and how long it took.
pub struct Tries {
    pub histories: u64,
    pub length: usize,
    pub seed: u64,
    pub time: Duration,
}

pub struct Report {
    plan: Plan,
    findings: Vec<Group>,
    met: BTreeSet<String>,
    tried: BTreeMap<String, Tried>,
    /// Histories that ended early at a difference that was known.
    ended: u64,
    /// Functions with differences that only come from the made-up network.
    left_out: BTreeSet<String>,
    interface: Vec<String>,
    /// Functions that replace the code, and were accepted by both.
    replacing: BTreeSet<String>,
    tries: Tries,
}

const LIMITS: &str = "No difference found is not proof that the upgrade is safe. It means that these random\n\
histories, on a made-up network, showed none.";

impl Report {
    pub fn new(
        plan: Plan,
        coverage: Coverage,
        replacing: BTreeSet<String>,
        findings: Vec<Finding>,
        tries: Tries,
    ) -> Self {
        let cost = plan.cost.lock().expect("no panic while counting").clone();
        let mut tried = BTreeMap::new();
        for f in &plan.changes {
            let rows = || coverage.iter().filter(|((kind, _), _)| *kind == f.name);
            let spent = |side: usize| cost[side].get(&f.name).copied().unwrap_or_default();
            let ((old, a), (new, b)) = (spent(0), spent(1));
            tried.insert(
                f.name.clone(),
                Tried {
                    calls: rows().map(|(_, n)| n).sum(),
                    accepted: rows().filter(|((_, outcome), _)| outcome == "ok").map(|(_, n)| n).sum(),
                    after: old.min(new),
                    cost: (old > 0 && new > 0).then(|| [a / old as i64, b / new as i64]),
                },
            );
        }
        let interface = interface(&plan.old, &plan.new);
        let ended = coverage.iter().filter(|((kind, _), _)| kind == ENDED).map(|(_, n)| n).sum();
        let left_out = coverage.keys().filter(|(kind, _)| kind == LEFT_OUT).map(|(_, name)| name.clone()).collect();
        let findings = group(findings, &plan.upgrade_reads);
        let met = plan.met.lock().expect("no panic while comparing").clone();
        Self { plan, findings, met, tried, ended, left_out, interface, replacing, tries }
    }

    /// Too little worked to say anything: nothing could be read, and no call
    /// was accepted by both versions after the upgrade.
    fn inconclusive(&self) -> bool {
        self.findings.is_empty()
            && (if self.plan.changes.is_empty() { self.plan.reads.is_empty() } else { self.tried.values().all(|t| t.after == 0) })
    }

    pub fn exit_code(&self) -> u8 {
        match (self.findings.is_empty(), self.inconclusive()) {
            (false, _) => 1,
            (true, true) => 2,
            (true, false) => 0,
        }
    }

    fn headline(&self) -> String {
        let (compared, all) = self.compared();
        let coverage = format!("{compared} of {all} functions compared");
        match self.findings.len() {
            0 if self.inconclusive() => {
                "Could not compare: after the upgrade, no call was accepted by both versions".into()
            }
            0 => {
                let left: Vec<_> = self.never_accepted().into_iter().chain(self.never_after()).collect();
                let left = match left.len() {
                    1..=6 => format!(", without {}", left.join(", ")),
                    _ => String::new(),
                };
                format!("No unexpected difference found in {compared} of {all} functions{left}")
            }
            1 => format!("1 difference found, {coverage}"),
            n => format!("{n} differences found, {coverage}"),
        }
    }

    /// What the reader should know before trusting the result.
    fn warnings(&self) -> Vec<String> {
        let mut out = vec![];
        let (compared, all) = self.compared();
        if 2 * compared < all && !self.inconclusive() {
            let few = if compared == 0 { "None".into() } else { format!("Only {compared}") };
            out.push(format!("{few} of the {all} functions were compared. This says little about the others."));
        }
        let code: Vec<_> = self.replacing_code().into_iter().filter(|f| !self.did_compare(f)).collect();
        if !code.is_empty() {
            let code = code.join(", ");
            out.push(format!("Not compared, because it takes the hash of other code: {code}. Check yourself who may call it."));
        }
        let migrate = self.plan.new.functions.iter().map(|f| f.name.as_str());
        let migrate = migrate.filter(|n| n.starts_with("migrate") && self.plan.old.function(n).is_none());
        if let (Some(name), true) = (migrate.last(), self.plan.after.is_empty()) {
            out.push(format!("The new version adds {name}. If you call it after the upgrade, say so with --after."));
        }
        out
    }

    /// Functions of both versions that replace the code.
    fn replacing_code(&self) -> Vec<&str> {
        let old = self.plan.old.functions.iter();
        old.filter(|f| replaces_code(f) && self.plan.new.function(&f.name).is_some()).map(|f| f.name.as_str()).collect()
    }

    /// Functions of the old version that did something on both sides after the
    /// upgrade or behaved differently there, and all of them.
    fn compared(&self) -> (usize, usize) {
        let all = self.plan.old.functions.iter().map(|f| f.name.as_str());
        let all: Vec<_> = all.filter(|n| *n != "__constructor" && !self.only_starts(n)).collect();
        (all.iter().filter(|n| self.did_compare(n)).count(), all.len())
    }

    fn did_compare(&self, name: &str) -> bool {
        // `upgrade: ...` is about the upgrade itself, not about a function.
        let about = |title: &String| {
            title.split(": ").next().is_some_and(|n| n != "upgrade" && n.trim_end_matches("()") == name) && ran(title)
        };
        (self.reads().contains(&name) && !self.left_out.contains(name))
            || self.replacing.contains(name)
            || self.tried.get(name).is_some_and(|t| t.after > 0)
            || self.findings.iter().map(|f| &f.main.what).chain(&self.met).any(about)
    }

    /// An `initialize` that is refused a second time, as it should be.
    fn only_starts(&self, name: &str) -> bool {
        let first = self.plan.starts[0].first.as_ref();
        first.is_some_and(|c| c.function == name) && self.tried.get(name).is_some_and(|t| t.accepted == 0)
    }

    fn never_accepted(&self) -> Vec<&str> {
        self.tried.iter().filter(|(n, t)| t.accepted == 0 && !self.only_starts(n)).map(|(n, _)| n.as_str()).collect()
    }

    /// Accepted before the upgrade, but by at least one version never after it.
    fn never_after(&self) -> Vec<&str> {
        self.tried.iter().filter(|(_, t)| t.accepted > 0 && t.after == 0).map(|(n, _)| n.as_str()).collect()
    }

    fn reads(&self) -> Vec<&str> {
        let mut names: Vec<_> = self.plan.reads.iter().map(|r| r.function.as_str()).collect();
        names.dedup();
        names
    }

    /// Functions whose average cost moved by 10% or more.
    fn costs(&self) -> Vec<(&str, [i64; 2], f64)> {
        let mut rows: Vec<_> = self
            .tried
            .iter()
            .filter_map(|(name, t)| {
                let [old, new] = t.cost?;
                let change = (new - old) as f64 * 100.0 / old.max(1) as f64;
                (t.after >= 20 && change.abs() >= 10.0).then_some((name.as_str(), [old, new], change))
            })
            .collect();
        rows.sort_by(|a, b| b.2.abs().total_cmp(&a.2.abs()));
        rows
    }

    /// One line for every step, and two more where the versions differ.
    fn story(&self, f: &Finding) -> String {
        let (mut out, mut upgraded) = (String::new(), false);
        let width = f.steps.iter().map(|s| s.op.chars().count()).max().unwrap_or(0).min(60);
        for (i, step) in f.steps.iter().enumerate() {
            let [old, new] = &step.outcomes;
            let op = &step.op;
            let _ = match old == new {
                _ if op == "UPGRADE" && new.is_ok() => writeln!(out, "  {}. ---- upgrade in place ----", i + 1),
                true => writeln!(out, "  {}. {op:<width$}  {}{}", i + 1, if upgraded { "both " } else { "" }, self.short(old, false)),
                false => {
                    let (a, b) = different(old, new, |o, n| self.long(o, n));
                    writeln!(out, "  {}. {op}\n       old: {a}\n       new: {b}", i + 1)
                }
            };
            upgraded |= op == "UPGRADE";
        }
        let mut shown: Vec<&str> = vec![];
        for [read, old, new] in &f.reads {
            let function = function_of(read);
            if shown.contains(&function) || shown.len() == 4 {
                continue;
            }
            if shown.is_empty() && !f.steps.is_empty() {
                let _ = writeln!(out, "  Then:");
            }
            shown.push(function);
            if !f.steps.is_empty() {
                let _ = writeln!(out, "     {read}");
            }
            let (old, new) = (self.value(old, false), self.value(new, true));
            let _ = writeln!(out, "       old: {old}\n       new: {new}");
        }
        out
    }

    fn contract(&self, new: bool) -> &Contract {
        if new { &self.plan.new } else { &self.plan.old }
    }

    fn value(&self, text: &str, new: bool) -> String {
        match text.strip_prefix("refused: ") {
            Some(reason) => format!("refused: {}", self.reason(reason, new)),
            None => text.into(),
        }
    }

    fn reason(&self, reason: &str, new: bool) -> String {
        // `migrate(alice) refused: error #3`
        if let Some((call, rest)) = reason.split_once(" refused: ") {
            return format!("{call} refused: {}", self.reason(rest, new));
        }
        self.contract(new).explain(reason)
    }

    fn short(&self, outcome: &Outcome, new: bool) -> String {
        match outcome {
            Outcome::Ok(_) => "ok".into(),
            Outcome::Rejected(reason) => format!("refused: {}", self.reason(reason, new)),
        }
    }

    fn long(&self, outcome: &Outcome, new: bool) -> Vec<String> {
        match outcome {
            Outcome::Ok(parts) if parts.is_empty() => vec!["ok".into()],
            Outcome::Ok(parts) => parts.clone(),
            refused => vec![self.short(refused, new)],
        }
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        let bold = |s: &str| if use_colour() { format!("\x1b[1m{s}\x1b[0m") } else { s.to_string() };
        let _ = writeln!(out, "old  {}  sha256 {}", self.plan.old.label, &self.plan.old.sha256()[..12]);
        let _ = writeln!(out, "new  {}  sha256 {}\n", self.plan.new.label, &self.plan.new.sha256()[..12]);
        let _ = writeln!(out, "{}\n", bold(&self.headline()));
        for warning in self.warnings() {
            let _ = writeln!(out, "Warning: {warning}\n");
        }
        for (i, f) in self.findings.iter().enumerate() {
            let seed = f.main.seed.map_or(String::new(), |s| format!("  (seed {s})"));
            let _ = writeln!(out, "{}{seed}", bold(&format!("{}) {}", i + 1, f.title)));
            let _ = write!(out, "{}", self.story(&f.main));
            for also in &f.also {
                let _ = writeln!(out, "  also: {also}");
            }
            out.push('\n');
        }
        for (title, lines) in self.details() {
            let _ = writeln!(out, "{}", bold(&title));
            for line in lines {
                let _ = writeln!(out, "  {line}");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "{}", self.closing());
        out
    }

    fn closing(&self) -> String {
        if self.inconclusive() {
            return "The made-up values probably make no sense for this contract. Give your own with --init.".into();
        }
        if self.findings.is_empty() {
            return LIMITS.into();
        }
        "Meant to change something? Put its title in a file, one per line, and use --expect FILE.".into()
    }

    /// Everything around the findings, as titled lists.
    fn details(&self) -> Vec<(String, Vec<String>)> {
        let mut out = vec![];
        let mut add = |title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                out.push((title.to_string(), lines));
            }
        };
        let list = |names: Vec<&str>| names.join(", ");
        let expected = |s: &String| {
            let met = if self.met.contains(s) { "seen" } else { "not seen this time" };
            format!("{s}  ({met})")
        };
        add("Expected differences", self.plan.expected.iter().map(expected).collect());
        add("Interface", self.interface.clone());
        let mut tried = vec![format!(
            "{} random histories of {} calls from seed {}, in {:.1} s; every call takes 5 seconds on the network",
            self.tries.histories,
            self.tries.length,
            self.tries.seed,
            self.tries.time.as_secs_f64()
        )];
        for i in 0..self.plan.starts.len() {
            let or = if i == 0 { "started with" } else { "or with" };
            tried.push(format!("{or} {}", self.plan.start_text(i)));
        }
        if self.plan.starts.len() > 1 {
            tried.push("these values are made up; if they make no sense, choose your own with --init".into());
        }
        tried.extend(self.plan.after.iter().map(|c| format!("called after the upgrade: {}", c.text)));
        let rows = self.tried.iter().filter(|(_, t)| t.accepted > 0);
        tried.extend(rows.map(|(name, t)| format!("{name}: accepted {} of {} times", t.accepted, t.calls)));
        if !self.plan.reads.is_empty() {
            tried.push(format!("read after every step: {}", list(self.reads())));
        }
        if !self.replacing.is_empty() {
            let names = self.replacing.iter().map(String::as_str).collect();
            tried.push(format!("called right after the upgrade, with other code: {}", list(names)));
        }
        add("Tried", tried);
        let mut missing = vec![];
        if !self.never_accepted().is_empty() {
            missing.push(format!("never accepted, so hardly compared: {}", list(self.never_accepted())));
        }
        if !self.never_after().is_empty() {
            missing.push(format!("never accepted by both after the upgrade: {}", list(self.never_after())));
        }
        if !self.left_out.is_empty() {
            let names = self.left_out.iter().map(String::as_str).collect();
            missing.push(format!("needed a contract that is not on this made-up network: {}", list(names)));
        }
        let changed = |f: &&crate::contract::Function| !self.plan.old.same_interface(f, &self.plan.new);
        let changed: Vec<_> = self.plan.old.functions.iter().filter(changed).map(|f| f.name.as_str()).collect();
        if !changed.is_empty() {
            missing.push(format!("no longer there, or with another interface: {}", list(changed)));
        }
        missing.extend(self.plan.unsupported.iter().map(|(name, why)| format!("{name}: {why}")));
        if self.ended > 0 {
            missing.push(format!(
                "what comes after a known difference, in {} of {} histories",
                self.ended, self.tries.histories
            ));
        }
        if !self.plan.upgrade_reads.is_empty() {
            let names: Vec<_> = self.plan.upgrade_reads.iter().map(String::as_str).collect();
            missing.push(format!("not read again after it differed at the upgrade: {}", list(names)));
        }
        add("Not compared", missing);
        let cost = |(name, [old, new], change): &(&str, [i64; 2], f64)| {
            format!("{name}: {change:+.0}% instructions (about {old} to {new})")
        };
        add("Cost", self.costs().iter().map(cost).collect());
        out
    }

    pub fn markdown(&self) -> String {
        let mut out = format!("## equalport: {}\n\n", self.headline().to_lowercase());
        let _ = writeln!(out, "`{}` to `{}`\n", self.plan.old.label, self.plan.new.label);
        for warning in self.warnings() {
            let _ = writeln!(out, "> [!WARNING]\n> {warning}\n");
        }
        for f in &self.findings {
            let _ = writeln!(out, "### {}\n\n```text\n{}```\n", f.title, self.story(&f.main));
            for also in &f.also {
                let _ = writeln!(out, "- also: {also}");
            }
        }
        for (title, lines) in self.details() {
            let _ = writeln!(out, "<details><summary>{title}</summary>\n");
            for line in lines {
                let _ = writeln!(out, "- {line}");
            }
            let _ = writeln!(out, "\n</details>\n");
        }
        let _ = writeln!(out, "{}", self.closing());
        out
    }

    pub fn json(&self) -> serde_json::Value {
        let outcome = |o: &Outcome, new: bool| match o {
            Outcome::Ok(parts) => json!({ "accepted": true, "result": parts }),
            Outcome::Rejected(r) => json!({ "accepted": false, "reason": self.reason(r, new) }),
        };
        let step = |s: &Step| json!({ "call": s.op, "old": outcome(&s.outcomes[0], false), "new": outcome(&s.outcomes[1], true) });
        let read = |r: &[String; 3]| json!({ "read": r[0], "old": self.value(&r[1], false), "new": self.value(&r[2], true) });
        let finding = |f: &Group| {
            json!({
                "what": f.title,
                "also": f.also,
                "seed": f.main.seed,
                "steps": f.main.steps.iter().map(step).collect::<Vec<_>>(),
                "values": f.main.reads.iter().map(read).collect::<Vec<_>>(),
            })
        };
        let side = |c: &Contract| json!({ "file": c.label, "sha256": c.sha256() });
        let (compared, functions) = self.compared();
        let details: serde_json::Map<_, _> = self.details().into_iter().map(|(t, l)| (t, json!(l))).collect();
        json!({
            "equalport": env!("CARGO_PKG_VERSION"),
            "result": (["same", "different", "inconclusive"][self.exit_code() as usize]),
            "old": side(&self.plan.old),
            "new": side(&self.plan.new),
            "compared": compared,
            "functions": functions,
            "warnings": self.warnings(),
            "findings": self.findings.iter().map(finding).collect::<Vec<_>>(),
            "details": details,
        })
    }
}

/// Whether a difference was seen while running, not only read from the interface.
fn ran(title: &str) -> bool {
    ![": removed", ": another interface", NEEDS, NO_LONGER_NEEDS].iter().any(|end| title.ends_with(end))
}

fn use_colour() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// Only the parts of two outcomes that differ.
fn different(old: &Outcome, new: &Outcome, long: impl Fn(&Outcome, bool) -> Vec<String>) -> (String, String) {
    let (a, b) = (long(old, false), long(new, true));
    if !(old.is_ok() && new.is_ok()) {
        let first = |o: &Outcome, l: &[String]| if o.is_ok() { "ok".into() } else { l.join("; ") };
        return (first(old, &a), first(new, &b));
    }
    let only = |x: &[String], y: &[String], none: &str| {
        let mut rest: Vec<_> = x.iter().filter(|p| !y.contains(p)).cloned().collect();
        // The types only matter when everything else looks the same.
        if rest.iter().chain(y.iter().filter(|p| !x.contains(p))).any(|p| !p.starts_with("types ")) {
            rest.retain(|p| !p.starts_with("types "));
        }
        if rest.is_empty() { none.to_string() } else { rest.join("; ") }
    };
    (only(&a, &b, "nothing extra"), only(&b, &a, "nothing extra"))
}

fn interface(old: &Contract, new: &Contract) -> Vec<String> {
    let mut out = vec![];
    for f in &old.functions {
        match new.function(&f.name) {
            None => out.push(format!("removed  {}", f.signature())),
            Some(n) if !old.same_interface(f, new) => {
                out.push(format!("changed  {}\n        to {}", f.signature(), n.signature()))
            }
            _ => {}
        }
    }
    // Values are compared while running. This is for whoever reads the types.
    for (name, t) in &old.types {
        let list = |t| members(t).iter().map(|(n, t)| format!("{n}: {t}")).collect::<Vec<_>>().join(", ");
        if let Some(n) = new.types.get(name).filter(|n| members(n) != members(t)) {
            out.push(format!("type     {name} {{{}}}\n        to {name} {{{}}}", list(t), list(n)));
        }
    }
    let added = new.functions.iter().filter(|f| old.function(&f.name).is_none());
    out.extend(added.map(|f| format!("added    {}", f.signature())));
    out
}
