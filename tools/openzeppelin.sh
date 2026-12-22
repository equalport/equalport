#!/bin/sh
# Repeats the OpenZeppelin numbers in README.md. Needs git and the Stellar CLI, takes
# about half an hour, and writes everything to the directory you give it.
#
#     sh tools/openzeppelin.sh /tmp/oz
set -eu
out=${1:?give an empty directory}
here=$(cd "$(dirname "$0")/.." && pwd)
cargo build --release --manifest-path "$here/Cargo.toml"
equalport=$here/target/release/equalport
mkdir -p "$out"
cd "$out"
examples="fungible-allowlist fungible-blocklist fungible-capped fungible-pausable fungible-vault
fungible-votes nft-access-control nft-consecutive nft-enumerable nft-royalties
nft-sequential-minting ownable pausable timelock-controller merkle-voting"

for version in v0.7.3 v0.8.0 v0.9.0-rc.1; do
    git clone -q --depth 1 --branch "$version" https://github.com/OpenZeppelin/stellar-contracts "src-$version"
    for example in $examples; do
        name=$(grep -m1 '^name' "src-$version/examples/$example/Cargo.toml" | cut -d'"' -f2)
        (cd "src-$version" && stellar contract build --package "$name" --out-dir "../$version") > build.log 2>&1
    done
done

try() {
    code=0
    "$equalport" "$1" "$2" > report.txt || code=$?
    echo "$1 $2: exit $code"
    grep -E '^([0-9]+\)|No unexpected|Could not)' report.txt | sed 's/^/    /'
}
for file in $(ls v0.7.3); do
    try "v0.7.3/$file" "v0.7.3/$file"
    try "v0.7.3/$file" "v0.8.0/$file"
    try "v0.8.0/$file" "v0.9.0-rc.1/$file"
done
