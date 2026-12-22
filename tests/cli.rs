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
        (vec![V1, "missing.wasm"], "missing.wasm: No such file"),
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
