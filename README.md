# equalport

**See what an upgrade changes in your Soroban contract, before you upgrade.**

Give equalport the old and the new version of your Stellar smart contract. If they behave
differently, it shows you a short list of calls where that happens. It is free and open
source, and it runs on your own computer.

[Download](#install) · [Use it on your contract](#start) · [GitHub Action](#on-every-pull-request) · [Real mistakes it found](#does-it-find-real-mistakes) · [What it does not do](#what-it-does-not-do)

![Two copies of a contract get the same calls. Carol deposits 17, and one copy is upgraded. When she looks up her balance, the old version answers 17 and the new version crashes.](docs/example.png)

That is the built-in demo, a small contract with a planted mistake. Below is the first thing
it prints. `equalport demo fixed` runs the same upgrade without the mistake.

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

Unit tests usually start with an empty contract. They pass, and then the new version turns
out to be unable to read what the old one stored. equalport was built to catch that.

## Install

You do not need Rust for this. These lines download equalport and run the demo.

**Linux or Mac**

```sh
curl -fLO https://github.com/equalport/equalport/releases/latest/download/equalport-$(uname -m | sed s/arm64/aarch64/)-$(uname -s | sed 's/Linux/unknown-linux-gnu/;s/Darwin/apple-darwin/').tar.gz
tar -xzf equalport-*.tar.gz equalport
./equalport demo
```

**Windows**, in PowerShell

```powershell
curl.exe -fLO https://github.com/equalport/equalport/releases/latest/download/equalport-x86_64-pc-windows-msvc.zip
Expand-Archive equalport-x86_64-pc-windows-msvc.zip equalport
.\equalport\equalport.exe demo
```

Or pick the file yourself:

| Your computer | Download |
| --- | --- |
| Windows | [Download .zip](https://github.com/equalport/equalport/releases/latest/download/equalport-x86_64-pc-windows-msvc.zip) |
| Mac with an M chip | [Download .tar.gz](https://github.com/equalport/equalport/releases/latest/download/equalport-aarch64-apple-darwin.tar.gz) |
| Mac with an Intel chip | [Download .tar.gz](https://github.com/equalport/equalport/releases/latest/download/equalport-x86_64-apple-darwin.tar.gz) |
| Linux | [Download .tar.gz](https://github.com/equalport/equalport/releases/latest/download/equalport-x86_64-unknown-linux-gnu.tar.gz) |
| Linux on ARM | [Download .tar.gz](https://github.com/equalport/equalport/releases/latest/download/equalport-aarch64-unknown-linux-gnu.tar.gz) |

On Linux it needs glibc 2.35, so Ubuntu 22.04, Debian 12 or newer. The programs are not
signed by Apple or Microsoft, so your computer may refuse to start a file that you downloaded
with a browser. The lines above usually avoid that.

GitHub builds the downloads from this code with [this workflow](.github/workflows/release.yml)
and signs a statement about it. You can check a file with the
[GitHub CLI](https://cli.github.com): `gh attestation verify FILE --repo equalport/equalport`.

Or build it yourself with [Rust](https://rustup.rs) 1.91 or newer, which takes a few minutes:

```sh
cargo install --locked --git https://github.com/equalport/equalport --tag v0.1.2
```

The examples below assume that `equalport` is on your `PATH`.

## Start

You do not write any scenarios. equalport reads the functions and types from the contract
and makes random calls on the old version, so that there is something stored. Then it
upgrades one of two copies in place and makes the same calls on both.

Build the version that is live now, keep the file, and build the new version:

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
| 1 | differences found, or a function was removed or got another interface |
| 2 | it could not compare, because after the upgrade no call was accepted by both versions, or a file can not be read |

The first line also says how many functions were compared. Read that before you trust a 0.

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

### On every pull request

This GitHub Action compares the contract of a pull request with the one on the branch it
goes to. Save it as `.github/workflows/upgrade.yml` and put in the name of your contract:

```yaml
name: Upgrade
on: pull_request
permissions:
  contents: read
jobs:
  equalport:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09 # v5.1.0
        with: { path: new }
      - uses: actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09 # v5.1.0
        with: { path: old, ref: "${{ github.base_ref }}" }
      - run: (cd new && rustup target add wasm32v1-none)
      - uses: stellar/stellar-cli@91ab0ef30cfe5c01264433970f496d54fac70b7a # v30.1.0
      - run: (cd old && stellar contract build --out-dir ../old-wasm)
      - run: (cd new && stellar contract build --out-dir ../new-wasm)
      - uses: equalport/equalport@v0.1.2
        with:
          old: old-wasm/my_contract.wasm
          new: new-wasm/my_contract.wasm
```

The report appears in the summary of the run, and the check fails when there is a
difference. If you meant that difference, add its title to a file in your repository and pass
`expect: new/upgrade.txt`. If your main branch is ahead of what is live, compare with the
tag of the live version instead: `ref: v1.0.0`. The other inputs are in
[action.yml](action.yml). Keep `on: pull_request`: with `pull_request_target`, a stranger's
code would run with the rights of your repository.

Somewhere else, `equalport old.wasm new.wasm --markdown report.md` writes the same report.
`--json` is for programs.

## Does it find real mistakes?

The first test was on the unchanged example contracts of
[OpenZeppelin Stellar Contracts](https://github.com/OpenZeppelin/stellar-contracts),
without telling it where to look. It found two mistakes. Both were already known, and
OpenZeppelin has written migrations for them.

| Upgrade | What it reported | Known as |
| --- | --- | --- |
| v0.7.3 to v0.8.0, `fungible-capped` | total supply reads 0, and more can be minted than the cap allows | [#889](https://github.com/OpenZeppelin/stellar-contracts/issues/889), [#933](https://github.com/OpenZeppelin/stellar-contracts/pull/933) |
| v0.8.0 to v0.9.0-rc.1, `fungible-votes` | votes can not be read, and mint, burn, transfer and delegate fail | [#1049](https://github.com/OpenZeppelin/stellar-contracts/pull/1049) |

- 15 example contracts of v0.7.3 compared with themselves: no false alarm. One of them,
  `merkle-voting`, could not be compared, because random calls never have a valid
  proof.
- A blind trial: an AI model that had not seen how equalport works wrote six contracts,
  such as an auction and a loan, with 6 good and 12 bad upgrades. Of those 12 mistakes, 11
  turned out to be real. equalport found 9 of them and raised no false alarm. One contract
  could not be compared without `--init`. The two misses led to fixes, so the 9 of 11 is
  from before those.
- 34 upgrades that really happened on the main network in one week of December 2026: it
  gave a result for 33, with 808 of their 1098 functions compared. The teams were not asked
  whether they meant what it reported.
- 40 other upgrades from the main network, each of a different contract and picked before the
  first run. In 28 of them it compared at least half of the functions. It reported 64
  differences and 5 of those were false alarms. What caused the 5 has been fixed since.
- 28 mistakes planted in a small token: 27 found. The one it missed is that balances are
  no longer kept alive. 4 rewrites that change nothing: no alarm. These mistakes were
  picked for this project, so they say less than the other tests.

You can repeat the first two and the last with `tools/openzeppelin.sh` and `tools/mutants.py`.
The blind trial was a single run, so do not read it as a rate for your contracts.

A run takes between a second and a minute on a machine with 4 cores, and up to three minutes
for a very large contract.

## What it does not do

No difference found is **not** proof that an upgrade is safe. This is not an audit.

- It makes up its own history on a network in memory. It does not read the data of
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
- A function that was removed or got another interface is reported, but not run. Added ones
  are only listed.
- Functions that replace the code, such as `upgrade`, are only called right after the upgrade,
  with the code of another small contract, to compare who has to sign. When that does not
  work, a warning says so.
- Where your contract expects another contract, such as a price feed, it may get the address
  of a person. Such a call fails on both sides and is listed under "Not compared". When only
  one version makes that call, the report says "now needs another contract", and what the
  function does after it stays unknown.
- It knows protocol 30 of the network and older.

## Other tools

These work in another way, so you may want more than one. The descriptions follow their own
pages on 24 December 2026.

| Tool | Use it to |
| --- | --- |
| [Prova](https://github.com/Caneryy/prova) | try an upgrade on the data and the recent calls of a contract that is live, also in a browser, and see which other contracts it breaks |
| [soroban-rehearse](https://github.com/keldxd/soroban-rehearse) | replay real calls from the network on the old and new version |
| [soroban-upgrade-safeguard](https://github.com/ShippedLabs/soroban-upgrade-safeguard) | compare interfaces and storage types without running the contract |
| [Scout](https://github.com/CoinFabrik/scout-audit) | scan the source for known mistakes |
| [Differential tests](https://developers.stellar.org/docs/build/guides/testing/differential-tests) | write such a comparison yourself, with the Stellar guide |

## Status

equalport is an early version and a project of one person. The code is written with AI and
tested as described above. It has not had an independent review or audit. The tests, the
planted mistakes and the scripts are all in this repository, so you can check them.

## Contributing

Did it report nonsense on your contract, or miss something? That helps the most, please open
an issue. [CONTRIBUTING.md](CONTRIBUTING.md) says what to send.

Apache-2.0. This is independent software, not affiliated with, sponsored or endorsed by the
Stellar Development Foundation. "Stellar" is a trademark of the Stellar Development
Foundation. All rights reserved. It is not affiliated with OpenZeppelin either.
