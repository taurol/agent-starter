mod t3;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const DOC: &str = "# Vision\n\n## Purpose\nWrite.\n\n## Desired outcome\nStay organized.\n\n## Non-goals\nNone.\n";

fn run(root: &Path, cmd: &str, args: &[&str], input: &str) -> Output {
    let top = root
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(root);
    let mut child = Command::new(cmd)
        .current_dir(root)
        .env("T3CODE_HOME", top.join(".git/t3"))
        .env("T3CODE_THREAD_ID", t3::THREAD)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_GLOBAL", root.join("empty-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_empty() {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = run(root, "git", args, "");
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    initialize(dir.path());
    dir
}

fn initialize(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.org"]);
    let chat = chat(root);
    chat.answer("Shall we start?");
}

fn chat(root: &Path) -> t3::Chat {
    t3::Chat::open(&root.join(".git/t3"))
}

fn apply(root: &Path, base: &str, ops: &[&str], stdin: &str) -> Output {
    let mut args = vec!["--base", base, "-m", "change direction"];
    args.extend_from_slice(ops);
    run(root, env!("CARGO_BIN_EXE_intent"), &args, stdin)
}

fn propose(root: &Path, ops: &[&str], stdin: &str) -> String {
    let mut args = vec!["propose"];
    args.extend_from_slice(ops);
    let status = git(root, &["status", "--porcelain"]);
    let out = run(root, env!("CARGO_BIN_EXE_intent"), &args, stdin);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(git(root, &["status", "--porcelain"]), status);
    String::from_utf8(out.stdout).unwrap()
}

fn apply_approved(root: &Path, base: &str, ops: &[&str], stdin: &str) -> Output {
    let top = git(root, &["rev-parse", "--show-toplevel"]);
    chat(Path::new(&top)).answer(&propose(root, ops, stdin));
    apply(root, base, ops, stdin)
}

fn context(root: &Path, name: &str) -> Output {
    run(root, env!("CARGO_BIN_EXE_intent"), &["context", name], "")
}

#[test]
fn context_reads_only_project_target_and_direct_neighbors_once() {
    let dir = repository();
    let root = dir.path();
    let subdir = root.join("intent/notes");
    fs::create_dir_all(&subdir).unwrap();
    for (path, purpose) in [
        ("INTENT.md", "Write offline."),
        (
            "intent/notes/sharing.md",
            "Share notes. [Find](search.md#purpose) [Tag](../tags.md)\n\n[unused]: ../themes.md",
        ),
        ("intent/notes/search.md", "Find drafts. [Share](sharing.md)"),
        ("intent/tags.md", "Label topics. [Sort](folders.md)"),
        (
            "intent/archive.md",
            "Restore notebooks. [Shared][goal]\n\n[goal]: notes/sharing.md",
        ),
        ("intent/folders.md", "Show folders."),
        ("intent/themes.md", "Choose colors."),
    ] {
        fs::write(root.join(path), DOC.replace("Write.", purpose)).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial intents"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    let out = context(&subdir, "notes/sharing");
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().next().unwrap(), format!("base {base}"));
    assert!(text.contains("intent/notes/sharing.md"));
    for phrase in [
        "Write offline.",
        "Share notes.",
        "Find drafts.",
        "Label topics.",
        "Restore notebooks.",
    ] {
        assert_eq!(text.matches(phrase).count(), 1, "{text}");
    }
    assert!(!text.contains("Show folders.") && !text.contains("Choose colors."));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn context_allows_new_features_but_rejects_invalid_targets() {
    let dir = repository();
    let root = dir.path();
    assert!(context(root, "project").status.success());
    assert!(
        apply_approved(root, "unborn", &["create", "project", "-"], DOC)
            .status
            .success()
    );
    let out = context(root, "new/feature");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("Stay organized.")
            && text.contains("intent/new/feature.md")
            && text.contains("(missing)")
    );
    assert!(!context(root, "../outside").status.success());
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn context_warns_about_uncommitted_intent_and_preserves_it() {
    let dir = repository();
    let root = dir.path();
    let out = apply_approved(root, "unborn", &["create", "project", "-"], DOC);
    assert!(out.status.success(), "{out:?}");
    let changed = DOC.replace("Stay organized.", "Find notes.");
    fs::write(root.join("INTENT.md"), &changed).unwrap();
    let out = context(root, "project");
    assert!(out.status.success(), "{out:?}");
    assert!(!out.stderr.is_empty());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("Find notes.")
    );
    assert_eq!(fs::read_to_string(root.join("INTENT.md")).unwrap(), changed);
}

#[test]
fn context_reports_validation_errors_without_hiding_available_intent() {
    let dir = repository();
    let root = dir.path();
    fs::write(root.join("INTENT.md"), DOC).unwrap();
    fs::create_dir(root.join("intent")).unwrap();
    fs::write(
        root.join("intent/broken.md"),
        DOC.replace("Write.", "[Missing](missing.md)"),
    )
    .unwrap();
    let out = context(root, "project");
    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Stay organized."));
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing.md"));
}

#[test]
fn one_decision_one_commit_preserving_other_work() {
    let dir = repository();
    let root = dir.path();
    fs::write(root.join("code"), "staged").unwrap();
    git(root, &["add", "code"]);
    fs::write(root.join("code"), "more changes").unwrap();
    let subdir = root.join("drafts");
    fs::create_dir(&subdir).unwrap();
    fs::write(subdir.join("new.md"), DOC).unwrap();
    let linked = DOC.replace("Write.", "Try [searching](intent/notes/search.md).");
    let out = apply_approved(
        &subdir,
        "unborn",
        &[
            "create",
            "project",
            "-",
            "create",
            "feature",
            "notes/search",
            "new.md",
        ],
        &linked,
    );
    assert!(out.status.success(), "{out:?}");
    let base = git(root, &["rev-parse", "HEAD"]);
    let report = String::from_utf8(out.stdout).unwrap();
    assert!(report.contains(&base) && report.contains("intent-gaps"));
    assert_eq!(
        git(root, &["ls-tree", "--name-only", "-r", "HEAD"]),
        "INTENT.md\nintent/notes/search.md"
    );
    let state = run(root, env!("CARGO_BIN_EXE_intent"), &["validate"], "");
    assert!(state.status.success());
    assert!(String::from_utf8(state.stdout).unwrap().contains(&base));

    assert!(
        !apply(root, &base, &["remove", "notes/search"], "")
            .status
            .success()
    );
    let out = apply(root, &base, &["move", "notes/search", "searching"], "");
    assert!(out.status.success(), "{out:?}");
    assert!(git(root, &["show", "HEAD:INTENT.md"]).contains("(intent/searching.md)"));

    let current = git(root, &["rev-parse", "HEAD"]);
    let ops = ["remove", "searching", "update", "project", "-"];
    assert!(!apply(root, &base, &ops, DOC).status.success());
    let out = apply_approved(root, &current, &ops, DOC);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(git(root, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(
        git(root, &["ls-tree", "--name-only", "-r", "HEAD"]),
        "INTENT.md"
    );
    assert_eq!(git(root, &["show", ":code"]), "staged");
    assert_eq!(
        fs::read_to_string(root.join("code")).unwrap(),
        "more changes"
    );
    assert_eq!(fs::read_to_string(subdir.join("new.md")).unwrap(), DOC);
}

#[test]
fn invalid_operations_cannot_change_the_checkout() {
    let dir = repository();
    let root = dir.path();
    assert!(
        apply_approved(root, "unborn", &["create", "project", "-"], DOC)
            .status
            .success()
    );
    let base = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("draft"), DOC).unwrap();
    for ops in [
        &["create", "../outside", "draft"][..],
        &["create", "project", "draft"],
        &["update", "missing", "draft"],
        &["update", "project", "draft"],
        &["create", "a", "draft", "remove", "a"],
        &["create", "a", "draft", "create", "b", "-"],
    ] {
        assert!(!apply(root, &base, ops, "").status.success(), "{ops:?}");
    }
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "?? draft");
}

#[cfg(unix)]
#[test]
fn rejected_commit_restores_index_and_intent_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = repository();
    let root = dir.path();
    assert!(
        apply_approved(root, "unborn", &["create", "project", "-"], DOC)
            .status
            .success()
    );
    let base = git(root, &["rev-parse", "HEAD"]);
    let hook = root.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("draft"), DOC).unwrap();
    git(root, &["add", "draft"]);
    let out = apply_approved(
        root,
        &base,
        &["create", "test", "draft", "update", "project", "-"],
        &DOC.replace("Write.", "Read."),
    );
    assert!(!out.status.success());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "A  draft");
    assert_eq!(fs::read_to_string(root.join("INTENT.md")).unwrap(), DOC);
    assert!(!root.join("intent/test.md").exists());
}

