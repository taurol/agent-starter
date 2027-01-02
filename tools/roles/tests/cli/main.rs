mod intent;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"
[models]
opus = { provider = "claudeAgent", model = "claude-opus-5-6" }
astra = { provider = "codex", model = "gpt-6.3-astra" }
flash = { provider = "opencode", model = "opencode-go/deepseek-v4.1-flash", minimum_effort = "high" }
neon = { provider = "antigravity", model = "gemini-4-neon" }

[roles]
implementer = { model = "opus", effort = "medium" }
reviewer = { model = "astra", effort = "high" }
intent-reviewer = { model = "astra", effort = "high" }
verifier = { model = "flash", effort = "high" }
delivery = { model = "flash", effort = "high" }
researcher = { model = "neon", effort = "high" }
"#;

fn run(root: &Path, program: &str, args: &[&str]) -> Output {
    command(root, program, args).output().unwrap()
}

fn command(root: &Path, program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("T3CODE_HOME");
    command
}

fn repo(config: &str) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    assert!(run(root, "git", &["init", "-q"]).status.success());
    fs::create_dir(root.join(".agents")).unwrap();
    fs::write(root.join(".agents/roles.toml"), config).unwrap();
    repo
}

fn resolve(root: &Path, role: &str) -> Value {
    let out = run(root, env!("CARGO_BIN_EXE_roles"), &["resolve", role]);
    assert!(out.status.success(), "{role}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn rejected(root: &Path, args: &[&str]) -> String {
    refused(run(root, env!("CARGO_BIN_EXE_roles"), args), args)
}

fn refused(out: Output, args: &[&str]) -> String {
    assert!(!out.status.success(), "{args:?}: {out:?}");
    assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

const YES: &str = "Use these assignments";

struct T3 {
    home: tempfile::TempDir,
    thread: &'static str,
}

impl T3 {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("userdata")).unwrap();
        let t3 = Self {
            home,
            thread: "lead",
        };
        t3.database()
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE orchestration_v2_projection_turn_items (
                     thread_id TEXT NOT NULL, type TEXT NOT NULL,
                     status TEXT NOT NULL, payload_json TEXT NOT NULL)",
            )
            .unwrap();
        t3
    }

    fn database(&self) -> Connection {
        Connection::open(self.home.path().join("userdata/statev2.sqlite")).unwrap()
    }

    fn run(&self, root: &Path, args: &[&str]) -> Output {
        command(root, env!("CARGO_BIN_EXE_roles"), args)
            .env("T3CODE_HOME", self.home.path())
            .env("T3CODE_THREAD_ID", self.thread)
            .output()
            .unwrap()
    }

    fn propose(&self, root: &Path) -> String {
        let out = self.run(root, &["propose"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        text.strip_suffix('\n').unwrap().into()
    }

    fn record(&self, kind: &str, status: &str, payload: &Value) {
        self.database()
            .execute(
                "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1, ?2, ?3, ?4)",
                [self.thread, kind, status, &payload.to_string()],
            )
            .unwrap();
    }

    fn answer(&self, question: &str, answer: &str) {
        self.record(
            "user_input_request",
            "completed",
            &payload(question, answer),
        );
    }

    fn settle(&self, root: &Path) {
        let out = self.run(root, &["settle"]);
        assert!(out.status.success(), "{out:?}");
    }

    fn unsettled(&self, root: &Path, reason: &str) {
        let error = refused(self.run(root, &["settle"]), &["settle"]);
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

fn payload(question: &str, answer: &str) -> Value {
    json!({
        "requestId": "request",
        "questions": [{
            "id": "0",
            "question": question,
            "options": [
                {"label": YES, "description": "Save them"},
                {"label": "Change them", "description": "Say what to change"}
            ]
        }],
        "questionAnswer": {
            "requestId": "request",
            "questionTextById": {"0": question},
            "answers": {"0": answer},
            "attachmentsByQuestionId": {}
        }
    })
}

fn confirm(root: &Path) {
    let t3 = T3::new();
    t3.answer(&t3.propose(root), YES);
    t3.settle(root);
}

fn commit(root: &Path) {
    git(root, &["add", "-A"]);
    git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "start",
        ],
    );
}

#[test]
fn resolves_provider_specific_targets_from_a_subdirectory() {
    let repo = repo(CONFIG);
    let nested = repo.path().join("src/deep");
    fs::create_dir_all(&nested).unwrap();
    assert_eq!(
        accepted(&nested, &["validate"]),
        "6 roles have valid settings, T3 availability not checked\n"
    );

    confirm(&nested);

    let target = |provider: &str, model: &str, options: Value| {
        json!({
            "providerInstanceId": provider,
            "model": model,
            "options": options
        })
    };
    let opus = target("claudeAgent", "claude-opus-5-6", json!({"effort":"medium"}));
    let astra = target("codex", "gpt-6.3-astra", json!({"reasoningEffort":"high"}));
    let flash = target(
        "opencode",
        "opencode-go/deepseek-v4.1-flash",
        json!({"variant":"high"}),
    );
    let neon = target(
        "antigravity",
        "gemini-4-neon",
        json!({"thought_level":"high"}),
    );
    assert_eq!(resolve(&nested, "implementer"), opus);
    assert_eq!(resolve(&nested, "reviewer"), astra);
    assert_eq!(resolve(&nested, "intent-reviewer"), astra);
    assert_eq!(resolve(&nested, "verifier"), flash);
    assert_eq!(resolve(&nested, "delivery"), flash);
    assert_eq!(resolve(&nested, "researcher"), neon);
    rejected(&nested, &["resolve", "unassigned"]);
}

#[test]
fn invalid_roles_fail_validation_and_resolution() {
    for config in [
        CONFIG.replace(r#"model = "opus""#, r#"model = "unknown""#),
        CONFIG.replace(r#"effort = "medium""#, r#"effort = "unknown""#),
        CONFIG.replace("opus = {", r#"opus = { minimum_effort = "high","#),
    ] {
        let repo = repo(&config);
        rejected(repo.path(), &["validate"]);
        rejected(repo.path(), &["resolve", "implementer"]);
    }
}

#[test]
fn deepseek_never_drops_below_high_even_under_a_different_alias() {
    let config = CONFIG.replace(r#", minimum_effort = "high""#, "");
    let levels = |effort: &str| {
        config.replace(
            r#"model = "flash", effort = "high""#,
            &format!(r#"model = "flash", effort = "{effort}""#),
        )
    };
    for effort in ["low", "t3:default"] {
        let repo = repo(&levels(effort));
        rejected(repo.path(), &["validate"]);
        rejected(repo.path(), &["resolve", "delivery"]);
    }
    let repo = repo(&levels("max"));
    confirm(repo.path());
    assert_eq!(
        resolve(repo.path(), "delivery")["options"],
        json!({"variant":"max"})
    );
}

fn accepted(root: &Path, args: &[&str]) -> String {
    let out = run(root, env!("CARGO_BIN_EXE_roles"), args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = run(root, "git", args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn local_overrides_apply_until_reset() {
    let repo = repo(CONFIG);
    let root = repo.path();
    confirm(root);
    let project = resolve(root, "reviewer");
    accepted(
        root,
        &[
            "set",
            "reviewer",
            "codex_second",
            "new/model",
            "thinking=deep",
        ],
    );
    accepted(root, &["set", "delivery", "custom", "plain"]);
    confirm(root);
    assert_eq!(
        resolve(root, "reviewer"),
        json!({
            "providerInstanceId": "codex_second",
            "model": "new/model",
            "options": {"thinking": "deep"}
        })
    );
    assert_eq!(
        resolve(root, "delivery"),
        json!({"providerInstanceId": "custom", "model": "plain", "options": {}})
    );
    accepted(root, &["validate"]);
    let shown = accepted(root, &["show"]);
    for line in [
        "reviewer: codex_second new/model, thinking=deep (local)",
        "delivery: custom plain, no effort set (local)",
        "implementer: claudeAgent claude-opus-5-6, effort=medium (project)",
    ] {
        assert!(shown.lines().any(|shown| shown == line), "{shown}");
    }
    assert_eq!(shown.lines().count(), 6);

    accepted(root, &["reset", "reviewer"]);
    confirm(root);
    assert_eq!(resolve(root, "reviewer"), project);
    assert_eq!(resolve(root, "delivery")["model"], "plain");
    rejected(root, &["reset", "reviewer"]);
    accepted(root, &["reset"]);
    accepted(root, &["reset"]);
    assert!(!accepted(root, &["show"]).contains("(local)"));
}

#[test]
fn overrides_are_shared_by_worktrees_and_never_seen_by_git() {
    let repo = repo(CONFIG);
    let root = repo.path();
    commit(root);
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("linked");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    accepted(&linked, &["set", "verifier", "codex", "from-linked"]);
    confirm(&linked);
    assert_eq!(resolve(root, "verifier")["model"], "from-linked");
    accepted(root, &["set", "verifier", "codex", "from-main"]);
    confirm(root);
    assert_eq!(resolve(&linked, "verifier")["model"], "from-main");
    for checkout in [root, &linked] {
        assert_eq!(git(checkout, &["status", "--porcelain", "--ignored"]), "");
    }
}

#[test]
fn invalid_overrides_are_refused_and_change_nothing() {
    let repo = repo(CONFIG);
    let root = repo.path();
    accepted(root, &["set", "reviewer", "codex", "kept", "effort=high"]);
    confirm(root);
    for args in [
        &["set", "unassigned", "codex", "m"][..],
        &["set", "reviewer", "", "m"],
        &["set", "reviewer", "codex", ""],
        &["set", "reviewer", "co dex", "m"],
        &["set", "reviewer", "codex", "a\tb"],
        &["set", "reviewer", "codex", "m", "high"],
        &["set", "reviewer", "codex", "m", "=high"],
        &["set", "reviewer", "codex", "m", "effort="],
        &["set", "reviewer", "codex", "m", "effort=a=b"],
        &["set", "reviewer", "codex", "m", "effort=a b"],
        &["set", "reviewer", "x", "DeepSeek-v5"],
        &["set", "reviewer", "x", "DeepSeek-v5", "variant=medium"],
        &["set", "reviewer", "x"],
    ] {
        rejected(root, args);
        assert_eq!(resolve(root, "reviewer")["model"], "kept", "{args:?}");
    }
    for effort in ["variant=high", "variant=xhigh", "variant=max"] {
        accepted(root, &["set", "reviewer", "x", "DeepSeek-v5", effort]);
    }
}

#[test]
fn a_broken_local_file_is_never_ignored() {
    let repo = repo(CONFIG);
    let root = repo.path();
    fs::create_dir(root.join(".git/agents")).unwrap();
    for text in [
        "[",
        "[unassigned]\nprovider = \"codex\"\nmodel = \"m\"\n",
        "[reviewer]\nprovider = \"codex\"\n",
        "[reviewer]\nprovider = \"codex\"\nmodel = \"m\"\nextra = 1\n",
        "[reviewer]\nprovider = \"codex\"\nmodel = \"m\"\neffort = \"high\"\n",
        "[reviewer]\nprovider = \"x\"\nmodel = \"deepseek\"\n",
    ] {
        fs::write(root.join(".git/agents/roles.toml"), text).unwrap();
        for args in [&["validate"][..], &["show"], &["resolve", "implementer"]] {
            rejected(root, args);
        }
    }
    accepted(root, &["reset"]);
    accepted(root, &["validate"]);
}

#[test]
fn no_role_resolves_until_every_role_is_confirmed() {
    let repo = repo(CONFIG);
    let root = repo.path();
    accepted(root, &["set", "verifier", "codex", "old-override"]);
    for role in ["reviewer", "verifier"] {
        assert!(rejected(root, &["resolve", role]).contains("not confirmed"));
    }
    assert_eq!(
        accepted(root, &["show"]).matches("; not confirmed").count(),
        6
    );

    let t3 = T3::new();
    t3.unsettled(root, "nothing is proposed");
    let question = t3.propose(root);
    let name = root.file_name().unwrap().to_str().unwrap();
    assert!(question.starts_with(&format!("Use these role assignments in {name}?\n")));
    for line in [
        "- verifier: codex old-override, no effort set; fallback: none",
        "- implementer: claudeAgent claude-opus-5-6, effort=medium; fallback: none",
    ] {
        assert!(question.lines().any(|l| l == line), "{question}");
    }
    assert_eq!(question.matches("\n- ").count(), 6);
    assert!(rejected(root, &["resolve", "reviewer"]).contains("not confirmed"));

    t3.answer(&question, YES);
    t3.settle(root);
    drop(t3);
    assert_eq!(resolve(root, "verifier")["model"], "old-override");
    assert!(!accepted(root, &["show"]).contains("not confirmed"));
    let again = T3::new().run(root, &["propose"]);
    assert!(
        again.status.success() && again.stdout.is_empty(),
        "{again:?}"
    );
}

#[test]
fn only_the_exact_affirmative_answer_settles() {
    let repo = repo(CONFIG);
    let root = repo.path();
    let t3 = T3::new();
    let question = t3.propose(root);
    let missing = "no completed answer";
    t3.unsettled(root, missing);

    let good = payload(&question, YES);
    t3.record("user_input_request", "pending", &good);
    t3.record("user_input_request", "cancelled", &good);
    t3.record("assistant_message", "completed", &good);
    t3.answer(&question.replace("high", "low"), YES);
    t3.unsettled(root, missing);

    for (pointer, value) in [
        ("/questionAnswer/answers/0", json!("Change them")),
        ("/questionAnswer/answers/0", json!("use these assignments")),
        ("/questionAnswer/answers/0", json!([YES, "Change them"])),
        ("/questionAnswer/answers", json!({})),
        ("/questionAnswer", Value::Null),
        ("/questionAnswer/requestId", json!("other")),
        ("/questionAnswer/questionTextById/0", json!("other")),
        ("/questions/0/options/0/label", json!("Yes")),
    ] {
        let question = t3.propose(root);
        let mut bad = payload(&question, YES);
        *bad.pointer_mut(pointer).unwrap() = value;
        t3.record("user_input_request", "completed", &bad);
        t3.unsettled(root, "did not answer");
        t3.answer(&question, YES);
        t3.unsettled(root, "did not answer");
    }
    rejected(root, &["resolve", "reviewer"]);
    t3.answer(&t3.propose(root), YES);
    t3.settle(root);
}

#[test]
fn one_question_of_a_batch_can_carry_the_confirmation() {
    let repo = repo(CONFIG);
    let root = repo.path();
    let t3 = T3::new();
    let mut batch = payload(&t3.propose(root), YES);
    batch["questions"].as_array_mut().unwrap().insert(
        0,
        json!({"id": "1", "question": "Which checks?", "options": []}),
    );
    batch["questionAnswer"]["questionTextById"]["1"] = json!("Which checks?");
    batch["questionAnswer"]["answers"]["1"] = json!("None of them");
    t3.record("user_input_request", "completed", &batch);
    t3.settle(root);
    resolve(root, "reviewer");
}

#[test]
fn stale_foreign_and_unreadable_evidence_is_refused() {
    let repo = repo(CONFIG);
    let root = repo.path();
    let mut t3 = T3::new();
    let superseded = t3.propose(root);
    t3.answer(&superseded, YES);
    let question = t3.propose(root);
    assert_ne!(superseded, question);
    t3.unsettled(root, "no completed answer");

    t3.thread = "other";
    t3.answer(&question, YES);
    t3.unsettled(root, "another thread");
    t3.thread = "lead";
    t3.unsettled(root, "no completed answer");

    t3.answer(&question, YES);
    accepted(root, &["set", "reviewer", "codex", "changed"]);
    t3.unsettled(root, "changed after the proposal");
    accepted(root, &["reset", "reviewer"]);

    for args in [["propose"], ["settle"]] {
        assert!(rejected(root, &args).contains("T3CODE_THREAD_ID"));
    }
    let database = t3.home.path().join("userdata/statev2.sqlite");
    let moved = t3.home.path().join("moved");
    fs::rename(&database, &moved).unwrap();
    t3.unsettled(root, "cannot read T3 answers");
    assert!(!database.exists());
    rejected(root, &["resolve", "reviewer"]);
    fs::rename(&moved, &database).unwrap();
    t3.settle(root);
}

#[test]
fn a_change_reopens_only_the_affected_role() {
    let repo = repo(CONFIG);
    let root = repo.path();
    confirm(root);
    accepted(root, &["set", "reviewer", "codex", "new"]);
    assert!(rejected(root, &["resolve", "reviewer"]).contains("changed"));
    resolve(root, "implementer");
    let t3 = T3::new();
    let question = t3.propose(root);
    assert!(question.contains("- reviewer: codex new, "), "{question}");
    assert_eq!(question.matches("\n- ").count(), 1);
    t3.answer(&question, "Change them");
    t3.unsettled(root, "did not answer");
    resolve(root, "implementer");
    accepted(root, &["reset", "reviewer"]);
    resolve(root, "reviewer");

    let config = CONFIG.replace(
        r#"model = "neon", effort = "high""#,
        r#"model = "neon", effort = "low""#,
    ) + "writer = { model = \"opus\", effort = \"low\" }\n";
    fs::write(root.join(".agents/roles.toml"), config).unwrap();
    assert!(rejected(root, &["resolve", "researcher"]).contains("changed"));
    assert!(rejected(root, &["resolve", "writer"]).contains("not confirmed"));
    resolve(root, "reviewer");
    confirm(root);
    resolve(root, "writer");
    resolve(root, "researcher");
}

#[test]
fn fallbacks_need_confirmation_and_an_explicit_reason() {
    let repo = repo(CONFIG);
    let root = repo.path();
    let fallback = ["resolve", "reviewer", "--fallback", "quota-exhausted"];
    confirm(root);
    let primary = resolve(root, "reviewer");
    assert!(rejected(root, &fallback).contains("no confirmed fallback"));

    accepted(
        root,
        &[
            "set-fallback",
            "reviewer",
            "claudeAgent",
            "claude-opus-5-6",
            "effort=high",
        ],
    );
    for args in [&fallback[..], &["resolve", "reviewer"]] {
        assert!(rejected(root, args).contains("changed"));
    }
    let t3 = T3::new();
    let question = t3.propose(root);
    assert!(
        question.contains("; fallback: claudeAgent claude-opus-5-6, effort=high\n"),
        "{question}"
    );
    t3.answer(&question, YES);
    t3.settle(root);
    assert_eq!(resolve(root, "reviewer"), primary);
    let target: Value = serde_json::from_str(&accepted(root, &fallback)).unwrap();
    assert_eq!(
        target,
        json!({
            "providerInstanceId": "claudeAgent",
            "model": "claude-opus-5-6",
            "options": {"effort": "high"}
        })
    );
    for args in [
        &["resolve", "reviewer", "--fallback"][..],
        &["resolve", "reviewer", "--fallback", "review-failed"],
        &["resolve", "implementer", "--fallback", "quota-exhausted"],
        &[
            "set-fallback",
            "reviewer",
            "codex",
            "gpt-6.3-astra",
            "reasoningEffort=low",
        ],
        &["set", "reviewer", "claudeAgent", "claude-opus-5-6"],
        &["set-fallback", "reviewer", "x", "deepseek", "variant=low"],
        &["set-fallback", "reviewer", "x", "m", "high"],
        &["set-fallback", "unassigned", "x", "m"],
        &["clear-fallback", "implementer"],
    ] {
        rejected(root, args);
    }
    assert_eq!(accepted(root, &fallback).trim(), target.to_string());

    accepted(root, &["clear-fallback", "reviewer"]);
    rejected(root, &["resolve", "reviewer"]);
    confirm(root);
    assert_eq!(resolve(root, "reviewer"), primary);
    rejected(root, &fallback);
}

#[test]
fn a_project_change_cannot_make_the_fallback_equal_the_primary() {
    let repo = repo(CONFIG);
    let root = repo.path();
    accepted(
        root,
        &["set-fallback", "delivery", "codex", "gpt-6.3-astra"],
    );
    confirm(root);
    let config = CONFIG.replace(
        r#"delivery = { model = "flash""#,
        r#"delivery = { model = "astra""#,
    );
    fs::write(root.join(".agents/roles.toml"), config).unwrap();
    assert!(rejected(root, &["validate"]).contains("delivery"));
    refused(T3::new().run(root, &["propose"]), &["propose"]);
    rejected(root, &["resolve", "delivery"]);
    resolve(root, "reviewer");
    accepted(root, &["clear-fallback"]);
    accepted(root, &["validate"]);
}

#[test]
fn worktrees_share_confirmations_and_clones_do_not() {
    let repo = repo(CONFIG);
    let root = repo.path();
    commit(root);
    confirm(root);
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("linked");
    let clone = other.path().join("clone");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    git(root, &["clone", "-q", ".", clone.to_str().unwrap()]);
    assert_eq!(resolve(&linked, "reviewer"), resolve(root, "reviewer"));
    assert!(rejected(&clone, &["resolve", "reviewer"]).contains("not confirmed"));
    accepted(&linked, &["set", "reviewer", "codex", "new"]);
    let t3 = T3::new();
    let question = t3.propose(&linked);
    let name = root.file_name().unwrap().to_str().unwrap();
    assert!(question.contains(name), "{question}");
    t3.answer(&question, YES);
    t3.settle(root);
    assert_eq!(resolve(&linked, "reviewer")["model"], "new");
    for checkout in [root, &linked] {
        assert_eq!(git(checkout, &["status", "--porcelain", "--ignored"]), "");
    }
}

#[test]
fn choices_for_a_role_of_another_worktree_block_nothing_here() {
    let repo = repo(CONFIG);
    let root = repo.path();
    commit(root);
    confirm(root);
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("linked");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    let config = CONFIG.to_owned() + "writer = { model = \"opus\", effort = \"low\" }\n";
    fs::write(linked.join(".agents/roles.toml"), config).unwrap();
    let reviewer = resolve(root, "reviewer");
    let unaffected = || {
        assert_eq!(resolve(root, "reviewer"), reviewer);
        assert!(accepted(root, &["validate"]).starts_with("6 roles"));
        assert!(!accepted(root, &["show"]).contains("writer"));
        assert!(rejected(root, &["resolve", "writer"]).contains("unknown role"));
        let out = T3::new().run(root, &["propose"]);
        assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
    };

    for args in [
        &["set-fallback", "writer", "codex", "backup"][..],
        &["set", "writer", "codex", "local"],
    ] {
        accepted(&linked, args);
        unaffected();
        assert!(rejected(&linked, &["resolve", "writer"]).contains("run roles propose"));
        confirm(&linked);
        unaffected();
    }

    accepted(root, &["set", "reviewer", "codex", "new"]);
    let t3 = T3::new();
    let question = t3.propose(root);
    assert!(question.contains("- reviewer: codex new, "), "{question}");
    assert_eq!(question.matches("\n- ").count(), 1);
    t3.answer(&question, YES);
    t3.settle(root);
    assert_eq!(resolve(&linked, "writer")["model"], "local");
    let fallback = ["resolve", "writer", "--fallback", "quota-exhausted"];
    assert!(accepted(&linked, &fallback).contains("backup"));

    for file in ["roles.toml", "fallbacks.toml"] {
        let path = root.join(".git/agents").join(file);
        let text = fs::read_to_string(&path).unwrap();
        let typo = "[unassigned]\nprovider = \"codex\"\nmodel = \"m\"\n";
        fs::write(&path, format!("{text}\n{typo}")).unwrap();
        for args in [&["validate"][..], &["show"], &["resolve", "reviewer"]] {
            assert!(rejected(root, args).contains("unassigned"));
        }
        fs::write(&path, text).unwrap();
    }
    resolve(root, "reviewer");
}

#[test]
fn a_confirmed_hand_written_choice_blocks_no_branch_without_its_role() {
    let repo = repo(CONFIG);
    let root = repo.path();
    let config = CONFIG.to_owned() + "writer = { model = \"opus\", effort = \"low\" }\n";
    fs::write(root.join(".agents/roles.toml"), &config).unwrap();
    fs::create_dir(root.join(".git/agents")).unwrap();
    let text = "[writer]\nprovider = \"codex\"\nmodel = \"m\"\n";
    fs::write(root.join(".git/agents/roles.toml"), text).unwrap();
    confirm(root);
    fs::write(root.join(".agents/roles.toml"), CONFIG).unwrap();
    resolve(root, "reviewer");
    fs::write(root.join(".agents/roles.toml"), config).unwrap();
    assert_eq!(resolve(root, "writer")["model"], "m");
}

#[test]
fn broken_confirmations_are_never_ignored() {
    let repo = repo(CONFIG);
    let root = repo.path();
    confirm(root);
    let settled = root.join(".git/agents/settled.toml");
    fs::write(&settled, "[reviewer]\nmodel = \"m\"\n").unwrap();
    assert!(rejected(root, &["resolve", "reviewer"]).contains("Delete this file"));
    fs::remove_file(settled).unwrap();
    rejected(root, &["resolve", "reviewer"]);
    confirm(root);
    resolve(root, "reviewer");
}
