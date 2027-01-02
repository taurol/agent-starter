use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::rc::Rc;

const APPROVE: &str = "Approve intent";
const NO_ANSWER: &str = "no completed answer";
const UNAPPROVED: &str = "without a recorded approval";
const CARGO: &str = r#"#!/usr/bin/env bash
expected="run --quiet --locked --manifest-path tools/roles/Cargo.toml -- intent check"
[[ "$*" == "$expected"* ]] || { echo "unexpected cargo $*" >&2; exit 1; }
shift 6
exec "$ROLES" "$@"
"#;

struct Project {
    directory: Rc<tempfile::TempDir>,
    root: PathBuf,
    t3: T3,
}

impl Project {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let bin = directory.path().join("bin");
        let cargo = directory.path().join("home/.cargo/bin");
        for path in [&root, &bin, &cargo] {
            fs::create_dir_all(path).unwrap();
        }
        for program in ["git", "bash"] {
            let found = run(&root, "which", &[program]);
            let found = String::from_utf8(found.stdout).unwrap();
            symlink(found.trim(), bin.join(program)).unwrap();
        }
        fs::write(cargo.join("cargo"), CARGO).unwrap();
        fs::set_permissions(cargo.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();

        let hooks = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.githooks");
        git(&root, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.org"),
            ("core.hooksPath", hooks),
        ] {
            git(&root, &["config", key, value]);
        }
        let project = Self {
            directory: Rc::new(directory),
            root,
            t3: T3::new(),
        };
        project.write("code.txt", "start\n");
        project.commit();
        project.write("INTENT.md", "Why\n\nKeep this\nPromise one\n");
        project.approve_and_commit();
        project
    }

    fn elsewhere(&self, root: PathBuf) -> Self {
        Self {
            directory: Rc::clone(&self.directory),
            root,
            t3: T3::new(),
        }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        git(&self.root, &["add", "-A"]);
    }

    fn git(&self, args: &[&str], variables: &[(&str, &str)]) -> Output {
        command(&self.root, "git", args)
            .env("PATH", self.directory.path().join("bin"))
            .env("HOME", self.directory.path().join("home"))
            .env("ROLES", env!("CARGO_BIN_EXE_roles"))
            .env("T3CODE_HOME", self.t3.home.path())
            .env("T3CODE_THREAD_ID", self.t3.thread)
            .env_remove("INTENT_SOURCE")
            .env_remove("INTENT_SHOWN")
            .envs(variables.iter().copied())
            .output()
            .unwrap()
    }