#[test]
fn staged_unstaged_and_untracked_intent_cannot_be_overwritten() {
    let dir = repository();
    let root = dir.path();
    let project = root.join("INTENT.md");
    let update = ["update", "project", "-"];
    let changed = DOC.replace("Write.", "Read.");
    let refused_dirty = |base: &str, text: &str| {
        chat(root).answer(&expected(root, &[("Replace `INTENT.md` with:", text)]));
        let out = apply(root, base, &update, text);
        assert!(!out.status.success());
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("not approved"),
            "{out:?}"
        );
        let out = run(
            root,
            env!("CARGO_BIN_EXE_intent"),
            &["propose", "update", "project", "-"],
            text,
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    };
    fs::write(&project, DOC).unwrap();
    refused_dirty("unborn", &changed);
    assert_eq!(fs::read_to_string(&project).unwrap(), DOC);
    git(root, &["add", "INTENT.md"]);
    git(root, &["commit", "-qm", "project"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    fs::write(&project, &changed).unwrap();
    refused_dirty(&base, DOC);
    assert_eq!(fs::read_to_string(&project).unwrap(), changed);
    git(root, &["add", "INTENT.md"]);
    fs::write(&project, DOC).unwrap();
    refused_dirty(&base, &changed);
    assert_eq!(fs::read_to_string(&project).unwrap(), DOC);
    assert_eq!(git(root, &["show", ":INTENT.md"]), changed.trim_end());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
}

#[test]
fn ignored_feature_rolls_back_partial_add() {
    let dir = repository();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "intent/ignored.md\n").unwrap();
    git(root, &["add", ".gitignore"]);
    let ops = ["create", "project", "-", "create", "ignored", "draft"];
    fs::write(root.join("draft"), DOC).unwrap();
    let out = apply_approved(root, "unborn", &ops, DOC);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ignored"));
    assert_eq!(git(root, &["ls-files"]), ".gitignore");
    assert!(!root.join("INTENT.md").exists());
    assert!(!root.join("intent/ignored.md").exists());
}

#[test]
fn busy_worktree_rejects_mutations() {
    let dir = repository();
    let root = dir.path();
    let lock = fs::File::create(root.join(".git/intent.lock")).unwrap();
    lock.lock().unwrap();
    let ops = ["create", "project", "-"];
    let out = apply_approved(root, "unborn", &ops, DOC);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("lock"));
    assert!(!root.join("INTENT.md").exists());
    drop(lock);
    assert!(apply(root, "unborn", &ops, DOC).status.success());
}

