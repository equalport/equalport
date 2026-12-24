Shows what an upgrade changes in the behaviour of your Soroban contract, before you upgrade.

This version raises fewer false alarms. Before it came out, equalport was run on 40 upgrades from
the main network. It reported 64 differences, and 5 of those were no real change in the contract.
What changed:

- A call that fails because the other contract does not exist here is no longer reported as a
  crash. When only the new version makes such a call, you see "now needs another contract".
- `upgrade` gets the code of another contract. Some contracts refuse the code they already have,
  and that looked like a difference.
- A contract that shows the hash of its own code shows another one after every upgrade. That is
  no longer reported.
- A list in the constructor no longer holds the same item twice, unless nothing else works.
- `--init` takes enums: `"Open"` or `{"Limited": [5]}`.
- Functions like `upgrade_delay` and `initialize` are no longer taken for functions that replace
  the code.

If you used 0.1.0, compare again. It could skip the functions that mattered.

| Your computer | Download |
| --- | --- |
| Windows | `equalport-x86_64-pc-windows-msvc.zip` |
| Mac with an M chip | `equalport-aarch64-apple-darwin.tar.gz` |
| Mac with an Intel chip | `equalport-x86_64-apple-darwin.tar.gz` |
| Linux | `equalport-x86_64-unknown-linux-gnu.tar.gz` |
| Linux on ARM | `equalport-aarch64-unknown-linux-gnu.tar.gz` |

Unpack it and run `equalport demo`. The [README](https://github.com/equalport/equalport#install) has the commands.

This is an early version. The code is written with AI and has not had an independent review or
audit. No difference found is not proof that an upgrade is safe.
