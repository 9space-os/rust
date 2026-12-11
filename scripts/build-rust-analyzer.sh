#!/bin/bash
# Build rust-analyzer (rust/src/tools/rust-analyzer, the language server) for
# x86_64-unknown-plan9 with the stage-1 rustc, the crates of crates/ (cargo-plan9.toml) and
# the cross gcc of toolchain/gcc (GCC_DIR in paths.env; GCC9, GCC9BUILD override), as
# scripts/build-cargo.sh builds cargo: the standalone build (crates.io's ra_ap_* crates in
# place of the compiler's), as rust-analyzer's own releases are made. Its proc-macro server
# needs the compiler's crates: bootstrap builds it (./x build --stage 2 --host T --target T
# rust-analyzer-proc-macro-srv; NOTES.md "rust-analyzer").
# Result: tests/out/ra-port/$T/release/rust-analyzer; log: logs/ra-port.log.
# objtype=386|arm64|riscv64: for i686-unknown-plan9, aarch64-unknown-plan9,
# riscv64gc-unknown-plan9 (logs/ra-port.$objtype.log).
TOP=$(cd "$(dirname "$0")/.." && pwd)
. "$TOP/scripts/9space-paths.sh"	# TREE, TREE_GCC, GCC_DIR, ... (the distribution's paths.env)
mkdir -p "$TOP/logs"	# not in git (.gitignore): a fresh checkout has none
GCC9=${GCC9:-$GCC_DIR}
GCC9BUILD=${GCC9BUILD:-$GCC9/build}
case ${objtype:=amd64} in
amd64)	T=x86_64-unknown-plan9 X=x86_64-pc-plan9 LOG=ra-port.log ;;
386)	T=i686-unknown-plan9 X=i686-pc-plan9 LOG=ra-port.386.log ;;
arm64)	T=aarch64-unknown-plan9 X=aarch64-pc-plan9 LOG=ra-port.arm64.log ;;
riscv64)	T=riscv64gc-unknown-plan9 X=riscv64-unknown-plan9 LOG=ra-port.riscv64.log ;;
*)	echo "build-rust-analyzer.sh: objtype=$objtype: no target" >&2; exit 1 ;;
esac
TV=$(echo $T | tr a-z- A-Z_)
export PATH=$GCC9BUILD/$objtype/cross/bin:$PATH
export RUSTC=$TOP/rust/build/host/stage1/bin/rustc
export CARGO_TARGET_DIR=$TOP/tests/out/ra-port
# as build-cargo.sh: start anew when the stage-1 std is not the one the output was built with
core=$(ls -l --time-style=+%s "$TOP"/rust/build/host/stage1/lib/rustlib/*/lib/libcore-*.rlib 2>/dev/null | awk '{print $6, $7}')
stamp=$CARGO_TARGET_DIR.std
if [ -n "$core" ] && [ "$(cat "$stamp" 2>/dev/null)" != "$core" ]; then
	rm -rf "$CARGO_TARGET_DIR"
	mkdir -p "$(dirname "$stamp")"
	echo "$core" > "$stamp"
fi
export CC_${T//-/_}=$X-gcc CXX_${T//-/_}=$X-g++ AR_${T//-/_}=$X-ar
export CARGO_TARGET_${TV}_LINKER=$X-gcc
# the archive's lock has inventory 0.3.24 (as its vendor/); salsa registers its parts by
# it, and only our crates/inventory-0.3.25 does so on plan9 (.init_array): without it
# rust-analyzer panics at once ("ingredient ... was not registered"). The build's lock
# takes ours (dist/expected-changes; toolchain/rust/NOTES.md "rust-analyzer")
RA=$TOP/rust/src/tools/rust-analyzer
: > "$TOP/logs/$LOG"
if grep -A1 '^name = "inventory"$' "$RA/Cargo.lock" | grep -q '^version = "0.3.24"$'; then
	cargo update --manifest-path "$RA/Cargo.toml" --config "$TOP/cargo-plan9.toml" \
		-p inventory@0.3.24 --precise 0.3.25 >> "$TOP/logs/$LOG" 2>&1 || { cat "$TOP/logs/$LOG"; exit 1; }
fi
cargo build --keep-going --release --target $T \
	--manifest-path "$TOP/rust/src/tools/rust-analyzer/Cargo.toml" \
	--config "$TOP/cargo-plan9.toml" -p rust-analyzer "$@" >> "$TOP/logs/$LOG" 2>&1
r=$?
grep -E '^error' "$TOP/logs/$LOG" | sort | uniq -c | head -40
exit $r