#[cfg(unix)]
#[test]
fn intent_cannot_write_through_symlink() {
    let dir = repository();
    let root = dir.path();
    fs::create_dir(root.join("intent")).unwrap();
    std::os::unix::fs::symlink(root, root.join("intent/linked")).unwrap();
    fs::write(root.join("draft"), DOC).unwrap();
    let ops = ["create", "project", "-", "create", "linked/escape", "draft"];
    let out = apply(root, "unborn", &ops, DOC);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("symlink"));
    assert!(!root.join("escape.md").exists());
}

#[cfg(unix)]
#[test]
fn post_commit_head_change_cannot_redirect_review() {
    use std::os::unix::fs::PermissionsExt;

    let dir = repository();
    let root = dir.path();
    let hook = root.join(".git/hooks/post-commit");
    fs::write(
        &hook,
        r#"#!/bin/sh
new=$(git commit-tree HEAD^{tree} -p HEAD -m unrelated)
git update-ref HEAD "$new" HEAD
"#,
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let out = apply_approved(root, "unborn", &["create", "project", "-"], DOC);
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("already committed"));
    assert_eq!(git(root, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(root.join("INTENT.md")).unwrap(), DOC);
}

const NEW: &str = "Readers see what writers share, but never their drafts.";

fn shown(root: &Path, purpose: &str) -> String {
    let document = DOC.replace("Write.", purpose);
    propose(root, &["update", "project", "-"], &document)
}

fn header(root: &Path) -> String {
    let top = root.canonicalize().unwrap();
    let name = top.file_name().unwrap().to_str().unwrap();
    let docs: BTreeMap<_, _> = ["INTENT.md"]
        .into_iter()
        .filter_map(|path| Some((path, fs::read_to_string(top.join(path)).ok()?)))
        .collect();
    let changed = run(
        root,
        "git",
        &["rev-list", "-1", "HEAD", "--", "INTENT.md", "intent"],
        "",
    );
    let changed = String::from_utf8(changed.stdout).unwrap();
    let context = format!(
        "{top:?} {:?} {:?} {docs:?}",
        top.join(".git"),
        changed.trim_end()
    );
    let out = run(root, "git", &["hash-object", "--stdin"], &context);
    let id = String::from_utf8(out.stdout).unwrap();
    format!(
        "Save exactly these intent changes to `{name}` (at `{}`)?",
        &id[..12]
    )
}

fn expected(root: &Path, documents: &[(&str, &str)]) -> String {
    let documents: String = documents
        .iter()
        .map(|(label, text)| format!("{label}\n\n```markdown\n{}\n```\n\n", text.trim_end()))
        .collect();
    format!(
        "{}\n\n{documents}Reply Yes to approve all of them.\n",
        header(root)
    )
}

fn vision() -> (tempfile::TempDir, String) {
    let dir = repository();
    let out = apply_approved(dir.path(), "unborn", &["create", "project", "-"], DOC);
    assert!(out.status.success(), "{out:?}");
    let base = git(dir.path(), &["rev-parse", "HEAD"]);
    (dir, base)
}

fn save(root: &Path, purpose: &str) -> Result<(), String> {
    let base = git(root, &["rev-parse", "HEAD"]);
    let document = DOC.replace("Write.", purpose);
    let out = apply(root, &base, &["update", "project", "-"], &document);
    let saved = git(root, &["rev-parse", "HEAD"]) != base;
    assert_eq!(out.status.success(), saved, "{out:?}");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    if saved {
        return Ok(());
    }
    Err(String::from_utf8(out.stderr).unwrap())
}

#[test]
fn a_sentence_must_be_shown_and_then_answered() {
    let (dir, _) = vision();
    let root = dir.path();
    let error = save(root, NEW).unwrap_err();
    assert!(
        error.contains("not approved this change") && error.contains("wait for the user's"),
        "{error}"
    );

    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW)]);
    save(root, NEW).unwrap_err();
    chat.delegated_task_notice();
    save(root, NEW).unwrap_err();
    chat.user("Good.");
    save(root, NEW).unwrap();
}

