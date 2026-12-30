#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
tree=$(git rev-parse --verify --end-of-options "$1^{tree}")
git_dir=$(git rev-parse --absolute-git-dir)
empty_tree=$(git hash-object -t tree /dev/null)
mapfile -t local_vars < <(git rev-parse --local-env-vars)
unset "${local_vars[@]}"
command -v cargo >/dev/null || PATH="$HOME/.cargo/bin:$PATH"

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
snapshot="$scratch/tree"
mkdir "$snapshot"

cd "$root"
snapshot_git() {
  GIT_INDEX_FILE="$scratch/index" git --git-dir="$git_dir" --work-tree="$snapshot" \
    --attr-source="$empty_tree" \
    -c core.attributesFile=/dev/null -c core.autocrlf=false -c core.symlinks=true \
    -c core.sparseCheckout=false -c core.splitIndex=false -c core.fsmonitor=false "$@"
}
snapshot_git read-tree "$tree"
snapshot_git checkout-index --all --prefix="$snapshot/"

cargo run --quiet --locked --manifest-path tools/policy/Cargo.toml -- check "$snapshot"
GIT_DIR="$git_dir" GIT_WORK_TREE="$snapshot" \
  cargo run --quiet --locked --manifest-path tools/intent/Cargo.toml -- validate >/dev/null