    fn commit(&self) -> String {
        let out = self.git(&["commit", "-qm", "change"], &[]);
        assert!(out.status.success(), "{out:?}");
        self.head()
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "HEAD"]).trim().into()
    }

    fn blocked(&self, reason: &str) {
        self.blocked_with(&[], reason);
    }

    fn blocked_with(&self, variables: &[(&str, &str)], reason: &str) {
        let before = git(&self.root, &["for-each-ref"]);
        let out = self.git(&["commit", "-qm", "change"], variables);
        assert!(!out.status.success(), "{reason}: {out:?}");
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains(reason), "{reason}: {error}");
        assert_eq!(git(&self.root, &["for-each-ref"]), before);
    }

    fn propose(&self) -> String {
        let out = self.t3.run(&self.root, &["intent", "propose"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        text.strip_suffix('\n').unwrap().into()
    }

    fn answer(&self, question: &str, answer: &str) {
        let mut payload = payload(question, answer);
        payload["questions"][0]["options"][0]["label"] = json!(APPROVE);
        self.t3.record("user_input_request", "completed", &payload);
    }

    fn approve_and_commit(&self) -> String {
        self.answer(&self.propose(), APPROVE);
        self.commit()
    }

    fn unchecked_commit(&self) -> String {
        git(&self.root, &["commit", "-qnm", "unchecked"]);
        self.head()
    }

    fn switch(&self, args: &[&str]) {
        git(&self.root, &[&["switch", "-q"], args].concat());
    }

    fn stage(&self, source: &str) {
        git(&self.root, &["read-tree", "-m", "-u", "HEAD", source]);
    }

    fn deliver(&self, source: &str) {
        self.stage(source);
        let out = self.git(&["commit", "-qm", "deliver"], &[("INTENT_SOURCE", source)]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(git(&self.root, &["diff", "HEAD", source]), "");
    }

    fn undeliverable(&self, source: &str, reason: &str) {
        self.stage(source);
        self.blocked_with(&[("INTENT_SOURCE", source)], reason);
        git(&self.root, &["reset", "-q", "--hard"]);
    }
}

#[test]
fn showing_the_change_to_oneself_is_no_longer_enough() {
    let project = Project::new();
    project.write("INTENT.md", "Changed\n");
    let shown = git(
        &project.root,
        &[
            "diff",
            "--cached",
            "--no-renames",
            "--text",
            "-U0",
            "--",
            "INTENT.md",
            "intent/",
        ],
    );
    project.blocked_with(
        &[("INTENT_SHOWN", shown.trim_end())],
        "the staged intent is not the proposed change",
    );
}

#[test]
fn the_question_shows_the_full_text_and_removals() {
    let project = Project::new();
    project.write("intent/old.md", "Old promise\n");
    project.approve_and_commit();
    fs::remove_file(project.root.join("intent/old.md")).unwrap();
    project.write("intent/añadir.md", "New feature\n");
    project.write("INTENT.md", "Why\n\nKeep this\nPromise two\n");
    let question = project.propose();
    assert!(
        question.starts_with("Approve this exact intent change in project?\n\n"),
        "{question}"
    );
    for line in [
        " Why",
        "",
        " Keep this",
        "-Promise one",
        "+Promise two",
        "+++ b/intent/añadir.md",
        "+New feature",
        "--- a/intent/old.md",
        "-Old promise",
    ] {
        assert!(question.lines().any(|l| l == line), "{line:?}: {question}");
    }
    assert!(question.lines().last().unwrap().starts_with("Request "));
    assert_ne!(question, project.propose());
}

#[test]
fn only_the_matching_answer_lets_intent_be_saved() {
    let project = Project::new();
    project.write("intent/a.md", "A\n");
    let superseded = project.propose();
    project.answer(&superseded, APPROVE);
    let question = project.propose();
    project.blocked(NO_ANSWER);
    project.answer(&question.replace("+A", "+B"), APPROVE);
    project.blocked(NO_ANSWER);
    project.answer(&question, "Change it");
    project.blocked("did not answer");
    project.answer(&question, APPROVE);
    project.blocked("did not answer");

    let question = project.propose();
    project.t3.answer(&question, APPROVE);
    project.blocked("did not answer");

    let question = project.propose();
    project.answer(&question, APPROVE);
    project.write("intent/a.md", "A, edited\n");
    project.blocked("not the proposed change");
    project.write("intent/a.md", "A\n");
    project.commit();
}

#[test]
fn another_thread_cannot_supply_or_use_the_answer() {
    let mut project = Project::new();
    project.write("intent/a.md", "A\n");
    let question = project.propose();
    project.t3.thread = "other";
    project.answer(&question, APPROVE);
    project.blocked("this thread has proposed no intent change");
    project.propose();
    project.blocked(NO_ANSWER);
    project.t3.thread = "lead";
    project.blocked(NO_ANSWER);
    project.blocked_with(&[("T3CODE_THREAD_ID", "")], "T3CODE_THREAD_ID");
    project.answer(&question, APPROVE);
    project.blocked_with(&[("T3CODE_HOME", "/nonexistent")], "cannot read T3 answers");
    project.commit();
}

#[test]
fn an_approval_ends_when_the_saved_intent_moves_on() {
    let project = Project::new();
    project.write("intent/a.md", "A\n");
    let question = project.propose();
    project.write("code.txt", "unrelated\n");
    git(&project.root, &["reset", "-q", "intent"]);
    project.commit();
    git(&project.root, &["add", "-A"]);
    project.answer(&question, APPROVE);
    project.commit();

    fs::remove_file(project.root.join("intent/a.md")).unwrap();
    git(&project.root, &["add", "-A"]);
    project.blocked("not the proposed change");
    project.approve_and_commit();
    project.write("intent/a.md", "A\n");
    project.blocked("not the proposed change");
}

#[test]
fn manual_hook_checks_root_intent_from_a_subdirectory() {
    let project = Project::new();
    project.write("INTENT.md", "Changed\n");
    let subdir = project.root.join("nested");
    fs::create_dir(&subdir).unwrap();
    let hook = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.githooks/pre-commit");
    let check = || {
        command(&subdir, hook, &[])
            .env("PATH", project.directory.path().join("bin"))
            .env("HOME", project.directory.path().join("home"))
            .env("ROLES", env!("CARGO_BIN_EXE_roles"))
            .env("T3CODE_HOME", project.t3.home.path())
            .env("T3CODE_THREAD_ID", project.t3.thread)
            .env_remove("INTENT_SOURCE")
            .output()
            .unwrap()
    };
    let question = project.propose();
    assert!(refused(check(), &[hook]).contains(NO_ANSWER));
    project.answer(&question, APPROVE);
    assert!(check().status.success());
}

#[test]
fn relative_diffs_cannot_hide_part_of_an_intent_proposal() {
    let project = Project::new();
    git(&project.root, &["config", "diff.relative", "true"]);
    project.write("INTENT.md", "New project promise\n");
    project.write("intent/backup.md", "Backup promise\n");
    let nested = project.root.join("intent");
    let out = project.t3.run(&nested, &["intent", "propose"]);
    assert!(out.status.success(), "{out:?}");
    let question = String::from_utf8(out.stdout).unwrap();
    assert!(question.contains("+New project promise"), "{question}");
    assert!(question.contains("-Promise one"), "{question}");
    assert!(question.contains("+Backup promise"), "{question}");
    project.answer(question.strip_suffix('\n').unwrap(), APPROVE);
    project.commit();
}

#[test]
fn direct_commands_refuse_mixed_edits_even_after_approval() {
    let project = Project::new();
    git(&project.root, &["config", "diff.relative", "true"]);
    project.write("intent/a.md", "A\n");
    project.answer(&project.propose(), APPROVE);
    project.write("code.txt", "mixed\n");
    for step in ["check", "propose"] {
        let args = ["intent", step];
        let out = project.t3.run(&project.root.join("intent"), &args);
        assert!(refused(out, &args).contains("Save intent separately"));
    }
}

#[test]
fn mixed_and_delegated_changes_are_refused() {
    let mut project = Project::new();
    project.write("intent/a.md", "A\n");
    project.answer(&project.propose(), APPROVE);
    project.write("code.txt", "mixed\n");
    project.blocked("Save intent separately");
    let out = project.git(&["commit", "-qm", "intent", "--only", "intent/a.md"], &[]);
    assert!(out.status.success(), "{out:?}");
    project.commit();

    project.t3.thread = "thread:delegated-task:1";
    project.write("intent/a.md", "B\n");
    project.blocked("return this change to the lead");
    let args = ["intent", "propose"];
    let error = refused(project.t3.run(&project.root, &args), &args);
    assert!(error.contains("return this change to the lead"), "{error}");
}

#[test]
fn ordinary_commits_need_neither_rust_nor_t3() {
    let project = Project::new();
    fs::remove_dir_all(project.directory.path().join("home/.cargo")).unwrap();
    let without_t3 = [("T3CODE_HOME", ""), ("T3CODE_THREAD_ID", "")];
    project.write("code.txt", "changed\n");
    let out = project.git(&["commit", "-qm", "code"], &without_t3);
    assert!(out.status.success(), "{out:?}");
    project.write("INTENT.md", "Changed\n");
    project.blocked_with(&without_t3, "cargo");
}

#[test]
fn approved_steps_are_delivered_from_another_worktree() {
    let project = Project::new();
    project.switch(&["-c", "feature"]);
    project.write("intent/a.md", "A\n");
    project.approve_and_commit();
    project.write("code.txt", "a\n");
    project.commit();
    project.write("intent/a.md", "A2\n");
    project.approve_and_commit();
    project.write("code.txt", "a2\n");
    let source = project.commit();

    project.switch(&["main"]);
    project.switch(&["-c", "parked"]);
    let linked = project.directory.path().join("linked");
    git(
        &project.root,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
    );
    let delivery = project.elsewhere(linked);
    delivery.stage(&source);
    delivery.blocked("Save intent separately");
    delivery.write("code.txt", "a2, edited\n");
    delivery.blocked_with(&[("INTENT_SOURCE", &source)], "not exactly those");
    git(&delivery.root, &["reset", "-q", "--hard"]);
    delivery.deliver(&source);

    project.switch(&["--detach", "main"]);
    let delivered = project.head();
    project.switch(&["parked"]);
    project.deliver(&delivered);
}

#[test]
fn a_source_with_an_unapproved_step_is_refused() {
    let project = Project::new();
    project.switch(&["-c", "feature"]);
    project.write("intent/a.md", "Slipped in\n");
    let unapproved = project.unchecked_commit();
    project.write("intent/a.md", "A\n");
    let source = project.approve_and_commit();
    project.switch(&["main"]);
    project.undeliverable(&unapproved, UNAPPROVED);
    project.undeliverable(&source, &unapproved);

    project.write("code.txt", "main moved\n");
    project.commit();
    project.undeliverable(&source, "does not descend from HEAD");
}

#[test]
fn a_fresh_clone_has_no_approvals() {
    let project = Project::new();
    project.switch(&["-c", "feature"]);
    project.write("intent/a.md", "A\n");
    let source = project.approve_and_commit();
    let clone = project.directory.path().join("clone");
    git(
        &project.root,
        &["clone", "-q", ".", clone.to_str().unwrap()],
    );
    for key in ["user.name", "user.email", "core.hooksPath"] {
        let value = git(&project.root, &["config", key]);
        git(&clone, &["config", key, value.trim()]);
    }
    let clone = project.elsewhere(clone);
    clone.switch(&["-c", "target", "origin/main"]);
    clone.undeliverable(&source, UNAPPROVED);
}

fn diverged(feature: [&str; 2], main: [&str; 2]) -> Project {
    let project = Project::new();
    project.switch(&["-c", "feature"]);
    project.write(feature[0], feature[1]);
    project.approve_and_commit();
    project.write("feature.txt", "feature\n");
    project.commit();
    project.switch(&["main"]);
    project.write(main[0], main[1]);
    project.approve_and_commit();
    project.switch(&["feature"]);
    project
}

#[test]
fn integrating_the_current_target_keeps_the_approvals() {
    for main in [
        ["intent/b.md", "B\n"],
        ["INTENT.md", "Why, clearer\n\nKeep this\nPromise one\n"],
    ] {
        let project = diverged(
            ["INTENT.md", "Why\n\nKeep this\nPromise one\nPromise two\n"],
            main,
        );
        let merge = project.git(&["merge", "-q", "--no-edit", "main"], &[]);
        assert!(merge.status.success(), "{merge:?}");
        let source = project.head();
        project.switch(&["main"]);
        project.deliver(&source);
    }
}

#[test]
fn a_merge_cannot_change_or_drop_approved_intent() {
    let project = diverged(["intent/a.md", "A\n"], ["intent/b.md", "B\n"]);
    let start = project.head();
    for (arguments, edit) in [
        (
            &["merge", "-q", "--no-edit", "-s", "ours", "main"][..],
            None,
        ),
        (&["merge", "-q", "--no-commit", "main"], Some("B, edited\n")),
    ] {
        git(&project.root, arguments);
        if let Some(text) = edit {
            project.write("intent/b.md", text);
            project.unchecked_commit();
        }
        let source = project.head();
        project.switch(&["main"]);
        project.undeliverable(&source, UNAPPROVED);
        project.switch(&["feature"]);
        git(&project.root, &["reset", "-q", "--hard", &start]);
    }
}

#[test]
fn a_conflicting_merge_of_intent_is_refused() {
    let project = diverged(["intent/a.md", "A\n"], ["intent/a.md", "B\n"]);
    let [feature, main] = ["feature", "main"].map(|name| {
        let commit = git(&project.root, &["rev-parse", name]);
        commit.trim().to_owned()
    });
    let merged = run(
        &project.root,
        "git",
        &["merge-tree", "--write-tree", &feature, &main],
    );
    assert_eq!(merged.status.code(), Some(1));
    let merged = String::from_utf8(merged.stdout).unwrap();
    let tree = merged.lines().next().unwrap();
    let source = git(
        &project.root,
        &[
            "commit-tree",
            tree,
            "-p",
            &feature,
            "-p",
            &main,
            "-m",
            "conflict",
        ],
    );
    project.switch(&["main"]);
    project.undeliverable(source.trim(), UNAPPROVED);
}

const RENAMED: &str = "Backups\n\nEncrypted at rest\nStored in two regions\nTested monthly\n";

fn merge_main(project: &Project) -> String {
    let merge = project.git(&["merge", "-q", "--no-edit", "main"], &[]);
    assert!(merge.status.success(), "{merge:?}");
    project.head()
}

#[test]
fn a_rename_cannot_bring_unapproved_text_into_intent() {
    let project = Project::new();
    project.write("draft.md", &format!("{RENAMED}Kept 30 days\n"));
    project.commit();
    project.switch(&["-c", "feature"]);
    project.write("draft.md", &format!("{RENAMED}Kept one day\n"));
    project.commit();
    project.switch(&["main"]);
    project.write("intent/backup.md", &format!("{RENAMED}Kept 30 days\n"));
    project.approve_and_commit();
    fs::remove_file(project.root.join("draft.md")).unwrap();
    git(&project.root, &["add", "-A"]);
    project.commit();
    project.switch(&["feature"]);
    let source = merge_main(&project);
    let merged = fs::read_to_string(project.root.join("intent/backup.md")).unwrap();
    assert!(merged.contains("one day"), "{merged}");
    project.switch(&["main"]);
    project.undeliverable(&source, UNAPPROVED);
}

#[test]
fn a_rename_cannot_carry_approved_text_out_of_intent() {
    let project = Project::new();
    project.write("intent/backup.md", &format!("{RENAMED}Kept 30 days\n"));
    project.approve_and_commit();
    project.switch(&["-c", "feature"]);
    project.write("intent/backup.md", &format!("{RENAMED}Kept 90 days\n"));
    project.approve_and_commit();
    project.switch(&["main"]);
    fs::remove_file(project.root.join("intent/backup.md")).unwrap();
    git(&project.root, &["add", "-A"]);
    project.approve_and_commit();
    project.write("notes.md", &format!("{RENAMED}Kept 30 days\n"));
    project.commit();
    project.switch(&["feature"]);
    merge_main(&project);
    assert!(!project.root.join("intent/backup.md").exists());
    project.write("intent/other.md", "Other\n");
    let source = project.approve_and_commit();
    project.switch(&["main"]);
    project.undeliverable(&source, UNAPPROVED);
}

#[test]
fn merge_attributes_cannot_hide_a_conflict() {
    let project = Project::new();
    project.write(".gitattributes", "intent/* merge=union\n");
    project.commit();
    for (branch, text) in [("feature", "Kept 30 days\n"), ("main", "Kept 60 days\n")] {
        if branch == "feature" {
            project.switch(&["-c", branch]);
        } else {
            project.switch(&[branch]);
        }
        project.write("intent/backup.md", text);
        project.approve_and_commit();
    }
    project.switch(&["feature"]);
    let source = merge_main(&project);
    project.switch(&["main"]);
    project.undeliverable(&source, UNAPPROVED);
}

fn conflicted() -> Project {
    let project = Project::new();
    project.write("intent/backup.md", "Kept 30 days\n");
    project.approve_and_commit();
    project.switch(&["-c", "feature"]);
    project.write("intent/backup.md", "Kept 45 days\n");
    project.approve_and_commit();
    project.write("feature.txt", "feature\n");
    project.commit();
    project.switch(&["main"]);
    project.write("intent/backup.md", "Kept 60 days\n");
    project.approve_and_commit();
    project.write("code.txt", "main\n");
    project.commit();
    project
}

fn approve_against(project: &Project, base: &str, text: &str) {
    project.switch(&["--detach", base]);
    project.write("intent/backup.md", text);
    project.approve_and_commit();
}

fn resolve_conflict(project: &Project, text: &str) -> String {
    project.switch(&["feature"]);
    let merge = project.git(&["merge", "-q", "--no-edit", "main"], &[]);
    assert_eq!(merge.status.code(), Some(1), "{merge:?}");
    project.write("intent/backup.md", text);
    project.unchecked_commit()
}

#[test]
fn a_resolution_approved_against_the_target_is_delivered() {
    let project = conflicted();
    approve_against(&project, "main", "Kept 90 days\n");
    resolve_conflict(&project, "Kept 90 days\n");
    project.write("intent/other.md", "Other\n");
    let source = project.approve_and_commit();
    project.switch(&["main"]);
    project.deliver(&source);
}

#[test]
fn a_merge_of_the_approved_resolution_itself_is_delivered() {
    let project = conflicted();
    approve_against(&project, "main", "Kept 90 days\n");
    let resolution = project.head();
    project.switch(&["feature"]);
    let merge = project.git(&["merge", "-q", "--no-edit", &resolution], &[]);
    assert_eq!(merge.status.code(), Some(1), "{merge:?}");
    project.write("intent/backup.md", "Kept 90 days\n");
    let source = project.unchecked_commit();
    project.switch(&["main"]);
    project.deliver(&source);
}

#[test]
fn an_approved_resolution_survives_later_target_changes() {
    let project = conflicted();
    approve_against(&project, "main", "Kept 90 days\n");
    resolve_conflict(&project, "Kept 90 days\n");
    project.switch(&["main"]);
    project.write("intent/new.md", "New\n");
    project.approve_and_commit();
    project.switch(&["feature"]);
    let source = merge_main(&project);
    project.switch(&["main"]);
    project.deliver(&source);
}

#[test]
fn a_resolution_equal_to_the_target_needs_approval_against_the_feature() {
    let project = conflicted();
    resolve_conflict(&project, "Kept 60 days\n");
    project.write("intent/other.md", "Other\n");
    let source = project.approve_and_commit();
    project.switch(&["main"]);
    project.undeliverable(&source, UNAPPROVED);
    approve_against(&project, "feature~2", "Kept 60 days\n");
    project.switch(&["main"]);
    project.deliver(&source);
}

#[test]
fn a_resolution_approved_only_against_the_feature_is_refused() {
    let project = conflicted();
    approve_against(&project, "feature", "Kept 90 days\n");
    let source = resolve_conflict(&project, "Kept 90 days\n");
    project.switch(&["main"]);
    project.undeliverable(&source, UNAPPROVED);
}

#[test]
fn an_approved_resolution_covers_neither_other_text_nor_other_steps() {
    let project = conflicted();
    approve_against(&project, "main", "Kept 90 days\n");
    let other = resolve_conflict(&project, "Kept one day\n");
    project.write("intent/backup.md", "Kept 90 days\n");
    let corrected = project.unchecked_commit();
    git(&project.root, &["reset", "-q", "--hard", "HEAD~2"]);
    project.write("intent/backup.md", "Slipped in\n");
    let unapproved = project.unchecked_commit();
    let resolved = resolve_conflict(&project, "Kept 90 days\n");
    project.switch(&["main"]);
    project.undeliverable(&other, UNAPPROVED);
    project.undeliverable(&corrected, UNAPPROVED);
    project.undeliverable(&resolved, &unapproved);
}

#[test]
fn role_confirmations_and_intent_approvals_are_separate() {
    let project = Project::new();
    project.write(".agents/roles.toml", CONFIG);
    project.commit();
    confirm(&project.root);
    project.write("intent/a.md", "A\n");
    let intent = project.propose();
    project.t3.answer(&intent, YES);
    project.blocked("did not answer");
    resolve(&project.root, "reviewer");
}