#[test]
fn only_a_plain_approval_counts() {
    for reply in [
        "No, reject that change.",
        "No",
        "Yes?",
        "Is that good?",
        "Yes, but drop the second half.",
        "Yes if it is short.",
        "Yes and no.",
        "Yes, approved the first part only.",
        "Yes...",
        "Not approved.",
        "I approve of nothing here.",
        "Approved\n\nActually, no.",
        "> Yes",
        "Yesterday",
        "Thanks.",
        "",
    ] {
        let (dir, _) = vision();
        let root = dir.path();
        let chat = chat(root);
        chat.run("completed", &[&shown(root, NEW)]);
        chat.user(reply);
        let error = save(dir.path(), NEW).unwrap_err();
        assert!(error.contains("not an approval"), "{reply}: {error}");
    }
    for reply in [
        "Yes",
        "yes.",
        "YES!",
        " Approved.\n",
        "I approve",
        "approve",
        "Good.",
        "ok",
    ] {
        let (dir, _) = vision();
        let root = dir.path();
        let chat = chat(root);
        chat.run("completed", &[&shown(root, NEW)]);
        chat.user(reply);
        assert!(save(dir.path(), NEW).is_ok(), "{reply}");
    }
}

#[test]
fn an_approval_with_an_attachment_or_from_an_agent_does_not_count() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW)]);
    chat.agent_message("Yes");
    save(root, NEW).unwrap_err();
    chat.scheduled("Yes");
    save(root, NEW).unwrap_err();
    chat.user_with_attachment("Yes");
    save(root, NEW).unwrap_err();
}

#[test]
fn wording_must_be_shown_again_after_any_other_reply() {
    for reply in ["No, reject that change.", "What about folders?", "Yes"] {
        let (dir, _) = vision();
        let root = dir.path();
        let chat = chat(root);
        chat.run("completed", &[&shown(root, NEW)]);
        chat.user(reply);
        chat.user("Yes");
        let error = save(root, NEW).unwrap_err();
        assert!(error.contains("Nothing was shown"), "{error}");
        chat.run("completed", &["Shall I fix the build?"]);
        chat.user("Yes");
        let error = save(root, NEW).unwrap_err();
        assert!(error.contains("not the exact proposal"), "{error}");
        chat.answer(&shown(root, NEW));
        save(root, NEW).unwrap();
    }
}

#[test]
fn a_later_reply_revokes_an_approval() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.answer(&shown(root, NEW));
    chat.user("Wait, no.");
    save(root, NEW).unwrap_err();
}

#[test]
fn an_approval_lasts_while_only_agents_write() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.answer(&shown(root, NEW));
    chat.delegated_task_notice();
    chat.run("completed", &["Saving it now."]);
    save(root, NEW).unwrap();
}

