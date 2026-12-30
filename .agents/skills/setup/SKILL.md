---
name: setup
description: Prepare this starter on a machine, choose the model of each role and block code comments in a project. Use on first use of the starter, when starting the workflow in a project, when a project gains a language, when the user wants to change models, or when a role's model is unavailable or out of usage.
---

# Setup

Below, `roles` means `cargo run --quiet --locked --manifest-path tools/roles/Cargo.toml --`.

## Check the machine

For a model change alone, skip to the next section. Check, and tell the
user what is missing and how to install it. Install nothing without
their approval.

- Linux 5.11 or later, Bash 4.4 or later and coreutils.
- Git 2.41 or later.
- `cargo` and `rustc` 1.90 or later, and a C compiler as `cc`.
- `/usr/bin/bwrap` at that exact path. It must also start:
  `/usr/bin/bwrap --unshare-user --unshare-all --ro-bind / / /usr/bin/true`.

Then fill the cargo cache, because the delivery tool installs offline:

```bash
(
  set -e
  for manifest in tools/*/Cargo.toml; do
    cargo fetch --locked --manifest-path "$manifest"
  done
)
```

## Choose the models

Call T3's `orchestrator_capabilities` and run `roles show`. Consider only
providers with `canRunChildTask` true. Where it counts `omittedModels`,
call it again with the `search` argument to find them.

Recommend one available model and effort for every role. Keep the current
one where it is available and has usage left. No tool reads the usage
left. Go by what the user says or by a failed delegation.

- `implementer` writes the changes.
- `reviewer` judges architecture, correctness and complexity.
- `verifier` designs probes and tests the promises.
- `intent-reviewer` compares saved intent with the user's decisions.
- `delivery` runs the merge steps.
- `researcher` investigates sources.

Prefer a reviewer and a verifier that each differ from the implementer's
model, so that they do not share its blind spots. DeepSeek models need
effort `high`, `xhigh` or `max`.

Ask the user once for all roles together, showing the current model, your
recommendation and the reason. Change overrides only on their choice,
never on your own initiative.

## Save

For each role the user changed, copy the provider instance, model, and
effort option ID and value exactly from T3. Models list other options
too. Omit the last argument if the model has no effort option.

```bash
roles set <role> <provider> <model> [<option>=<effort>]
```

`roles reset <role>` returns to the project's model. Overrides stay in
this clone, shared by its worktrees and never committed. Delivery uses
them from the next `delivery candidate`. Issued attempts keep theirs.

Finish with `roles validate` and show the user `roles show`.

## Block code comments

On first use in a project, write a check that rejects comments and docstrings
in all its code, including styles and page templates. Use real parsers or the
project's own tools, not text matching. Accept lines that a compiler or tool
reads, such as a shebang or `/// <reference>`, and all other files.

After installing delivery, end `.githooks/check.sh` with the check. Read
regular files in `"$snapshot"` without following symlinks or executing files.
Report path and line.
Delivery exports the trusted base without installed dependencies. Install
what the check needs in `"$scratch"`, from the check's own lockfile. Prefetch
Cargo dependencies because delivery runs Cargo offline.

Keep the starter's files out of the project's own linters, type checks and
style scans.

Plant a comment in each language, and lookalikes such as a URL in a string.
Stage them and run `.githooks/check.sh "$(git write-tree)"`. From the checkout,
pass the same tree to the script in a clean export outside the repository.

Remove all comments found. Keep executable examples as tests, and move facts
recorded nowhere else to a document. Confirm that build and tests still pass.
Extend the check when the project gains a language.
