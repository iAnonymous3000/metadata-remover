#!/usr/bin/env bash
# Run both fuzz targets at the same time, for the given number of seconds each.
set -euo pipefail
cd "$(dirname "$0")/../wasm"
seconds="${1:-60}"

# A pinned nightly compiles the instrumented PDF library in seconds. The stable
# toolchain in rust-toolchain.toml takes about five minutes for the same crate.
toolchain="${FUZZ_TOOLCHAIN:-nightly-2026-12-29}"
# The crate has no unsafe code, so AddressSanitizer would add little. Inputs run
# about five times faster without it.
options=(--sanitizer none --codegen-units 16)
cargo "+$toolchain" fuzz build "${options[@]}"

pids=()
fuzz() {
  local target="$1"
  shift
  mkdir -p "fuzz/corpus/$target"
  # New inputs are saved in the first folder. The seed folders stay unchanged.
  cargo "+$toolchain" fuzz run "${options[@]}" "$target" "fuzz/corpus/$target" "$@" -- \
    -max_total_time="$seconds" -timeout=10 -rss_limit_mb=1024 -print_final_stats=1 &
  pids+=("$!")
}
fuzz parsers tests/fixtures/real-device fuzz/seeds/parsers
fuzz documents fuzz/seeds/documents

status=0
for pid in "${pids[@]}"; do
  wait "$pid" || status=1
done
exit "$status"