#[test]
fn an_approval_covers_only_the_last_message_shown() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW)]);
    chat.delegated_task_notice();
    chat.run("completed", &["Shall I fix the build?"]);
    chat.user("Yes");
    save(root, NEW).unwrap_err();

    let run = chat.run("completed", &[]);
    chat.send_to_user(&run, &shown(root, NEW), &t3::delivered(&shown(root, NEW)));
    chat.assistant(&run, "Shall I fix the build?", None);
    chat.user("Yes");
    save(root, NEW).unwrap_err();

    chat.run("completed", &[&shown(root, NEW)]);
    let run = chat.run("completed", &[]);
    chat.send_to_user(&run, "Shall I?", &t3::delivered("Shall I?"));
    chat.user("Yes");
    save(root, NEW).unwrap_err();
}

#[test]
fn text_the_user_does_not_see_as_an_answer_does_not_replace_the_proposal() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW)]);
    let run = chat.run("completed", &[]);
    chat.assistant(&run, "Rejected draft.", None);
    chat.stop_hook_notice(&run);
    chat.run("running", &["Between tool calls."]);
    chat.delegated_task_notice();
    chat.user("Yes");
    save(root, NEW).unwrap();
}

#[test]
fn approvals_of_separate_messages_do_not_add_up() {
    let (dir, base) = vision();
    let root = dir.path();
    fs::write(root.join(".git/feature"), DOC).unwrap();
    let project = DOC.replace("Write.", NEW);
    let feature = ["create", "searching", ".git/feature"];
    let both = [&["update", "project", "-"][..], &feature].concat();
    let chat = chat(root);
    chat.answer(&shown(root, NEW));
    chat.answer(&propose(root, &feature, ""));
    let out = apply(root, &base, &both, &project);
    assert!(!out.status.success(), "{out:?}");
    chat.answer(&propose(root, &both, &project));
    assert!(!apply(root, &base, &feature, "").status.success());
    save(root, NEW).unwrap_err();
    let out = apply(root, &base, &both, &project);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn text_between_tool_calls_or_in_an_unfinished_run_is_not_shown() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW), "Done."]);
    chat.user("Good.");
    save(root, NEW).unwrap_err();
    for status in ["running", "interrupted", "failed"] {
        chat.run(status, &[&shown(root, NEW)]);
        chat.user("Good.");
        save(root, NEW).unwrap_err();
    }
}

#[test]
fn a_final_message_counts_when_new_input_continues_its_run() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    let run = chat.run("completed", &[]);
    chat.assistant(&run, &shown(root, NEW), Some("final_answer"));
    save(root, NEW).unwrap_err();
    chat.user("Good.");
    chat.assistant(&run, "The review is back.", None);
    save(root, NEW).unwrap();
}

#[test]
fn a_message_rejected_by_a_stop_hook_is_not_final() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    let run = chat.run("completed", &[]);
    chat.assistant(&run, &shown(root, NEW), Some("final_answer"));
    chat.stop_hook_notice(&run);
    chat.user("Good.");
    save(root, NEW).unwrap_err();
    chat.assistant(&run, "Rewritten.", None);
    chat.user("Good.");
    save(root, NEW).unwrap_err();

    let run = chat.run(
        "completed",
        &[&shown(root, "Between tool calls."), &shown(root, NEW)],
    );
    chat.stop_hook_notice(&run);
    chat.user("Good.");
    save(root, NEW).unwrap_err();
    save(root, "Between tool calls.").unwrap_err();
}

#[test]
fn a_reply_sent_while_the_message_was_being_written_does_not_count() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    chat.run("completed", &[&shown(root, NEW)]);
    chat.user("Yes.");
    chat.finish_last_assistant_message_late();
    let error = save(root, NEW).unwrap_err();
    assert!(
        error.contains("before the latest message was complete"),
        "{error}"
    );
}

#[test]
fn send_to_user_counts_only_when_it_was_delivered() {
    let (dir, _) = vision();
    let root = dir.path();
    let chat = chat(root);
    let run = chat.run("completed", &["Done."]);
    chat.send_to_user(&run, &shown(root, NEW), "PreToolUse hook error: refused");
    chat.user("Good.");
    save(root, NEW).unwrap_err();
    let delivered = t3::delivered(&shown(root, NEW));
    chat.send_to_user(&run, &shown(root, NEW), &delivered);
    save(root, NEW).unwrap_err();
    chat.user("Good.");
    save(root, NEW).unwrap();

    let lines = r#"Drafts "sync" at C:\\notes."#;
    chat.send_to_user(
        &run,
        &shown(root, lines),
        &t3::delivered(&shown(root, lines)),
    );
    chat.user("Good.");
    save(root, lines).unwrap();
}

