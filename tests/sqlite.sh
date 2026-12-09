#!/bin/bash
# sqlite on 9front (libsqlite3-sys's plan9.c VFS: locks and the WAL index in a segment of
# segment(3)): tests/crates/sqlitewal cross-built with the stage-1 rustc, run in the guest
# (WAL and rollback-journal databases, writers in processes and threads beside a reader, a
# writer that dies in its transaction, no segment left), then its stress mode for both
# journal modes (ROUNDS, default 4). Needs the tree's kernel with a coherent mount cache
# (patch-upstream 0125: without it a reader of the root's files could read a stale copy).
# Prints "sqlite ok" or "sqlite FAIL". Log: logs/sqlite-guest.log. About 10 minutes.
set -e
TOP=$(cd "$(dirname "$0")/.." && pwd)
. "$TOP/scripts/9space-paths.sh"	# TREE, GCC_DIR, ... (the distribution's paths.env)
export PLAN9=${PLAN9:-$TREE} objtype=amd64
GCC9BUILD=${GCC9BUILD:-$GCC_DIR/build}
T=x86_64-unknown-plan9
export PATH=$GCC9BUILD/amd64/cross/bin:$PATH
export RUSTC=$TOP/rust/build/host/stage1/bin/rustc
export CARGO_TARGET_X86_64_UNKNOWN_PLAN9_LINKER=x86_64-pc-plan9-gcc
mkdir -p "$TOP/logs"
cargo build --release --target $T --manifest-path "$TOP/tests/crates/sqlitewal/Cargo.toml" \
	--config "$TOP/cargo-plan9.toml" > "$TOP/logs/sqlite-build.log" 2>&1 ||
	{ tail -20 "$TOP/logs/sqlite-build.log"; exit 1; }
r=${ROUNDS:-4}
CMDWAIT=${CMDWAIT:-1500} "$TOP/tests/guest.sh" -f "$TOP/tests/crates/sqlitewal/target/$T/release/sqlitewal" -- \
	'/tests/sqlitewal >[2=1]; echo sqlitewal status $status' \
	"/tests/sqlitewal stress delete $r >[2=1]; echo stress status \$status" \
	"/tests/sqlitewal stress wal $r >[2=1]; echo stress status \$status" > "$TOP/logs/sqlite-guest.log" 2>&1
grep -E '^ok|FAIL' "$TOP/logs/sqlite-guest.log" || true
if grep -q FAIL "$TOP/logs/sqlite-guest.log" || [ "$(grep -cE '^(sqlitewal|stress) status *$' "$TOP/logs/sqlite-guest.log")" != 3 ]; then
	echo "sqlite FAIL"; exit 1
fi
echo "sqlite ok"
