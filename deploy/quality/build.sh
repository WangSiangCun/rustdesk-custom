#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
python3 -B -m unittest -v test_agent test_rollout
systemd-analyze verify poolaidesk-quality.service
root=$PWD
mkdir -p out
source_dir=$(mktemp -d)
trap 'rm -rf -- "$source_dir"' EXIT
git clone --depth 1 --branch 1.1.16 https://github.com/rustdesk/rustdesk-server.git "$source_dir"
cd "$source_dir"
test "$(git rev-parse HEAD)" = 73523b31cfd25d77dee862e6fc9f5e1fb5e485ef
git submodule update --init libs/hbb_common
test "$(git -C libs/hbb_common rev-parse HEAD)" = 83419b6549636ee39dacef7776c473f5802e08d6
git apply --check "$root/hbbs-1.1.16.patch"
git apply "$root/hbbs-1.1.16.patch"
cargo test --locked --lib relay_quality_wire | tee "$root/out/test.log"
grep -q 'test result: ok. 1 passed; 0 failed' "$root/out/test.log"
cargo build --release --locked --bin hbbs
install -m 755 target/release/hbbs "$root/out/hbbs"
cd "$root"
cp agent.py check_quality.py poolaidesk-quality.service out/
cd out
sha256sum hbbs agent.py check_quality.py poolaidesk-quality.service > SHA256SUMS
sha256sum -c SHA256SUMS