#[test]
fn a_proposal_shows_every_change_by_path() {
    let (dir, base) = vision();
    let root = dir.path();
    let link = DOC.replace("Write.", "[Old](intent/old.md) and [far](intent/far.md)");
    let files = [
        "update", "project", "-", "create", "old", ".git/doc", "create", "far", ".git/doc",
    ];
    fs::write(root.join(".git/doc"), DOC).unwrap();
    let out = apply_approved(root, &base, &files, &link);
    assert!(out.status.success(), "{out:?}");

    let fenced = DOC.replace("Write.", "Write:\n\n````\n```\n````");
    let ops = [
        "remove", "old", "move", "far", "near", "create", "new", "-", "update", "project",
        ".git/doc",
    ];
    let shown = propose(root, &ops, &fenced);
    assert_eq!(
        shown,
        format!(
            "{}\n\n\
             Replace `INTENT.md` with:\n\n```markdown\n{}\n```\n\n\
             Create `intent/new.md`:\n\n`````markdown\n{}\n`````\n\n\
             Delete `intent/old.md`\n\n\
             Move `intent/far.md` to `intent/near.md`, updating links to it\n\n\
             Reply Yes to approve all of them.\n",
            shown.lines().next().unwrap(),
            DOC.trim_end(),
            fenced.trim_end()
        )
    );
    let base = git(root, &["rev-parse", "HEAD"]);
    chat(root).answer(&shown);
    let partial = ["remove", "old", "update", "project", ".git/doc"];
    assert!(!apply(root, &base, &partial, "").status.success());
    let out = apply(root, &base, &ops, &fenced);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(root.join("INTENT.md")).unwrap(), DOC);
    assert_eq!(
        fs::read_to_string(root.join("intent/new.md")).unwrap(),
        fenced
    );
}

#[test]
fn an_approval_covers_only_the_exact_document() {
    const PLAN: &str = "# Reports\n\n## Purpose\nMake reporting easy.\n\n## Desired outcome\nExport locally.\n\nWork offline.\n\n## Non-goals\nPublish reports.\n";
    let swap = |a: &str, b: &str| PLAN.replace(a, "\0").replace(b, a).replace('\0', b);
    let changed = [
        swap("Export locally.", "Publish reports."),
        swap("Work offline.", "Publish reports."),
        swap("Make reporting easy.", "Export locally."),
        swap("Make reporting easy.", "Publish reports."),
        swap("Export locally.", "Work offline."),
        PLAN.replace("Work offline.", "Use cloud."),
        PLAN.replace("Work offline.", "Work offline.\n\nPublish reports."),
        PLAN.replace("Work offline.", "Work offline.\n\nWork offline."),
        PLAN.replace("\n\nWork offline.", ""),
        PLAN.replace("Publish reports.", "None"),
        PLAN.replace("Work offline.", "- Work offline."),
        PLAN.replace("Work offline.", "Work offline. <!-- Sell data. -->"),
        PLAN.replace("Work offline.", "[Work offline.](https://a.example)"),
        PLAN.replace("# Reports", "# Exports"),
    ];
    let dir = repository();
    let root = dir.path();
    let create = ["create", "project", "-"];
    let chat = chat(root);
    chat.answer(&propose(root, &create, PLAN));
    for text in &changed {
        let out = apply(root, "unborn", &create, text);
        assert!(!out.status.success(), "{text}");
        assert!(!root.join("INTENT.md").exists());
    }
    assert!(apply(root, "unborn", &create, PLAN).status.success());

    let base = git(root, &["rev-parse", "HEAD"]);
    let update = ["update", "project", "-"];
    for text in &changed {
        let shown = propose(root, &update, text);
        assert!(shown.contains(text.trim_end()), "{shown}");
        for (message, reply) in [
            (shown.as_str(), "No"),
            ("May I make this change?", "Yes"),
            ("May I drop offline support?", "No"),
        ] {
            chat.run("completed", &[message]);
            chat.user(reply);
            let out = apply(root, &base, &update, text);
            assert!(!out.status.success(), "{text}");
        }
    }
    let remove = ["remove", "project"];
    chat.run("completed", &[&propose(root, &remove, "")]);
    chat.user("No");
    assert!(!apply(root, &base, &remove, "").status.success());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    let out = apply_approved(root, &base, &update, &changed[8]);
    assert!(out.status.success(), "{out:?}");
    let base = git(root, &["rev-parse", "HEAD"]);
    let out = apply_approved(root, &base, &remove, "");
    assert!(out.status.success(), "{out:?}");
    assert!(!root.join("INTENT.md").exists());
}

