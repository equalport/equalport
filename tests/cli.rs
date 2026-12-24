//! Runs the command the way a user does, on the demo contracts.

use std::process::{Command, Output};

const V1: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/demo/vault_v1.wasm");
const FIXED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/demo/vault_v2_fixed.wasm");

fn equalport(args: &[&str]) -> (i32, String) {
    let Output { status, stdout, stderr } =
        Command::new(env!("CARGO_BIN_EXE_equalport")).args(args).output().unwrap();
    let text = [stdout, stderr].map(|b| String::from_utf8(b).unwrap()).concat();
    (status.code().unwrap(), text)
}

fn temporary(name: &str) -> String {
    let file = format!("equalport-test-{}-{name}", std::process::id());
    std::env::temp_dir().join(file).to_str().unwrap().into()
}

#[test]
fn an_upgrade_that_can_not_read_old_data_is_found() {
    let json = temporary("found.json");
    let (code, text) = equalport(&["demo", "--json", &json]);
    assert_eq!(code, 1, "{text}");
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    std::fs::remove_file(json).unwrap();
    assert_eq!(report["result"], "different");
    let first = &report["findings"][0];
    assert_eq!(first["what"], "upgrade: different balance");
    assert_eq!(first["steps"].as_array().unwrap().len(), 2, "a deposit and the upgrade are enough");
    assert_eq!(first["values"][0]["new"], "refused: a crash");
}

#[test]
fn a_good_upgrade_and_no_upgrade_stay_quiet() {
    for args in [["demo", "fixed"], [V1, V1]] {
        let (code, text) = equalport(&args);
        assert_eq!(code, 0, "{text}");
        assert!(text.contains("No unexpected difference found in 4 of 4 functions"), "{text}");
    }
}

