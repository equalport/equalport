One small contract, and mistakes in its next version. The names of the `.wasm` files are the
features they were built with; `same.wasm` has none.

`current.wasm` takes an enum in its constructor, shows the hash of its own code and refuses
the code it already has.
`audited.wasm` also calls the admin as a contract on every deposit.

`old_sdk.wasm` is the same source built with soroban-sdk 23.5.3, which writes `Result<(), E>`
in another way in the interface than later ones do.
