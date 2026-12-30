use super::*;

const PROBE: &str = "probe: Saves survive a restart";
const SECOND: &str = "probe: Saves are encrypted";
const DESIGN: &str = "architecture: State stays bounded";
const REVIEW: &str = "review: It reads well";
const STRICT: &str = "#!/bin/sh
grep -q \"$1\" code || { echo \"probe: the word $1 is missing\"; exit 1; }
";
const STALE: &str = "parent";
const DISPROOF: &str = "a restart that loses the last write would break this";

struct Work {
    repo: Repo,
    issued: String,
    head: String,
}

impl Work {
    fn new(criteria: &[&str]) -> Self {
        let repo = Repo::new();
        let file = repo.dir.path().join("criteria");
        fs::write(file, json!(criteria).to_string()).unwrap();
        repo.plan();
        let head = repo.commit("feature encrypted");
        let mut work = Self {
            repo,
            issued: String::new(),
            head,
        };
        work.issue();
        work
    }

    fn pinned(criteria: &[&str]) -> Self {
        let work = Self::new(criteria);
        work.pin("strict", STRICT, "feature");
        work
    }

    fn issue(&mut self) {
        self.issued = self.repo.ok(&AGAIN);
    }

    fn pin(&self, name: &str, body: &str, argument: &str) -> String {
        let source = probe_source(&self.repo, name, body);
        self.repo.ok(&["probe", "main", &source, argument]);
        source
    }

    fn fault(&self, name: &str, content: &str) -> String {
        self.repo.git(&["switch", "-qc", name, "work"]);
        let commit = self.repo.commit(content);
        self.repo.git(&["switch", "-q", "work"]);
        commit
    }

    fn graft(&self, content: &str, parents: &[&str]) -> String {
        let tree = format!("{content}^{{tree}}");
        let mut args = vec!["commit-tree", &tree, "-m", "grafted"];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        self.repo.git(&args)
    }

    fn challenge(&self, criterion: &str, probe: &str, fault: &str) -> String {
        self.repo
            .ok(&["challenge", "main", criterion, probe, fault])
    }

    fn refused(&self, criterion: &str, probe: &str, fault: &str, reason: &str) {
        self.repo
            .fails(&["challenge", "main", criterion, probe, fault], reason);
    }

    fn briefs(&self) -> Briefs {
        self.repo.briefs(&self.issued)
    }

    fn deliver(&self, briefs: &Briefs, cited: &[u64], edited: &str, edit: impl Fn(&mut Value)) {
        for role in ["reviewer", "verifier"] {
            self.repo.deliver(briefs, role, |receipt| {
                answer(briefs.brief(role), receipt, cited);
                if role == edited {
                    edit(receipt);
                }
            });
        }
    }

    fn clear(&self, cited: &[u64]) {
        self.deliver(&self.briefs(), cited, "", |_| {});
    }

    fn check(&self) -> String {
        self.repo.ok(&["check", "main", "HEAD"])
    }

    fn blocked(&self, reason: &str) {
        self.repo.fails(&["check", "main", "HEAD"], reason);
    }

    fn blocked_naming(&self, parts: &[&str]) {
        let output = self.repo.output("lead", &["check", "main", "HEAD"]);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted without {parts:?}");
        for part in parts {
            assert!(error.contains(part), "{part} in {error}");
        }
    }

    fn holds(&self) -> usize {
        let status = self.repo.ok(&["status", "main"]);
        let (_, holds) = status.split_once("\nopen holds\n").unwrap();
        assert!(!holds.contains(" for the reviewer"), "{holds}");
        holds.matches(" for the verifier").count()
    }

    fn edit_state(&self, edit: impl FnOnce(&mut Value)) {
        let path = fs::read_dir(self.repo.root().join(".git/delivery"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|found| found == "json"))
            .unwrap();
        let mut state: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        edit(&mut state);
        fs::write(path, state.to_string()).unwrap();
    }
}

