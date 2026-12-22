# equalport

**See what an upgrade changes in the behaviour of your Soroban contract, before you upgrade.**

Give it the old and the new `.wasm`. It fills a contract with random history on
the old version, upgrades it in place, and goes on with the same calls on a copy
that was not upgraded. Every difference comes back as a short example.

```console
$ equalport demo

1) upgrade: different balance  (seed 6)
  1. deposit(carol, 17)  ok
  2. ---- upgrade in place ----
  Then:
     balance(carol)
       old: 17
       new: refused: a crash
```

There is nothing to configure and there are no scenarios to write. It reads the
functions and types from the contract itself.

Unit tests usually start with an empty contract, so they do not notice that the
new version can no longer read what the old one stored. That is the mistake this
tool looks for first.

## Install

You need [Rust](https://rustup.rs) 1.91 or newer.

```sh
cargo install --git https://github.com/equalport/equalport
```

Building takes a few minutes, once.

## Start

```sh
equalport demo          # an upgrade with a mistake in it
equalport demo fixed    # the same upgrade without the mistake
```

Then your own contract. Build the version that is live now, keep the file, and
build the new version:

```sh
git checkout v1 && stellar contract build --out-dir old
git checkout main && stellar contract build --out-dir new
equalport old/my_contract.wasm new/my_contract.wasm
```

If the [Stellar CLI](https://developers.stellar.org/docs/tools/cli) is installed,
the old version can also be the address of a deployed contract. Only its code is
fetched, not its data:

```sh
equalport CABC...XYZ new/my_contract.wasm --network testnet
```

For the main network the Stellar CLI wants an RPC address of your own first:
`stellar network add mainnet --rpc-url ... --network-passphrase "Public Global Stellar Network ; September 2015"`.

| Exit code | Meaning |
| --- | --- |
| 0 | no unexpected difference found |
| 1 | differences found |
| 2 | it could not compare, because after the upgrade no call was accepted by both versions, or a file can not be read |

### When it needs help

- **The constructor needs special values.** It makes them up and keeps three sets
  with which most functions work. Look at them in the report: a value that makes no
  sense can hide a mistake. Give your own with
  `--init '{"admin": "alice", "decimals": 7}'`. What you leave out is still made up.
- **Your upgrade has a migration.** `--after 'migrate {"operator": "alice"}'` calls it
  right after the upgrade.
- **A difference is meant.** Put its title in a file, one per line, and pass
  `--expect upgrade.txt`. You will still hear about everything else.

People are called `alice`, `bob`, `carol` and `dave`, and there are two tokens,
`token_a` and `token_b`. `equalport --help` lists the rest.

### In CI

```sh
equalport old.wasm new.wasm --expect upgrade.txt --markdown report.md
```

The report fits in a pull request comment. `--json` writes the same for programs.

## Does it find real mistakes?

We ran it on the unchanged example contracts of
[OpenZeppelin Stellar Contracts](https://github.com/OpenZeppelin/stellar-contracts),
without telling it where to look. Both mistakes below were already known, and
OpenZeppelin has written migrations for them.

| Upgrade | What it reported | Known as |
| --- | --- | --- |
| v0.7.3 to v0.8.0, `fungible-capped` | total supply reads 0, and more can be minted than the cap allows | [#889](https://github.com/OpenZeppelin/stellar-contracts/issues/889), [#933](https://github.com/OpenZeppelin/stellar-contracts/pull/933) |
| v0.8.0 to v0.9.0-rc.1, `fungible-votes` | votes can not be read, and mint, burn, transfer and delegate fail | [#1049](https://github.com/OpenZeppelin/stellar-contracts/pull/1049) |

- 15 example contracts of v0.7.3 compared with themselves: no false alarm. One of them,
  `merkle-voting`, could not be compared, because random calls never have a valid
  proof.
- A blind trial: another AI session wrote six contracts, such as an auction and a loan,
  with 6 good and 12 bad upgrades, without seeing how equalport works. It found 9 of
  the 11 mistakes that turned out to be real, and raised no false alarm. It could not
  compare one contract without `--init`. We then improved it on the two it missed.
- 28 mistakes planted in a small token: 27 found. The one it missed is that balances are
  no longer kept alive. 4 rewrites that change nothing: no alarm. We chose these
  ourselves.

`tools/openzeppelin.sh` and `tools/mutants.py` repeat the first two and the last. The
trial was one run on contracts written by an AI, so do not read it as a rate for yours.

A run takes between a second and a minute on a machine with 4 cores.

## What it does not do

No difference found is **not** proof that an upgrade is safe. This is not an audit.

- It uses made-up histories on a network in memory. It does not read the data of
  your deployed contract.
- It does not know other contracts that yours depends on, such as a price feed or a
  pool. It only brings two ordinary tokens.
- It does not compare how long stored data stays alive. Of the limits of the network it
  only checks the number of instructions.
- Signatures are always given. It compares who has to sign, not who should.
- The more a contract asks of its arguments, the less gets compared. Of a deployed
  lending pool it compared 14 of 26 functions. The first line says how many, and
  "Not compared" says which ones were left.
- It tries times and amounts exactly on, just before and just after the ones it sees in
  arguments and in what the contract shows. Boundaries that are nowhere to be seen are
  found only by luck.
- Functions that were added, removed or got another interface are listed, not run.

## Other tools

Use them next to this one. What they do is described as their own pages do on
22 December 2026.

| Tool | Use it to |
| --- | --- |
| [soroban-rehearse](https://github.com/keldxd/soroban-rehearse) | replay real calls from the network on the old and new version |
| [soroban-upgrade-safeguard](https://github.com/ShippedLabs/soroban-upgrade-safeguard) | compare interfaces and storage types without running the contract |
| [Scout](https://github.com/CoinFabrik/scout-audit) | scan the source for known mistakes |
| [Differential tests](https://developers.stellar.org/docs/build/guides/testing/differential-tests) | write such a comparison yourself, with the Stellar guide |

## Made with AI

The code and this text were written by Claude, an AI model, on behalf of the people
behind equalport. No independent developer has reviewed it yet. That is why the tests, the
planted mistakes and the scripts are in this repository. Please check them, and tell us
what is wrong.

## Contributing

A contract on which it reports nonsense, or misses something, helps the most. See
[CONTRIBUTING.md](CONTRIBUTING.md).

Apache-2.0. Not affiliated with the Stellar Development Foundation or OpenZeppelin.
Stellar and Soroban are names of the Stellar Development Foundation.
