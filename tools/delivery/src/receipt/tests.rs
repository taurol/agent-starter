use super::*;
use crate::state::{Archived, Challenge, Probe, ProbeResult, Replacement};
use rusqlite::{Connection, params};
use serde_json::Value;

const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const PROOF: &str = "ran the tool, it printed saved";
const PROBE: &str = "probe: Saves survive a restart";
const USER: &str = "user: The wording is clear";
const REVIEW: &str = "review: The change is small";
const DESIGN: &str = "architecture: Lookups stay constant as entries grow";
const SCENARIO: &str = "skipping the write loses the entry";

fn probe(name: &str, passed: bool) -> ProbeResult {
    ProbeResult {
        probe: Probe {
            source: format!("{name}:probe.sh"),
            args: Vec::new(),
        },
        passed,
        evidence: format!("probe {}\nmore", if passed { "passed" } else { "failed" }),
    }
}

fn challenge(criterion: usize, number: usize, name: &str) -> Challenge {
    let control = format!("fault{criterion}");
    Challenge {
        criterion,
        probe: number,
        rejection: format!(
            "probe rejected: exit status 1\ncontrol {control}\nsource {name}:probe.sh\n\
             stdout 9 bytes, 1 diagnostics\n| probe: entry {criterion} was lost\n"
        ),
        control,
    }
}

fn setup(criteria: &[&str], probes: &[ProbeResult]) -> (State, Attempt) {
    let attempt = Attempt {
        id: ID.into(),
        plan: "p1".into(),
        lead: "lead".into(),
        recovery: false,
        base: "base".into(),
        trusted: "base".into(),
        head: "head".into(),
        tree: "tree".into(),
        criteria: criteria.iter().map(|text| (*text).into()).collect(),
        criteria_hash: String::new(),
        other_plans: Vec::new(),
        builders: Vec::new(),
        roles: Default::default(),
        holds: Vec::new(),
        probes: probes.to_vec(),
        replacements: Vec::new(),
        challenges: (1..)
            .zip(criteria)
            .filter(|(_, text)| text.starts_with("probe: "))
            .flat_map(|(id, _)| {
                let numbered = (1..).zip(probes).filter(|(_, done)| done.passed);
                numbered.map(move |(number, done)| {
                    let name = done.probe.source.trim_end_matches(":probe.sh");
                    challenge(id, number, name)
                })
            })
            .collect(),
    };
    let mut state = State {
        target: "main".into(),
        ..State::default()
    };
    state.plans.push(open_plan(&attempt));
    (state, attempt)
}

fn open_plan(attempt: &Attempt) -> Plan {
    Plan {
        id: attempt.plan.clone(),
        build_id: "b".repeat(32),
        initial_tree: "initial".into(),
        lead: attempt.lead.clone(),
        base: attempt.base.clone(),
        criteria: attempt.criteria.clone(),
        builders: BTreeSet::new(),
        probes: attempt
            .probes
            .iter()
            .map(|done| done.probe.clone())
            .collect(),
        replacements: Vec::new(),
        attempts: vec![attempt.clone()],
    }
}

fn answer(state: &State, attempt: &Attempt, role: &str, edit: impl Fn(&mut Value)) -> Report {
    let prompt = brief(state, attempt, role);
    let template = prompt.lines().find(|line| line.starts_with("{\"attempt\""));
    let mut receipt: Value = serde_json::from_str(template.unwrap()).unwrap();
    receipt["findings"] = json!([]);
    for (list, result) in [
        ("criteria", "pass"),
        ("holds", "resolved"),
        ("replacements", "pass"),
    ] {
        for item in receipt
            .get_mut(list)
            .map_or(&mut Vec::new(), |list| list.as_array_mut().unwrap())
        {
            item["result"] = json!(result);
            item["evidence"] = json!(PROOF);
            if item.get("counterexample").is_some() {
                item["counterexample"] = json!(SCENARIO);
            }
            if item.get("probe").is_some() {
                item["probe"] = json!(1);
            }
        }
    }
    edit(&mut receipt);
    Report {
        role: role.into(),
        prompt,
        thread: format!("{role}-thread"),
        run: format!("{role}-run"),
        body: receipt.to_string(),
        model: "model".into(),
        executed: None,
    }
}