fn answer(brief: &str, receipt: &mut Value, cited: &[u64]) {
    let mut cited = cited.iter();
    for criterion in receipt["criteria"].as_array_mut().unwrap() {
        let id = criterion["id"].as_u64().unwrap();
        let listed = |kind: &str| brief.contains(&format!("\n{id}. \"{kind}: "));
        if listed("probe") {
            criterion["probe"] = json!(cited.next().unwrap());
        }
        if listed("probe") || listed("architecture") {
            assert!(criterion.get("counterexample").is_some(), "{criterion}");
            criterion["counterexample"] = json!(DISPROOF);
        }
    }
}

fn evidence(repo: &Repo, landed: &str) -> Value {
    serde_json::from_str(&repo.ok(&["evidence", "main", landed])).unwrap()
}

#[test]
fn a_passing_probe_without_a_rejected_fault_cannot_clear() {
    let work = Work::pinned(&[PROBE]);
    work.clear(&[1]);
    work.blocked("challenge");
    let status = work.repo.ok(&["status", "main"]);
    assert!(status.contains("challenges 0 of 1"), "{status}");
    assert!(!status.contains("evidence ready"), "{status}");
    let landed = work.repo.squash("work");
    work.repo
        .fails(&["confirm", "main", &landed], "without a pending check");
    assert!(work.repo.ok(&["status", "main"]).contains("QUARANTINED"));
}

#[test]
fn a_challenged_candidate_lands_with_its_complete_evidence() {
    let work = Work::pinned(&[REVIEW, PROBE, DESIGN]);
    let fault = work.fault("fault", "nothing");
    let shown = work.challenge("2", "1", &fault);
    assert!(shown.contains("probe rejected: exit status 1"), "{shown}");
    assert!(shown.contains("| probe: the word *** is missing"));
    assert_eq!(work.holds(), 0);
    work.clear(&[1]);
    work.check();
    work.refused("2", "1", &fault, "awaits its merge");
    let landed = work.repo.squash("work");
    work.repo.ok(&["confirm", "main", &landed]);

    let proof = evidence(&work.repo, &landed);
    assert_eq!(proof["commit"], json!(landed));
    let tree = work.repo.git(&["rev-parse", "main^{tree}"]);
    let gate = proof["gate"].as_object().unwrap();
    assert_eq!(gate["status"], 0);
    assert_eq!(gate["head"], json!(work.head));
    assert_eq!(gate["tree"], json!(tree));
    assert_eq!(gate["trusted"], proof["candidate"]["trusted"]);
    let challenges = proof["candidate"]["challenges"].as_array().unwrap();
    assert_eq!(challenges.len(), 1);
    assert_eq!(challenges[0]["criterion"], 2);
    assert_eq!(challenges[0]["probe"], 1);
    assert_eq!(challenges[0]["control"], json!(fault));
    let rejection = challenges[0]["rejection"].as_str().unwrap();
    assert!(rejection.contains(&format!("control {fault}")));
    let clearances = proof["clearances"].as_array().unwrap();
    assert_eq!(clearances.len(), 2);
    for clearance in clearances {
        assert!(clearance["body"].as_str().unwrap().contains(DISPROOF));
    }
}

