//! `equalport old.wasm new.wasm`: what does this upgrade change?

mod chain;
mod contract;
mod engine;
mod report;
mod rng;
mod upgrade;
mod values;

use std::collections::BTreeSet;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use contract::Contract;
use engine::survey;
use report::{Finding, Report};
use upgrade::{trace, Compare, Plan};

const HELP: &str = "\
Shows what an upgrade changes in the behaviour of a Soroban contract.

Usage:
  equalport <OLD> <NEW> [options]
  equalport demo              Try it on an upgrade with a mistake in it
  equalport demo fixed        The same upgrade without the mistake

OLD and NEW are .wasm files. OLD can also be the address of a deployed contract
(C...); its code is then fetched with the `stellar` command.

Options:
  --init JSON         Arguments for the constructor, for example
                      '{\"admin\": \"alice\", \"decimals\": 7}'. What you leave out is made up.
  --after 'FN JSON'   Call this right after the upgrade, for example
                      'migrate {\"operator\": \"alice\"}'. Can be repeated.
  --expect FILE       Differences you meant, one per line, as the report prints them.
  --histories N       Number of random histories to try (default 100)
  --length N          Calls in one history (default 40)
  --seed N            First history (default 0)
  --network NAME      Network for a deployed contract (default mainnet)
  --json FILE         Also save the result as JSON
  --markdown FILE     Also save the result as Markdown, for a pull request
  -h, --help          Show this
  -V, --version       Show the version

People are called alice, bob, carol and dave; tokens token_a and token_b.

Exit code: 0 no unexpected difference, 1 differences found, 2 could not compare.
No difference found does not mean that the upgrade is safe.";

struct Options {
    files: Vec<String>,
    init: serde_json::Value,
    after: Vec<String>,
    expect: Option<String>,
    histories: u64,
    length: usize,
    seed: u64,
    network: String,
    json: Option<String>,
    markdown: Option<String>,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut o = Options {
        files: vec![],
        init: serde_json::json!({}),
        after: vec![],
        expect: None,
        histories: 100,
        length: 40,
        seed: 0,
        network: "mainnet".into(),
        json: None,
        markdown: None,
    };
    while let Some(arg) = args.next() {
        if !arg.starts_with('-') {
            o.files.push(arg);
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"));
        let number = |v: Result<String, String>| -> Result<u64, String> {
            let v = v?;
            v.parse().map_err(|_| format!("{arg} needs a number, not {v:?}"))
        };
        match arg.as_str() {
            "--init" => o.init = serde_json::from_str(&value?).map_err(|e| format!("--init: {e}"))?,
            "--after" => o.after.push(value?),
            "--expect" => o.expect = Some(value?),
            "--histories" => o.histories = number(value)?.max(1),
            "--length" => o.length = number(value)?.max(4) as usize,
            "--seed" => o.seed = number(value)?,
            "--network" => o.network = value?,
            "--json" => o.json = Some(value?),
            "--markdown" => o.markdown = Some(value?),
            _ => return Err(format!("unknown option {arg}. Try equalport --help")),
        }
    }
    Ok(o)
}

/// A .wasm file, or the code of a deployed contract.
fn load(from: &str, network: &str) -> Result<Vec<u8>, String> {
    let is_address = from.len() == 56 && from.starts_with('C') && !std::path::Path::new(from).exists();
    if !is_address {
        return std::fs::read(from).map_err(|e| format!("{from}: {e}"));
    }
    let to = std::env::temp_dir().join(format!("equalport-{}-{from}.wasm", std::process::id()));
    let fetched = std::process::Command::new("stellar")
        .args(["contract", "fetch", "--id", from, "--network", network, "--out-file"])
        .arg(&to)
        .output()
        .map_err(|e| format!("fetching {from} needs the `stellar` command: {e}"))?;
    if !fetched.status.success() {
        return Err(format!("{from}: {}", String::from_utf8_lossy(&fetched.stderr).trim()));
    }
    let wasm = std::fs::read(&to).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&to);
    wasm
}

/// `total_supply` and `cap` in `upgrade: different total_supply, cap`.
fn upgrade_reads(signature: &str) -> Vec<String> {
    let reads = signature.strip_prefix("upgrade: different ").unwrap_or_default();
    reads.split(", ").filter(|r| !r.is_empty()).map(String::from).collect()
}