fn judge(
    state: &State,
    attempt: &Attempt,
    edit: impl Fn(&str, &mut Value),
    approval: impl FnOnce(&str) -> Result<Option<Report>>,
) -> Assessment {
    let reports = ROLES.map(|role| answer(state, attempt, role, |receipt| edit(role, receipt)));
    evaluate(state, attempt, &reports, approval)
}

fn unasked(_: &str) -> Result<Option<Report>> {
    panic!("the user was asked")
}

fn cleared(state: &State, attempt: &Attempt, edit: impl Fn(&str, &mut Value)) {
    let result = judge(state, attempt, edit, unasked);
    assert_eq!(result.blockers, [""; 0]);
    assert_eq!(result.clearances.len(), 2);
}

fn blocked(
    state: &State,
    attempt: &Attempt,
    edit: impl Fn(&str, &mut Value),
    expected: &str,
) -> String {
    let result = judge(state, attempt, edit, unasked);
    let shown = result.blockers.join("\n");
    assert!(shown.contains(expected), "{expected:?} not in {shown:?}");
    assert!(result.clearances.is_empty());
    shown
}

#[test]
fn criteria_need_a_kind_and_a_promise() {
    for text in [PROBE, USER, REVIEW, DESIGN, "review: works"] {
        assert!(kind(text).is_ok(), "{text}");
    }
    for text in [
        "It works",
        "probe:It works",
        "Probe: it works",
        "user: ...",
        "architecture: ...",
    ] {
        assert!(kind(text).is_err(), "{text}");
        let (state, attempt) = setup(&[text], &[]);
        blocked(&state, &attempt, |_, _| {}, "criterion \"");
    }
}

#[test]
fn both_roles_cite_the_same_passing_probe() {
    let probes = [probe("a", true), probe("b", true), probe("c", false)];
    let (state, attempt) = setup(&[PROBE], &probes);
    cleared(&state, &attempt, |_, _| {});
    let cite = |number: Value| {
        move |role: &str, receipt: &mut Value| {
            if role == "verifier" {
                receipt["criteria"][0]["probe"] = number.clone();
            }
        }
    };
    let cases = [
        (json!(2), "cite different probes, 1 and 2"),
        (json!(3), "has not passed"),
        (json!(0), "not pinned"),
        (json!(4), "not pinned"),
        (json!(null), "cites no probe"),
        (json!("1"), "receipt is invalid"),
        (json!("number | null"), "receipt is invalid"),
    ];
    for (number, expected) in cases {
        blocked(&state, &attempt, cite(number), expected);
    }
}

#[test]
fn a_probe_counts_only_with_its_result_in_this_attempt() {
    let (mut state, mut attempt) = setup(&[PROBE], &[probe("a", true), probe("b", true)]);
    attempt.probes.remove(0);
    state.plans[0].attempts = vec![attempt.clone()];
    blocked(&state, &attempt, |_, _| {}, "cites probe 1");
    cleared(&state, &attempt, |_, r| {
        r["criteria"][0]["probe"] = json!(2)
    });
}

#[test]
fn a_cited_probe_must_pass_for_every_kind() {
    let (state, attempt) = setup(&[REVIEW], &[probe("a", false)]);
    cleared(&state, &attempt, |_, _| {});
    let cite = |_: &str, receipt: &mut Value| receipt["criteria"][0]["probe"] = json!(1);
    blocked(&state, &attempt, cite, "cites probe 1");
}

#[test]
fn a_superseded_attempt_is_refused() {
    let (mut state, attempt) = setup(&[REVIEW], &[]);
    let mut newer = attempt.clone();
    newer.id = OTHER.into();
    state.plans[0].attempts.push(newer);
    blocked(&state, &attempt, |_, _| {}, "not the current attempt");
    state.plans.clear();
    blocked(&state, &attempt, |_, _| {}, "not the current attempt");
}

