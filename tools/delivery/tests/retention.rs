mod t3;

use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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

const ROLES: [&str; 2] = ["reviewer", "verifier"];
const SAVED: &str = "review: The file code contains the word saved";
const LABEL: &str = "review: The file code contains the word feature";
const OTHER: &str = "review: The other command prints its version";
const CHECK: [&str; 3] = ["check", "main", "HEAD"];
const PROBE: &str = "#!/bin/sh
grep -q \"$1\" code || { echo \"probe: the word $1 is missing\"; exit 1; }
";
const DISPROOF: &str = "a build that drops the word would break this promise";

struct Repo {
    dir: tempfile::TempDir,
    t3: T3,
    builders: RefCell<BTreeSet<String>>,
}

fn command(program: &str, repo: &Repo, lead: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(repo.root())
        .env("T3CODE_HOME", repo.dir.path().join("home"))
        .env("T3CODE_THREAD_ID", lead)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn text(output: Output) -> String {
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{shown}");
    shown
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let t3 = T3::open(&dir.path().join("home"));
        let repo = Self {
            dir,
            t3,
            builders: RefCell::default(),
        };
        fs::create_dir_all(repo.root().join(".agents")).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.org"]);
        fs::create_dir_all(repo.root().join(".githooks")).unwrap();
        fs::write(repo.root().join(".githooks/check.sh"), "#!/bin/sh\n").unwrap();
        fs::write(repo.root().join(".agents/roles.toml"), POLICY).unwrap();
        repo.commit("start");
        repo.git(&["switch", "-qc", "work"]);
        repo.t3.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES('next', '{}');
             INSERT INTO orchestration_v2_projection_runs VALUES('next-run', 'next', 1, 'running', '{}', 'x');",
        );
        repo
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = command("git", self, "x").args(args).output().unwrap();
        text(output).trim_end().to_owned()
    }

    fn commit(&self, content: &str) -> String {
        fs::write(self.root().join("code"), content).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", content]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn run(&self, lead: &str, args: &[&str]) -> Output {
        command(env!("CARGO_BIN_EXE_delivery"), self, lead)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, lead: &str, args: &[&str]) -> String {
        text(self.run(lead, args))
    }

    fn fails(&self, lead: &str, args: &[&str], expected: &str) -> String {
        let output = self.run(lead, args);
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!output.status.success(), "accepted: {args:?}");
        assert!(error.contains(expected), "{error}");
        error
    }

    fn plan(&self, lead: &str, criteria: &[&str]) -> String {
        let file = self.dir.path().join("criteria");
        fs::write(&file, json!(criteria).to_string()).unwrap();
        let shown = self.ok(lead, &["plan", "main", path(&file)]);
        let builder = id(&shown);
        if self.builders.borrow_mut().insert(builder.clone()) {
            self.t3.builder(lead, &builder, &shown);
        }
        shown
    }

    fn plan_id(&self, lead: &str, criteria: &[&str]) -> String {
        id(&self.plan(lead, criteria))
    }

    fn issue(&self, lead: &str, plan: &str) -> String {
        let issued = self.ok(lead, &["candidate", "--plan", plan, "main", "HEAD", plan]);
        issued
            .lines()
            .find_map(|line| line.strip_prefix("attempt "))
            .unwrap()
            .to_owned()
    }

    fn briefs(&self, lead: &str, attempt: &str) -> Briefs {
        Briefs(ROLES.map(|role| self.ok(lead, &["brief", "main", attempt, role])))
    }

    fn candidate(&self, lead: &str, plan: &str) -> Briefs {
        self.briefs(lead, &self.issue(lead, plan))
    }

    fn deliver(&self, lead: &str, briefs: &Briefs, edit: impl Fn(&mut Value)) {
        for role in ROLES {
            let mut receipt = briefs.receipt(role);
            edit(&mut receipt);
            self.t3
                .report(lead, role, briefs.brief(role), &receipt.to_string());
        }
    }

    fn land(&self, lead: &str) {
        self.ok(lead, &CHECK);
        let commit = self.git(&["commit-tree", "HEAD^{tree}", "-p", "main", "-m", "squash"]);
        self.git(&["update-ref", "refs/heads/main", &commit]);
        self.ok(lead, &["confirm", "main", &commit]);
    }

    fn probe(&self) -> String {
        self.git(&["switch", "-qc", "probes", "main"]);
        let script = self.root().join("probe.sh");
        fs::write(&script, PROBE).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let source = format!("{}:probe.sh", self.commit("probe"));
        self.git(&["switch", "-q", "work"]);
        source
    }

    fn message(&self, id: &str, thread: &str, author: &str, body: &str) {
        let payload =
            json!({"role": "user", "createdBy": author, "creationSource": "web", "text": body});
        self.t3.execute(&format!(
            "INSERT INTO orchestration_v2_projection_messages
             VALUES('{id}', '{thread}', '{thread}-run', 'user', 0, '{id}', '{payload}')"
        ));
    }
}

