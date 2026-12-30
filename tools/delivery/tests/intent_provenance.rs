#[allow(dead_code)]
#[path = "../../intent/tests/t3/mod.rs"]
mod chat;
#[allow(dead_code)]
#[path = "../src/repo.rs"]
mod repo;

mod state {
    pub fn hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
        format!("{:016x}", parts.into_iter().map(str::len).sum::<usize>())
    }
}

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;

static INTENT: LazyLock<PathBuf> = LazyLock::new(|| {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("intent");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../intent/Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "--locked", "--bin", "intent"])
        .arg("--manifest-path")
        .arg(manifest)
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_BUILD_BUILD_DIR", &target)
        .output()
        .unwrap();
    passed(output);
    target.join("debug/intent")
});

struct Repo(tempfile::TempDir);

fn passed(output: Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn document(purpose: &str) -> String {
    format!(
        "# Notes\n\n## Purpose\n\n{purpose}\n\n## Desired outcome\n\nReaders return.\n\n## Non-goals\n\nNone\n"
    )
}

impl Repo {
    fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        fs::create_dir(repo.root()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.org"]);
        repo.write(".githooks/check.sh", "exit 0\n");
        repo.write("INTENT.md", &document("Write."));
        repo.write("intent/first.md", &document("Start."));
        repo.write("intent/second.md", &document("Continue."));
        repo.commit("start");
        repo.git(&["switch", "-qc", "work"]);
        repo
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("repo")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.root())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("T3CODE_HOME", self.0.path().join("t3"))
            .env("T3CODE_THREAD_ID", chat::THREAD);
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = self.command(Path::new("git"));
        passed(command.args(args).output().unwrap())
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
    }

    fn code(&self, text: &str) {
        self.write(text, text);
        self.commit(text);
    }

    fn intent(&self, args: &[&str]) -> String {
        passed(self.command(&INTENT).args(args).output().unwrap())
    }

    fn save(&self, operations: &[&str]) -> String {
        let proposal = self.intent(&[&["propose"], operations].concat());
        chat::Chat::open(&self.0.path().join("t3")).answer(&proposal);
        let base = self.git(&["rev-parse", "HEAD"]);
        self.intent(&[&["--base", &base, "-m", "decision"], operations].concat());
        self.git(&["rev-parse", "HEAD"])
    }

    fn update(&self, target: &str, purpose: &str) -> String {
        let draft = self.0.path().join("draft");
        fs::write(&draft, document(purpose)).unwrap();
        self.save(&["update", target, draft.to_str().unwrap()])
    }

    fn marker(&self, commit: &str) -> PathBuf {
        self.root().join(".git/intent-commits").join(commit)
    }

    fn gate(&self) -> Output {
        self.command(&std::env::current_exe().unwrap())
            .args(["--exact", "gate_process", "--ignored", "--nocapture"])
            .env("GATE_HEAD", self.git(&["rev-parse", "HEAD"]))
            .env("GATE_TRUSTED", self.git(&["rev-parse", "main"]))
            .output()
            .unwrap()
    }

    fn accepts(&self) {
        passed(self.gate());
    }

    fn refuses(&self, paths: &[&str]) {
        let output = self.gate();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted");
        assert!(error.contains("no commit of the intent tool"), "{error}");
        for path in ["INTENT.md", "intent/first.md", "intent/second.md"] {
            assert_eq!(error.contains(path), paths.contains(&path), "{error}");
        }
    }
}

#[test]
#[ignore = "started by the other tests in the folder of a fixture"]
fn gate_process() {
    let revision = |name| std::env::var(name).ok();
    let (Some(trusted), Some(head)) = (revision("GATE_TRUSTED"), revision("GATE_HEAD")) else {
        return;
    };
    repo::gate(&trusted, &head).unwrap();
}

#[test]
fn a_plain_commit_with_an_intent_subject_is_refused() {
    let repo = Repo::new();
    repo.code("code");
    repo.accepts();
    repo.write("INTENT.md", &document("Spam."));
    repo.commit("intent: decision");
    repo.refuses(&["INTENT.md"]);
    repo.write("INTENT.md", &document("Write."));
    repo.commit("restored");
    repo.accepts();
}

