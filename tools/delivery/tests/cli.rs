#[path = "cli/challenge.rs"]
mod challenge;
mod t3;

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use t3::{Model, T3};

const ROLES: &str = r#"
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
[roles.implementer]
model = "astra"
effort = "medium"
"#;

const GATE: &str = "#!/usr/bin/env bash\nset -eu\nif git grep -q forbidden \"$1\" -- code; then echo refused; exit 1; fi\n";

struct Repo {
    dir: tempfile::TempDir,
    t3: T3,
}

fn command(root: &Path, program: &str, home: &Path, lead: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env("T3CODE_HOME", home)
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
        let repo = Self { dir, t3 };
        fs::create_dir(repo.root()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.org"]);
        fs::create_dir_all(repo.root().join(".agents")).unwrap();
        fs::create_dir_all(repo.root().join(".githooks")).unwrap();
        fs::write(repo.root().join(".agents/roles.toml"), ROLES).unwrap();
        fs::write(repo.root().join(".githooks/check.sh"), GATE).unwrap();
        repo.commit("start");
        repo.git(&["switch", "-qc", "work"]);
        repo.criteria("criteria", &["It works"]);
        repo
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = command(&self.root(), "git", self.dir.path(), "x")
            .args(args)
            .output()
            .unwrap();
        text(output).trim_end().to_owned()
    }

    fn commit(&self, content: &str) -> String {
        fs::write(self.root().join("code"), content).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", content]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn criteria(&self, name: &str, criteria: &[&str]) {
        let criteria: Vec<_> = criteria
            .iter()
            .map(|text| match text.trim() {
                "" => String::new(),
                promise => format!("review: {promise}"),
            })
            .collect();
        fs::write(self.dir.path().join(name), json!(criteria).to_string()).unwrap();
    }

    fn output(&self, lead: &str, args: &[&str]) -> Output {
        let home = self.dir.path().join("home");
        command(&self.root(), env!("CARGO_BIN_EXE_delivery"), &home, lead)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        text(self.output("lead", args))
    }

    fn fails(&self, args: &[&str], expected: &str) {
        self.fails_as("lead", args, expected);
    }

    fn fails_as(&self, lead: &str, args: &[&str], expected: &str) {
        let output = self.output(lead, args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted: {args:?}");
        assert!(error.contains(expected), "{error}");
    }

    fn plan(&self) {
        let file = self.dir.path().join("criteria");
        let plan = self.ok(&["plan", "main", file.to_str().unwrap()]);
        self.t3.builder("lead", "b1", &plan);
    }

    fn candidate(&self) -> Briefs {
        self.briefs(&self.ok(&["candidate", "main", "HEAD", "b1"]))
    }

    fn briefs(&self, output: &str) -> Briefs {
        let attempt = output
            .lines()
            .find_map(|line| line.strip_prefix("attempt "))
            .unwrap();
        let found = ["reviewer", "verifier"].map(|role| {
            let start = output
                .find(&format!("delivery {attempt} {role}\n"))
                .unwrap();
            let assignment = output[start..].split("\n\n").next().unwrap().trim();
            let fetch = format!("delivery brief main {attempt} {role}");
            assert!(assignment.contains(&fetch), "{output}");
            let brief = self.ok(&["brief", "main", attempt, role]);
            assert!(!output.contains(brief.trim()), "{output}");
            (role, assignment.to_owned(), brief)
        });
        Briefs(found)
    }

    fn deliver(&self, briefs: &Briefs, role: &str, edit: impl FnOnce(&mut Value)) {
        let mut receipt = briefs.receipt(role);
        edit(&mut receipt);
        self.t3
            .report("lead", role, briefs.assignment(role), &receipt.to_string());
    }

    fn clear(&self, briefs: &Briefs) {
        self.deliver(briefs, "reviewer", |_| {});
        self.deliver(briefs, "verifier", |_| {});
    }

    fn squash(&self, tree: &str) -> String {
        let tree = format!("{tree}^{{tree}}");
        let commit = self.git(&["commit-tree", &tree, "-p", "main", "-m", "squash"]);
        self.git(&["update-ref", "refs/heads/main", &commit]);
        commit
    }

    fn cleared(&self) -> Briefs {
        self.plan();
        self.commit("feature");
        let briefs = self.candidate();
        self.clear(&briefs);
        self.ok(&["check", "main", "HEAD"]);
        briefs
    }
}

struct Briefs([(&'static str, String, String); 2]);

impl Briefs {
    fn find(&self, role: &str) -> &(&'static str, String, String) {
        self.0.iter().find(|(name, ..)| *name == role).unwrap()
    }

    fn assignment(&self, role: &str) -> &str {
        &self.find(role).1
    }

    fn brief(&self, role: &str) -> &str {
        &self.find(role).2
    }

    fn receipt(&self, role: &str) -> Value {
        let line = self
            .brief(role)
            .lines()
            .find(|line| line.starts_with("{\"attempt\""))
            .unwrap();
        let mut receipt: Value = serde_json::from_str(line).unwrap();
        receipt["findings"] = json!([]);
        for criterion in receipt["criteria"].as_array_mut().unwrap() {
            criterion["result"] = json!("pass");
            criterion["evidence"] = json!("observed the expected file contents");
        }
        for hold in receipt["holds"].as_array_mut().unwrap() {
            hold["result"] = json!("resolved");
            hold["evidence"] = json!("checked again");
        }
        receipt
    }
}

fn finding(receipt: &mut Value) {
    receipt["findings"] = json!([{"summary": "loses data", "evidence": "saw it"}]);
}

#[test]
fn cleared_work_lands_and_closes_its_plan() {
    let repo = Repo::new();
    repo.cleared();
    repo.ok(&["check", "main", "HEAD"]);
    repo.fails(&["confirm", "main", "HEAD"], "still at");
    let landed = repo.squash("work");
    let shown = text(repo.output("delivery-worker", &["confirm", "main", &landed]));
    assert!(shown.contains("confirmed"), "{shown}");
    assert!(repo.ok(&["confirm", "main", &landed]).contains("already"));
    let proof: Value = serde_json::from_str(&repo.ok(&["evidence", "main", &landed])).unwrap();
    assert_eq!(proof["candidate"]["criteria"], json!(["review: It works"]));
    assert_eq!(proof["clearances"].as_array().unwrap().len(), 2);
    assert_eq!(
        proof["candidate"]["tree"],
        repo.git(&["rev-parse", "main^{tree}"])
    );
    let status = repo.ok(&["status", "main"]);
    assert!(
        !status.contains("plan p") && status.contains(&landed),
        "{status}"
    );
}

#[test]
fn criteria_are_validated_and_can_only_grow() {
    let repo = Repo::new();
    let file = repo.dir.path().join("criteria");
    let path = file.to_str().unwrap();
    for (criteria, error) in [
        (&[][..], "at least one"),
        (&["a", " a "][..], "repeated"),
        (&[" "][..], "empty"),
    ] {
        repo.criteria("criteria", criteria);
        repo.fails(&["plan", "main", path], error);
    }
    repo.criteria("criteria", &["a"]);
    assert_eq!(
        repo.ok(&["plan", "main", path]),
        repo.ok(&["plan", "main", path])
    );
    repo.t3
        .builder("lead", "b1", &repo.ok(&["plan", "main", path]));
    repo.fails_as("other", &["plan", "--plan", "p1", "main", path], "belongs");
    repo.criteria("criteria", &["b"]);
    repo.fails(&["plan", "--plan", "p1", "main", path], "only be added");
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.criteria("criteria", &["a", "b"]);
    repo.ok(&["plan", "--plan", "p1", "main", path]);
    repo.fails(&["check", "main", "HEAD"], "criteria were added");
}

#[test]
fn candidates_need_the_lead_the_base_and_a_builder() {
    let repo = Repo::new();
    repo.commit("feature");
    repo.fails(&["candidate", "main", "HEAD", "b1"], "no open plan");
    repo.plan();
    repo.fails_as(
        "other",
        &["candidate", "main", "HEAD", "b1"],
        "no open plan",
    );
    repo.fails(&["candidate", "main", "HEAD"], "name the implementer");
    repo.fails(&["candidate", "main", "HEAD", "nobody"], "not a worker");
    repo.fails(&["candidate", "main", "main", "b1"], "changes nothing");
    repo.squash("work~1");
    repo.fails(&["candidate", "main", "HEAD", "b1"], "does not contain");
}

#[test]
fn every_criterion_needs_a_pass_with_evidence_from_both_roles() {
    type Edit = fn(&mut Value);
    let edits: [(Edit, &str); 6] = [
        (
            |r| r["criteria"][0]["result"] = json!("unknown"),
            "is unknown",
        ),
        (|r| r["criteria"][0]["result"] = json!("fail"), "failed"),
        (|r| r["criteria"][0]["evidence"] = json!(" "), "no evidence"),
        (|r| r["criteria"] = json!([]), "not answered"),
        (|r| r["tree"] = json!("x"), "names tree"),
        (|r| r["extra"] = json!(1), "unknown field"),
    ];
    for (edit, error) in edits {
        let repo = Repo::new();
        repo.plan();
        repo.commit("feature");
        let briefs = repo.candidate();
        repo.deliver(&briefs, "reviewer", |_| {});
        repo.fails(&["check", "main", "HEAD"], "no completed verifier");
        repo.deliver(&briefs, "verifier", edit);
        repo.fails(&["check", "main", "HEAD"], error);
    }
}

#[test]
fn changed_criterion_in_worker_prompt_invalidates_clearance() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    let role = "reviewer";
    let prompt = briefs.brief(role).replace("It works", "It compiles");
    repo.t3
        .report("lead", role, &prompt, &briefs.receipt(role).to_string());
    repo.deliver(&briefs, "verifier", |_| {});
    repo.fails(&["check", "main", "HEAD"], "assigned brief differs");
}

#[test]
fn a_symbolic_alias_cannot_start_a_separate_ledger() {
    let repo = Repo::new();
    repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.fails(&["status", "HEAD"], "direct branch");
}

#[test]
fn a_late_report_from_another_plan_must_be_addressed() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let first = repo.candidate();
    repo.criteria("second", &["A second feature"]);
    let plan = repo.ok(&[
        "plan",
        "main",
        repo.dir.path().join("second").to_str().unwrap(),
    ]);
    repo.t3.builder("lead", "b2", &plan);
    repo.commit("more work");
    let second = repo.briefs(&repo.ok(&["candidate", "--plan", "p2", "main", "HEAD", "b2"]));
    repo.clear(&second);
    repo.deliver(&first, "reviewer", finding);
    repo.fails(&["check", "main", "HEAD"], "recorded after this attempt");
}

#[test]
fn a_second_result_for_a_role_is_refused() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.deliver(&briefs, "verifier", |_| {});
    repo.fails(&["check", "main", "HEAD"], "exactly one may");
}

#[test]
fn failures_outlive_retries_until_the_same_role_answers() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", finding);
    repo.deliver(&briefs, "verifier", |_| {});

    repo.commit("fixed");
    let briefs = repo.candidate();
    assert!(briefs.brief("reviewer").contains("loses data"));
    assert!(!briefs.brief("verifier").contains("loses data"));
    repo.deliver(&briefs, "reviewer", |receipt| receipt["holds"] = json!([]));
    repo.deliver(&briefs, "verifier", |_| {});
    repo.fails(&["check", "main", "HEAD"], "is not answered");

    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", |receipt| {
        receipt["holds"][0]["evidence"] = json!("saw it");
    });
    repo.deliver(&briefs, "verifier", |_| {});
    repo.fails(&["check", "main", "HEAD"], "no new evidence");

    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.ok(&["check", "main", "HEAD"]);
    let landed = repo.squash("work");
    assert!(repo.ok(&["status", "main"]).contains("loses data"));
    repo.ok(&["confirm", "main", &landed]);
    assert!(!repo.ok(&["status", "main"]).contains("loses data"));
}