#[test]
fn a_call_after_the_upgrade_only_happens_on_the_new_side() {
    let (code, text) = equalport(&[V1, FIXED, "--after", r#"deposit {"from": "alice", "amount": 5}"#]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("1) upgrade: different balance, total"), "{text}");
}

#[test]
fn expected_differences_are_not_reported_again() {
    let file = temporary("expected.txt");
    let lines = "# meant\nupgrade: different balance\ndeposit: old ok, new a crash # why\nwithdraw: old ok, new a crash\n";
    std::fs::write(&file, format!("{lines}withdraw: old error #2, new a crash\n")).unwrap();
    let (code, text) = equalport(&["demo", "--expect", &file]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("upgrade: different balance  (seen)"), "{text}");
}

#[test]
fn the_same_seed_gives_the_same_report() {
    let run = || {
        let (_, text) = equalport(&["demo", "--seed", "7", "--histories", "20"]);
        text.lines().filter(|l| !l.contains(" from seed 7, in ")).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(run(), run());
}

#[test]
fn mistakes_of_the_user_are_explained() {
    for (args, wanted) in [
        (vec![V1], "give two versions"),
        (vec![V1, "missing.wasm"], "equalport: missing.wasm: "),
        (vec![V1, concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")], "not a Soroban contract"),
        (vec![V1, FIXED, "--fast"], "unknown option --fast"),
        (vec![V1, FIXED, "--after", "migrate"], "no function migrate"),
        (vec![V1, FIXED, "--length"], "--length needs a value"),
    ] {
        let (code, text) = equalport(&args);
        assert_eq!(code, 2, "{text}");
        assert!(text.contains(wanted), "{text}");
    }
}

#[test]
fn contracts_of_somebody_else_get_the_right_answer() {
    let file = |name: &str| format!("{}/tests/upgrades/{name}.wasm", env!("CARGO_MANIFEST_DIR"));
    for (contract, upgrade, wanted) in [
        ("escrow", "good", ""),
        ("escrow", "bad_auth", "release: different signatures"),
        ("escrow", "bad_deadline", "refund: old error #5, new ok"),
        ("staking", "good", ""),
        ("staking", "bad_rounding", "claim: different return value"),
        ("staking", "bad_migration", "upgrade: different pending, total_staked"),
        ("registry", "good", ""),
        ("registry", "bad_enum", "set_status: old error #7, new ok"),
        ("registry", "bad_storage", "upgrade: different names"),
        ("subscription", "good", ""),
        ("subscription", "bad_renewal", "subscribe: different return value"),
        ("subscription", "bad_refund_price", "cancel: old ok, new error #10"),
    ] {
        let (code, text) = equalport(&[&file(&format!("{contract}_v1")), &file(&format!("{contract}_{upgrade}"))]);
        assert_eq!(code, i32::from(!wanted.is_empty()), "{contract} {upgrade}\n{text}");
        assert!(text.contains(wanted), "{contract} {upgrade}\n{text}");
    }
}

fn bank(version: &str) -> String {
    format!("{}/tests/bank/{version}.wasm", env!("CARGO_MANIFEST_DIR"))
}

/// The old version was built with soroban-sdk 23, which writes `Result<(), E>` in
/// another way. Version 0.1.0 left those functions out and found nothing.
#[test]
fn an_older_sdk_and_changed_functions_hide_nothing() {
    for (version, wanted) in [
        ("same", "No unexpected difference found in 4 of 4 functions"),
        ("open_withdraw", "withdraw: different signatures"),
        ("open_upgrade", "upgrade(): different signatures"),
        ("no_withdraw", "withdraw: removed"),
    ] {
        let (code, text) = equalport(&[&bank("old_sdk"), &bank(version)]);
        assert_eq!(code, i32::from(version != "same"), "{version}\n{text}");
        assert!(text.contains(wanted), "{version}\n{text}");
        assert!(!text.contains("Warning"), "{version}\n{text}");
    }
}

#[test]
fn a_function_can_be_removed_on_purpose() {
    let file = temporary("removed.txt");
    std::fs::write(&file, "withdraw: removed\n").unwrap();
    let (code, text) = equalport(&[&bank("same"), &bank("no_withdraw"), "--expect", &file]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("withdraw: removed  (seen)"), "{text}");
    assert!(text.contains("found in 3 of 4 functions"), "{text}");
}

#[test]
fn little_coverage_comes_with_a_warning() {
    let (code, text) = equalport(&[&bank("same"), V1]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("1) upgrade(): removed"), "{text}");
    assert!(text.contains("0 of 4 functions compared\n\nWarning: None of the 4 functions"), "{text}");
}

#[test]
fn a_constructor_that_never_ends_is_stopped() {
    let (code, text) = equalport(&[&bank("endless"), &bank("same")]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("more work than the network allows"), "{text}");
}

/// The admin is made up, so there is no contract behind that address. That the new
/// version calls it is news, that the call fails is not.
#[test]
fn a_contract_that_is_not_there_is_no_crash() {
    let init = ["--init", r#"{"admin": "alice", "kind": {"Limited": [5]}}"#];
    let files = [bank("current"), bank("audited")];
    let (code, text) = equalport(&[&files[0], &files[1], init[0], init[1]]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("1 difference found, 4 of 5 functions compared"), "{text}");
    assert!(text.contains("1) deposit: now needs another contract"), "{text}");
    let (code, text) = equalport(&[&files[0], &files[1], "--init", r#"{"admin": "token_a"}"#]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("a call to a token with a function that tokens do not have"), "{text}");
    // The new version refuses its own code, and that is no difference either.
    assert!(text.contains("right after the upgrade, with other code: upgrade"), "{text}");
    let (code, text) = equalport(&[&files[1], &files[1], init[0], init[1], "--histories", "20"]);
    assert_eq!(code, 0, "{text}");
}

#[test]
fn a_file_for_a_later_protocol_is_explained() {
    let mut wasm = std::fs::read(bank("same")).unwrap();
    let name = b"contractenvmetav0";
    let at = wasm.windows(name.len()).position(|w| w == name).unwrap() + name.len();
    // The kind of entry comes first, then the protocol.
    wasm[at + 4..at + 8].copy_from_slice(&99u32.to_be_bytes());
    let file = temporary("later.wasm");
    std::fs::write(&file, wasm).unwrap();
    let (code, text) = equalport(&[&bank("same"), &file]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("built for protocol 99"), "{text}");
}

#[test]
fn a_title_can_be_copied_from_the_report() {
    let file = temporary("copied.txt");
    std::fs::write(&file, "1) upgrade: different balance  (seed 18)\n").unwrap();
    let (_, text) = equalport(&["demo", "--expect", &file]);
    std::fs::remove_file(file).unwrap();
    assert!(text.contains("upgrade: different balance  (seen)"), "{text}");
    assert!(!text.contains("1) upgrade"), "{text}");
}
