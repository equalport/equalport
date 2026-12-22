Four contracts, each with one good upgrade and two with a planted mistake. They were
written by somebody who had not seen how equalport works, and who wrote down which ones
were good before running it. `tests/cli.rs` checks that it still agrees.
The `.rs` files are the sources of the `.wasm` files, built with soroban-sdk 30.1.0 and the
release profile of `demo/Cargo.toml`.
