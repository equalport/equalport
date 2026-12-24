Shows what an upgrade changes in the behaviour of your Soroban contract, before you upgrade.

If you used 0.1.0, please compare again. It could say "no unexpected difference" when it had
skipped the functions that mattered. What changed:

- Functions that return `Result<(), E>` are compared again when the old version was built with
  soroban-sdk 23 or older and the new one with a later one. 0.1.0 left them out.
- A function that was removed, or got another interface, is now a difference (exit code 1). Put
  its title in the `--expect` file if you meant it.
- It checks who may call the function that replaces the code, such as `upgrade`.
- The first line always says how many functions were compared, and a warning follows when that is
  less than half.
- A constructor that never ends is stopped, and a file for a later protocol is explained.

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