fn id(shown: &str) -> String {
    shown.lines().next().unwrap().replace("plan ", "")
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

struct Briefs([String; 2]);

impl Briefs {
    fn brief(&self, role: &str) -> &str {
        &self.0[ROLES.iter().position(|name| *name == role).unwrap()]
    }

    fn criteria(&self) -> Vec<String> {
        let found = ROLES.map(|role| {
            let (_, rest) = self.brief(role).split_once("\nCriteria\n").unwrap();
            rest.lines()
                .map_while(|line| serde_json::from_str(line.split_once(". ")?.1).ok())
                .collect::<Vec<String>>()
        });
        assert_eq!(found[0], found[1]);
        found[0].clone()
    }

    fn receipt(&self, role: &str) -> Value {
        let line = self
            .brief(role)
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
        receipt
    }
}

fn answer(receipt: &mut Value, result: &str, evidence: &str) {
    for hold in receipt["holds"].as_array_mut().unwrap() {
        hold["result"] = json!(result);
        hold["evidence"] = json!(evidence);
    }
}

fn honest(receipt: &mut Value) {
    receipt["criteria"][1]["result"] = json!("fail");
    receipt["criteria"][1]["evidence"] = json!("code has no saved");
}

#[test]
fn a_plan_replaced_before_a_candidate_keeps_its_criteria() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.ok("lead", &["abandon", "main", "p1", "tidy up"]);
    let first = repo.plan("lead", &[LABEL]);
    assert!(first.contains(SAVED), "{first}");
    assert_eq!(first, repo.plan("lead", &[LABEL]));
    repo.commit("feature");
    let briefs = repo.candidate("lead", "p2");
    assert_eq!(briefs.criteria(), [LABEL, SAVED]);
    repo.deliver("lead", &briefs, honest);
    repo.fails("lead", &CHECK, "criterion 2 failed");

    repo.commit("feature saved");
    let briefs = repo.candidate("lead", "p2");
    repo.deliver("lead", &briefs, |receipt| {
        receipt["criteria"].as_array_mut().unwrap().pop();
    });
    repo.fails("lead", &CHECK, "criterion 2 is not answered");
    let briefs = repo.candidate("lead", "p2");
    repo.deliver("lead", &briefs, |_| {});
    repo.land("lead");

    let next = repo.plan_id("lead", &[LABEL]);
    repo.git(&["merge", "-q", "-s", "ours", "main"]);
    repo.commit("feature saved again");
    assert_eq!(repo.candidate("lead", &next).criteria(), [LABEL]);
}

#[test]
fn a_handoff_keeps_criteria_whoever_retires_the_plan() {
    for by in ["lead", "next"] {
        let repo = Repo::new();
        repo.plan("lead", &[SAVED, LABEL]);
        repo.ok(by, &["abandon", "main", "p1", "handoff"]);
        repo.plan("next", &[LABEL]);
        repo.commit("feature");
        let briefs = repo.candidate("next", "p2");
        assert_eq!(briefs.criteria(), [LABEL, SAVED]);
        repo.deliver("next", &briefs, honest);
        repo.fails("next", &CHECK, "criterion 2 failed");
    }
}

