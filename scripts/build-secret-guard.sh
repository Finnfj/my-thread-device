#!/usr/bin/env bash
# Verifies the missing, file, and environment Build Secret contracts without
# relying on a production secret. Run only on a clean checkout.
set -euo pipefail

cd "$(dirname "$0")/.."

secret_file="$PWD/build-secret.hex"
if [[ -e "$secret_file" ]]; then
  echo "Build Secret guard requires build-secret.hex to be absent." >&2
  exit 2
fi

target=${TARGET:-riscv32imac-unknown-none-elf}
test_secret=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
created_secret_file=0

cleanup() {
  if [[ "$created_secret_file" == 1 ]]; then
    rm -f -- "$secret_file"
  fi
}
trap cleanup EXIT

expect_failure() {
  local expected=$1
  shift
  local output

  if output=$("$@" 2>&1); then
    echo "Expected command to fail with: $expected" >&2
    return 1
  fi
  if [[ "$output" != *"$expected"* ]]; then
    printf 'Expected failure containing "%s", got:\n%s\n' "$expected" "$output" >&2
    return 1
  fi
}

if ! expect_failure "Missing Build Secret:" \
  env -u DEVICE_BUILD_SECRET cargo check --package platform --locked --target "$target"; then
  exit 1
fi

created_secret_file=1
printf '%s\n' "$test_secret" > "$secret_file"
env -u DEVICE_BUILD_SECRET cargo check --package platform --locked --target "$target"

if ! expect_failure "Invalid Build Secret in DEVICE_BUILD_SECRET" \
  env DEVICE_BUILD_SECRET=invalid cargo check --package platform --locked --target "$target"; then
  exit 1
fi

rm -f -- "$secret_file"
created_secret_file=0
env DEVICE_BUILD_SECRET="$test_secret" cargo check --package platform --locked --target "$target"

echo "Build Secret guard: missing, file, and environment sources verified."