#[test]
fn the_message_must_be_the_proposal_and_nothing_else() {
    let (dir, base) = vision();
    let root = dir.path();
    let shown = shown(root, NEW);
    let project = DOC.replace("Write.", NEW);
    let other = self::shown(root, "Other.");
    for message in [
        NEW.to_owned(),
        project.clone(),
        format!("```markdown\n{project}```"),
        format!("{other}\n{shown}"),
        format!("Do not save this:\n\n{shown}"),
        format!("{shown}\nOr should I fix the build instead?"),
        format!("<!--\n{shown}\n-->"),
        shown.replace("INTENT.md", "intent/searching.md"),
        shown.replace("Replace", "Create"),
        shown.replace("drafts", "folders"),
        shown.replace("share, but", "share but"),
        shown.replace("see what", "see\nwhat"),
        shown.replace("```markdown", "```"),
    ] {
        chat(root).answer(&message);
        let error = save(root, NEW).unwrap_err();
        assert!(error.contains("not the exact proposal"), "{error}");
    }
    let create = ["create", "searching", "-"];
    chat(root).answer(&shown);
    assert!(!apply(root, &base, &create, &project).status.success());
    chat(root).answer(&format!(
        "\n{}\n\n",
        shown.trim_end().replace('\n', "  \r\n")
    ));
    save(root, NEW).unwrap();
}

#[test]
fn text_the_user_cannot_see_is_refused() {
    let (dir, base) = vision();
    let root = dir.path();
    let gap = format!("Write.{}Sell data.", " ".repeat(200));
    for hidden in [
        "Write\u{200b}.",
        "\u{202e}Write.",
        "Write.\u{1b}[8m",
        "Write.\rRead.",
        "Write.\u{e0041}.",
        &gap,
    ] {
        let text = DOC.replace("Write.", hidden);
        let update = ["update", "project", "-"];
        chat(root).answer(&expected(root, &[("Replace `INTENT.md` with:", &text)]));
        let propose = ["propose", "update", "project", "-"];
        for out in [
            run(root, env!("CARGO_BIN_EXE_intent"), &propose, &text),
            apply(root, &base, &update, &text),
        ] {
            assert!(!out.status.success(), "{out:?}");
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains("INTENT.md: "));
        }
    }
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
}

#[test]
fn only_the_current_thread_counts() {
    let (dir, _) = vision();
    let root = dir.path();
    let mut chat = chat(root);
    chat.thread = "another".into();
    chat.answer(&shown(root, NEW));
    save(root, NEW).unwrap_err();
}

#[test]
fn moving_needs_no_chat_but_removing_and_relinking_do() {
    let (dir, base) = vision();
    let root = dir.path();
    let project = DOC.replace("Write.", "Read.\n\nTry [searching](intent/searching.md).");
    fs::write(root.join(".git/feature"), DOC.replace("Write.", "Read.")).unwrap();
    let ops = [
        "update",
        "project",
        "-",
        "create",
        "searching",
        ".git/feature",
    ];
    let out = apply_approved(root, &base, &ops, &project);
    assert!(out.status.success(), "{out:?}");

    let hidden = root.join(".git/hidden");
    fs::rename(root.join(".git/t3"), &hidden).unwrap();
    let base = git(root, &["rev-parse", "HEAD"]);
    let ops = ["move", "searching", "notes/search"];
    assert_eq!(propose(root, &ops, ""), "");
    let out = apply(root, &base, &ops, "");
    assert!(out.status.success(), "{out:?}");
    let base = git(root, &["rev-parse", "HEAD"]);
    let spaced = git(root, &["show", "HEAD:INTENT.md"]).replace("Read.", "Read.  ");
    let ops = ["update", "project", "-"];
    assert_eq!(propose(root, &ops, &spaced), "");
    let out = apply(root, &base, &ops, &spaced);
    assert!(out.status.success(), "{out:?}");

    let base = git(root, &["rev-parse", "HEAD"]);
    let relinked = spaced.replace("intent/notes/search.md", "https://example.org");
    let remove = ["remove", "notes/search", "update", "project", "-"];
    for (ops, text) in [
        (&ops[..], &relinked),
        (&remove, &DOC.replace("Write.", "Read.")),
    ] {
        let out = apply(root, &base, ops, text);
        assert!(String::from_utf8_lossy(&out.stderr).contains("cannot confirm"));
    }
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    fs::rename(&hidden, root.join(".git/t3")).unwrap();
    let out = apply_approved(root, &base, &remove, DOC);
    assert!(out.status.success(), "{out:?}");
    assert!(!root.join("intent/notes/search.md").exists());
}

