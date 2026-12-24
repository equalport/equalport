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
use report::{Finding, Report, Tries};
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
  --histories N       Number of random histories to try (default 300)
  --length N          Calls in one history (default 40)
  --seed N            First history (default 0)
  --network NAME      Network for a deployed contract (default mainnet)
  --json FILE         Also save the result as JSON
  --markdown FILE     Also save the result as Markdown, for a pull request
  -h, --help          Show this
  -V, --version       Show the version

People are called alice, bob, carol and dave; tokens token_a and token_b.

Exit code: 0 no unexpected difference, 1 differences found, 2 could not compare.
Look at how many functions were compared. No difference found does not mean that the upgrade is safe.";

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
        histories: 300,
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
            "--init" => o.init = serde_json::from_str(&value?).map_err(|e| format!("--init is not JSON: {e}"))?,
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
    if o.length > 1_000 || o.seed.checked_add(o.histories).is_none() {
        return Err("--length goes up to 1000, and --seed has to leave room for --histories".into());
    }
    Ok(o)
}

/// A .wasm file, or the code of a deployed contract.
fn load(from: &str, network: &str) -> Result<Vec<u8>, String> {
    let is_address = from.len() == 56 && from.starts_with('C') && !std::path::Path::new(from).exists();
    if !is_address {
        return std::fs::read(from).map_err(|e| format!("{from}: {e}"));
    }
    // Making the directory fails when somebody else already put one there.
    let directory = std::env::temp_dir().join(format!("equalport-{}", std::process::id()));
    std::fs::create_dir(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    let to = directory.join("old.wasm");
    let fetched = std::process::Command::new("stellar")
        .args(["contract", "fetch", "--id", from, "--network", network, "--out-file"])
        .arg(&to)
        .output();
    let wasm = match fetched {
        Err(e) => Err(format!("fetching {from} needs the `stellar` command: {e}")),
        Ok(f) if !f.status.success() => {
            // The command can print warnings and advice around the reason.
            let all = String::from_utf8_lossy(&f.stderr);
            let reason = all.lines().find_map(|l| l.split_once("error: ")).map_or(all.trim(), |(_, reason)| reason);
            Err(format!("{from}: {reason}\nThe main network needs an RPC address of your own, see the README."))
        }
        Ok(_) => std::fs::read(&to).map_err(|e| e.to_string()),
    };
    let _ = std::fs::remove_dir_all(&directory);
    wasm
}

/// `total_supply` and `cap` in `upgrade: different total_supply, cap`.
fn upgrade_reads(signature: &str) -> Vec<String> {
    let reads = signature.strip_prefix("upgrade: different ").unwrap_or_default();
    reads.split(", ").filter(|r| !r.is_empty()).map(String::from).collect()
}

/// A title as the report prints it: `2) burn: old ok, new error #4  (seed 7)`.
fn expected_line(line: &str) -> Option<String> {
    let line = line.split(" # ").next().unwrap_or(line);
    let line = line.split("  (").next().unwrap_or(line).trim();
    let line = line.trim_start_matches("- ").trim_start_matches("also: ");
    let number = line.split_once(") ").filter(|(n, _)| n.parse::<u32>().is_ok());
    let line = number.map_or(line, |(_, rest)| rest);
    (!line.is_empty() && !line.starts_with('#')).then(|| line.to_string())
}

fn compare(o: &Options, old: Contract, new: Contract) -> Result<Report, String> {
    let expected: BTreeSet<String> = match &o.expect {
        None => BTreeSet::new(),
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            text.lines().filter_map(expected_line).collect()
        }
    };
    let started = Instant::now();
    let mut plan = Plan::new(old, new, &o.init, &o.after, expected)?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut findings = plan.check_interface();
    let coverage = loop {
        let shared = Arc::new(plan);
        let seeds = o.seed..o.seed + o.histories;
        let (coverage, found) = survey(&Compare(shared.clone()), seeds, o.length, threads);
        for m in &found {
            let (steps, reads) = trace(&shared, &m.ops);
            findings.push(Finding { what: m.signature.clone(), seed: Some(m.seed), steps, reads });
        }
        plan = Arc::into_inner(shared).expect("all copies are gone");
        if found.is_empty() {
            break coverage;
        }
        // One difference can hide the next, so look again behind the ones found.
        for m in found {
            plan.upgrade_reads.extend(upgrade_reads(&m.signature));
            plan.seen.insert(m.signature);
        }
    };
    let plan = Arc::new(plan);
    let (replacing, found) = plan.check_replacing();
    findings.extend(found);
    let plan = Arc::into_inner(plan).expect("all copies are gone");
    let tries = Tries { histories: o.histories, length: o.length, seed: o.seed, time: started.elapsed() };
    Ok(Report::new(plan, coverage, replacing, findings, tries))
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
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        eprintln!("Comparing. This can take a minute.\n");
    }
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