#[test]
fn incomplete_evidence_is_refused_without_judging_prose() {
    let (state, attempt) = setup(&[REVIEW], &[]);
    for evidence in [
        "",
        " ",
        "...",
        "x",
        "TODO",
        "pass",
        "Fixed.",
        VERDICTS,
        REVIEW,
        "The change is small.",
    ] {
        for refusing in ROLES {
            let edit = |role: &str, receipt: &mut Value| {
                if role == refusing {
                    receipt["criteria"][0]["evidence"] = json!(evidence);
                }
            };
            blocked(&state, &attempt, edit, "evidence");
        }
    }
    for evidence in [
        "src/main.rs:12",
        "exit 0",
        "The TODO in x was removed ...",
        "naïve café notes",
    ] {
        cleared(&state, &attempt, |_, r| {
            r["criteria"][0]["evidence"] = json!(evidence);
        });
    }
}

#[test]
fn holds_and_replacements_need_their_own_evidence() {
    let (mut state, mut attempt) = setup(&[REVIEW], &[probe("old", false), probe("new", true)]);
    let mut earlier = attempt.clone();
    earlier.id = OTHER.into();
    let summary = "Loses data on exit".to_owned();
    state.hold(&earlier, "reviewer", "x", summary, "Saw it happen".into());
    attempt.holds = vec![state.holds[0].id.clone()];
    attempt.replacements = vec![Replacement {
        old: 1,
        new: 2,
        ..Default::default()
    }];
    state.plans[0].attempts = vec![attempt.clone()];
    cleared(&state, &attempt, |_, _| {});
    for (list, evidence, expected) in [
        ("holds", "saw it happen!", "no new evidence"),
        ("holds", "loses data on exit", "only repeats"),
        ("holds", OUTCOMES, "only repeats"),
        ("holds", "...", "has no evidence"),
        ("holds", "fixed", "single word"),
        ("replacements", "...", "has no evidence"),
        ("replacements", "ok", "single word"),
        ("replacements", VERDICTS, "only repeats"),
    ] {
        let edit = |role: &str, receipt: &mut Value| {
            if role == "reviewer" {
                receipt[list][0]["evidence"] = json!(evidence);
            }
        };
        blocked(&state, &attempt, edit, expected);
    }
}

#[test]
fn a_retired_plan_with_the_same_criterion_is_not_unrelated() {
    for (criterion, related) in [(REVIEW, true), ("review: Something else", false)] {
        let (mut state, mut attempt) = setup(&[REVIEW], &[]);
        let mut old = attempt.clone();
        old.id = OTHER.into();
        old.plan = "p0".into();
        old.tree = "old tree".into();
        old.criteria = vec![criterion.into()];
        state.hold(&old, "verifier", "x", "Loses data".into(), "Saw it".into());
        state.archived.push(Archived {
            plan: open_plan(&old),
            by: "lead".into(),
            reason: "restarted".into(),
            closed_by: None,
        });
        attempt.holds = vec![state.holds[0].id.clone()];
        state.plans[0].attempts = vec![attempt.clone()];
        let absent = |role: &str, receipt: &mut Value| {
            if role == "verifier" {
                receipt["holds"][0]["result"] = json!("absent");
            }
        };
        if related {
            blocked(
                &state,
                &attempt,
                absent,
                "whose criteria this plan inherits or repeats",
            );
        } else {
            cleared(&state, &attempt, absent);
        }
    }
}

#[test]
fn the_user_is_asked_once_and_only_after_both_roles_cleared() {
    let (state, attempt) = setup(&[USER, REVIEW, "user: The color fits"], &[]);
    let failing = |_: &str, r: &mut Value| r["criteria"][0]["result"] = json!("fail");
    blocked(&state, &attempt, failing, "criterion 2 failed");
    let claim = |_: &str, r: &mut Value| {
        let forged = json!({"id": 1, "result": "pass", "evidence": "the user approved it"});
        r["criteria"].as_array_mut().unwrap().push(forged);
    };
    blocked(&state, &attempt, claim, "is for the user to decide");

    let missing = judge(&state, &attempt, |_, _| {}, |_| Ok(None));
    let [request] = missing.blockers.as_slice() else {
        panic!("{:?}", missing.blockers);
    };
    for part in [
        &format!("approve {ID} 1 3"),
        USER,
        "3. user: The color fits",
        "head",
    ] {
        assert!(request.contains(part), "{part} in {request}");
    }
    assert!(missing.clearances.is_empty());

    let unread = judge(&state, &attempt, |_, _| {}, |_| anyhow::bail!("locked"));
    assert!(unread.blockers[0].contains("could not be confirmed: locked"));
    assert!(unread.clearances.is_empty());
}

