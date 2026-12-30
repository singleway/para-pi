#!/usr/bin/env bash
# Run from the release checkout. No credentials, tag creation or publishing here.
set -euo pipefail
cd "$(dirname "$0")/../.."
unset GH_TOKEN GITHUB_TOKEN
if [[ -n ${TMPDIR:-} ]]; then
  # macOS /var is a symlink. Test projects must use a physical path.
  export TMPDIR="$(cd "$TMPDIR" && pwd -P)/"
fi

node --test tests/structure/check-structure.test.cjs crates/foundation/work-plugin-api/sdk/*.test.mjs
node tools/review/check-structure.cjs
node tools/review/check-node-boundaries.cjs
python3 tests/unit/test_relay_access.py
python3 tests/unit/test_release_gate.py

cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked -p work-client --bin acp-fixture
fixture="${CARGO_TARGET_DIR:-$PWD/target}/debug/acp-fixture"
if [[ ! -f $fixture && -f $fixture.exe ]]; then fixture+=.exe; fi
test -f "$fixture"
WORK_SESSION_ACCESS_ACP_FIXTURE="$fixture" cargo test --workspace --locked
cargo test --locked -p work-host --features background --test plugin_workers --test worker_sandbox
cargo test --locked -p work-host --features test-fixtures --test setup_flow
cargo test --locked --manifest-path examples/work-plugin-native-hooks/Cargo.toml

(
  cd apps/work-desktop
  cargo fmt -- --check
  cargo check --locked --all-targets
  cargo clippy --locked --all-targets -- -D warnings
  cargo test --locked --workspace
  cargo clippy --locked --features ui-tests --all-targets -- -D warnings
  cargo test --locked --features ui-tests --bin work-desktop
)

python3 scripts/ci/sync-rpi-node.py
cargo test --locked --manifest-path apps/work-mobile/vendor/Cargo.toml --workspace --no-default-features --features mobile
(
  cd apps/work-mobile
  flutter pub get --enforce-lockfile
  flutter analyze --no-pub
  flutter test --no-pub
)