#[test]
fn trivial_controls_fail_and_stay_as_verifier_holds() {
    let say = "echo 'probe: it is missing'";
    let grep = "grep -q feature code ||";
    for (body, reason) in [
        (format!("{say}; exit 0"), "exit status 0"),
        (format!("{grep} exit 1"), "no 'probe: ' line"),
        (
            format!("{grep} {{ echo 'probe:'; exit 1; }}"),
            "no 'probe: ' line",
        ),
        (
            format!("{grep} {{ echo 'probe:   '; exit 1; }}"),
            "no 'probe: ' line",
        ),
        (
            format!("{grep} {{ echo missing; exit 1; }}"),
            "no 'probe: ' line",
        ),
        (format!("{grep} {{ {say}; exit 2; }}"), "exit status 2"),
        (format!("{grep} {{ {say}; /absent; }}"), "exit status 127"),
        (
            format!("{grep} {{ {say}; kill -SEGV $$; }}"),
            "exit status 139",
        ),
        (
            format!("{grep} {{ {say}; cat /absent; exit 1; }}"),
            "with a setup error",
        ),
        (
            format!("{grep} {{ {say}; echo 'probe: setup: no disk'; exit 1; }}"),
            "inconclusive",
        ),
    ] {
        let work = Work::new(&[PROBE]);
        work.pin("weak", &format!("#!/bin/sh\n{body}\n"), "x");
        let fault = work.fault("fault", "nothing");
        work.refused("1", "1", &fault, reason);
        assert_eq!(work.holds(), 1, "{body}");
        work.clear(&[1]);
        work.blocked_naming(&["challenge", &fault]);
    }
}

