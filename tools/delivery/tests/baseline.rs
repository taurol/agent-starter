#[allow(dead_code)]
mod t3;

use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use t3::T3;

const POLICY: &str = r#"
[models.astra]
provider = "codex"
model = "gpt-6.3-astra"
[models.deepseek]
provider = "opencode"
model = "opencode-go/deepseek-v4.1-flash"
[roles.reviewer]
model = "astra"
effort = "high"
[roles.verifier]
model = "deepseek"
effort = "high"
"#;

const GATE: &str = "#!/bin/sh\n! git show \"$1:code\" | grep -q forbidden\n";
const ROLES: [&str; 2] = ["reviewer", "verifier"];
const CHECK: [&str; 3] = ["check", "main", "HEAD"];

struct Repo {
    dir: tempfile::TempDir,
    t3: T3,
}

fn text(output: Output) -> String {
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{shown}");
    shown.trim_end().to_owned()
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let t3 = T3::open(&dir.path().join("home"));
        let repo = Self { dir, t3 };
        for directory in [".agents", ".githooks"] {
            fs::create_dir_all(repo.root().join(directory)).unwrap();
        }
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.org"]);
        fs::write(repo.root().join(".agents/roles.toml"), POLICY).unwrap();
        repo.commit(".githooks/check.sh", GATE);
        repo.git(&["switch", "-qc", "work"]);
        repo
    }

    fn landed() -> (Self, String) {
        let repo = Self::new();
        repo.plan("first");
        repo.commit("code", "first");
        repo.clear(&repo.candidate());
        let landed = repo.land();
        (repo, landed)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn command(&self, program: &str, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(self.root())
            .env("T3CODE_HOME", self.dir.path().join("home"))
            .env("T3CODE_THREAD_ID", "lead")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        text(self.command("git", args))
    }

    fn ok(&self, args: &[&str]) -> String {
        text(self.command(env!("CARGO_BIN_EXE_delivery"), args))
    }

    fn fails(&self, args: &[&str], expected: &str) {
        let output = self.command(env!("CARGO_BIN_EXE_delivery"), args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted: {args:?}");
        assert!(error.contains(expected), "{error}");
    }

    fn commit(&self, path: &str, content: &str) -> String {
        fs::write(self.root().join(path), content).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "change"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn stray(&self) -> String {
        self.git(&["switch", "-q", "main"]);
        self.commit("stray", "unreviewed");
        let stray = self.commit(".githooks/check.sh", "#!/bin/sh\n");
        self.git(&["switch", "-qC", "work"]);
        stray
    }

    fn plan(&self, name: &str) -> String {
        let file = self.dir.path().join("criteria");
        let criterion = format!("review: The {name} change is complete");
        fs::write(&file, json!([criterion]).to_string()).unwrap();
        let shown = self.ok(&["plan", "main", file.to_str().unwrap()]);
        self.t3.builder("lead", &format!("builder-{name}"), &shown);
        fs::write(self.dir.path().join("builder"), format!("builder-{name}")).unwrap();
        let id = shown.lines().next().unwrap();
        id.strip_prefix("plan ").unwrap().to_owned()
    }

    fn briefs(&self, issued: &str) -> [String; 2] {
        let attempt = issued
            .lines()
            .find_map(|line| line.strip_prefix("attempt "))
            .unwrap();
        ROLES.map(|role| self.ok(&["brief", "main", attempt, role]))
    }

    fn candidate(&self) -> [String; 2] {
        let builder = fs::read_to_string(self.dir.path().join("builder")).unwrap();
        self.briefs(&self.ok(&["candidate", "main", "HEAD", &builder]))
    }

    fn clear(&self, briefs: &[String; 2]) {
        for (role, brief) in ROLES.into_iter().zip(briefs) {
            let line = brief
                .lines()
                .find(|line| line.starts_with("{\"attempt\""))
                .unwrap();
            let mut receipt: Value = serde_json::from_str(line).unwrap();
            receipt["findings"] = json!([]);
            for (list, result) in [("criteria", "pass"), ("holds", "resolved")] {
                for answer in receipt[list].as_array_mut().unwrap() {
                    answer["result"] = json!(result);
                    answer["evidence"] = json!("observed on this tree");
                }
            }
            self.t3.report("lead", role, brief, &receipt.to_string());
        }
    }

    fn merge(&self, tree: &str) -> String {
        let commit = self.git(&["commit-tree", tree, "-p", "main", "-m", "squash"]);
        self.git(&["update-ref", "refs/heads/main", &commit]);
        commit
    }

    fn land(&self) -> String {
        self.ok(&CHECK);
        let commit = self.merge("HEAD^{tree}");
        self.ok(&["confirm", "main", &commit]);
        self.git(&["switch", "-qC", "work", "main"]);
        commit
    }

    fn compares(&self, briefs: &[String; 2], trusted: &str) {
        let head = self.git(&["rev-parse", "HEAD"]);
        for brief in briefs {
            assert!(
                brief.contains(&format!("git diff {trusted} {head}\n")),
                "{brief}"
            );
        }
        let changed = self.git(&["diff", "--name-only", trusted, &head]);
        for path in [".githooks/check.sh", "stray"] {
            assert!(changed.lines().any(|line| line == path), "{changed}");
        }
    }
}

fn stray_cannot_choose_its_own_check(repo: &Repo, trusted: &str) {
    repo.commit("code", "forbidden");
    let briefs = repo.candidate();
    repo.compares(&briefs, trusted);
    repo.clear(&briefs);
    repo.fails(&CHECK, &format!("check.sh of {trusted} rejects"));
    repo.commit("code", "allowed");
    let briefs = repo.candidate();
    repo.compares(&briefs, trusted);
    repo.clear(&briefs);
    let landed = repo.land();

    repo.plan("next");
    repo.commit("code", "next");
    let briefs = repo.candidate();
    assert!(briefs[0].contains(&format!("git diff {landed} ")));
    repo.clear(&briefs);
    repo.land();
}

#[test]
fn a_stray_commit_after_a_landing_is_compared_and_checked_from_that_landing() {
    let (repo, landed) = Repo::landed();
    repo.stray();
    repo.plan("second");
    stray_cannot_choose_its_own_check(&repo, &landed);
}

#[test]
fn a_target_move_before_the_first_landing_is_compared_from_the_plan_base() {
    let repo = Repo::new();
    let base = repo.git(&["rev-parse", "main"]);
    repo.plan("first");
    repo.stray();
    stray_cannot_choose_its_own_check(&repo, &base);
}

#[test]
fn every_quarantine_keeps_the_last_landing_trusted() {
    for path in ["confirm", "recover", "unchecked", "moved"] {
        let (repo, trusted) = Repo::landed();
        let stray = repo.stray();
        let plan = repo.plan("second");
        repo.commit("code", "second");
        let briefs = repo.candidate();
        if path != "unchecked" {
            repo.clear(&briefs);
            repo.ok(&CHECK);
        }
        if path == "moved" {
            repo.merge("HEAD^{tree}");
        }
        if path != "unchecked" {
            repo.commit("code", "forbidden");
        }
        let bad = repo.merge("HEAD^{tree}");
        if path != "recover" {
            repo.fails(&["confirm", "main", &bad], "quarantined");
            let status = repo.ok(&["status", "main"]);
            assert!(
                status.contains(&format!("last trusted {trusted}, ")),
                "{status}"
            );
        }
        repo.git(&["switch", "-qC", "work", "main"]);
        let briefs = repo.briefs(&repo.ok(&["recover", "main"]));
        repo.compares(&briefs, &trusted);
        repo.clear(&briefs);
        if path == "unchecked" {
            repo.ok(&["confirm", "main", &bad]);
            continue;
        }
        repo.fails(
            &["confirm", "main", &bad],
            &format!("check.sh of {trusted} rejects"),
        );

        repo.merge(&format!("{stray}^{{tree}}"));
        let issued = repo.ok(&["recover", "main"]);
        assert!(issued.contains("attempt "), "{issued}");
        repo.git(&["switch", "-qC", "work", "main"]);
        repo.compares(&repo.briefs(&issued), &trusted);

        if path == "confirm" {
            repo.commit("code", "corrected");
            let builder = "builder-second";
            let issued = repo.ok(&["candidate", "--plan", &plan, "main", "HEAD", builder]);
            let briefs = repo.briefs(&issued);
            repo.compares(&briefs, &trusted);
            repo.clear(&briefs);
            repo.land();
        } else {
            repo.merge(&format!("{trusted}^{{tree}}"));
            let lifted = repo.ok(&["recover", "main"]);
            assert!(lifted.contains("quarantine is lifted"), "{lifted}");
        }
    }
}