struct Chat {
    directory: tempfile::TempDir,
    db: Connection,
}

impl Chat {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let db = Connection::open(directory.path().join("db")).unwrap();
        db.execute_batch(
            "CREATE TABLE orchestration_v2_projection_messages(message_id TEXT PRIMARY KEY,
               thread_id TEXT, run_id TEXT, role TEXT, streaming INTEGER, created_at TEXT,
               payload_json TEXT)",
        )
        .unwrap();
        Self { directory, db }
    }

    fn send(&self, at: &str, text: &str, extra: Value) {
        let mut payload = json!({"text": text, "createdBy": "user", "creationSource": "web",
            "attachments": []});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.insert(at, "lead", "user", 0, &payload);
    }

    fn insert(&self, at: &str, thread: &str, role: &str, streaming: i64, payload: &Value) {
        self.db
            .execute(
                "INSERT INTO orchestration_v2_projection_messages
                 VALUES(?1, ?2, NULL, ?3, ?4, ?1, ?5)",
                params![at, thread, role, streaming, payload.to_string()],
            )
            .unwrap();
    }

    fn read(&self, attempt: &Attempt, reply: &str) -> Result<Option<Report>> {
        let database = self.directory.path().join("db");
        approval::find(&database, &State::default(), attempt, &[], reply)
    }

    fn approved(&self) -> Option<String> {
        let (_, attempt) = setup(&[USER, REVIEW, USER], &[]);
        let reply = approval::reply(&attempt, &[1, 3]);
        self.read(&attempt, &reply).unwrap().map(|found| found.run)
    }
}

#[test]
fn a_real_reply_clears_the_candidate_and_is_recorded() {
    let chat = Chat::new();
    let (state, attempt) = setup(&[USER, REVIEW, USER], &[]);
    let judged = || {
        judge(
            &state,
            &attempt,
            |_, _| {},
            |reply| chat.read(&attempt, reply),
        )
    };
    assert_eq!(judged().blockers.len(), 1);
    chat.send("1", &format!("approve {ID} 1 3"), json!({}));
    let result = judged();
    assert_eq!(result.blockers, [""; 0]);
    let user = &result.clearances[2];
    assert_eq!((user.role.as_str(), user.run.as_str()), ("user", "1"));
    assert_eq!(user.body, format!("approve {ID} 1 3"));
}

#[test]
fn only_the_exact_reply_counts() {
    for (text, accepted) in [
        (format!("approve {ID} 1 3"), true),
        (format!(" `Approve  {ID} 1 3`\n"), true),
        (format!("approve {ID} 1"), false),
        (format!("approve {ID} 3 1"), false),
        (format!("approve {ID} 1 2 3"), false),
        (format!("approve {ID}"), false),
        (format!("approve {OTHER} 1 3"), false),
        (format!("do not approve {ID} 1 3"), false),
        (format!("approve {ID} 1 3 later"), false),
        ("yes".into(), false),
    ] {
        let chat = Chat::new();
        chat.send("1", &text, json!({}));
        assert_eq!(chat.approved().is_some(), accepted, "{text}");
    }
}

#[test]
fn only_the_user_in_the_lead_thread_counts() {
    let text = format!("approve {ID} 1 3");
    for (extra, accepted) in [
        (json!({"creationSource": "mobile"}), true),
        (json!({"scheduledTaskId": null}), true),
        (json!({"createdBy": "agent"}), false),
        (json!({"createdBy": null}), false),
        (json!({"creationSource": "mcp"}), false),
        (json!({"creationSource": "server"}), false),
        (json!({"creationSource": null}), false),
        (json!({"scheduledTaskId": "task"}), false),
        (json!({"senderThreadId": "worker"}), false),
        (json!({"linkedSender": {"threadId": "x"}}), false),
        (json!({"notification": {}}), false),
        (json!({"attachments": [{}]}), false),
    ] {
        let chat = Chat::new();
        chat.send("1", &text, extra.clone());
        assert_eq!(chat.approved().is_some(), accepted, "{extra}");
    }
    let payload = json!({"text": text, "createdBy": "user", "creationSource": "web"});
    for (thread, role, streaming, accepted) in [
        ("lead", "user", 0, true),
        ("other", "user", 0, false),
        ("lead", "assistant", 0, false),
        ("lead", "user", 1, false),
    ] {
        let chat = Chat::new();
        chat.insert("1", thread, role, streaming, &payload);
        assert_eq!(chat.approved().is_some(), accepted);
    }
}

