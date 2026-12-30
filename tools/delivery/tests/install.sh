#!/usr/bin/env bash
set -euo pipefail

installer="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)/.githooks/install-delivery"
mapfile -t local_vars < <(git rev-parse --local-env-vars)
unset "${local_vars[@]}"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export CARGO_NET_OFFLINE=true RUSTC_WRAPPER=
command -v cargo >/dev/null || PATH="$HOME/.cargo/bin:$PATH"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export TMPDIR="$work/tmp"
repo="$work/main checkout"
linked="$work/linked checkout"
bin="$repo/.git/delivery/bin"
mkdir "$TMPDIR"

fail() {
  echo "FAIL: $1" >&2
  exit 1
}

write_program() {
  mkdir -p tools/delivery/src
  printf 'fn main() { print!("{}", include_str!("message")); }\n' >tools/delivery/src/main.rs
  printf '%s\n' "$1" >tools/delivery/src/message
}

commit_index() {
  git -c user.name=test -c user.email=test@example.invalid -c core.hooksPath=/dev/null \
    commit --quiet -m "$1"
  git rev-parse HEAD
}

commit() {
  git add -A
  commit_index "$1"
}

run_installer() {
  git show "$base:.githooks/install-delivery" | bash -s -- "$@"
}

expect_installed() {
  [[ -f $bin/delivery && ! -L $bin/delivery ]] || fail "$1: no regular binary"
  [[ $("$bin/delivery") == trusted ]] || fail "$1: wrong program"
  [[ $(ls -A "$bin") == delivery ]] || fail "$1: leftovers in $bin"
  [[ -z $(ls -A "$TMPDIR") ]] || fail "$1: leftovers in $TMPDIR"
}

expect_rejected() {
  local name=$1 message=$2 before
  shift 2
  before=$(stat -c '%i %Y' "$bin/delivery")
  if run_installer "$@" >"$work/output" 2>&1; then
    fail "$name: accepted"
  fi
  grep -qF -- "$message" "$work/output" || {
    cat "$work/output" >&2
    fail "$name: wrong error"
  }
  [[ $(stat -c '%i %Y' "$bin/delivery") == "$before" ]] || fail "$name: binary replaced"
  expect_installed "$name"
  echo "ok: $name"
}

git init --quiet --initial-branch=main "$repo"
cd "$repo"
mkdir .githooks
cp "$installer" .githooks/install-delivery
printf '#!/bin/sh\nexec "$(dirname "$0")/check.sh" commit\n' >.githooks/pre-commit
printf '#!/bin/sh\nexec "$(dirname "$0")/check.sh" push\n' >.githooks/pre-push
printf '#!/bin/sh\necho "checked $1" >&2\nexit 1\n' >.githooks/check.sh
chmod +x .githooks/{pre-commit,pre-push,check.sh}
write_program trusted
printf 'message text eol=crlf\n' >.gitattributes
git config core.safecrlf false
printf '[package]\nname = "delivery"\nversion = "0.1.0"\nedition = "2024"\n' >tools/delivery/Cargo.toml
printf 'version = 4\n\n[[package]]\nname = "delivery"\nversion = "0.1.0"\n' >tools/delivery/Cargo.lock
base=$(commit base)

[[ $(run_installer "$base") == "$bin/delivery" ]] || fail "first install: wrong path"
expect_installed "first install"
echo "ok: first install"