#[test]
fn a_failed_challenge_binds_the_next_verifier_even_after_a_good_one() {
    let mut work = Work::pinned(&[PROBE]);
    let harmless = work.fault("harmless", "feature renamed");
    let fault = work.fault("fault", "nothing");
    work.refused("1", "1", &harmless, "exit status 0");
    work.refused("1", "1", &harmless, "exit status 0");
    assert_eq!(work.holds(), 2);
    work.challenge("1", "1", &fault);
    assert_eq!(work.holds(), 2);
    work.clear(&[1]);
    work.blocked("was recorded after this attempt started");

    work.issue();
    work.challenge("1", "1", &fault);
    let briefs = work.briefs();
    assert!(briefs.brief("verifier").contains(&harmless));
    assert_eq!(
        briefs.receipt("verifier")["holds"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(briefs.receipt("reviewer")["holds"], json!([]));
    work.deliver(&briefs, &[1], "verifier", |receipt| {
        receipt["holds"].as_array_mut().unwrap().pop();
    });
    work.blocked("is not answered");

    work.issue();
    work.challenge("1", "1", &fault);
    work.clear(&[1]);
    work.check();
    let landed = work.repo.squash("work");
    work.repo.ok(&["confirm", "main", &landed]);
    assert_eq!(work.holds(), 0);
}

#[test]
fn malformed_challenges_never_count() {
    let mut work = Work::pinned(&[PROBE, REVIEW, DESIGN]);
    let fault = work.fault("fault", "nothing");
    let same = work.graft(&work.head, &[&work.head]);
    for criterion in ["0", "2", "3", "4", "-1", "x", ""] {
        work.refused(criterion, "1", &fault, "criterion");
    }
    for probe in ["0", "2", "-1", "x", ""] {
        work.refused("1", probe, &fault, "probe");
    }
    for control in ["fault", &fault[..12], &"0".repeat(40), "HEAD", ""] {
        work.refused("1", "1", control, "full commit hash");
    }
    for control in [&work.head, &same] {
        work.refused("1", "1", control, "the candidate's content");
    }
    work.repo.fails_as(
        "other",
        &["challenge", "main", "1", "1", &fault],
        "no open plan",
    );
    work.repo.fails_as(
        "other",
        &["challenge", "--plan", "p1", "main", "1", "1", &fault],
        "belongs to lead",
    );
    work.clear(&[1]);
    work.blocked("challenge");

    work.issue();
    let args = ["challenge", "--plan", "p1", "main", "1", "1", &fault];
    work.repo.ok(&args);
    work.clear(&[1]);
    work.check();
}

#[test]
fn challenges_need_a_candidate_and_a_probe_that_passes_on_it() {
    let repo = Repo::new();
    repo.plan();
    let head = repo.commit("feature");
    repo.fails(&["challenge", "main", "1", "1", &head], "no candidate");

    let mut work = Work::pinned(&[PROBE]);
    let fault = work.fault("fault", "nothing");
    let absent = probe_source(&work.repo, "absent", STRICT);
    work.repo
        .fails(&["probe", "main", &absent, "saved"], "the probe failed");
    work.refused("1", "2", &fault, "passed on this candidate");
    work.repo.commit("feature saved");
    work.issue();
    work.refused("1", "2", &fault, STALE);
    let fresh = work.fault("fresh", "nothing");
    work.challenge("1", "2", &fresh);
    work.clear(&[2]);
    work.check();
}

#[test]
fn a_fault_needs_exactly_one_parent_with_the_candidates_tree() {
    let work = Work::pinned(&[PROBE]);
    let head = work.head.as_str();
    let fault = work.fault("fault", "nothing");
    let rebuilt = work.graft(head, &["main"]);
    assert_ne!(rebuilt, head);
    for parents in [
        &[][..],
        &["main"],
        &[&fault],
        &[head, "main"],
        &["main", head],
        &[head, &rebuilt],
    ] {
        let control = work.graft(&fault, parents);
        work.refused("1", "1", &control, STALE);
    }
    assert_eq!(work.holds(), 0);
    let status = work.repo.ok(&["status", "main"]);
    assert!(status.contains("challenges 0 of 1"), "{status}");

    let control = work.graft(&fault, &[&rebuilt]);
    work.challenge("1", "1", &control);
    work.clear(&[1]);
    work.check();
    let landed = work.repo.squash("work");
    work.repo.ok(&["confirm", "main", &landed]);
}

#[test]
fn a_rejection_needs_a_diagnostic_the_passing_run_did_not_print() {
    let progress = "echo 'probe: opening saves'; echo 'probe: reading saves'";
    let grep = "grep -q feature code";
    for body in [
        format!("{progress}; {grep} || exit 1"),
        format!("{grep} || {{ echo 'probe: reading saves'; exit 1; }}; {progress}"),
        format!("{grep} || {{ {{ {progress}; }} >&2; exit 1; }}; {progress}"),
        format!("{progress}; {grep} || {{ echo 'test saves ... FAILED'; exit 1; }}"),
    ] {
        let work = Work::new(&[PROBE]);
        work.pin("chatty", &format!("#!/bin/sh\n{body}\n"), "x");
        let fault = work.fault("fault", "nothing");
        work.refused("1", "1", &fault, "'probe: ' line");
        assert_eq!(work.holds(), 1, "{body}");
        work.clear(&[1]);
        work.blocked_naming(&["challenge", &fault]);
    }

    let work = Work::new(&[PROBE]);
    let cause = "probe: the save is lost";
    let body = format!("#!/bin/sh\n{progress}\n{grep} || {{ echo '{cause}'; exit 1; }}\n");
    work.pin("chatty", &body, "x");
    let shown = work.challenge("1", "1", &work.fault("fault", "nothing"));
    assert!(shown.contains(&format!("| {cause}\n")), "{shown}");
    assert_eq!(work.holds(), 0);
    work.clear(&[1]);
    work.check();
}

#[test]
fn progress_lost_before_noisy_output_does_not_explain_a_rejection() {
    let grep = "grep -q feature code";
    let noise = "yes 'ordinary output' | head -c 40000; echo";
    let open = "echo 'probe: opening'";
    let count = "i=0; while [ $i -lt 2000 ]; do i=$((i + 1)); echo \"probe: step $i\"; done";
    let long = "printf 'probe: '; head -c 9000 /dev/zero | tr '\\0' x; echo";
    for (body, reason) in [
        (
            format!("{open}; {grep} || exit 1; {noise}"),
            "passing run also prints",
        ),
        (
            format!("{{ {open}; {grep} || exit 1; {noise}; }} >&2"),
            "passing run also prints",
        ),
        (
            format!("{count}; {grep} || {{ echo 'probe: step 1900'; exit 1; }}; {noise}"),
            "inconclusive",
        ),
        (format!("{long}; {grep} || exit 1; {noise}"), "inconclusive"),
    ] {
        let work = Work::new(&[PROBE]);
        work.pin("noisy", &format!("#!/bin/sh\n{body}\n"), "x");
        let fault = work.fault("fault", "nothing");
        work.refused("1", "1", &fault, reason);
        assert_eq!(work.holds(), 1, "{body}");
        work.clear(&[1]);
        work.blocked_naming(&["challenge", &fault]);
    }
}

#[test]
fn a_new_cause_amid_noisy_output_explains_a_rejection() {
    let work = Work::new(&[PROBE]);
    let noise = "yes 'ordinary output' | head -c 40000; echo";
    let body = format!(
        "#!/bin/sh\necho 'probe: opening'\n{noise}\n\
         grep -q feature code || {{ echo \"probe: lost $1\"; {noise}; exit 1; }}\n{noise}\n"
    );
    work.pin("noisy", &body, "hunter2");
    let shown = work.challenge("1", "1", &work.fault("fault", "nothing"));
    assert!(
        shown.contains("\n| probe: opening\n| probe: lost ***\n"),
        "{shown}"
    );
    assert!(
        !shown.contains("ordinary") && !shown.contains("hunter2"),
        "{shown}"
    );
    assert_eq!(work.holds(), 0);
    work.clear(&[1]);
    work.check();
}

#[test]
fn every_criterion_needs_its_own_fault_and_the_cited_probe() {
    let mut work = Work::pinned(&[PROBE, SECOND]);
    work.pin("secret", STRICT, "encrypted");
    let lost = work.fault("lost", "encrypted");
    let plain = work.fault("plain", "feature");
    let empty = work.fault("empty", "nothing");
    let twin = work.graft(&empty, &[&work.head]);
    assert_ne!(twin, empty);
    work.challenge("1", "1", &empty);
    for reused in [&empty, &twin] {
        work.refused("2", "2", reused, "different one");
    }
    work.clear(&[1, 2]);
    work.blocked("challenge");

    work.issue();
    work.challenge("1", "2", &plain);
    work.challenge("2", "1", &lost);
    work.clear(&[1, 2]);
    work.blocked("challenge");

    work.issue();
    work.challenge("1", "1", &lost);
    let shown = work.challenge("2", "2", &plain);
    assert!(shown.contains("challenges 2 of 2"), "{shown}");
    work.clear(&[1, 2]);
    work.check();
}

#[test]
fn a_challenge_covers_only_its_own_attempt() {
    let mut work = Work::pinned(&[PROBE]);
    let fault = work.fault("fault", "nothing");
    work.challenge("1", "1", &fault);
    work.clear(&[1]);
    work.check();
    work.repo.ok(&["release", "main"]);

    work.issue();
    work.clear(&[1]);
    work.blocked("challenge");

    work.repo.commit("feature again");
    work.issue();
    work.refused("1", "1", &fault, STALE);
    assert_eq!(work.holds(), 0);
    work.clear(&[1]);
    work.blocked("challenge");
    work.issue();
    let fresh = work.fault("fresh", "nothing");
    work.challenge("1", "1", &fresh);
    work.clear(&[1]);
    work.check();
}

#[test]
fn receipts_from_before_the_challenge_are_stale() {
    let mut work = Work::pinned(&[PROBE]);
    let fault = work.fault("fault", "nothing");
    let early = work.briefs();
    work.challenge("1", "1", &fault);
    let fresh = work.briefs();
    for role in ["reviewer", "verifier"] {
        let (old, new) = (early.receipt(role), fresh.receipt(role));
        assert_ne!(old["brief"], new["brief"], "{role}");
        assert!(fresh.brief(role).contains(&fault), "{role}");
    }
    work.deliver(&early, &[1], "", |_| {});
    work.blocked("assigned brief differs");

    work.issue();
    work.challenge("1", "1", &fault);
    work.clear(&[1]);
    work.check();
}

#[test]
fn both_roles_must_give_a_real_counterexample() {
    type Edit = fn(&mut Value, &str);
    let edits: [Edit; 7] = [
        |c, _| {
            c.as_object_mut().unwrap().remove("counterexample");
        },
        |c, _| c["counterexample"] = Value::Null,
        |c, _| c["counterexample"] = json!(" "),
        |c, _| c["counterexample"] = json!("none"),
        |c, _| c["counterexample"] = json!("..."),
        |c, _| c["counterexample"] = json!("Observed the expected FILE contents!"),
        |c, promise| c["counterexample"] = json!(promise),
    ];
    for edit in edits {
        let work = Work::pinned(&[PROBE, DESIGN]);
        work.challenge("1", "1", &work.fault("fault", "nothing"));
        let briefs = work.briefs();
        for role in ["reviewer", "verifier"] {
            work.repo.deliver(&briefs, role, |receipt| {
                answer(briefs.brief(role), receipt, &[1]);
                for (index, text) in [PROBE, DESIGN].iter().enumerate() {
                    let (_, promise) = text.split_once(": ").unwrap();
                    edit(&mut receipt["criteria"][index], promise);
                }
            });
        }
        let output = work.repo.output("lead", &["check", "main", "HEAD"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        for role in ["reviewer", "verifier"] {
            for id in [1, 2] {
                let blocker = format!("{role}: criterion {id} ");
                let mut lines = error.lines().filter(|line| line.contains(&blocker));
                assert!(
                    lines.any(|line| line.contains("counterexample")),
                    "{blocker} in {error}"
                );
            }
        }
    }
}

#[test]
fn one_missing_counterexample_is_enough_to_block() {
    for role in ["reviewer", "verifier"] {
        for index in [0, 1] {
            let work = Work::pinned(&[PROBE, DESIGN]);
            work.challenge("1", "1", &work.fault("fault", "nothing"));
            work.deliver(&work.briefs(), &[1], role, |receipt| {
                receipt["criteria"][index]["counterexample"] = json!("");
            });
            work.blocked_naming(&[role, "counterexample"]);
        }
    }
}

#[test]
fn each_role_can_still_refuse_a_challenged_candidate() {
    type Edit = fn(&mut Value);
    let edits: [(Edit, &str); 5] = [
        (|r| r["criteria"][0]["result"] = json!("fail"), "failed"),
        (
            |r| r["criteria"][1]["result"] = json!("unknown"),
            "is unknown",
        ),
        (
            |r| r["criteria"][0]["probe"] = Value::Null,
            "cites no probe",
        ),
        (|r| r["criteria"][0]["probe"] = json!(2), "cites probe 2"),
        (finding, "1 findings"),
    ];
    for role in ["reviewer", "verifier"] {
        for (edit, reason) in edits {
            let work = Work::pinned(&[PROBE, DESIGN]);
            work.challenge("1", "1", &work.fault("fault", "nothing"));
            work.deliver(&work.briefs(), &[1], role, edit);
            work.blocked_naming(&[role, reason]);
        }
    }
    let work = Work::pinned(&[PROBE, DESIGN]);
    work.challenge("1", "1", &work.fault("fault", "nothing"));
    let briefs = work.briefs();
    work.repo.deliver(&briefs, "reviewer", |receipt| {
        answer(briefs.brief("reviewer"), receipt, &[1]);
    });
    work.blocked("no completed verifier");
}

#[test]
fn architecture_criteria_need_no_probe_but_a_promise() {
    let repo = Repo::new();
    let file = repo.dir.path().join("criteria");
    for empty in ["architecture: ", "architecture:", "architecture: ..."] {
        fs::write(&file, json!([empty]).to_string()).unwrap();
        repo.fails(
            &["plan", "main", file.to_str().unwrap()],
            "prefix an outcome",
        );
    }
    let work = Work::new(&[DESIGN]);
    work.clear(&[]);
    work.check();
    let landed = work.repo.squash("work");
    work.repo.ok(&["confirm", "main", &landed]);
    let proof = evidence(&work.repo, &landed);
    assert_eq!(proof["candidate"]["challenges"], json!([]));
    assert_eq!(proof["gate"]["status"], 0);
}

#[test]
fn records_lost_after_check_quarantine_the_landing() {
    type Edit = fn(&mut Value);
    let edits: [Edit; 5] = [
        |s| latest(s)["challenges"] = json!([]),
        |s| latest(s)["challenges"][0]["probe"] = json!(2),
        |s| latest(s)["challenges"][0]["control"] = latest(s)["head"].clone(),
        |s| s["pending"]["gate"] = Value::Null,
        |s| s["pending"]["gate"]["tree"] = json!("x"),
    ];
    for edit in edits {
        let work = Work::pinned(&[PROBE]);
        let fault = work.fault("fault", "nothing");
        work.challenge("1", "1", &fault);
        work.clear(&[1]);
        work.check();
        work.edit_state(edit);
        let landed = work.repo.squash("work");
        work.repo
            .fails(&["confirm", "main", &landed], "quarantined");
        assert!(work.repo.ok(&["status", "main"]).contains("QUARANTINED"));
    }
}

fn latest(state: &mut Value) -> &mut Value {
    let attempts = state["plans"][0]["attempts"].as_array_mut().unwrap();
    attempts.last_mut().unwrap()
}

#[test]
fn a_recovered_landing_needs_its_own_challenge() {
    let work = Work::pinned(&[PROBE]);
    let fault = work.fault("fault", "nothing");
    work.challenge("1", "1", &fault);
    work.clear(&[1]);
    work.check();
    work.repo.commit("feature sneaked in");
    let landed = work.repo.squash("work");
    let confirm = ["confirm", "main", landed.as_str()];
    work.repo.fails(&confirm, "not the cleared tree");
    let fresh = work.fault("fresh", "nothing");
    for challenged in [false, true] {
        let issued = work.repo.ok(&["recover", "main"]);
        work.refused("1", "1", &fault, STALE);
        if challenged {
            work.challenge("1", "1", &fresh);
        }
        work.deliver(&work.repo.briefs(&issued), &[1], "", |_| {});
        if challenged {
            work.repo.ok(&confirm);
        } else {
            work.repo.fails(&confirm, "challenge");
        }
    }
    let proof = evidence(&work.repo, &landed);
    assert_eq!(proof["candidate"]["recovery"], true);
    assert_eq!(proof["gate"]["head"], json!(landed));
    assert_eq!(proof["candidate"]["challenges"][0]["control"], json!(fresh));
}

#[test]
fn challenges_never_print_argument_values() {
    let work = Work::new(&[PROBE]);
    let body = "#!/bin/sh\ngrep -q feature code || { echo \"probe: lost $1\"; exit 1; }\n";
    work.pin("leaky", body, "hunter2");
    let harmless = work.fault("harmless", "feature renamed");
    let fault = work.fault("fault", "nothing");
    let mut shown = String::new();
    for control in [&harmless, &fault] {
        let args = ["challenge", "main", "1", "1", control];
        let output = work.repo.output("lead", &args);
        shown.push_str(&String::from_utf8_lossy(&output.stdout));
        shown.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    assert!(shown.contains("probe: lost ***"), "{shown}");
    shown.push_str(&work.repo.ok(&["status", "main"]));
    let briefs = work.briefs();
    shown.push_str(briefs.brief("reviewer"));
    shown.push_str(briefs.brief("verifier"));
    assert!(!shown.contains("hunter2"), "{shown}");
}

const RELAY: &str = r#"while read -r verb id; do
  case $verb in
    open) : >"$STATE/$id" ;;
    send) echo step >>"$WORK"; echo "sent $id" ;;
    close) rm "$STATE/$id" ;;
  esac
done
"#;

const RELAY_PROBE: &str = r#"#!/bin/sh
export STATE=/tmp/state WORK=/tmp/work
mkdir "$STATE"
: >"$WORK"
count=0
while [ "$count" -lt 40 ]; do
  count=$((count + 1))
  printf 'open %s\nsend %s\nclose %s\n' "$count" "$count" "$count"
  echo "sent $count" >>/tmp/expected
done >/tmp/input
sh ./code </tmp/input >/tmp/sent || exit 2
cmp -s /tmp/expected /tmp/sent || { echo 'probe: a reply is wrong'; exit 1; }
steps=$(wc -l <"$WORK")
retained=$(ls "$STATE" | wc -l)
case $1 in
  result) ;;
  work) [ "$steps" -le 40 ] || { echo "probe: 40 messages took $steps steps"; exit 1; } ;;
  state) [ "$retained" -eq 0 ] || { echo "probe: $retained closed sessions remain"; exit 1; } ;;
  *) exit 2 ;;