#[test]
fn a_later_message_about_the_attempt_withdraws_the_approval() {
    let chat = Chat::new();
    let text = format!("approve {ID} 1 3");
    chat.send("1", &text, json!({}));
    chat.send("2", "No, stop.", json!({}));
    assert_eq!(chat.approved(), None);
    chat.send("3", &text, json!({}));
    assert_eq!(chat.approved().as_deref(), Some("3"));
    chat.send(
        "4",
        &format!("wait, {} is wrong", ID.to_uppercase()),
        json!({}),
    );
    assert_eq!(chat.approved(), None);
    chat.send("5", &text, json!({}));
    assert_eq!(chat.approved().as_deref(), Some("5"));
}

#[test]
fn an_unreadable_chat_is_an_error() {
    let (_, attempt) = setup(&[USER], &[]);
    let missing = std::path::Path::new("/nonexistent/db");
    assert!(approval::find(missing, &State::default(), &attempt, &[], "x").is_err());
    let chat = Chat::new();
    let table = "DROP TABLE orchestration_v2_projection_messages";
    chat.db.execute_batch(table).unwrap();
    assert!(chat.read(&attempt, "x").is_err());
}

#[test]
fn passes_need_a_counterexample_distinct_from_evidence() {
    for criterion in [PROBE, DESIGN] {
        let (state, attempt) = setup(&[criterion], &[probe("a", true)]);
        cleared(&state, &attempt, |_, _| {});
        for refusing in ROLES {
            for (scenario, expected) in [
                (json!(null), "needs a counterexample"),
                (json!(""), "needs a counterexample"),
                (json!("..."), "needs a counterexample"),
                (json!("none"), "needs a counterexample"),
                (json!(criterion), "needs a counterexample"),
                (json!(PROOF.to_uppercase()), "repeats its evidence"),
                (json!(3), "receipt is invalid"),
            ] {
                let edit = |role: &str, receipt: &mut Value| {
                    if role == refusing {
                        receipt["criteria"][0]["counterexample"] = scenario.clone();
                    }
                };
                blocked(&state, &attempt, edit, expected);
            }
        }
    }
}

#[test]
fn a_probe_pass_needs_exactly_one_valid_challenge() {
    let (state, attempt) = setup(&[REVIEW, PROBE], &[probe("a", true), probe("b", true)]);
    cleared(&state, &attempt, |_, _| {});
    let valid = || challenge(2, 1, "a");
    let altered = |edit: fn(&mut Challenge)| {
        let mut changed = valid();
        edit(&mut changed);
        vec![changed]
    };
    for (challenges, expected) in [
        (vec![], "has 0 challenges of probe 1"),
        (vec![valid(), valid()], "has 2 challenges of probe 1"),
        (vec![challenge(1, 1, "a")], "has 0 challenges"),
        (vec![challenge(2, 2, "b")], "has 0 challenges"),
        (vec![challenge(2, 1, "b")], "invalid challenge"),
        (altered(|c| c.control.clear()), "invalid challenge"),
        (altered(|c| c.control = "other".into()), "invalid challenge"),
        (altered(|c| c.rejection.clear()), "invalid challenge"),
        (
            altered(|c| c.rejection = c.rejection.replace("rejected", "failed")),
            "invalid challenge",
        ),
        (
            altered(|c| {
                c.control = "head".into();
                c.rejection = c.rejection.replace("fault2", "head");
            }),
            "invalid challenge",
        ),
    ] {
        let (mut state, mut attempt) = (state.clone(), attempt.clone());
        attempt.challenges = challenges;
        state.plans[0] = open_plan(&attempt);
        blocked(&state, &attempt, |_, _| {}, expected);
    }
}

