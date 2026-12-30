#!/usr/bin/env bash
set -euo pipefail

source_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
cargo build --quiet --locked --bins --manifest-path "$source_root/tools/intent/Cargo.toml"
target=${CARGO_TARGET_DIR:-$source_root/tools/intent/target}/debug
intent=$target/intent
user_home=$HOME

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export HOME=$scratch GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export TMPDIR=$scratch T3CODE_HOME=$scratch/t3 T3CODE_THREAD_ID=current
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid

fail() {
  echo "FAILED: $*" >&2
  exit 1
}

approve() {
  T3CODE_HOME=$(HOME=$user_home cargo test --quiet --locked --test approve --manifest-path "$source_root/tools/intent/Cargo.toml")
}

document() {
  printf '# %s\n\n## Purpose\n\n%s\n\n## Desired outcome\n\nReaders return.\n\n## Non-goals\n\nNone\n' "$1" "$2"
}

new_repository() {
  cd "$(mktemp -d -p "$scratch")"
  git init --quiet --initial-branch=main
  mkdir .githooks
  cp "$source_root/.githooks/pre-commit" .githooks/
  printf '#!/bin/sh\necho "$1" >>.git/checked-trees\n' >.githooks/check.sh
  chmod +x .githooks/check.sh
  git config core.hooksPath .githooks
}

new_repository_with_intent() {
  new_repository
  mkdir -p intent/nested
  document Notes $'Write.\n\nShare.' >INTENT.md
  document First Start. >intent/first.md
  document Second Continue. >intent/nested/second.md
  chmod +x intent/nested/second.md
  echo code >code
  git add .
  git commit --quiet --no-verify -m start
}

refused() {
  local head
  head=$(git rev-parse --verify --quiet HEAD || true)
  if "$@" >output 2>&1; then
    fail "accepted: $*"
  fi
  grep -q 'Only the intent tool can commit these files' output || fail "unclear refusal: $(<output)"
  [[ $(git rev-parse --verify --quiet HEAD || true) == "$head" ]] || fail "HEAD moved: $*"
}

saved_by_tool() {
  "$intent" propose "$@" >proposal 2>output || fail "$(<output)"
  if [[ -s proposal ]]; then
    approve <proposal
  fi
  rm proposal
  "$intent" --base "$(git rev-parse HEAD)" -m decision "$@" >output 2>&1 || fail "$(<output)"
  [[ $(tail -n 1 .git/checked-trees) == "$(git rev-parse 'HEAD^{tree}')" ]] || fail "hook skipped: $*"
  [[ -z $(git status --porcelain -- INTENT.md intent) ]] || fail "intent left uncommitted: $*"
  [[ -z $(compgen -G '.git/intent-*.index*') ]] || fail "index left behind: $*"
}

new_repository
document Notes Write. >INTENT.md
git add INTENT.md
refused git commit -m 'first intent'

new_repository_with_intent
echo Changed. >>INTENT.md
refused git commit -a -m 'intent: decision'
refused git commit --only INTENT.md -m 'intent: decision'
refused git --literal-pathspecs commit --only INTENT.md -m 'intent: decision'
refused git commit --amend -a -m 'intent: decision'
echo more >>code
git commit --quiet --only code -m 'code beside unfinished intent'
git diff --quiet INTENT.md && fail 'unfinished intent was lost'
git add INTENT.md
refused env INTENT_COMMIT_TREE="$(git rev-parse 'HEAD^{tree}')" git commit -m stale

new_repository_with_intent
git rm --quiet intent/nested/second.md
refused git commit -m removal

new_repository_with_intent
git mv intent/first.md 'intent/nested/new [name].md'
refused git commit -m move
grep -q 'new' output || fail 'refusal does not list the file'

new_repository_with_intent
mkdir draft
document Notes Write. >draft/notes
echo staged >>code
git add code
saved_by_tool update project draft/notes move first nested/moved remove nested/second
[[ $(git diff --cached --name-only) == code ]] || fail 'unrelated staged work was changed'
[[ $(git show --name-only --format= --no-renames HEAD | xargs) == 'INTENT.md intent/first.md intent/nested/moved.md intent/nested/second.md' ]] ||
  fail 'unexpected files in the intent commit'

new_repository_with_intent
document Second 'Continue.' | sed '/Readers return/s/$/ /' >draft
saved_by_tool update nested/second draft
[[ $(git ls-tree --format='%(objectmode)' HEAD intent/nested/second.md) == 100755 ]] || fail 'file mode changed'

new_repository_with_intent
mkdir "$scratch/bin"
printf '#!/bin/sh\ncase " $* " in *" commit "*) echo Unseen. >>INTENT.md ;; esac\nexec %q "$@"\n' "$(command -v git)" >"$scratch/bin/git"
chmod +x "$scratch/bin/git"
document Notes Write. >draft
"$intent" propose update project draft >proposal
approve <proposal
rm proposal
refused env PATH="$scratch/bin:$PATH" "$intent" --base "$(git rev-parse HEAD)" -m decision update project draft
git diff --quiet HEAD || fail 'refused intent was not rolled back'

new_repository_with_intent
git switch --quiet --create other
echo theirs >code
echo Theirs. >>intent/first.md
git commit --quiet --no-verify -a -m theirs
git switch --quiet main
echo ours >code
echo Ours. >>intent/nested/second.md
git commit --quiet --no-verify -a -m ours
git merge other >/dev/null && fail 'expected a merge conflict'
echo both >code
git add code
echo Unseen. >>intent/first.md
refused git commit -a -m merge
grep -q "keep one side's version" output || fail 'refusal does not explain merges'
git checkout --quiet other -- intent/first.md
git commit --quiet -m merge
[[ $(git rev-list --parents -1 HEAD | wc -w) == 3 ]] || fail 'merge was not recorded'

echo 'intent commit guard: ok'