fn compare(o: &Options, old: Contract, new: Contract) -> Result<Report, String> {
    let expected: BTreeSet<String> = match &o.expect {
        None => BTreeSet::new(),
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let line = |l: &str| l.split(" # ").next().unwrap_or(l).trim().to_string();
            text.lines().map(line).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
        }
    };
    let mut plan = Plan::new(old, new, &o.init, &o.after, expected.clone())?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let started = Instant::now();
    // Reads that were expected to change are looked at once, and then left out.
    let meant: BTreeSet<String> = expected.iter().flat_map(|e| upgrade_reads(e)).collect();
    if !meant.is_empty() {
        let shared = Arc::new(plan);
        let changed: BTreeSet<_> =
            (0..20).flat_map(|i| shared.changed_reads(o.seed + i, o.length)).collect();
        plan = Arc::into_inner(shared).expect("all copies are gone");
        let met = |e: &&String| upgrade_reads(e).iter().any(|r| changed.contains(r));
        plan.met.get_mut().expect("nobody else").extend(expected.iter().filter(met).cloned());
        plan.lost_reads = meant;
    }
    let mut findings: Vec<Finding> = vec![];
    let (plan, coverage) = loop {
        let seeds = o.seed..o.seed + o.histories;
        let shared = Arc::new(plan);
        let (coverage, found) = survey(&Compare(shared.clone()), seeds, o.length, threads);
        plan = Arc::into_inner(shared).expect("all copies are gone");
        if found.is_empty() {
            break (plan, coverage);
        }
        // One difference can hide the next, so look again behind the ones found.
        let before = plan.lost_reads.clone();
        for m in &found {
            plan.lost_reads.extend(upgrade_reads(&m.signature));
            plan.seen.insert(m.signature.clone());
        }
        // The examples show what was new in this round.
        let after = std::mem::replace(&mut plan.lost_reads, before);
        let shared = Arc::new(plan);
        for m in found {
            let (steps, reads) = trace(&shared, &m.ops);
            findings.push(Finding { what: m.signature, seed: m.seed, steps, reads });
        }
        plan = Arc::into_inner(shared).expect("all copies are gone");
        plan.lost_reads = after;
    };
    let met = plan.met.lock().expect("no panic while comparing").clone();
    let met = met.intersection(&expected).cloned().collect();
    Ok(Report::new(plan, coverage, findings, expected, met, o.histories, o.length, o.seed, started.elapsed()))
}

fn start() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("equalport {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return Ok(ExitCode::from(if args.is_empty() { 2 } else { 0 }));
    }
    let o = options(args.into_iter())?;
    let (old, new) = match &o.files[..] {
        [demo] if demo == "demo" => (
            Contract::read("vault_v1.wasm", include_bytes!("../demo/vault_v1.wasm").to_vec())?,
            Contract::read("vault_v2.wasm", include_bytes!("../demo/vault_v2.wasm").to_vec())?,
        ),
        [demo, fixed] if demo == "demo" && fixed == "fixed" => (
            Contract::read("vault_v1.wasm", include_bytes!("../demo/vault_v1.wasm").to_vec())?,
            Contract::read("vault_v2_fixed.wasm", include_bytes!("../demo/vault_v2_fixed.wasm").to_vec())?,
        ),
        [old, new] => {
            (Contract::read(old, load(old, &o.network)?)?, Contract::read(new, load(new, &o.network)?)?)
        }
        _ => return Err("give two versions: equalport old.wasm new.wasm".into()),
    };
    let report = compare(&o, old, new)?;
    print!("{}", report.text());
    let save = |path: &Option<String>, text: String| match path {
        Some(path) => std::fs::write(path, text).map_err(|e| format!("{path}: {e}")),
        None => Ok(()),
    };
    save(&o.json, format!("{:#}\n", report.json()))?;
    save(&o.markdown, report.markdown())?;
    Ok(ExitCode::from(report.exit_code()))
}

fn main() -> ExitCode {
    // A refused constructor panics inside the test network. That is an answer,
    // not a crash, so keep it off the screen.
    if std::env::var_os("RUST_BACKTRACE").is_none() {
        std::panic::set_hook(Box::new(|_| {}));
    }
    match std::panic::catch_unwind(start) {
        Ok(Ok(code)) => code,
        Ok(Err(why)) => {
            eprintln!("equalport: {why}");
            ExitCode::from(2)
        }
        Err(panic) => {
            let text = panic.downcast_ref::<String>().cloned();
            let text = text.or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()));
            eprintln!(
                "equalport: it broke while comparing: {}\n\
                 This is a mistake in equalport. RUST_BACKTRACE=1 shows more.",
                text.unwrap_or_default()
            );
            ExitCode::from(2)
        }
    }
}