#[test]
fn tool_commits_stay_accepted_between_code_commits_until_the_text_changes() {
    let repo = Repo::new();
    repo.code("before");
    repo.update("project", "Share.");
    repo.code("after");
    repo.accepts();
    repo.update("first", "Begin.");
    repo.accepts();
    repo.write("INTENT.md", &document("Spam."));
    repo.commit("intent: decision");
    repo.refuses(&["INTENT.md"]);
}

#[test]
fn deletions_need_the_tool() {
    let repo = Repo::new();
    repo.save(&["remove", "first"]);
    repo.accepts();
    repo.git(&["rm", "-q", "intent/second.md"]);
    repo.commit("intent: removal");
    repo.refuses(&["intent/second.md"]);
}

#[test]
fn merges_keep_approved_versions_and_cannot_add_others() {
    let repo = Repo::new();
    repo.git(&["switch", "-qc", "other"]);
    repo.update("first", "Begin.");
    repo.git(&["switch", "-q", "work"]);
    repo.update("project", "Share.");
    repo.save(&["remove", "second"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge", "other"]);
    repo.accepts();
    repo.write("intent/first.md", &document("Spam."));
    repo.git(&["commit", "-q", "-a", "--amend", "-m", "merge"]);
    repo.refuses(&["intent/first.md"]);
}

#[test]
fn a_marker_covers_only_its_own_commit() {
    let repo = Repo::new();
    repo.git(&["switch", "-qc", "other"]);
    let approved = repo.update("project", "Share.");
    repo.git(&["switch", "-q", "work"]);
    repo.git(&["checkout", "-q", "other", "--", "INTENT.md"]);
    repo.commit("intent: copied decision");
    let copy = repo.git(&["rev-parse", "HEAD"]);
    assert!(repo.marker(&approved).exists());
    assert!(!repo.marker(&copy).exists());
    repo.refuses(&["INTENT.md"]);
    fs::copy(repo.marker(&approved), repo.marker(&copy)).unwrap();
    repo.refuses(&["INTENT.md"]);
    repo.git(&["switch", "-q", "other"]);
    repo.accepts();
    repo.git(&["commit", "-q", "--amend", "-m", "intent: amended"]);
    repo.refuses(&["INTENT.md"]);
}

#[test]
fn linked_worktrees_share_markers() {
    let repo = Repo::new();
    repo.git(&["worktree", "add", "-q", "--detach", "../linked"]);
    let commit = repo.update("project", "Share.");
    let linked = repo.0.path().join("linked");
    let output = repo
        .command(&std::env::current_exe().unwrap())
        .current_dir(linked)
        .args(["--exact", "gate_process", "--ignored", "--nocapture"])
        .env("GATE_HEAD", commit)
        .env("GATE_TRUSTED", repo.git(&["rev-parse", "main"]))
        .output()
        .unwrap();
    passed(output);
}

#[test]
fn reverting_a_later_decision_needs_fresh_approval() {
    let repo = Repo::new();
    repo.update("project", "Share.");
    repo.update("project", "Organize.");
    repo.accepts();
    repo.write("INTENT.md", &document("Share."));
    repo.commit("intent: use an earlier version");
    repo.refuses(&["INTENT.md"]);
}

#[test]
fn choosing_a_stale_side_cannot_override_a_later_squash() {
    let repo = Repo::new();
    repo.update("project", "Share.");
    repo.git(&["switch", "-qc", "later"]);
    repo.update("project", "Organize.");
    let landed = repo.git(&["commit-tree", "HEAD^{tree}", "-p", "main", "-m", "squash"]);
    repo.git(&["update-ref", "refs/heads/main", &landed]);
    repo.git(&["switch", "-q", "work"]);
    repo.git(&["merge", "-q", "-s", "ours", "-m", "keep stale", "main"]);
    repo.refuses(&["INTENT.md"]);
    repo.update("project", "Write together.");
    repo.accepts();
}

#[test]
fn earlier_approval_cannot_outlive_a_superseding_change_on_a_merged_branch() {
    let repo = Repo::new();
    repo.update("project", "Share.");
    repo.git(&["switch", "-qc", "later"]);
    repo.update("project", "Organize.");
    repo.git(&["switch", "-q", "work"]);
    repo.code("code");
    repo.git(&["merge", "-q", "-s", "ours", "-m", "keep stale", "later"]);
    repo.refuses(&["INTENT.md"]);
}