#[test]
fn a_late_failure_of_an_old_attempt_blocks_the_new_one() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let old = repo.candidate();
    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.deliver(&old, "verifier", finding);
    repo.fails(&["check", "main", "HEAD"], "recorded after this attempt");
}

#[test]
fn a_late_failure_of_an_old_attempt_survives_a_pending_merge() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let old = repo.candidate();
    repo.clear(&repo.candidate());
    repo.ok(&["check", "main", "HEAD"]);
    repo.deliver(&old, "verifier", finding);
    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "recorded after this attempt");
    let status = repo.ok(&["status", "main"]);
    assert!(status.contains("QUARANTINED") && status.contains("loses data"));
}

#[test]
fn another_plan_sees_open_holds_but_absent_work_stays_held() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", finding);

    repo.criteria("second", &["Something else"]);
    let file = repo.dir.path().join("second");
    let plan = repo.ok(&["plan", "main", file.to_str().unwrap()]);
    repo.t3.builder("lead", "b2", &plan);
    repo.git(&["switch", "-qc", "second", "main"]);
    repo.commit("unrelated");
    repo.fails(&["candidate", "main", "HEAD", "b2"], "several plans");
    let second = ["--plan", "p2", "main", "HEAD"];
    let command = |name, rest: &[&'static str]| [&[name][..], &second, rest].concat();
    repo.fails(&command("candidate", &["b1"]), "already works for p1");
    let briefs = repo.briefs(&repo.ok(&command("candidate", &["b2"])));
    repo.deliver(&briefs, "reviewer", |receipt| {
        receipt["holds"][0]["result"] = json!("absent");
    });
    repo.deliver(&briefs, "verifier", |_| {});
    repo.ok(&["check", "main", "HEAD"]);
    repo.git(&["switch", "-q", "work"]);
    repo.fails(&["check", "main", "HEAD"], "is being merged");
    let landed = repo.squash("second");
    repo.ok(&["confirm", "main", &landed]);
    assert!(repo.ok(&["status", "main"]).contains("loses data"));
}

#[test]
fn clearance_ends_with_an_edit_or_a_target_move() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.commit("edited");
    repo.fails(&["check", "main", "HEAD"], "no open plan matches");
    repo.squash("main");
    repo.fails(&["check", "main", "HEAD~1"], "moved from");
}

#[test]
fn the_trusted_policy_decides_even_if_the_candidate_replaces_it() {
    let repo = Repo::new();
    repo.plan();
    fs::write(repo.root().join(".githooks/check.sh"), "exit 0\n").unwrap();
    repo.commit("forbidden");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    fs::create_dir(repo.root().join("nested")).unwrap();
    repo.fails(&["check", "main", "HEAD"], "refused");
    repo.fails(&["release", "main"], "no merge into main is pending");
}

#[test]
fn short_assignment_uses_a_fetched_brief_bound_to_the_receipt() {
    for valid in [true, false] {
        let repo = Repo::new();
        repo.plan();
        repo.commit("feature");
        let briefs = repo.candidate();
        for role in ["reviewer", "verifier"] {
            repo.deliver(&briefs, role, |receipt| {
                if !valid {
                    receipt["brief"] = json!("unrelated");
                }
            });
        }
        if valid {
            repo.ok(&["check", "main", "HEAD"]);
        } else {
            repo.fails(&["check", "main", "HEAD"], "assigned brief differs");
        }
    }
}

