#!/usr/bin/env bash
# The crate's checks, as CI, its release and LaMarge's scripts/check.sh run them. Outside CI ($CI unset),
# cargo-deny and cargo-hack are skipped when they are not installed.
set -euo pipefail
cd "$(dirname "$0")/.."

run() { echo "+ $*"; "$@"; }
installed() { [[ -n ${CI:-} ]] || command -v "cargo-$1" >/dev/null || { echo "- cargo-$1 is not installed: CI runs it"; false; }; }

if installed deny; then run cargo deny check; fi
run cargo fmt --check
run cargo clippy --all-targets --all-features --locked -- -D warnings
run cargo clippy --all-targets --no-default-features --features ring --locked -- -D warnings
run cargo test --all-features --locked
run env RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps --locked
# --no-dev-deps rewrites the manifest and lockfile for the run, so it cannot be --locked and runs last.
if installed hack; then run cargo hack check --feature-powerset --at-least-one-of aws-lc-rs,ring --no-dev-deps; fi