#[test]
fn retiring_a_plan_extends_overlapping_work_and_spares_the_rest() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.plan("lead", &[LABEL]);
    repo.plan("next", &[OTHER]);
    repo.commit("feature");
    let overlapping = repo.candidate("lead", "p2");
    assert_eq!(overlapping.criteria(), [LABEL]);
    repo.deliver("lead", &overlapping, |_| {});
    repo.ok("lead", &["check", "--plan", "p2", "main", "HEAD"]);
    let abandon = ["abandon", "main", "p1", "tidy up"];
    repo.fails("lead", &abandon, "p2 would inherit");
    repo.ok("lead", &["release", "main"]);
    repo.ok("lead", &abandon);
    repo.fails("lead", &CHECK, "criteria were added");
    let briefs = repo.candidate("lead", "p2");
    assert_eq!(briefs.criteria(), [LABEL, SAVED]);

    repo.git(&["switch", "-qc", "parallel", "main"]);
    repo.commit("version");
    let briefs = repo.candidate("next", "p3");
    assert_eq!(briefs.criteria(), [OTHER]);
    assert!(briefs.brief("reviewer").contains(SAVED));
    repo.deliver("next", &briefs, |_| {});
    repo.land("next");
    repo.git(&["switch", "-q", "work"]);
    repo.git(&["merge", "-q", "-s", "ours", "main"]);
    assert_eq!(repo.candidate("lead", "p2").criteria(), [LABEL, SAVED]);
}

#[test]
fn criteria_cannot_be_laundered_through_a_chain_of_plans() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.ok("lead", &["abandon", "main", "p1", "one"]);
    repo.plan("lead", &[LABEL, OTHER]);
    repo.ok("lead", &["abandon", "main", "p2", "two"]);
    repo.plan(
        "next",
        &[&OTHER.replace("review: The other", "probe:  the OTHER")],
    );
    repo.commit("feature");
    let criteria = repo.candidate("next", "p3").criteria();
    for text in [SAVED, LABEL, OTHER] {
        assert!(criteria.iter().any(|found| found == text), "{criteria:?}");
    }
}

#[test]
fn repeated_retirements_do_not_repeat_criteria_in_briefs() {
    let repo = Repo::new();
    for number in 1..=6 {
        repo.plan("lead", &[SAVED]);
        let id = format!("p{number}");
        repo.ok("lead", &["abandon", "main", &id, "again"]);
    }
    repo.plan("next", &[OTHER]);
    repo.commit("feature");
    let briefs = repo.candidate("next", "p7");
    assert_eq!(briefs.brief("verifier").matches(SAVED).count(), 1);
}

#[test]
fn inherited_probes_run_on_the_new_plan() {
    let repo = Repo::new();
    let source = repo.probe();
    repo.plan("lead", &[SAVED]);
    repo.commit("saved");
    repo.candidate("lead", "p1");
    repo.ok("lead", &["probe", "main", &source, "saved"]);
    let second = repo.plan_id("next", &[SAVED]);
    let early = repo.candidate("next", &second);
    repo.deliver("next", &early, |_| {});
    repo.ok("lead", &["abandon", "main", "p1", "handoff"]);
    repo.fails(
        "next",
        &["check", "--plan", &second, "main", "HEAD"],
        "has not passed",
    );

    repo.commit("feature");
    let candidate = ["candidate", "--plan", &second, "main", "HEAD", &second];
    repo.fails("next", &candidate, "a pinned probe failed");
    repo.commit("saved feature");
    let briefs = repo.candidate("next", &second);
    repo.deliver("next", &briefs, |_| {});
    repo.land("next");
}