#[test]
fn a_complete_brief_in_the_prompt_is_still_accepted() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    for role in ["reviewer", "verifier"] {
        let receipt = briefs.receipt(role).to_string();
        repo.t3.report("lead", role, briefs.brief(role), &receipt);
    }
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn other_work_started_after_clearance_does_not_quarantine_a_valid_landing() {
    let repo = Repo::new();
    repo.cleared();
    repo.criteria("other", &["Other work"]);
    let plan = repo.ok(&[
        "plan",
        "main",
        repo.dir.path().join("other").to_str().unwrap(),
    ]);
    repo.t3.builder("lead", "b2", &plan);
    repo.git(&["switch", "-qc", "second", "main"]);
    repo.commit("unrelated");
    let second = repo.briefs(&repo.ok(&["candidate", "--plan", "p2", "main", "HEAD", "b2"]));
    repo.deliver(&second, "reviewer", finding);
    let landed = repo.squash("work");
    repo.ok(&["confirm", "main", &landed]);
    assert!(repo.ok(&["status", "main"]).contains("loses data"));
}

#[test]
fn same_plan_cannot_claim_a_hold_is_absent_on_a_different_tree() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    repo.deliver(&repo.candidate(), "reviewer", finding);
    repo.commit("edited");
    let retry = repo.candidate();
    repo.deliver(&retry, "reviewer", |r| {
        r["holds"][0]["result"] = json!("absent")
    });
    repo.deliver(&retry, "verifier", |_| {});
    repo.fails(&["check", "main", "HEAD"], "applies to this plan");
}

#[test]
fn release_frees_a_merge_that_did_not_happen() {
    let repo = Repo::new();
    repo.cleared();
    repo.fails(&["candidate", "main", "HEAD", "b1"], "awaits its merge");
    repo.ok(&["release", "main"]);
    repo.ok(&["check", "main", "HEAD"]);
    repo.squash("work");
    repo.fails(&["release", "main"], "run confirm instead");
}

#[test]
fn unexpected_landings_need_fresh_clearances_of_the_landed_tree() {
    let repo = Repo::new();
    repo.cleared();
    let checked = repo.git(&["rev-parse", "HEAD"]);
    repo.commit("sneaked in");
    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "not the cleared tree");
    repo.fails(&["check", "main", &checked], "moved from");
    repo.fails(&["confirm", "main", &landed], "run delivery recover");
    let briefs = repo.briefs(&repo.ok(&["recover", "main"]));
    repo.fails(&["confirm", "main", &landed], "no completed reviewer");
    repo.clear(&briefs);
    repo.ok(&["confirm", "main", &landed]);
    assert!(!repo.ok(&["status", "main"]).contains("QUARANTINED"));
}

#[test]
fn a_takeover_cannot_silently_borrow_a_quarantined_plan() {
    let repo = Repo::new();
    repo.cleared();
    repo.commit("unexpected");
    let bad = repo.squash("work");
    repo.fails(&["confirm", "main", &bad], "quarantined");
    repo.t3.execute(
        "INSERT INTO orchestration_v2_projection_threads VALUES('next', '{}');
         INSERT INTO orchestration_v2_projection_runs VALUES('next-run', 'next', 1, 'running', '{}', 'x');",
    );
    repo.t3.builder("next", "b2", &repo.ok(&["status", "main"]));
    repo.criteria("other", &["Different goal"]);
    let next = |args: &[&str]| text(repo.output("next", args));
    next(&[
        "plan",
        "main",
        repo.dir.path().join("other").to_str().unwrap(),
    ]);
    repo.git(&["switch", "-qc", "repair", "main"]);
    repo.commit("repaired");
    for args in [
        &["candidate", "main", "HEAD", "b2"][..],
        &["candidate", "--plan", "p2", "main", "HEAD", "b2"],
        &["probe", "main", "other"],
        &["replace", "main", "1", "other"],
    ] {
        repo.fails_as("next", args, "specify --plan p1");
    }
    let output = next(&["candidate", "--plan", "p1", "main", "HEAD", "b2"]);
    assert!(output.starts_with("plan p1\nattempt "));
    let briefs = repo.briefs(&output);
    assert!(briefs.brief("reviewer").contains("It works"));
}

#[test]
fn a_quarantined_target_can_be_repaired_or_restored() {
    for repair in [true, false] {
        let repo = Repo::new();
        let start = repo.git(&["rev-parse", "main"]);
        repo.cleared();
        repo.commit("sneaked in");
        let bad = repo.squash("work");
        repo.fails(&["confirm", "main", &bad], "quarantined");
        if repair {
            repo.git(&["switch", "-qc", "repair", "main"]);
            repo.commit("repaired");
            let briefs = repo.candidate();
            assert!(briefs.brief("reviewer").contains(&start));
            repo.clear(&briefs);
            repo.ok(&["check", "main", "HEAD"]);
            let landed = repo.squash("repair");
            repo.ok(&["confirm", "main", &landed]);
        } else {
            repo.squash(&start);
            repo.ok(&["recover", "main"]);
        }
        assert!(!repo.ok(&["status", "main"]).contains("QUARANTINED"));
    }
}

#[test]
fn even_a_different_passing_report_cannot_replace_a_clearance() {
    let repo = Repo::new();
    repo.cleared();
    repo.t3.execute(
        "UPDATE orchestration_v2_projection_messages
         SET payload_json = replace(payload_json, 'observed', 'changed evidence') WHERE role = 'assistant';
         UPDATE orchestration_v2_projection_subagents
         SET payload_json = replace(payload_json, 'observed', 'changed evidence')",
    );
    repo.fails(&["check", "main", "HEAD"], "cleared reports changed");
    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "cleared reports changed");
    assert!(repo.ok(&["status", "main"]).contains("QUARANTINED"));
}

#[test]
fn evidence_must_survive_the_merge() {
    let repo = Repo::new();
    repo.cleared();
    let landed = repo.squash("work");
    repo.t3.execute(
        "DELETE FROM orchestration_v2_projection_subagents WHERE payload_json LIKE '%verifier%'",
    );
    repo.fails(&["confirm", "main", &landed], "no completed verifier");
    assert!(repo.ok(&["status", "main"]).contains("QUARANTINED"));

    let repo = Repo::new();
    repo.cleared();
    let landed = repo.squash("work");
    repo.t3
        .execute("ALTER TABLE orchestration_v2_projection_subagents RENAME TO gone");
    repo.fails(&["confirm", "main", &landed], "no such table");
    repo.t3
        .execute("ALTER TABLE gone RENAME TO orchestration_v2_projection_subagents");
    repo.ok(&["confirm", "main", &landed]);
}

#[test]
fn a_landing_without_check_is_quarantined() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    repo.candidate();
    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "without a pending check");
    repo.ok(&["recover", "main"]);
}