esac
"#;

#[test]
fn a_result_only_check_cannot_vouch_for_bounded_work_and_state() {
    let bounded_work = "probe: Work for each message stays constant";
    let bounded_state = "probe: Closed sessions keep no state";
    let mut work = Work::new(&[bounded_work, bounded_state, DESIGN]);
    let honest = work.repo.commit(RELAY);
    work.head.clone_from(&honest);
    work.issue();
    let rescan = r#"seq "$id" >>"$WORK"; echo "sent $id""#;
    let busy = RELAY.replace(r#"echo step >>"$WORK"; echo "sent $id""#, rescan);
    let leaky = RELAY.replace(r#"rm "$STATE/$id""#, ":");
    assert!(busy != RELAY && leaky != RELAY);
    let busy_fault = work.fault("busy", &busy);
    let leaky_fault = work.fault("leaky", &leaky);

    let source = work.pin("relay", RELAY_PROBE, "result");
    work.refused("1", "1", &busy_fault, "exit status 0");
    work.refused("2", "1", &leaky_fault, "exit status 0");
    assert_eq!(work.holds(), 2);
    work.clear(&[1, 1]);
    work.blocked("challenge");

    work.repo.ok(&["probe", "main", &source, "work"]);
    work.repo.ok(&["probe", "main", &source, "state"]);
    work.issue();
    work.refused("2", "3", &busy_fault, "exit status 0");
    work.issue();
    let shown = work.challenge("1", "2", &busy_fault);
    assert!(shown.contains("40 messages took 820 steps"), "{shown}");
    let shown = work.challenge("2", "3", &leaky_fault);
    assert!(shown.contains("40 closed sessions remain"), "{shown}");
    work.clear(&[1, 1]);
    work.blocked("challenge");

    work.repo.commit(&leaky);
    work.repo.fails(&AGAIN, "a pinned probe failed: number 3");
    work.repo.commit(&busy);
    work.repo.fails(&AGAIN, "a pinned probe failed: number 2");

    let restored = work.repo.commit(RELAY);
    assert_ne!(restored, honest);
    work.issue();
    work.challenge("1", "2", &busy_fault);
    work.challenge("2", "3", &leaky_fault);
    let briefs = work.briefs();
    assert!(briefs.brief("verifier").contains("probe did not pass"));
    work.clear(&[2, 3]);
    work.check();
    let landed = work.repo.squash("work");
    work.repo.ok(&["confirm", "main", &landed]);
    let proof = evidence(&work.repo, &landed);
    let challenges = proof["candidate"]["challenges"].as_array().unwrap();
    let controls: Vec<_> = challenges.iter().map(|done| &done["control"]).collect();
    assert_eq!(controls, [&json!(busy_fault), &json!(leaky_fault)]);
    assert_eq!(work.holds(), 0);
}