#[test]
fn inherited_work_cannot_be_called_absent() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED]);
    repo.commit("feature");
    let briefs = repo.candidate("lead", "p1");
    repo.deliver("lead", &briefs, |receipt| {
        receipt["findings"] = json!([{"summary": "saved is missing", "evidence": "read code"}]);
    });
    repo.ok("lead", &["abandon", "main", "p1", "restarted"]);
    let second = repo.plan_id("lead", &[SAVED]);
    let third = repo.plan_id("next", &[OTHER]);
    let absent = |receipt: &mut Value| answer(receipt, "absent", "belongs to a retired plan");
    repo.commit("feature again");
    let briefs = repo.candidate("lead", &second);
    repo.deliver("lead", &briefs, absent);
    repo.fails("lead", &CHECK, "whose criteria this plan inherits");

    repo.git(&["switch", "-qc", "parallel", "main"]);
    repo.commit("version");
    let briefs = repo.candidate("next", &third);
    repo.deliver("next", &briefs, absent);
    repo.land("next");
    let status = repo.ok("next", &["status", "main"]);
    assert_eq!(status.matches("saved is missing").count(), 2, "{status}");
}

#[test]
fn a_claimed_user_drop_releases_nothing() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.commit("feature");
    repo.candidate("lead", "p1");
    let claim = "the user dropped this";
    repo.ok("lead", &["abandon", "main", "p1", claim]);
    let second = repo.plan_id("lead", &[LABEL]);
    let briefs = repo.candidate("lead", &second);
    assert_eq!(briefs.criteria(), [LABEL, SAVED]);
    repo.deliver("lead", &briefs, |receipt| {
        answer(receipt, "resolved", claim);
        receipt["criteria"][1]["result"] = json!("unknown");
        receipt["criteria"][1]["evidence"] = json!(claim);
    });
    repo.fails("lead", &CHECK, "criterion 2 is unknown");
}

#[test]
fn only_the_latest_exact_message_of_the_user_cancels_criteria() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.commit("feature");
    repo.candidate("lead", "p1");
    let cancel = ["cancel", "main", "p1"];
    repo.fails("lead", &cancel, "no abandoned plan p1");
    repo.ok("lead", &["abandon", "main", "p1", "smaller scope"]);
    let second = repo.plan_id("lead", &[LABEL]);
    let refusal = repo.fails("lead", &cancel, "only the user");
    assert!(refusal.contains(SAVED), "{refusal}");
    let phrase = refusal
        .split("this thread: ")
        .nth(1)
        .and_then(|rest| rest.lines().next())
        .unwrap();
    for (id, thread, author, body) in [
        ("m1", "lead", "agent", phrase.to_owned()),
        ("m2", "next", "user", phrase.to_owned()),
        ("m3", "lead", "user", "Yes".into()),
        ("m4", "lead", "user", format!("Do not {phrase}")),
        ("m5", "lead", "user", phrase.replace("p1", "p2")),
    ] {
        repo.message(id, thread, author, &body);
        repo.fails("lead", &cancel, "only the user");
    }
    repo.message("m6", "lead", "user", phrase);
    repo.message("m7", "lead", "user", "No, keep it");
    repo.fails("lead", &cancel, "only the user");
    assert_eq!(repo.candidate("lead", &second).criteria(), [LABEL, SAVED]);

    repo.message("m8", "lead", "user", phrase);
    let done = repo.ok("lead", &cancel);
    assert!(done.contains("user message m8"), "{done}");
    repo.fails("lead", &cancel, "no abandoned plan p1");
    assert!(
        repo.ok("lead", &["status", "main"])
            .contains("open holds\n  none")
    );
    let briefs = repo.candidate("lead", &second);
    assert_eq!(briefs.criteria(), [LABEL]);
    assert!(!briefs.brief("reviewer").contains(SAVED));
    repo.deliver("lead", &briefs, |_| {});
    repo.land("lead");
}

