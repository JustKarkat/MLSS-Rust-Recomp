#!/usr/bin/env bash
# ROM-free self-test. Run from the repo root before/after every change.
#   bash tools/selftest.sh [--quick]
set -u
fail=0
step() { echo; echo "=== $1"; shift; "$@" || { echo "!!! FAILED: $*"; fail=1; }; }

step "ABI: C header/corpus vs Rust runtime"        python3 tools/check_abi.py
step "Dispatch alias flags (C vs derived)"          python3 tools/verify_alias_flags.py
step "Unit tests (interp + BIOS HLE)"               cargo test -p mlss-recomp-rt --release
if [ "${1:-}" != "--quick" ]; then
  step "Build interp differential driver"           cargo build -p mlss-recomp-rt --release --example interp_diff
  step "Interpreter vs Unicorn (needs: pip install unicorn capstone)" \
       python3 tools/conformance/interp_diff.py -n 6000 --seed "${SEED:-1}" --bin target/release/examples/interp_diff
fi
echo; [ $fail = 0 ] && echo "ALL ROM-FREE CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
