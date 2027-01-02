---
name: setup
description: Have the user confirm the model, effort and optional fallback of each role, and build the deterministic checks a project needs. Use on first use in a project or clone, or when a role is unconfirmed. Later, revisit only what changed, such as a new language, a new risk, a role's unavailable model or a user request.
---

# Setup

Work from the project root. In a new project, initialize Git and commit the
starter first. In an existing project, keep its instructions, intent, hooks,
checks and CI. Show the user any conflict with the starter and let them choose.

Before removing or replacing a check, explain what protection would disappear
and let the user keep, replace or drop it. Ask before enabling the bundled
intent hook. If the user declines, run `.githooks/pre-commit` manually before
each intent commit. The same recorded approval is required either way.

To enable the hook, run `git config core.hooksPath .githooks`.
That turns off hooks kept elsewhere, so if the project already has hooks, skip
the command and run `.githooks/pre-commit` from its own pre-commit hook.

Have the user confirm models before the first delegation. Choose checks once
the project's intent and stack are agreed.

## Choose the models

The user chooses the model and effort of every role. The project defaults are
only recommendations. `roles resolve` refuses a role until the user confirmed
it in T3, and again after its model, effort or fallback changes. Only work that
needs an unconfirmed role waits. Never ask again about unchanged choices.

`roles` means `cargo run --quiet --locked --manifest-path tools/roles/Cargo.toml --`.
Building it needs Rust and a C compiler for bundled SQLite. Ask before
installing missing tools.

1. Run `roles show` and T3's `orchestrator_capabilities`. Use only providers
   with `canRunChildTask` true and models T3 lists. Find `omittedModels` with
   its `search` argument.
2. Choose a model and effort to recommend for each affected role, and keep
   selections that work. Prefer a reviewer and a verifier that differ from the
   implementer's model. DeepSeek needs effort `high` or above.
3. Mention that each role may have one fallback, used only when the primary has
   no usage left. It is optional and must be another provider or model.
4. Enter the recommendations with the exact IDs from T3. Omit the last argument
   if the model has no effort option. Nothing entered is usable until confirmed.

   ```bash
   roles set <role> <provider> <model> [<option>=<effort>]
   roles set-fallback <role> <provider> <model> [<option>=<effort>]
   ```

5. Run `roles validate`, give the user your reasons, then run `roles propose`.
   If all roles are confirmed, continue without asking. Otherwise ask the
   question from standard output unchanged, including the request line, as a structured
   T3 question in the same thread.
   One option must be labelled exactly `Use these assignments`. Add another for
   making changes.
6. After that answer, run `roles settle`. After any other answer, enter what the
   user wants and propose again. Putting a role back to its confirmed selection
   needs no new answer.

`roles reset <role>` returns to the project default and keeps the fallback.
`roles clear-fallback <role>` drops the fallback. Without a role, each applies to
all roles. Either needs a new answer if it changes a confirmed selection.

Choices and confirmations are shared by this clone's worktrees and never
committed, so a fresh clone asks again. `roles propose` needs `T3CODE_THREAD_ID`,
and `roles settle` also needs `T3CODE_HOME`. If either is missing, tell the user
that roles cannot be confirmed here.

Know what this does not prove. Validation reads only the settings files, while
availability and remaining usage come from T3 and the provider. The local files
can be edited, a recorded T3 answer does not authenticate who gave it, and
nothing stops a direct T3 delegation that skips `roles resolve`.

## Build the project's checks

A check is a deterministic program, such as a script, test or linter. Prefer one
over an instruction wherever the condition can be observed. Tell the user what
needs human judgment.

Ask the user before adding project-wide enforcement, such as a hook, policy or
merge gate. Add ordinary tests and regression checks without asking.

First find what the project already enforces, and where. Recommend checks that
fit the project's stack and intent, including these:

- **Everything in the message:** a message never sends the user to a document
  for information.
- **No code comments:** no comments or docstrings in source code, except lines
  a tool needs. Use language parsers. Never reject documents.
- **Approved intent only:** the bundled hook requires a recorded T3 answer
  approving the exact staged intent change. A local acknowledgment alone
  cannot satisfy it. Git can skip local hooks. Follow
  [discovery](../discovery/SKILL.md#save-intent) to save intent.
- **Checked delivery:** only the exact version that was independently reviewed
  and tested is merged, onto the target it was checked against.

Tell the user what each would block, what it would miss and how it could be
bypassed. Instructions alone are guidance, so never call them enforcement.
During setup, build only the checks the user picks.

Connect each check to the action it should block and keep existing checks
working. Prove it in an isolated copy by trying that action with a violation
and with ordinary work.

If a check blocks legitimate work, propose fixing or removing it instead of
adding an exception.