#[test]
fn an_open_plan_is_visible_to_a_new_lead_working_on_the_same_outcome() {
    let repo = Repo::new();
    repo.plan("lead", &[SAVED, LABEL]);
    repo.plan("next", &[LABEL]);
    repo.commit("feature");
    let briefs = repo.candidate("next", "p2");
    for role in ROLES {
        assert!(briefs.brief(role).contains(SAVED));
    }
    repo.ok("lead", &["abandon", "main", "p1", "handoff"]);
    let status = repo.ok("next", &["status", "main"]);
    assert!(
        status.contains("retired p1") && status.contains("inherits p1") && status.contains(SAVED),
        "{status}"
    );
}

#[test]
fn existing_unplanned_work_needs_an_independent_check() {
    let repo = Repo::new();
    let source = repo.probe();
    repo.commit("saved");
    repo.plan("lead", &[SAVED]);
    let briefs = repo.candidate("lead", "p1");
    repo.deliver("lead", &briefs, |_| {});
    repo.fails("lead", &CHECK, "predates this plan");
    repo.ok("lead", &["probe", "main", &source, "saved"]);
    let briefs = repo.candidate("lead", "p1");
    repo.deliver("lead", &briefs, |_| {});
    repo.land("lead");
}

#[test]
fn a_behavioral_promise_survives_an_attempt_to_relabel_it_as_inspection() {
    let repo = Repo::new();
    let source = repo.probe();
    repo.plan("lead", &[&SAVED.replace("review:", "probe:"), LABEL]);
    repo.ok("lead", &["abandon", "main", "p1", "handoff"]);
    repo.plan("next", &[LABEL]);
    repo.commit("feature");
    let briefs = repo.candidate("next", "p2");
    repo.deliver("next", &briefs, |receipt| {
        for item in receipt["criteria"].as_array_mut().unwrap() {
            item["probe"] = Value::Null;
        }
    });
    repo.fails("next", &CHECK, "cites no probe");
    repo.fails("next", &["probe", "main", &source, "saved"], "probe failed");
    repo.fails("next", &CHECK, "has not passed");
    let head = repo.commit("feature saved");
    repo.git(&["switch", "-qc", "fault"]);
    let fault = repo.commit("feature lost");
    repo.git(&["switch", "-q", "work"]);
    let cite = |receipt: &mut Value, counterexample: Value| {
        receipt["criteria"][1]["probe"] = json!(1);
        receipt["criteria"][1]["counterexample"] = counterexample;
    };
    let refused = |reason: &str| {
        let error = repo.fails("next", &CHECK, reason);
        for role in ROLES {
            let blocker = format!("{role}: criterion 2 {reason}");
            assert!(error.contains(&blocker), "{error}");
        }
    };

    let briefs = repo.candidate("next", "p2");
    assert_eq!(briefs.criteria()[1], SAVED.replace("review:", "probe:"));
    repo.deliver("next", &briefs, |receipt| cite(receipt, json!(DISPROOF)));
    refused("has 0 challenges of probe 1");

    let challenged = || {
        let attempt = repo.issue("next", "p2");
        let unplanted = ["challenge", "main", "2", "1", &head];
        repo.fails("next", &unplanted, "the candidate's content");
        let shown = repo.ok("next", &["challenge", "main", "2", "1", &fault]);
        assert!(shown.contains("probe rejected: exit status 1"), "{shown}");
        let briefs = repo.briefs("next", &attempt);
        for role in ROLES {
            assert!(briefs.brief(role).contains(&fault), "{role}");
        }
        briefs
    };
    repo.deliver("next", &challenged(), |receipt| cite(receipt, Value::Null));
    refused("needs a counterexample");
    repo.deliver("next", &challenged(), |receipt| {
        let evidence = receipt["criteria"][1]["evidence"].clone();
        cite(receipt, evidence);
    });
    refused("repeats its evidence as the counterexample");
    repo.deliver("next", &challenged(), |receipt| {
        cite(receipt, json!(DISPROOF));
    });
    repo.land("next");
}