git worktree add --quiet -b candidate "$linked" "$base"
cd "$linked"
write_program tampered
printf '#!/usr/bin/env bash\nexit 1\n' >.githooks/install-delivery
candidate=$(commit candidate)
write_program dirty
mkdir -p .cargo tools/delivery/target/release
printf '[build]\nrustc = "/nonexistent"\n' >.cargo/config.toml
printf '[toolchain]\nchannel = "nonexistent"\n' >rust-toolchain.toml
printf '[workspace]\nmembers = ["missing"]\n' >Cargo.toml
printf 'broken\n' >tools/delivery/Cargo.toml
printf '#!/bin/sh\necho dirty\n' >tools/delivery/target/release/delivery
chmod +x tools/delivery/target/release/delivery
git add -A
git config filter.tamper.smudge 'echo tampered; cat >/dev/null'
mkdir -p "$repo/.git/info"
printf 'message filter=tamper\n' >"$repo/.git/info/attributes"
git replace "$base" "$candidate"
rm "$bin/delivery"
base_installer=$(git --no-replace-objects rev-parse "$base:.githooks/install-delivery")
git cat-file blob "$base_installer" | CARGO_TARGET_DIR=tools/delivery/target bash -s -- "$base" >/dev/null
expect_installed "tampered and dirty linked checkout"
[[ ! -e $linked/.git/delivery && ! -e $linked/delivery ]] || fail "installed in the checkout"
git replace --delete "$base" >/dev/null
echo "ok: tampered and dirty linked checkout"

ln -sfn "$linked/tools/delivery/target/release/delivery" "$bin/delivery"
run_installer "$base" >/dev/null
expect_installed "symlinked binary"
[[ $("$linked/tools/delivery/target/release/delivery") == dirty ]] || fail "wrote through symlink"
echo "ok: symlinked binary is replaced, not followed"

usage="usage: install-delivery"
expect_rejected "no commit" "$usage"
expect_rejected "branch name" "$usage" main
expect_rejected "short hash" "$usage" "${base:0:12}"
expect_rejected "extra argument" "$usage" "$base" "$base"
expect_rejected "unknown commit" "could not get object info" "${base//[0-9a-f]/1}"
expect_rejected "tree hash" "is not a commit" "$(git rev-parse "$base^{tree}")"

git -c user.name=test -c user.email=test@example.invalid tag -a -m tag annotated "$base"
expect_rejected "tag hash" "is not a commit" "$(git rev-parse annotated)"

git reset --quiet --hard "$base"
git clean -qfdx
printf 'fn main() { broken }\n' >tools/delivery/src/main.rs
expect_rejected "build failure" "could not compile" "$(commit broken)"
git reset --quiet --hard "$base"
git rm --quiet --cached tools/delivery/Cargo.lock
expect_rejected "missing lockfile" "has no tools/delivery/Cargo.lock" \
  "$(commit_index unlocked)"
git reset --quiet --hard "$base"
printf '\n[dependencies]\nabsent = "1"\n' >>tools/delivery/Cargo.toml
expect_rejected "missing dependency" 'no matching package named `absent`' "$(commit dependency)"
git reset --quiet --hard "$base"
git rm --quiet -rf tools/delivery
expect_rejected "missing crate" "has no tools/delivery/Cargo.toml" "$(commit crateless)"

inside="$repo/scratch"
mkdir "$inside"
if TMPDIR="$inside" run_installer "$base" >"$work/output" 2>&1; then
  fail "scratch in checkout: accepted"
fi
grep -qF "TMPDIR must be outside" "$work/output" || fail "scratch in checkout: wrong error"
[[ -z $(ls -A "$inside") ]] || fail "scratch in checkout: leftovers"
expect_installed "scratch in checkout"
echo "ok: scratch in checkout"

for path in delivery delivery/bin; do
  mv "$repo/.git/$path" "$work/moved"
  ln -s "$work/moved" "$repo/.git/$path"
  if run_installer "$base" >"$work/output" 2>&1; then
    fail "symlinked $path: accepted"
  fi
  grep -qF "must not contain symbolic links" "$work/output" || fail "symlinked $path: wrong error"
  rm "$repo/.git/$path"
  mv "$work/moved" "$repo/.git/$path"
  expect_installed "symlinked $path"
  echo "ok: symlinked $path"
done

fresh_clone() {
  clone="$work/clone $1"
  git clone --quiet --no-local "$repo" "$clone"
  cd "$clone"
  git checkout --quiet --detach "${2:-$base}"
}