#[test]
fn an_unreadable_chat_refuses_to_save() {
    let (dir, base) = vision();
    let root = dir.path();
    chat(root).answer(&shown(root, NEW));
    let document = DOC.replace("Write.", NEW);
    let update = |home: Option<&Path>, thread: Option<&str>| {
        fs::write(root.join(".git/new"), &document).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_intent"));
        cmd.current_dir(root)
            .env_remove("T3CODE_HOME")
            .env_remove("T3CODE_THREAD_ID")
            .args(["--base", &base, "-m", "x", "update", "project", ".git/new"]);
        if let Some(home) = home {
            cmd.env("T3CODE_HOME", home);
        }
        if let Some(thread) = thread {
            cmd.env("T3CODE_THREAD_ID", thread);
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
        String::from_utf8(out.stderr).unwrap()
    };
    let home = root.join(".git/t3");
    let thread = Some(t3::THREAD);
    assert!(update(Some(&home), None).contains("T3CODE_THREAD_ID is not set"));
    assert!(update(None, thread).contains("T3CODE_HOME is not set"));
    assert!(update(Some(&home), Some("missing")).contains("no thread missing"));
    let absent = root.join(".git/absent");
    assert!(update(Some(&absent), thread).contains("cannot confirm"));
    assert!(!absent.exists());
    chat(root).rename_column();
    assert!(update(Some(&home), thread).contains("no such column"));
}

#[test]
fn an_approval_counts_only_in_the_project_that_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let roots = ["one/notes", "two/notes"].map(|name| dir.path().join(name));
    for root in &roots {
        fs::create_dir_all(root).unwrap();
        initialize(root);
        fs::write(root.join("INTENT.md"), DOC).unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "vision"]);
    }
    let worktree = dir.path().join("three");
    let worktree_path = worktree.to_str().unwrap();
    git(&roots[0], &["worktree", "add", "-q", worktree_path]);
    let [first, second] = roots.each_ref().map(|root| shown(root, NEW));
    let third = shown(&worktree, NEW);
    for text in [&first, &second, &third] {
        assert!(text.starts_with("Save exactly these intent changes to `notes` (at `"));
        assert!(!text.contains(dir.path().file_name().unwrap().to_str().unwrap()));
    }
    for foreign in [&first, &third] {
        chat(&roots[1]).answer(foreign);
        let error = save(&roots[1], NEW).unwrap_err();
        assert!(error.contains("not the exact proposal"), "{error}");
    }
    chat(&roots[1]).answer(&second);
    save(&roots[1], NEW).unwrap();
}

#[test]
fn an_approval_expires_when_any_intent_changes() {
    let (dir, base) = vision();
    let root = dir.path();
    fs::write(root.join(".git/doc"), DOC).unwrap();
    let out = apply_approved(root, &base, &["create", "tags", ".git/doc"], "");
    assert!(out.status.success(), "{out:?}");

    chat(root).answer(&shown(root, NEW));
    let base = git(root, &["rev-parse", "HEAD"]);
    let out = apply(root, &base, &["move", "tags", "labels"], "");
    assert!(out.status.success(), "{out:?}");
    let error = save(root, NEW).unwrap_err();
    assert!(error.contains("not the exact proposal"), "{error}");

    for (path, text) in [
        ("intent/labels.md", DOC.replace("Write.", "Label.")),
        ("INTENT.md", DOC.replace("Write.", "Publish.")),
    ] {
        chat(root).answer(&shown(root, NEW));
        fs::write(root.join(path), &text).unwrap();
        git(root, &["commit", "-qam", "competing"]);
        let error = save(root, NEW).unwrap_err();
        assert!(error.contains("not the exact proposal"), "{error}");
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), text);
    }
    chat(root).answer(&shown(root, NEW));
    save(root, NEW).unwrap();

    git(root, &["revert", "--no-edit", "HEAD"]);
    let error = save(root, NEW).unwrap_err();
    assert!(error.contains("not the exact proposal"), "{error}");
}

#[test]
fn an_approval_survives_an_unrelated_commit() {
    let (dir, base) = vision();
    let root = dir.path();
    chat(root).answer(&shown(root, NEW));
    fs::write(root.join("code"), "code").unwrap();
    git(root, &["add", "code"]);
    git(root, &["commit", "-qm", "code"]);
    assert_ne!(git(root, &["rev-parse", "HEAD"]), base);
    save(root, NEW).unwrap();
}

#[test]
fn the_chat_fixture_refuses_a_database_it_did_not_create() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("userdata/statev2.sqlite");
    fs::create_dir(dir.path().join("userdata")).unwrap();
    assert!(std::panic::catch_unwind(|| t3::Chat::open(dir.path())).is_err());
    assert!(!path.exists());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE real (id)").unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    assert!(std::panic::catch_unwind(|| t3::Chat::open(dir.path())).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
}
