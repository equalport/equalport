# Contributing

The most useful thing you can send is a pair of `.wasm` files on which equalport
reports nonsense, misses a difference, or stops. Open an issue with the command and the
output. Do not share code that is not public.

## Code

| File | What it does |
| --- | --- |
| `src/contract.rs` | reads functions, types and errors from a `.wasm` |
| `src/values.rs` | makes up arguments, and shows values as text |
| `src/chain.rs` | a network in memory |
| `src/upgrade.rs` | builds a history, upgrades, and says what to compare |
| `src/engine.rs` | runs histories on both sides and shortens the ones that differ |
| `src/report.rs` | turns the result into text, Markdown and JSON |

```sh
cargo test --release
cargo clippy --release --all-targets -- -D warnings
```

After a change to the arguments or the comparison, also plant the mistakes again. This
needs the Stellar CLI and takes some minutes:

```sh
cargo build --release
(cd tests/token && stellar contract build)
python3 tools/mutants.py tests/mutants.json
```

It should find 27 of 28 and raise no alarm on the 4 harmless rewrites.

The demo contracts are in `demo/`. After changing them, run `stellar contract build` there
and copy the three `.wasm` files from `demo/target/wasm32v1-none/release/` to `demo/`.

## A new release

Put the version in `Cargo.toml`, `action.yml` and the example in the README, and push that
to the `release` branch. GitHub then builds the downloads and makes a draft release. Look
at it and publish it, which also creates the tag. The Action workflow then runs the action
with these downloads. Bring `main` up to date last, so that it never names a missing release.

Wrote your change with AI? Fine. Say so, and only send what you have run yourself.