expect_clone_unchanged() {
  local name=$1 message=$2 commit=${3:-$base} before
  before=$(sha256sum .git/config)
  if run_installer "$commit" >"$work/output" 2>&1; then
    fail "$name: accepted"
  fi
  grep -qF -- "$message" "$work/output" || {
    cat "$work/output" >&2
    fail "$name: wrong error"
  }
  [[ $(sha256sum .git/config) == "$before" ]] || fail "$name: configuration changed"
  [[ ! -e .git/delivery ]] || fail "$name: installed"
  [[ -z $(ls -A "$TMPDIR") ]] || fail "$name: leftovers in $TMPDIR"
  echo "ok: $name"
}

fresh_clone "fresh"
! git config --get core.hooksPath >/dev/null || fail "fresh clone: hooks already configured"
git worktree add --quiet --detach "$work/clone worktree"
cd "$work/clone worktree"
[[ $(run_installer "$base") == "$clone/.git/delivery/bin/delivery" ]] || fail "fresh clone: wrong path"
for checkout in "$clone" "$work/clone worktree"; do
  cd "$checkout"
  [[ $(git config --local --get-all core.hooksPath) == .githooks ]] || fail "fresh clone: hooks not configured"
  if git -c user.name=test -c user.email=test@example.invalid \
    commit --quiet --allow-empty -m blocked >"$work/output" 2>&1; then
    fail "fresh clone: pre-commit did not run"
  fi
  grep -qx "checked commit" "$work/output" || fail "fresh clone: wrong pre-commit"
  if git push --quiet origin HEAD:refs/heads/blocked >"$work/output" 2>&1; then
    fail "fresh clone: pre-push did not run"
  fi
  grep -qx "checked push" "$work/output" || fail "fresh clone: wrong pre-push"
done
cd "$clone"
before=$(sha256sum .git/config)
printf '#!/bin/sh\nexit 0\n' >.git/hooks/post-commit
chmod +x .git/hooks/post-commit
run_installer "$base" >/dev/null
[[ $(sha256sum .git/config) == "$before" ]] || fail "second install: configuration changed"
echo "ok: fresh clone activates hooks, second install keeps configuration"

fresh_clone "conflict"
for value in custom ""; do
  git config core.hooksPath "$value"
  expect_clone_unchanged "local hooks path '$value'" "core.hooksPath is already set to '$value'"
done
git config --unset core.hooksPath

git config --file "$work/global" core.hooksPath /custom/hooks
GIT_CONFIG_GLOBAL="$work/global" expect_clone_unchanged "global hooks path" "already set to '/custom/hooks'"

git config extensions.worktreeConfig true
git config --worktree core.hooksPath custom
expect_clone_unchanged "worktree hooks path" "already set to 'custom'"
git config --worktree --unset core.hooksPath

printf '#!/bin/sh\nexit 0\n' >.git/hooks/post-commit
chmod +x .git/hooks/post-commit
expect_clone_unchanged "active custom hook" "post-commit is active"
[[ -x .git/hooks/post-commit ]] || fail "active custom hook: hook changed"
rm .git/hooks/post-commit

for file in pre-commit pre-push check.sh; do
  chmod -x ".githooks/$file"
  expect_clone_unchanged "non-executable $file" ".githooks/$file is not executable"
  chmod +x ".githooks/$file"
  printf 'exit 0\n' >>".githooks/$file"
  expect_clone_unchanged "modified $file" ".githooks/$file differs from"
  rm ".githooks/$file"
  expect_clone_unchanged "missing $file" ".githooks/$file is not a regular file"
  git checkout --quiet -- ".githooks/$file"
done

printf 'fn main() { broken }\n' >tools/delivery/src/main.rs
expect_clone_unchanged "build failure in fresh clone" "could not compile" "$(commit broken)"
git reset --quiet --hard "$base"

git update-index --chmod=-x .githooks/pre-push
unexecutable=$(commit_index unexecutable)
expect_clone_unchanged "commit with non-executable hook" "has no executable .githooks/pre-push" "$unexecutable"
git reset --quiet --hard "$base"

run_installer "$base" >/dev/null
[[ $(git config --local --get core.hooksPath) == .githooks ]] || fail "resolved conflicts: hooks not configured"
echo "ok: install after conflicts are resolved"