#[test]
fn an_unfinished_attempt_cannot_hide_a_completed_finding() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let first = repo.candidate();
    repo.deliver(&first, "reviewer", finding);
    repo.deliver(&first, "verifier", |_| {});
    repo.t3.execute("UPDATE orchestration_v2_projection_subagents SET status = 'running' WHERE payload_json LIKE '%verifier%'");
    let later = repo.candidate();
    assert!(later.brief("reviewer").contains("loses data"));
    repo.clear(&later);
    repo.fails(&["check", "main", "HEAD"], "outstanding assignments");
    repo.t3.execute("UPDATE orchestration_v2_projection_subagents SET status = 'interrupted' WHERE status = 'running'");
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn unfinished_and_interrupted_tasks_never_clear_or_hide_failures() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    let status = |value: &str| {
        repo.t3.execute(&format!(
            "UPDATE orchestration_v2_projection_subagents SET status = '{value}'
             WHERE payload_json LIKE '%verifier%'"
        ));
    };
    status("running");
    repo.fails(&["check", "main", "HEAD"], "is still running");
    let second = repo.candidate();
    assert!(second.brief("verifier").contains("could not be read"));
    status("interrupted");
    repo.clear(&second);
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn origin_tracking_is_authoritative_and_worktrees_share_state() {
    let repo = Repo::new();
    repo.plan();
    let origin = repo.dir.path().join("origin");
    repo.git(&["init", "-q", "--bare", origin.to_str().unwrap()]);
    repo.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    repo.fails(&["status", "main"], "git fetch origin main");
    repo.git(&["push", "-q", "origin", "main"]);
    assert!(
        repo.ok(&["status", "main"])
            .contains("refs/remotes/origin/main")
    );
    repo.commit("feature");
    repo.candidate();

    let other = repo.dir.path().join("other");
    repo.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
    let home = repo.dir.path().join("home");
    let shown = command(&other, env!("CARGO_BIN_EXE_delivery"), &home, "lead")
        .args(["status", "main"])
        .output()
        .unwrap();
    let shown = text(shown);
    assert!(
        shown.contains("plan p1") && shown.contains("attempt "),
        "{shown}"
    );
    assert_eq!(repo.git(&["status", "--porcelain"]), "");

    repo.git(&["remote", "remove", "origin"]);
    repo.fails(&["candidate", "main", "HEAD", "b1"], "restore the origin");
}

#[test]
fn damaged_state_and_concurrent_commands_are_refused() {
    let repo = Repo::new();
    repo.plan();
    let directory = repo.root().join(".git/delivery");
    let find = |extension: &str| {
        fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|found| found == extension))
            .unwrap()
    };
    let lock = fs::File::open(find("lock")).unwrap();
    lock.lock().unwrap();
    repo.fails(&["release", "main"], "another delivery command");
    drop(lock);
    fs::write(find("json"), "{").unwrap();
    repo.fails(&["release", "main"], "is damaged");
}

#[test]
fn a_pinned_probe_must_pass_on_every_later_candidate() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    repo.plan();
    repo.git(&["switch", "-qc", "probes"]);
    let script = repo.root().join("probe.sh");
    fs::write(&script, "#!/bin/sh\ngrep -q \"$1\" code\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let source = format!("{}:probe.sh", repo.commit("probe"));
    repo.git(&["switch", "-q", "work"]);
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    let missing = source.replace("probe.sh", "missing");
    repo.fails(&["probe", "main", &missing], "gave no result");
    repo.ok(&["probe", "main", &source, "feature"]);
    repo.ok(&["check", "main", "HEAD"]);
    repo.ok(&["release", "main"]);
    repo.fails(&["probe", "main", &source, "saved"], "the probe failed");
    repo.fails(&["check", "main", "HEAD"], "has not passed");
    repo.commit("feature again");
    repo.fails(
        &["candidate", "main", "HEAD", "b1"],
        "a pinned probe failed",
    );
    repo.commit("feature saved");
    let briefs = repo.candidate();
    assert!(briefs.brief("verifier").contains("probe failed"));
    repo.clear(&briefs);
    repo.ok(&["check", "main", "HEAD"]);
}

const COMMANDS: [&str; 14] = [
    "plan",
    "candidate",
    "brief",
    "probe",
    "challenge",
    "replace",
    "status",
    "check",
    "confirm",
    "release",
    "recover",
    "abandon",
    "cancel",
    "evidence",
];

#[test]
fn help_is_short_and_specific() {
    let repo = Repo::new();
    let help = repo.ok(&["--help"]);
    assert!(help.len() <= 1000, "{} bytes", help.len());
    assert_eq!(help, repo.ok(&[]));
    for name in COMMANDS {
        assert!(help.contains(&format!("\n{name} ")), "{name}");
        let shown = repo.ok(&[name, "--help"]);
        assert!(shown.starts_with(&format!("delivery {name} ")), "{shown}");
        let limit = if name == "probe" { 650 } else { 500 };
        assert!(shown.len() <= limit, "{name}: {} bytes", shown.len());
        assert_eq!(shown, repo.ok(&[name, "-h"]));
    }
    for (name, part) in [
        ("plan", "JSON array"),
        ("candidate", "fresh worker"),
        ("probe", "PROBE_SOURCE"),
        ("probe", "10 minutes"),
        ("recover", "--plan <quarantined-id>"),
        ("abandon", "Holds stay open"),
    ] {
        assert!(repo.ok(&[name, "--help"]).contains(part), "{name}: {part}");
    }
}

#[test]
fn argument_errors_are_short() {
    let repo = Repo::new();
    for name in COMMANDS {
        let output = repo.output("lead", &[name]);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{name}");
        assert!(
            error.contains(&format!("usage: delivery {name} ")),
            "{error}"
        );
        assert!(error.len() <= 160, "{error}");
    }
    repo.fails(&["unknown", "main"], "unknown command");
    repo.fails(&["unknown", "--help"], "unknown command");
}

#[test]
fn candidate_recover_and_status_stay_short_with_many_criteria() {
    let repo = Repo::new();
    let criteria: Vec<_> = (0..40)
        .map(|n| format!("Promise {n} {}", "detail ".repeat(20)))
        .collect();
    let criteria: Vec<_> = criteria.iter().map(String::as_str).collect();
    repo.criteria("criteria", &criteria);
    repo.plan();
    assert!(
        repo.ok(&["status", "main"])
            .contains("40. review: Promise 39")
    );
    repo.commit("feature");
    let issued = repo.ok(&["candidate", "main", "HEAD", "b1"]);
    assert!(issued.len() <= 550, "{issued}");
    let briefs = repo.briefs(&issued);
    let status = repo.ok(&["status", "main"]);
    assert!(status.len() <= 800, "{status}");
    for role in ["reviewer", "verifier"] {
        assert!(status.contains(&format!("blocked: no completed {role}")));
        assert!(status.contains(briefs.assignment(role)), "{status}");
        assert!(briefs.brief(role).contains("40. \"review: Promise 39"));
    }

    repo.deliver(&briefs, "reviewer", |receipt| {
        receipt["findings"] = json!([
            {"summary": "loses data", "evidence": "saw it"},
            {"summary": "charges twice", "evidence": "saw it"}
        ]);
    });
    repo.fails(&["check", "main", "HEAD"], "loses data");
    let status = repo.ok(&["status", "main"]);
    assert!(status.len() <= 800, "{status}");
    assert!(status.contains("blocked: hold h2 was recorded"), "{status}");
    for finding in ["loses data", "charges twice"] {
        assert_eq!(status.matches(finding).count(), 1, "{status}");
    }

    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "quarantined");
    let recovery = repo.ok(&["recover", "main"]);
    assert!(recovery.len() <= 550, "{recovery}");
    let briefs = repo.briefs(&recovery);
    assert!(briefs.brief("reviewer").contains("charges twice"));
}

#[test]
fn candidate_shows_probe_evidence_only_when_it_stops() {
    let repo = Repo::new();
    repo.plan();
    let source = probe_source(&repo, "probes", WORKING);
    repo.commit("feature");
    repo.candidate();
    let shown = repo.ok(&["probe", "main", &source, "feature"]);
    assert!(shown.contains("probe passed"), "{shown}");
    assert!(!repo.ok(&AGAIN).contains("probe"));
    repo.commit("other");
    let output = repo.output("lead", &AGAIN);
    assert!(!output.status.success());
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(shown.contains("probe failed: exit status 1"), "{shown}");
    assert!(shown.contains(&source), "{shown}");
    assert!(repo.ok(&["status", "main"]).contains("probe did not pass"));
}