#[test]
fn failures_are_recorded_without_positive_proof() {
    let (mut state, mut attempt) = setup(&[PROBE, DESIGN], &[]);
    attempt.challenges.clear();
    state.plans[0] = open_plan(&attempt);
    for (result, summary) in [("fail", "failed"), ("unknown", "unverified")] {
        let edit = |receipt: &mut Value| {
            for item in receipt["criteria"].as_array_mut().unwrap() {
                item["result"] = json!(result);
                item["probe"] = json!(null);
                item.as_object_mut().unwrap().remove("counterexample");
            }
        };
        let mut recorded = state.clone();
        let reports = ROLES.map(|role| answer(&state, &attempt, role, edit));
        record(&mut recorded, &attempt, &reports);
        let holds: Vec<_> = recorded.holds.iter().map(|hold| &hold.summary).collect();
        assert_eq!(holds.len(), 4, "{holds:?}");
        assert!(holds.iter().all(|text| text.contains(summary)), "{holds:?}");
        let shown = evaluate(&state, &attempt, &reports, unasked)
            .blockers
            .join("\n");
        assert!(!shown.contains("counterexample") && !shown.contains("challenge"));
    }
}

fn stale(criteria: &[&str], change: impl Fn(&mut Attempt)) -> [bool; 2] {
    let (state, attempt) = setup(criteria, &[probe("a", true)]);
    let mut later = attempt.clone();
    change(&mut later);
    let mut current = state.clone();
    current.plans[0] = open_plan(&later);
    [false, true].map(|fetched| {
        let reports = ROLES.map(|role| {
            let mut report = answer(&state, &attempt, role, |_| {});
            if fetched {
                report.prompt = format!("Run delivery brief main {ID} {role} in this clone");
            }
            report
        });
        assert_eq!(
            evaluate(&state, &attempt, &reports, unasked).blockers,
            [""; 0]
        );
        let blockers = evaluate(&current, &later, &reports, unasked).blockers;
        blockers.iter().any(|text| text.contains("brief differs"))
    })
}

#[test]
fn changed_evidence_makes_only_probe_receipts_stale() {
    let changes: [fn(&mut Attempt); 6] = [
        |attempt| attempt.probes.push(probe("b", true)),
        |attempt| attempt.probes[0].evidence.push_str("changed"),
        |attempt| {
            attempt.probes[0]
                .evidence
                .push_str("\n| probe: hidden progress")
        },
        |attempt| attempt.challenges.push(challenge(1, 2, "b")),
        |attempt| {
            for challenge in &mut attempt.challenges {
                challenge.control.push('x');
            }
        },
        |attempt| {
            for challenge in &mut attempt.challenges {
                challenge.rejection.push_str("changed");
            }
        },
    ];
    for change in changes {
        assert_eq!(stale(&[PROBE, REVIEW], change), [true; 2]);
        assert_eq!(stale(&[REVIEW, DESIGN], change), [false; 2]);
    }
    assert_eq!(stale(&[PROBE], |_| {}), [false; 2]);
}

#[test]
fn a_receipt_from_before_the_challenge_cannot_clear() {
    let (state, attempt) = setup(&[PROBE], &[probe("a", true)]);
    let mut early = attempt.clone();
    early.challenges.clear();
    let mut before = state.clone();
    before.plans[0] = open_plan(&early);
    let reports = ROLES.map(|role| answer(&before, &early, role, |_| {}));
    let result = evaluate(&state, &attempt, &reports, unasked);
    assert_eq!(result.blockers.len(), 2, "{:?}", result.blockers);
    assert!(result.clearances.is_empty());
}

#[test]
fn briefs_show_the_challenge_and_direct_each_role() {
    let (state, attempt) = setup(&[PROBE, DESIGN], &[probe("a", true)]);
    let [reviewer, verifier] = ROLES.map(|role| brief(&state, &attempt, role));
    for text in [&reviewer, &verifier] {
        for part in [
            "probe 1: \"a:probe.sh with 0 arguments\"",
            "criterion 1 fault, probe 1",
            "git show fault1\n",
            "[\"probe rejected: exit status 1\",\"probe: entry 1 was lost\"]",
            "Clear the full integrated scope",
            "git diff base head\n",
            "\"tree\":\"tree\"",
        ] {
            assert_eq!(text.matches(part).count(), 1, "{part} in {text}");
        }
        assert!(!text.contains("Open holds"), "{text}");
        assert!(!text.contains("stdout 9 bytes") && !text.contains("none has passed"));
    }
    assert!(reviewer.contains("Trace the architecture"));
    assert!(verifier.contains("Use the pinned evidence first"));

    let (state, attempt) = setup(&[PROBE], &[]);
    let text = brief(&state, &attempt, "reviewer");
    assert!(text.contains("delivery probe --plan p1 main"), "{text}");
    let (state, attempt) = setup(&[REVIEW], &[probe("a", true)]);
    let text = brief(&state, &attempt, "reviewer");
    assert!(!text.contains("probe 1") && !text.contains("counterexample"));
}

