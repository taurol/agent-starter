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
    Command::new(program)
        .args(args)
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap()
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

fn rejected(root: &Path, args: &[&str]) {
    let out = run(root, env!("CARGO_BIN_EXE_roles"), args);
    assert!(!out.status.success(), "{args:?}: {out:?}");
    assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{out:?}");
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
    assert_eq!(resolve(root, "verifier")["model"], "from-linked");
    accepted(root, &["set", "verifier", "codex", "from-main"]);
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
