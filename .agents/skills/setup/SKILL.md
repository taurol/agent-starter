---
name: setup
description: Choose the model of each role and build the deterministic checks a project needs. Use on first use in a project. Later, revisit only what changed, such as a new language, a new risk, a role's unavailable model or a user request.
---

# Setup

Work from the project root. In a new project, initialize Git and commit the
starter first. In an existing project, keep its instructions, intent, hooks,
checks and CI. Show the user any conflict with the starter and let them choose.

Before removing or replacing a check, explain what protection would disappear
and let the user keep, replace or drop it. Turn on the bundled intent hook
unless the user declines.

Do that before saving any intent, with `git config core.hooksPath .githooks`.
That turns off hooks kept elsewhere, so if the project already has hooks, skip
the command and run `.githooks/pre-commit` from its own pre-commit hook.

Choose models before the first delegation. Choose checks once the project's
intent and stack are agreed.

## Choose the models

`roles` means `cargo run --quiet --locked --manifest-path tools/roles/Cargo.toml --`.
If Rust is missing, ask the user before installing it.

1. Run `roles show` and T3's `orchestrator_capabilities`. Use only providers
   with `canRunChildTask` true and models T3 lists. Find `omittedModels` with
   its `search` argument.
2. Recommend a model and effort for each affected role, and keep selections
   that work. Prefer a reviewer and a verifier that differ from the
   implementer's model. DeepSeek needs effort `high` or above.
3. Show the user all proposed changes and reasons together. Apply only what
   they choose, with the exact IDs from T3. Omit the last argument if the
   model has no effort option.

   ```bash
   roles set <role> <provider> <model> [<option>=<effort>]
   ```

4. Run `roles validate` and show the user `roles show`. Validation reads only
   the settings files. Whether a model can run comes from T3.

Changes apply to this clone and its worktrees and are never committed.
`roles reset <role>` undoes one.

## Build the project's checks

A check is a deterministic program, such as a script, test or linter. Tell the
user what needs human judgment.

First find what the project already enforces, and where. Recommend checks that
fit the project's stack and intent, including these:

- **Everything in the message:** a message never sends the user to a document
  for information.
- **No code comments:** no comments or docstrings in source code, except lines
  a tool needs. Use language parsers. Never reject documents.
- **Approved intent only:** saved intent is the text the user agreed to, plus
  only the changes they asked for. The bundled intent hook covers part of this.
- **Checked delivery:** only the exact version that was independently reviewed
  and tested is merged, onto the target it was checked against.

Tell the user what each would block, what it would miss and how it could be
bypassed. Instructions alone are guidance, so never call them enforcement.
During setup, build only the checks the user picks, besides the bundled hook.

Connect each check to the action it should block and keep existing checks
working. Prove it in an isolated copy by trying that action with a violation
and with ordinary work.

If a check blocks legitimate work, propose fixing or removing it instead of
adding an exception.