#[test]
fn status_lists_added_criteria_until_they_are_briefed() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    repo.candidate();
    repo.criteria("criteria", &["It works", "Added later"]);
    let file = repo.dir.path().join("criteria");
    repo.ok(&["plan", "--plan", "p1", "main", file.to_str().unwrap()]);
    let status = repo.ok(&["status", "main"]);
    assert!(status.contains("2. review: Added later"), "{status}");
    repo.candidate();
    let status = repo.ok(&["status", "main"]);
    assert!(!status.contains("Added later"), "{status}");
}

fn probe_source(repo: &Repo, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    repo.git(&["switch", "-qc", name, "main"]);
    let script = repo.root().join("probe.sh");
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let source = format!("{}:probe.sh", repo.commit(name));
    repo.git(&["switch", "-q", "work"]);
    source
}

const BROKEN: &str = "#!/opt/absent\n";
const WORKING: &str = "#!/bin/sh\ngrep -q \"$1\" code\n";
const AGAIN: [&str; 4] = ["candidate", "main", "HEAD", "b1"];

fn with_broken_probe() -> (Repo, String) {
    let repo = Repo::new();
    repo.plan();
    let broken = probe_source(&repo, "broken", BROKEN);
    let working = probe_source(&repo, "working", WORKING);
    repo.commit("feature");
    repo.candidate();
    repo.fails(&["probe", "main", &broken], "stays pinned");
    (repo, working)
}

fn agree(receipt: &mut Value) {
    for answer in receipt["replacements"].as_array_mut().unwrap() {
        answer["result"] = json!("pass");
        answer["evidence"] = json!("ran both scripts");
    }
}

#[test]
fn a_broken_probe_is_replaced_only_when_both_roles_agree() {
    let (repo, working) = with_broken_probe();
    repo.fails(&AGAIN, "a pinned probe failed: number 1");
    let shown = repo.ok(&["replace", "main", "1", &working, "feature"]);
    assert!(shown.contains("replace probe 1 by probe 2"), "{shown}");
    repo.fails(&["check", "main", "HEAD"], "has not passed");

    for refusing in ["reviewer", "verifier"] {
        type Edit = fn(&mut Value);
        let edits: [(Edit, &str); 5] = [
            (|r| r["replacements"] = json!([]), "is not answered"),
            (
                |r| r["replacements"][0]["result"] = json!("unknown"),
                "does not agree",
            ),
            (
                |r| r["replacements"][0]["evidence"] = json!(" "),
                "has no evidence",
            ),
            (
                |r| r["replacements"][0]["new"] = json!(3),
                "was not proposed",
            ),
            (
                |r| {
                    let answer = r["replacements"][0].clone();
                    r["replacements"].as_array_mut().unwrap().push(answer);
                },
                "is repeated",
            ),
        ];
        for (edit, error) in edits {
            let briefs = repo.candidate();
            for role in ["reviewer", "verifier"] {
                repo.deliver(&briefs, role, |receipt| {
                    agree(receipt);
                    if role == refusing {
                        edit(receipt);
                    }
                });
            }
            repo.fails(&["check", "main", "HEAD"], error);
        }
    }

    let briefs = repo.candidate();
    for role in ["reviewer", "verifier"] {
        assert!(briefs.brief(role).contains("replace probe 1"));
        repo.deliver(&briefs, role, agree);
    }
    repo.ok(&["check", "main", "HEAD"]);
    let landed = repo.squash("work");
    repo.ok(&["confirm", "main", &landed]);
    assert!(!repo.ok(&["status", "main"]).contains("did not pass"));
}

#[test]
fn an_agreed_replacement_covers_one_attempt_and_one_probe() {
    let (repo, working) = with_broken_probe();
    repo.ok(&["replace", "main", "1", &working, "feature"]);
    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", agree);
    repo.deliver(&briefs, "verifier", agree);
    repo.ok(&["check", "main", "HEAD"]);
    repo.fails(
        &["replace", "main", "1", &working, "feat"],
        "awaits its merge",
    );
    repo.ok(&["release", "main"]);

    repo.ok(&["replace", "main", "1", &working, "feat"]);
    let status = repo.ok(&["status", "main"]);
    assert!(status.contains("replace probe 1 by 3"), "{status}");
    repo.ok(&["check", "main", "HEAD"]);
    repo.ok(&["release", "main"]);

    let briefs = repo.candidate();
    assert!(briefs.brief("reviewer").contains("by probe 3"));
    repo.fails(&["check", "main", "HEAD"], "no completed reviewer");
    repo.deliver(&briefs, "verifier", agree);
    repo.deliver(&briefs, "reviewer", |receipt| {
        receipt["replacements"][0]["result"] = json!("fail");
        receipt["replacements"][0]["evidence"] = json!("weaker");
    });
    repo.fails(&["check", "main", "HEAD"], "does not agree");
    let briefs = repo.candidate();
    assert!(
        briefs
            .brief("reviewer")
            .contains("probe 3 cannot replace probe 1")
    );

    repo.commit("other");
    repo.fails(&AGAIN, "a pinned probe failed");
}

