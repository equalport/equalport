One small contract, and mistakes in its next version. The names of the `.wasm` files are the
features they were built with; `same.wasm` has none.

`old_sdk.wasm` is the same source built with soroban-sdk 23.5.3, which writes `Result<(), E>`
in another way in the interface than later ones do.