#[test]
fn long_diagnostics_are_shortened() {
    let line = "é".repeat(WIDTH * 2);
    let shown = excerpt("probe rejected: x\nblob y\n", &[line.as_str(); 9]);
    assert_eq!(shown.len(), EXCERPT + 1);
    assert!(shown.iter().all(|line| line.chars().count() <= WIDTH));
}

fn noisy() -> (State, Attempt) {
    let progress: String = (0..40)
        .map(|step| format!("| probe: step {step}\n"))
        .collect();
    let mut passing = probe("a", true);
    passing.evidence = format!("probe passed: exit status 0\nblob y\n{progress}");
    let (mut state, mut attempt) = setup(&[PROBE], &[passing]);
    let rejection = &mut attempt.challenges[0].rejection;
    *rejection = format!(
        "probe rejected: exit status 1\ncontrol fault1\nsource a:probe.sh\n{progress}\
         | test result: FAILED\n| probe: the \"entry\" was lost\n"
    );
    state.plans[0] = open_plan(&attempt);
    (state, attempt)
}

#[test]
fn briefs_show_the_late_cause_without_shared_progress() {
    let (state, attempt) = noisy();
    cleared(&state, &attempt, |_, _| {});
    for role in ROLES {
        let text = brief(&state, &attempt, role);
        for part in [
            "probe 1: \"a:probe.sh with 0 arguments\" [\"probe passed: exit status 0\"]\n",
            "criterion 1 fault, probe 1: git show fault1\n",
            "   [\"probe rejected: exit status 1\",\"probe: the \\\"entry\\\" was lost\"]\n",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        for part in ["probe: step", "test result", "blob y", "sha256"] {
            assert!(!text.contains(part), "{part} in {text}");
        }
    }
}

#[test]
fn hidden_evidence_changes_the_digest_but_not_the_shown_text() {
    let (state, attempt) = noisy();
    let changes: [fn(&mut Attempt); 2] = [
        |attempt| attempt.probes[0].evidence.push_str("| probe: step 41\n"),
        |attempt| {
            let rejection = &mut attempt.challenges[0].rejection;
            *rejection = rejection.replace("| probe: step 7\n", "");
        },
    ];
    for change in changes {
        let mut later = attempt.clone();
        change(&mut later);
        let mut current = state.clone();
        current.plans[0] = open_plan(&later);
        for role in ROLES {
            let (before, old) = issued_brief(&state, &attempt, role);
            let (after, new) = issued_brief(&current, &later, role);
            assert_ne!(old, new);
            assert_eq!(before.replace(&old, ""), after.replace(&new, ""));
        }
        let reports = ROLES.map(|role| answer(&state, &attempt, role, |_| {}));
        let blockers = evaluate(&current, &later, &reports, unasked).blockers;
        assert!(blockers.iter().any(|text| text.contains("brief differs")));
    }
}

#[test]
fn a_failed_probe_keeps_its_last_diagnostics() {
    let mut failed = probe("a", false);
    failed.evidence = format!(
        "probe failed\n{}| Permission denied\n",
        "| probe: step\n".repeat(9)
    );
    let (state, attempt) = setup(&[PROBE], &[failed]);
    assert!(brief(&state, &attempt, "reviewer").contains("\"Permission denied\"]"));
}

#[test]
fn causes_fall_back_to_all_diagnostics() {
    let passes = ["probe passed\n| probe: saving\n"];
    let shown = causes("x\n| probe:  saving \n| test a ... FAILED\n", &passes);
    assert_eq!(shown, ["probe:  saving ", "test a ... FAILED"]);
    let shown = causes("x\n| probe: lost\n| probe: lost\n", &passes);
    assert_eq!(shown, ["probe: lost"]);
}