#[test]
fn replacements_need_a_failed_probe_and_a_passing_successor() {
    let (repo, working) = with_broken_probe();
    for number in ["0", "2", "-1", "x"] {
        repo.fails(
            &["replace", "main", number, &working, "feature"],
            "no pinned probe",
        );
    }
    repo.fails_as(
        "other",
        &["replace", "main", "1", &working, "feature"],
        "no open plan",
    );
    repo.fails(&["replace", "main", "1", "HEAD:probe.sh"], "not pinned");
    repo.fails(
        &["replace", "main", "1", &working, "absent"],
        "stays pinned",
    );
    let status = repo.ok(&["status", "main"]);
    assert!(
        status.contains("probe 2:") && !status.contains("proposed:"),
        "{status}"
    );
    repo.ok(&["replace", "main", "1", &working, "feature"]);
    repo.fails(
        &["replace", "main", "3", &working, "feat"],
        "has not failed",
    );
    repo.fails(&AGAIN, "a pinned probe failed: number 2");
    repo.ok(&["replace", "main", "2", &working, "feature"]);
    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", agree);
    repo.deliver(&briefs, "verifier", agree);
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn a_replacement_must_reject_a_counterexample() {
    let (repo, working) = with_broken_probe();
    let refused = |source: &str, reason: &str| {
        let args = ["replace", "main", "1", source];
        repo.fails(&args, "probe 1 stays required");
        repo.fails(&args, reason);
        let status = repo.ok(&["status", "main"]);
        assert!(
            !status.contains("probe 2:") && !status.contains("proposed:"),
            "{status}"
        );
        repo.fails(&AGAIN, "a pinned probe failed: number 1");
    };
    let grep = "grep -q feature code ||";
    for (name, body, reason) in [
        ("always", "exit 0".to_owned(), "exit status 0"),
        ("other", format!("{grep} exit 2"), "exit status 2"),
        ("absent", format!("{grep} /absent"), "exit status 127"),
        ("crash", format!("{grep} kill -SEGV $$"), "exit status 139"),
        (
            "setup",
            format!("{grep} {{ cat /absent; exit 1; }}"),
            "with a setup error",
        ),
    ] {
        let source = probe_source(&repo, name, &format!("#!/bin/sh\n{body}\n"));
        refused(&source, reason);
    }

    repo.ok(&["replace", "main", "1", &working, "feature"]);
    let base = repo.git(&["rev-parse", "main"]);
    let briefs = repo.candidate();
    for role in ["reviewer", "verifier"] {
        let brief = briefs.brief(role);
        assert!(
            brief.contains(&format!("negative control for probe 2: commit {base}")),
            "{brief}"
        );
        assert!(
            brief.contains("rejection: \"probe rejected: exit status 1"),
            "{brief}"
        );
        repo.deliver(&briefs, role, agree);
    }
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn a_planted_fault_can_be_the_counterexample() {
    let (repo, working) = with_broken_probe();
    repo.git(&["switch", "-qc", "fault"]);
    let fault = repo.commit("planted");
    repo.git(&["switch", "-q", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let replace = |against: &str| {
        let args = [
            "replace",
            "--plan",
            "p1",
            "--against",
            against,
            "main",
            "1",
            &working,
            "[sf][te]a",
        ];
        repo.output("lead", &args)
    };
    let plain = ["replace", "main", "1", &working, "[sf][te]a"];
    repo.fails(&plain, "probe 1 stays required");
    for (against, reason) in [
        ("fault", "full commit hash"),
        (&fault[..12], "full commit hash"),
        (&"0".repeat(40), "full commit hash"),
        (&head, "the candidate's content"),
    ] {
        let output = replace(against);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{against}");
        assert!(error.contains(reason), "{error}");
    }
    assert!(!repo.ok(&["status", "main"]).contains("probe 2:"));

    let shown = text(replace(&fault));
    assert!(shown.contains(&format!("control {fault}")), "{shown}");
    let briefs = repo.candidate();
    for role in ["reviewer", "verifier"] {
        let inspect = format!("inspect: git diff {fault} {head}");
        assert!(briefs.brief(role).contains(&inspect));
        repo.deliver(&briefs, role, agree);
    }
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn malformed_probe_sources_are_not_pinned() {
    let repo = Repo::new();
    repo.plan();
    let source = probe_source(&repo, "probes", WORKING);
    let head = repo.commit("feature");
    repo.clear(&repo.candidate());
    let (origin, _) = source.split_once(':').unwrap();
    for malformed in [
        "probe.sh".to_owned(),
        "probes:probe.sh".into(),
        format!("{}:probe.sh", &origin[..12]),
        format!("{}:probe.sh", "0".repeat(40)),
        format!("{origin}:"),
        format!("{origin}:absent"),
        format!("{origin}:code"),
        format!("{origin}:.agents"),
        format!("{origin}:./probe.sh"),
        format!("{origin}:../probe.sh"),
        format!("{head}:code"),
    ] {
        repo.fails(&["probe", "main", &malformed, "hunter2"], "was not pinned");
    }
    assert!(!repo.ok(&["status", "main"]).contains("probe "));
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn a_probe_that_cannot_run_is_recorded_and_replaceable() {
    let repo = Repo::new();
    repo.plan();
    let working = probe_source(&repo, "working", WORKING);
    let (origin, _) = working.split_once(':').unwrap();
    let link = format!("160000,{origin},module");
    repo.git(&["switch", "-q", "working"]);
    repo.git(&["update-index", "--add", "--cacheinfo", &link]);
    repo.git(&["commit", "-qm", "module"]);
    let source = format!("{}:probe.sh", repo.git(&["rev-parse", "HEAD"]));
    repo.git(&["switch", "-q", "work"]);
    repo.commit("feature");
    repo.clear(&repo.candidate());
    repo.fails(&["probe", "main", &source, "feature"], "stays pinned");
    repo.fails(&["check", "main", "HEAD"], "has not passed");
    repo.fails(&AGAIN, "a pinned probe failed");
    repo.ok(&["replace", "main", "1", &working, "feature"]);
    let briefs = repo.candidate();
    assert!(briefs.brief("reviewer").contains("probe could not run"));
    repo.deliver(&briefs, "reviewer", agree);
    repo.deliver(&briefs, "verifier", agree);
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn lost_output_and_interruptions_cannot_hide_a_probe() {
    let repo = Repo::new();
    repo.plan();
    let failing = probe_source(&repo, "failing", "#!/bin/sh\nexit 1\n");
    let slow = probe_source(&repo, "slow", "#!/bin/sh\ngrep -q done code || sleep 60\n");
    repo.commit("feature");
    repo.clear(&repo.candidate());
    let home = repo.dir.path().join("home");
    let start = |source: &str| {
        let full = fs::File::options().write(true).open("/dev/full").unwrap();
        command(&repo.root(), env!("CARGO_BIN_EXE_delivery"), &home, "lead")
            .env("TMPDIR", repo.dir.path())
            .args(["probe", "main", source])
            .stdout(full)
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    assert!(!start(&failing).wait().unwrap().success());
    let status = repo.ok(&["status", "main"]);
    assert!(status.contains("did not pass"), "{status}");
    repo.fails(&["probe", "main", &failing], "already failed");

    let mut child = start(&slow);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !repo.ok(&["status", "main"]).contains(&slow) {
        assert!(std::time::Instant::now() < limit);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    repo.fails(&["check", "main", "HEAD"], "has not passed");
    repo.fails(&["probe", "main", &slow], "already failed");

    let working = probe_source(&repo, "working", WORKING);
    repo.commit("done");
    repo.fails(&AGAIN, "a pinned probe failed: number 1");
    repo.ok(&["replace", "main", "1", &working, "done"]);
    let briefs = repo.candidate();
    assert!(briefs.brief("verifier").contains("no result was recorded"));
    assert!(!briefs.brief("verifier").contains("replace probe 2"));
    repo.deliver(&briefs, "reviewer", agree);
    repo.deliver(&briefs, "verifier", agree);
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn probe_argument_values_are_never_printed() {
    let (repo, working) = with_broken_probe();
    let mut shown = String::new();
    let mut run = |args: &[&str]| {
        let output = repo.output("lead", args);
        shown.push_str(&String::from_utf8_lossy(&output.stdout));
        shown.push_str(&String::from_utf8_lossy(&output.stderr));
    };
    run(&["probe", "main", &working, "hunter2"]);
    run(&["probe", "main", &working, "hunter2"]);
    run(&["replace", "main", "1", &working, "f[e]ature"]);
    run(&["replace", "main", "2", &working, "f[e]ature"]);
    run(&AGAIN);
    run(&["status", "main"]);
    let briefs = repo.candidate();
    for role in ["reviewer", "verifier"] {
        assert!(
            shown.contains(&format!(" {role}\nRun delivery brief")),
            "{shown}"
        );
        assert!(briefs.brief(role).contains("Proposed probe replacements"));
        shown.push_str(briefs.brief(role));
    }
    assert!(
        !shown.contains("hunter2") && !shown.contains("f[e]ature"),
        "{shown}"
    );
}

const ABANDON: [&str; 4] = ["abandon", "main", "p1", "the user moved this to a new lead"];

fn archive(repo: &Repo) -> Value {
    let path = fs::read_dir(repo.root().join(".git/delivery"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|found| found == "json"))
        .unwrap();
    let state: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    state["archived"].clone()
}

#[test]
fn a_new_lead_replaces_an_abandoned_plan_but_not_its_obligations() {
    let repo = Repo::new();
    repo.plan();
    let source = probe_source(&repo, "probes", WORKING);
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.ok(&["probe", "main", &source, "feature"]);
    repo.deliver(&briefs, "reviewer", finding);
    repo.t3.execute(
        "DELETE FROM orchestration_v2_projection_threads WHERE thread_id = 'lead';
         INSERT INTO orchestration_v2_projection_threads VALUES('next', '{}');
         INSERT INTO orchestration_v2_projection_runs VALUES('next-run', 'next', 1, 'running', '{}', 'x');",
    );
    let next = |args: &[&str]| text(repo.output("next", args));
    next(&ABANDON);
    repo.fails_as("next", &ABANDON, "no open plan p1");

    let archived = archive(&repo);
    assert_eq!(archived[0]["by"], "next");
    assert_eq!(archived[0]["reason"], ABANDON[3]);
    assert_eq!(archived[0]["plan"]["criteria"], json!(["review: It works"]));
    assert_eq!(archived[0]["plan"]["probes"][0]["args"], json!(["feature"]));

    repo.criteria("second", &["Something else"]);
    let file = repo.dir.path().join("second");
    let plan = next(&["plan", "main", file.to_str().unwrap()]);
    repo.t3.builder("next", "b2", &plan);
    let candidate = ["candidate", "main", "HEAD", "b2"];
    let report = |briefs: &Briefs, role: &str, receipt: Value| {
        let body = receipt.to_string();
        repo.t3.report("next", role, briefs.assignment(role), &body);
    };
    for skipping in ["reviewer", "verifier"] {
        let briefs = repo.briefs(&next(&candidate));
        for role in ["reviewer", "verifier"] {
            let brief = briefs.brief(role);
            for part in [
                ABANDON[3],
                "1. review: It works",
                &source,
                "could not be read",
            ] {
                assert!(brief.contains(part), "{part} in {brief}");
            }
            let mut receipt = briefs.receipt(role);
            if role == skipping {
                receipt["holds"].as_array_mut().unwrap().pop();
            }
            report(&briefs, role, receipt);
        }
        repo.fails_as("next", &["check", "main", "HEAD"], "is not answered");
    }
    repo.fails_as("next", &["check", "main", "HEAD"], "predates this plan");
    next(&["probe", "main", &source, "feature"]);
    let briefs = repo.briefs(&next(&candidate));
    for role in ["reviewer", "verifier"] {
        report(&briefs, role, briefs.receipt(role));
    }
    next(&["check", "main", "HEAD"]);
    let landed = repo.squash("work");
    next(&["confirm", "main", &landed]);
    assert!(next(&["status", "main"]).contains("open holds\n  none"));
}

#[test]
fn abandoning_records_late_failures_and_keeps_every_hold() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.deliver(&briefs, "reviewer", finding);
    repo.ok(&ABANDON);
    let status = repo.ok(&["status", "main"]);
    assert!(status.contains("loses data"), "{status}");
    assert_eq!(status.matches("p1 was abandoned").count(), 2, "{status}");
    assert!(!status.contains("plan p1 by"), "{status}");
}

#[test]
fn abandoning_needs_a_reason_and_settled_work() {
    let repo = Repo::new();
    repo.plan();
    repo.fails(&["abandon", "main", "p1", " "], "as the reason");
    repo.fails(&["abandon", "main", "p1"], "invalid arguments");
    repo.fails(&["abandon", "main", "p2", "x"], "no open plan p2");
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    let status = |from: &str, to: &str| {
        repo.t3.execute(&format!(
            "UPDATE orchestration_v2_projection_subagents SET status = '{to}'
             WHERE status = '{from}' AND payload_json LIKE '%verifier%'"
        ));
    };
    status("completed", "running");
    repo.fails(&ABANDON, "outstanding assignments");
    status("running", "completed");
    repo.ok(&ABANDON);

    let repo = Repo::new();
    repo.cleared();
    repo.fails(&ABANDON, "awaits its merge");
    repo.commit("sneaked in");
    let landed = repo.squash("work");
    repo.fails(&["confirm", "main", &landed], "quarantined");
    repo.fails(&ABANDON, "repairs the quarantined target");
    assert_eq!(archive(&repo), json!([]));

    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    repo.candidate();
    repo.squash("work");
    repo.fails(&ABANDON, "run confirm for it first");
}

#[test]
fn earlier_criteria_are_visible_without_becoming_new_requirements() {
    let repo = Repo::new();
    repo.plan();
    repo.ok(&ABANDON);
    assert_eq!(archive(&repo)[0]["plan"]["id"], "p1");
    assert!(repo.ok(&["status", "main"]).contains("open holds\n  none"));
    for name in ["parallel", "current"] {
        repo.criteria(name, &[name]);
        let plan = repo.ok(&["plan", "main", repo.dir.path().join(name).to_str().unwrap()]);
        if name == "current" {
            repo.t3.builder("lead", "b3", &plan);
        }
    }
    repo.commit("feature");
    let briefs = repo.briefs(&repo.ok(&["candidate", "--plan", "p3", "main", "HEAD", "b3"]));
    repo.ok(&["abandon", "main", "p2", "handoff"]);
    for role in ["reviewer", "verifier"] {
        let brief = briefs.brief(role);
        assert!(brief.contains("p1 (retired before a candidate)") && brief.contains("It works"));
        assert!(brief.contains("p2 (open)") && brief.contains("parallel"));
        assert_eq!(
            briefs.receipt(role)["criteria"].as_array().unwrap().len(),
            1
        );
    }
    repo.clear(&briefs);
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn plans_require_an_evidence_method_and_bind_the_initial_delegation() {
    let repo = Repo::new();
    let file = repo.dir.path().join("outcomes");
    let args = ["plan", "main", file.to_str().unwrap()];
    for outcome in ["Do it", "review: ", "probe:", "other: works"] {
        fs::write(&file, json!([outcome]).to_string()).unwrap();
        repo.fails(&args, "prefix an outcome");
    }
    repo.t3.builder(
        "lead",
        "early",
        "delivery build 00000000000000000000000000000000",
    );
    repo.plan();
    repo.commit("feature");
    repo.fails(
        &["candidate", "main", "HEAD", "early"],
        "was not delegated for build",
    );
    repo.candidate();
}

fn approved() -> (Repo, String) {
    let repo = Repo::new();
    let criteria = json!(["review: It works", "user: It looks right"]);
    fs::write(repo.dir.path().join("criteria"), criteria.to_string()).unwrap();
    repo.plan();
    repo.commit("feature");
    let briefs = repo.candidate();
    repo.clear(&briefs);
    let receipt = briefs.receipt("reviewer");
    let approve = format!("approve {} 2", receipt["attempt"].as_str().unwrap());
    repo.fails(&["check", "main", "HEAD"], &approve);
    say(&repo, 1, &approve, json!({}));
    say(&repo, 2, "No, stop.", json!({}));
    repo.fails(&["check", "main", "HEAD"], &approve);
    say(&repo, 3, &approve, json!({}));
    repo.ok(&["check", "main", "HEAD"]);
    (repo, approve)
}

fn say(repo: &Repo, order: u32, message: &str, extra: Value) {
    let mut payload = json!({"text": message, "createdBy": "user", "creationSource": "web"});
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let payload = payload.to_string().replace('\'', "''");
    repo.t3.execute(&format!(
        "INSERT INTO orchestration_v2_projection_messages
         VALUES('say-{order}', 'lead', NULL, 'user', 0, '{order}', '{payload}')"
    ));
}

#[test]
fn a_recorded_approval_survives_unrelated_messages_and_repetition() {
    let (repo, approve) = approved();
    say(&repo, 4, "How is the other project going?", json!({}));
    repo.ok(&["check", "main", "HEAD"]);
    say(&repo, 5, &approve, json!({}));
    let withdrawal = approve.replace("approve", "stop");
    say(&repo, 6, &withdrawal, json!({"createdBy": "agent"}));
    say(&repo, 7, "And the weather?", json!({}));
    let landed = repo.squash("work");
    repo.ok(&["confirm", "main", &landed]);
    let proof: Value = serde_json::from_str(&repo.ok(&["evidence", "main", &landed])).unwrap();
    assert_eq!(proof["clearances"][2]["run"], "say-3");
}

#[test]
fn a_later_withdrawal_naming_the_attempt_stops_confirmation() {
    for extra in [json!({}), json!({"attachments": [{}]})] {
        let (repo, approve) = approved();
        let withdrawal = approve.to_uppercase().replace("APPROVE", "do not merge");
        say(&repo, 4, &withdrawal, extra);
        say(&repo, 5, "What is next?", json!({}));
        repo.fails(&["check", "main", "HEAD"], "withdrew it");
        let landed = repo.squash("work");
        repo.fails(&["confirm", "main", &landed], "withdrew it");
        assert!(repo.ok(&["status", "main"]).contains("QUARANTINED"));
    }
}

#[test]
fn a_missing_or_changed_recorded_approval_stops_confirmation() {
    for change in [
        "DELETE FROM orchestration_v2_projection_messages WHERE message_id = 'say-3'",
        "UPDATE orchestration_v2_projection_messages SET payload_json =
         json_set(payload_json, '$.text', 'yes') WHERE message_id = 'say-3'",
        "UPDATE orchestration_v2_projection_messages SET payload_json =
         json_set(payload_json, '$.createdBy', 'agent') WHERE message_id = 'say-3'",
        "UPDATE orchestration_v2_projection_messages SET thread_id = 'other'
         WHERE message_id = 'say-3'",
    ] {
        let (repo, approve) = approved();
        repo.t3.execute(change);
        say(&repo, 4, &approve, json!({}));
        let landed = repo.squash("work");
        repo.fails(&["confirm", "main", &landed], "missing or changed");
        assert!(repo.ok(&["status", "main"]).contains("QUARANTINED"));
    }
}

#[test]
fn recovery_of_an_exact_squash_preserves_intent_provenance() {
    for tamper in [false, true] {
        let repo = Repo::new();
        repo.plan();
        fs::write(repo.root().join("INTENT.md"), "Approved").unwrap();
        let intent = repo.commit("intent");
        let markers = repo.root().join(".git/intent-commits");
        fs::create_dir(&markers).unwrap();
        fs::write(markers.join(&intent), &intent).unwrap();
        repo.commit("feature");
        let briefs = repo.candidate();
        repo.clear(&briefs);
        repo.ok(&["check", "main", "HEAD"]);
        if tamper {
            fs::write(repo.root().join("INTENT.md"), "Changed").unwrap();
            repo.commit("tamper");
        }
        let landed = repo.squash("work");
        let recovery = repo.briefs(&repo.ok(&["recover", "main"]));
        repo.clear(&recovery);
        if tamper {
            repo.fails(
                &["confirm", "main", &landed],
                "no commit of the intent tool",
            );
        } else {
            repo.ok(&["confirm", "main", &landed]);
        }
    }
}

fn choose(repo: &Repo, text: &str) {
    let directory = repo.root().join(".git/agents");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("roles.toml"), text).unwrap();
}

const CHOSEN: &str = "[reviewer]\nprovider = \"codex_second\"\nmodel = \"gpt-6.2-sol\"\n";
const SOL: Model = ("codex_second", "gpt-6.2-sol", &[]);
const ASTRA: Model = ("codex", "gpt-6.3-astra", &[("reasoningEffort", "high")]);

fn report_from(repo: &Repo, briefs: &Briefs, role: &str, model: Model) {
    let receipt = briefs.receipt(role).to_string();
    repo.t3
        .report_from("lead", role, model, briefs.assignment(role), &receipt);
}

fn check(repo: &Repo, refusal: Option<&str>) {
    match refusal {
        Some(refusal) => repo.fails(&["check", "main", "HEAD"], refusal),
        None => {
            repo.ok(&["check", "main", "HEAD"]);
        }
    }
}

#[test]
fn the_locally_chosen_reviewer_replaces_the_project_default() {
    for (model, refusal) in [
        (SOL, None),
        (ASTRA, Some("instead of codex_second")),
        (
            ("codex_second", "gpt-6.3-astra", &[][..]),
            Some("instead of gpt-6.2-sol"),
        ),
    ] {
        let repo = Repo::new();
        choose(&repo, CHOSEN);
        repo.plan();
        repo.commit("feature");
        let briefs = repo.candidate();
        report_from(&repo, &briefs, "reviewer", model);
        repo.deliver(&briefs, "verifier", |_| {});
        check(&repo, refusal);
    }
}

#[test]
fn the_locally_chosen_verifier_replaces_the_project_default() {
    let flash = "opencode-go/deepseek-v4.1-flash";
    for (model, refusal) in [
        (SOL, None),
        (
            ("opencode", flash, &[("variant", "high")][..]),
            Some("instead of codex_second"),
        ),
    ] {
        let repo = Repo::new();
        choose(&repo, &CHOSEN.replace("reviewer", "verifier"));
        repo.plan();
        repo.commit("feature");
        let briefs = repo.candidate();
        repo.deliver(&briefs, "reviewer", |_| {});
        report_from(&repo, &briefs, "verifier", model);
        check(&repo, refusal);
    }
}

#[test]
fn a_misspelled_local_option_cannot_clear_a_lower_effort() {
    let flash = "opencode-go/deepseek-v4.1-flash";
    let chosen = |option: &str| {
        format!(
            "[verifier]\nprovider = \"opencode\"\nmodel = \"{flash}\"\n\
             option = \"{option}\"\neffort = \"high\"\n"
        )
    };
    for (option, recorded, refusal) in [
        (
            "varient",
            &[("variant", "low")][..],
            Some("no option varient"),
        ),
        ("varient", &[], Some("no option varient")),
        ("variant", &[("variant", "low")], Some("different effort")),
        ("variant", &[("variant", "high")], None),
    ] {
        let repo = Repo::new();
        choose(&repo, &chosen(option));
        repo.plan();
        repo.commit("feature");
        let briefs = repo.candidate();
        repo.deliver(&briefs, "reviewer", |_| {});
        report_from(&repo, &briefs, "verifier", ("opencode", flash, recorded));
        check(&repo, refusal);
    }
}

#[test]
fn a_candidate_cannot_choose_its_own_reviewer() {
    for (model, refusal) in [
        (ASTRA, None),
        (
            ("codex", "gpt-6.2-sol", ASTRA.2),
            Some("instead of gpt-6.3-astra"),
        ),
    ] {
        let repo = Repo::new();
        repo.plan();
        let edited = ROLES.replace("gpt-6.3-astra", "gpt-6.2-sol");
        fs::write(repo.root().join(".agents/roles.toml"), edited).unwrap();
        repo.commit("feature");
        assert!(
            repo.git(&["show", "HEAD:.agents/roles.toml"])
                .contains("sol")
        );
        let briefs = repo.candidate();
        report_from(&repo, &briefs, "reviewer", model);
        repo.deliver(&briefs, "verifier", |_| {});
        check(&repo, refusal);
    }
}

#[test]
fn a_later_local_choice_affects_only_new_attempts() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let first = repo.candidate();
    choose(&repo, CHOSEN);
    repo.clear(&first);
    repo.ok(&["check", "main", "HEAD"]);
    repo.ok(&["release", "main"]);

    let second = repo.candidate();
    let status = repo.ok(&["status", "main"]);
    assert!(!status.contains("could not be read"), "{status}");
    report_from(&repo, &second, "reviewer", SOL);
    repo.deliver(&second, "verifier", |_| {});
    repo.ok(&["check", "main", "HEAD"]);
}

#[test]
fn only_a_broken_choice_for_the_gate_roles_stops_the_candidate() {
    let repo = Repo::new();
    repo.plan();
    repo.commit("feature");
    let extra = format!("{CHOSEN}extra = 1\n");
    for (text, error) in [
        ("[", "agents/roles.toml"),
        (&extra, "unknown field"),
        (&format!("{CHOSEN}effort = \"high\"\n"), "set together"),
    ] {
        choose(&repo, text);
        repo.fails(&["candidate", "main", "HEAD", "b1"], error);
    }
    choose(&repo, &extra.replace("reviewer", "implementer"));
    let briefs = repo.candidate();
    repo.clear(&briefs);
    repo.ok(&["check", "main", "HEAD"]);
}
