mod challenge;
mod probe;
mod receipt;
mod repo;
mod state;
mod t3;

use anyhow::{Context, Result, bail, ensure};
use receipt::ROLES;
use roles::Selections;
use state::{
    Archived, Attempt, Landed, Pending, Plan, Probe, ProbeResult, Quarantine, Replacement, State,
    Store,
};
use std::collections::BTreeSet;
use std::process::ExitCode;
use std::{env, fs};

const HELP: &str = "\
delivery <command> <arguments>

plan       Record acceptance criteria before coding
candidate  Issue a revision to both roles
brief      Print a role's full assignment
probe      Pin an executable check
challenge  Prove a probe rejects a planted fault
replace    Propose a successor for a broken probe
status     Show blockers and open holds
check      Verify clearance and reserve the merge
confirm    Verify what landed and close the plan
release    Free a reserved merge that did not happen
recover    Repair a quarantined target
abandon    Retire a plan, its holds stay open
cancel     Apply the user's cancellation of retired scope
evidence   Print a confirmed record

Order: plan, candidate, probe, challenge, both roles, check, squash merge, confirm.
Run git fetch origin before candidate, check, confirm and recover.
Run delivery <command> --help for arguments and rules.";

const COMMANDS: [(&str, &str, &str); 14] = [
    (
        "plan",
        "[--plan <id>] <target> <criteria.json>",
        "Lead only, before coding. Use a JSON array, e.g. [\"probe: Saves survive a restart\"].
Use probe: for executable behavior, architecture: for design claims, review: for inspection
and user: for user judgment.
Include the printed delivery build line in every builder's first assignment.
--plan adds criteria. Include all existing criteria in the file.",
    ),
    (
        "candidate",
        "[--plan <id>] <target> <head> <implementer-thread>...",
        "Run from the lead thread once head contains the current target. Name every implementer.
Pin and challenge probes before giving each assignment to a fresh worker. For each probe:
criterion, both must cite the same passing probe number. Use one completed task per role.
Run it again after a new commit, target change, failure or disputed finding.",
    ),
    (
        "brief",
        "<target> <attempt> <reviewer|verifier>",
        "Prints what to examine and the JSON to return. Only the latest attempt of a plan has one.",
    ),
    (
        "probe",
        "[--plan <id>] <target> <commit>:<path> [argument]...",
        "",
    ),
    (
        "challenge",
        "[--plan <id>] <target> <criterion> <probe> <fault-commit>",
        "Once per probe: criterion on every candidate, before the briefs. Take its number from brief.
The fault is a full commit hash, kept on a ref, that breaks only this promise. Each needs its own.
Its only parent must have the candidate's exact tree. The pinned probe must exit 1 on it with a
'probe: ' line that its passing run does not print.
Any other result stays as a hold for the next verifier.",
    ),
    (
        "replace",
        "[--plan <id>] [--against <commit>] <target> <probe-number> <commit>:<path> [argument]...",
        "Only for a broken probe, status shows its number. The new probe must test the same promise,
pass the candidate and exit 1 on a counterexample. Other failures and setup errors do not count.
--against names a full commit with a planted fault, kept on a ref. Default: the trusted base.
Then run candidate again. Both roles must agree for every candidate.",
    ),
    (
        "status",
        "<target>",
        "Shows plans, blockers, open holds and any quarantine.
The briefs of the next candidate include the evidence of each hold.",
    ),
    (
        "check",
        "[--plan <id>] <target> <head>",
        "Reads both receipts, runs the trusted .githooks/check.sh and reserves the target.
For user-only decisions, show the results, obtain the printed approve reply and check again.
After clearance, squash merge with head as the expected head, fetch and run confirm.
If nothing was merged, run release.",
    ),
    (
        "confirm",
        "<target> <merge-commit>",
        "Fetch first. The landing must be one commit on the checked base with the cleared tree.
Anything else quarantines the target, see delivery recover --help.",
    ),
    (
        "release",
        "<target>",
        "Only if the checked merge certainly did not happen.",
    ),
    (
        "recover",
        "<target>",
        "Fetch first. A quarantined target accepts nothing else until one of these is done.
Accept the landing: recover, clear both printed roles, confirm the landed commit.
Correct it: candidate --plan <quarantined-id>, check, merge, confirm.
Undo it: restore the last trusted content, then recover.",
    ),
    (
        "abandon",
        "<target> <plan> <reason>",
        "Only if the user dropped the plan or its lead is gone. The reason must say which.
Refused while its work runs, its merge is pending or it repairs a quarantine.
Holds stay open. Overlapping plans inherit retired criteria and probes across leads.
Use cancel only when the user has withdrawn the retired scope.",
    ),
    (
        "cancel",
        "<target> <plan>",
        "Shows the retired criteria and the exact reply required from the user.
Run again after that reply in the same thread. Reported failures stay open.",
    ),
    (
        "evidence",
        "<target> <merge-commit>",
        "Prints the record of a confirmed merge as JSON.",
    ),
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("delivery: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args: Vec<_> = env::args().skip(1).collect();
    let mut plan = None;
    if args.get(1).is_some_and(|arg| arg == "--plan") {
        ensure!(args.len() > 2, "--plan needs a plan id");
        plan = Some(args.remove(2));
        args.remove(1);
    }
    let mut against = None;
    if args.first().is_some_and(|arg| arg == "replace")
        && args.get(1).is_some_and(|arg| arg == "--against")
    {
        ensure!(args.len() > 2, "--against needs a full commit hash");
        against = Some(args.remove(2));
        args.remove(1);
    }
    let plan = plan.as_deref();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["-h" | "--help"] => println!("{HELP}"),
        [name, "-h" | "--help"] => {
            let (usage, detail) = usage(name).context("unknown command, see delivery --help")?;
            println!("{usage}\n\n{detail}");
        }
        ["plan", target, file] => make_plan(target, file, plan)?,
        ["candidate", target, head, builders @ ..] => candidate(target, head, builders, plan)?,
        ["probe", target, source, rest @ ..] => add_probe(target, source, rest, plan)?,
        ["challenge", target, criterion, number, control] => {
            challenge::run(target, criterion, number, control, plan)?;
        }
        ["replace", target, old, source, rest @ ..] => {
            replace(target, old, source, rest, plan, against.as_deref())?;
        }
        ["check", target, head] => check(target, head, plan)?,
        ["status", target] if plan.is_none() => status(target)?,
        ["brief", target, id, role] if plan.is_none() => {
            ensure!(ROLES.contains(role), "expected reviewer or verifier");
            let state = state::read(target)?;
            let attempt = state
                .plans
                .iter()
                .filter_map(|p| p.attempts.last())
                .find(|a| a.id == *id)
                .context("unknown or superseded attempt")?;
            print!("{}", receipt::brief(&state, attempt, role));
        }
        ["evidence", target, commit] if plan.is_none() => {
            let state = state::read(target)?;
            let commit = repo::commit(commit)?;
            let entry = state
                .landed
                .iter()
                .find(|item| item.commit == commit)
                .context("no confirmed evidence for this commit on this target")?;
            println!("{}", serde_json::to_string_pretty(entry)?);
        }
        ["confirm", target, commit] if plan.is_none() => confirm(target, commit)?,
        ["release", target] if plan.is_none() => release(target)?,
        ["recover", target] if plan.is_none() => recover(target)?,
        ["abandon", target, id, reason] if plan.is_none() => abandon(target, id, reason)?,
        ["cancel", target, id] if plan.is_none() => cancel(target, id)?,
        [name, ..] => match usage(name) {
            Some((usage, _)) => bail!("invalid arguments, usage: {usage}"),
            None => bail!("unknown command, see delivery --help"),
        },
    }
    Ok(())
}

fn usage(name: &str) -> Option<(String, &'static str)> {
    let (_, arguments, detail) = COMMANDS.iter().find(|(command, ..)| *command == name)?;
    let detail = if name == "probe" { probe::HELP } else { detail };
    Some((format!("delivery {name} {arguments}"), detail))
}

fn assignment(target: &str, attempt: &str, role: &str) -> String {
    format!(
        "delivery {attempt} {role}\n\
         Run delivery brief {target} {attempt} {role} in this clone and return only its JSON."
    )
}

fn lead() -> Result<String> {
    env::var("T3CODE_THREAD_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
        .context("T3CODE_THREAD_ID is not set, run this in a T3 thread")
}

fn tip(state: &State) -> Result<String> {
    repo::commit(&state.reference)
}

fn baseline(state: &State, plan: &str) -> Result<String> {
    if let Some(quarantine) = &state.quarantine {
        return Ok(quarantine.trusted.clone());
    }
    if let Some(landed) = state.landed.last() {
        return Ok(landed.commit.clone());
    }
    Ok(state.plan(plan)?.base.clone())
}

fn roles(trusted: &str) -> Result<Selections> {
    let project = repo::file(trusted, ".agents/roles.toml")?.with_context(|| {
        format!("{trusted} has no .agents/roles.toml, add it to the target before planning")
    })?;
    t3::selections(&project, &repo::common_dir()?)
}

fn reports(attempt: &Attempt) -> Result<Vec<t3::Report>> {
    t3::reports(
        &attempt.lead,
        &attempt.id,
        &attempt.builders,
        &attempt.roles,
    )
}

fn not_pending(state: &State, plan: &str) -> Result<()> {
    if let Some(pending) = state.pending.as_ref().filter(|p| p.plan == plan) {
        bail!(
            "attempt {} of {plan} passed check and awaits its merge, run confirm, or release if it was not merged",
            pending.attempt
        );
    }
    Ok(())
}

fn read_criteria(file: &str) -> Result<Vec<String>> {
    let text = fs::read_to_string(file).with_context(|| file.to_owned())?;
    let criteria: Vec<String> =
        serde_json::from_str(&text).with_context(|| format!("{file}: expected a JSON array"))?;
    let criteria: Vec<_> = criteria.iter().map(|text| text.trim().to_owned()).collect();
    ensure!(!criteria.is_empty(), "{file}: at least one criterion");
    ensure!(
        criteria.iter().all(|text| !text.is_empty()),
        "{file}: a criterion is empty"
    );
    let unique: BTreeSet<_> = criteria.iter().collect();
    ensure!(
        unique.len() == criteria.len(),
        "{file}: a criterion is repeated"
    );
    for text in &criteria {
        receipt::kind(text)
            .with_context(|| format!("{file}: prefix an outcome with its evidence method"))?;
    }
    Ok(criteria)
}

fn make_plan(target: &str, file: &str, extend: Option<&str>) -> Result<()> {
    let lead = lead()?;
    let criteria = read_criteria(file)?;
    let mut store = Store::open(target)?;
    let state = &mut store.state;
    let id = if let Some(id) = extend {
        not_pending(state, id)?;
        let plan = state.plan_mut(id)?;
        ensure!(plan.lead == lead, "{id} belongs to lead {}", plan.lead);
        if let Some(missing) = plan.criteria.iter().find(|text| !criteria.contains(text)) {
            bail!("criteria can only be added, {missing:?} is missing");
        }
        plan.criteria = criteria;
        id.to_owned()
    } else if let Some(plan) = state
        .plans
        .iter()
        .find(|plan| plan.lead == lead && plan.criteria == criteria)
    {
        plan.id.clone()
    } else {
        let base = tip(state)?;
        let id = state.next('p');
        state.plans.push(Plan {
            id: id.clone(),
            build_id: state::nonce()?,
            initial_tree: repo::tree("HEAD")?,
            lead,
            base,
            criteria,
            builders: BTreeSet::new(),
            probes: Vec::new(),
            replacements: Vec::new(),
            attempts: Vec::new(),
        });
        id
    };
    store.save()?;
    let plan = store.state.plan(&id)?;
    println!("plan {id}\ntarget {target}\nbase {}", plan.base);
    println!("delivery build {}", plan.build_id);
    for (index, criterion) in store.state.obligations(plan).criteria.iter().enumerate() {
        println!("{}. {criterion}", index + 1);
    }
    Ok(())
}

fn select<'a>(
    state: &'a State,
    wanted: Option<&str>,
    fits: impl Fn(&Plan) -> bool,
) -> Result<&'a Plan> {
    if let Some(id) = wanted {
        return state.plan(id);
    }
    let found: Vec<_> = state.plans.iter().filter(|plan| fits(plan)).collect();
    match found.as_slice() {
        [plan] => Ok(plan),
        [] => bail!("no open plan matches, see delivery status {}", state.target),
        _ => bail!("several plans match, choose one with --plan, see delivery status"),
    }
}

fn own_plan(state: &State, wanted: Option<&str>, lead: &str, builders: &[&str]) -> Result<String> {
    if let Some(quarantine) = &state.quarantine {
        let owner = &state.plan(&quarantine.plan)?.lead;
        ensure!(
            wanted == Some(quarantine.plan.as_str())
                || (wanted.is_none()
                    && owner == lead
                    && !state
                        .plans
                        .iter()
                        .any(|p| p.lead == lead && p.id != quarantine.plan)),
            "the target is quarantined, specify --plan {} to repair it: {}",
            quarantine.plan,
            quarantine.reason
        );
        return Ok(quarantine.plan.clone());
    }
    let known = |plan: &Plan| builders.iter().any(|id| plan.builders.contains(*id));
    let bound = wanted.is_none() && state.plans.iter().any(|p| p.lead == lead && known(p));
    let plan = select(state, wanted, |plan| {
        plan.lead == lead && (!bound || known(plan))
    })?;
    ensure!(
        plan.lead == lead,
        "{} belongs to lead {}",
        plan.id,
        plan.lead
    );
    Ok(plan.id.clone())
}

fn candidate(target: &str, head: &str, builders: &[&str], wanted: Option<&str>) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let state = &store.state;
    let plan = own_plan(state, wanted, &lead, builders)?;
    not_pending(state, &plan)?;
    let base = tip(state)?;
    let head = repo::commit(head)?;
    ensure!(
        repo::contains(&base, &state.plan(&plan)?.base)?,
        "{target} no longer contains the base of {plan}, its history was rewritten, make a new plan"
    );
    ensure!(
        repo::contains(&head, &base)?,
        "{head} does not contain the current {target} {base}, integrate it first"
    );
    ensure!(
        repo::tree(&head)? != repo::tree(&base)?,
        "{head} changes nothing on {target}"
    );
    let trusted = baseline(state, &plan)?;
    let revision = Revision {
        base,
        trusted,
        head,
        recovery: false,
    };
    issue(&mut store, &plan, lead, builders, revision)
}

fn recover(target: &str) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let tip = tip(&store.state)?;
    if let Some(pending) = store.state.pending.clone() {
        ensure!(
            tip != pending.base,
            "{target} has not moved since check, fetch it, or release it if nothing was merged"
        );
        let reason = "recover was run before confirm succeeded";
        quarantine(&mut store, &pending.plan, reason)?;
    }
    let Some(current) = store.state.quarantine.clone() else {
        bail!("{target} is not quarantined");
    };
    if repo::tree(&tip)? == repo::tree(&current.trusted)? {
        store.state.quarantine = None;
        store.save()?;
        println!("{target} has its last trusted content again, the quarantine is lifted");
        return Ok(());
    }
    let revision = Revision {
        base: tip.clone(),
        trusted: current.trusted,
        head: tip,
        recovery: true,
    };
    issue(&mut store, &current.plan, lead, &[], revision)
}

struct Revision {
    base: String,
    trusted: String,
    head: String,
    recovery: bool,
}

fn issue(
    store: &mut Store,
    plan_id: &str,
    lead: String,
    builders: &[&str],
    revision: Revision,
) -> Result<()> {
    let Revision {
        base,
        trusted,
        head,
        recovery,
    } = revision;
    let roles = roles(&trusted)?;
    let state = &mut store.state;
    for id in builders {
        if let Some(other) = state
            .plans
            .iter()
            .find(|plan| plan.id != plan_id && plan.builders.contains(*id))
        {
            bail!(
                "implementer {id} already works for {}, deliver it there or use a new implementer",
                other.id
            );
        }
    }
    let plan = state.plan_mut(plan_id)?;
    let added: BTreeSet<_> = builders.iter().map(|id| (*id).to_owned()).collect();
    let mut validated = added.clone();
    if plan.lead == lead {
        validated.extend(plan.builders.iter().cloned());
    }
    plan.builders.extend(added);
    ensure!(!plan.builders.is_empty(), "name the implementer threads");
    if !validated.is_empty() {
        t3::builders(
            &lead,
            &validated.into_iter().collect::<Vec<_>>(),
            &plan.build_id,
        )?;
    }
    sync(state, None)?;

    let tree = repo::tree(&head)?;
    let holds = state.open_holds().map(|hold| hold.id.clone()).collect();
    let state::Obligations {
        criteria,
        probes,
        retired,
    } = state.obligations(state.plan(plan_id)?);
    let other_plans = other_plans(state, plan_id, &lead, &criteria, &retired);
    let plan = state.plan_mut(plan_id)?;
    let builders: Vec<_> = plan.builders.iter().cloned().collect();
    let criteria_hash = state::hash(criteria.iter().map(String::as_str));
    let directory = repo::common_dir()?;
    let nonce = state::nonce()?;
    let bound = [
        &*directory.to_string_lossy(),
        &store.state.target,
        plan_id,
        &lead,
        &base,
        &trusted,
        &head,
        &tree,
        &criteria_hash,
        &builders.join(" "),
        &nonce,
    ]
    .map(str::to_owned);
    let id = state::hash(bound.iter().map(String::as_str))[..32].to_owned();
    let plan = store.state.plan_mut(plan_id)?;
    plan.attempts.push(Attempt {
        id,
        plan: plan_id.into(),
        lead,
        recovery,
        base,
        trusted,
        head,
        tree,
        criteria,
        other_plans,
        criteria_hash,
        builders,
        roles,
        holds,
        probes: Vec::new(),
        replacements: Vec::new(),
        challenges: Vec::new(),
    });
    store.save()?;

    let mut failed = String::new();
    for probe in &probes {
        let (passed, evidence) = run_probe(store, plan_id, probe)?;
        if !passed {
            failed.push_str(&format!("probe {}\n{evidence}\n\n", probe.source));
        }
    }
    if let Err(error) = propose(store, plan_id) {
        print!("{failed}");
        return Err(error);
    }
    let attempt = latest(store.state.plan(plan_id)?)?;
    println!(
        "plan {plan_id}\nattempt {}\nhead {}\n\nPin and challenge first, then assign each to a fresh worker:",
        attempt.id, attempt.head
    );
    for role in ROLES {
        println!("\n{}", assignment(&store.state.target, &attempt.id, role));
    }
    Ok(())
}

fn other_plans(
    state: &State,
    plan_id: &str,
    lead: &str,
    criteria: &[String],
    inherited: &[String],
) -> Vec<String> {
    let mut shown: BTreeSet<_> = criteria.iter().collect();
    let open = state
        .plans
        .iter()
        .filter(|plan| {
            plan.id != plan_id && (plan.lead == lead || state::overlaps(criteria, &plan.criteria))
        })
        .map(|plan| (plan, "open"));
    let retired = state
        .outstanding()
        .map(|entry| &entry.plan)
        .filter(|plan| !inherited.contains(&plan.id))
        .filter(|plan| !state.open_holds().any(|hold| hold.retires(&plan.id)))
        .map(|plan| {
            let started = !plan.attempts.is_empty();
            (
                plan,
                if started {
                    "retired"
                } else {
                    "retired before a candidate"
                },
            )
        });
    open.chain(retired)
        .filter_map(|(plan, status)| {
            let missing: Vec<_> = plan
                .criteria
                .iter()
                .filter(|text| shown.insert(text))
                .collect();
            (!missing.is_empty())
                .then(|| format!("{} ({status}): {}", plan.id, serde_json::json!(missing)))
        })
        .collect()
}

fn latest(plan: &Plan) -> Result<&Attempt> {
    plan.attempts
        .last()
        .with_context(|| format!("{} has no candidate", plan.id))
}

fn run_probe(store: &mut Store, plan_id: &str, probe: &Probe) -> Result<(bool, String)> {
    let attempt = latest(store.state.plan(plan_id)?)?.clone();
    let started = "probe started, but no result was recorded";
    let plan = store.state.plan_mut(plan_id)?;
    if !plan.probes.contains(probe) {
        plan.probes.push(probe.clone());
    }
    if let Some(current) = plan.attempts.last_mut() {
        current.probes.push(ProbeResult {
            probe: probe.clone(),
            passed: false,
            evidence: started.into(),
        });
    }
    let key = state::hash(
        [probe.source.as_str()]
            .into_iter()
            .chain(probe.args.iter().map(String::as_str)),
    );
    let summary = format!("probe did not pass: {}", probe.label());
    store
        .state
        .hold(&attempt, "verifier", &key, summary, started.into());
    store.save()?;

    let (passed, evidence) = match probe::run(&attempt.head, &probe.source, &probe.args) {
        Ok(evidence) => (true, evidence),
        Err(error) => {
            let evidence = format!("{error:#}");
            if evidence.starts_with("probe failed: ") {
                (false, evidence)
            } else {
                (false, format!("probe could not run: {evidence}"))
            }
        }
    };
    let key = format!("{}/verifier/{key}", attempt.id);
    if passed {
        store.state.holds.retain(|hold| hold.key != key);
    } else if let Some(hold) = store.state.holds.iter_mut().find(|hold| hold.key == key) {
        hold.evidence.clone_from(&evidence);
    }
    let done = store
        .state
        .plan_mut(plan_id)?
        .attempts
        .last_mut()
        .and_then(|attempt| attempt.probes.last_mut())
        .context("the started probe is not recorded")?;
    done.passed = passed;
    done.evidence.clone_from(&evidence);
    store.save()?;
    Ok((passed, evidence))
}

fn propose(store: &mut Store, plan_id: &str) -> Result<()> {
    let holds = store.state.open_holds().map(|h| h.id.clone()).collect();
    let plan = store.state.plan_mut(plan_id)?;
    let attempt = plan.attempts.last_mut().context("no candidate")?;
    let passed = |number: usize| attempt.probes.get(number - 1).is_some_and(|p| p.passed);
    let mut proposals = Vec::new();
    for old in (1..=attempt.probes.len()).filter(|number| !passed(*number)) {
        let proposal = plan.replacements.iter().find(|proposal| {
            proposal.old == old && passed(proposal.new) && !proposal.rejection.is_empty()
        });
        proposals.push(
            proposal
                .with_context(|| {
                    format!(
                        "a pinned probe failed: number {old}, correct the candidate, or propose \
                         a replacement if the probe is broken, and run candidate again"
                    )
                })?
                .clone(),
        );
    }
    if !proposals.is_empty() {
        attempt.replacements = proposals;
        attempt.holds = holds;
        store.save()?;
    }
    Ok(())
}

fn valid_source(source: &str, head: &str) -> bool {
    let Some((origin, path)) = source.split_once(':') else {
        return false;
    };
    if origin == head
        || path.is_empty()
        || path.contains(char::is_control)
        || !repo::commit(origin).is_ok_and(|commit| commit == origin)
    {
        return false;
    }
    let entry = repo::git(&["ls-tree", "-z", "--full-tree", origin, "--", path]);
    entry.is_ok_and(|entry| entry.starts_with("100755 ") && entry.ends_with(&format!("\t{path}\0")))
}

fn require_source(source: &str, head: &str) -> Result<()> {
    ensure!(
        valid_source(source, head),
        "the probe gave no result and was not pinned, its source must be \
         <full commit hash>:<path> of an executable outside the candidate commit"
    );
    Ok(())
}

fn add_probe(target: &str, source: &str, args: &[&str], wanted: Option<&str>) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let plan = own_plan(&store.state, wanted, &lead, &[])?;
    not_pending(&store.state, &plan)?;
    pin(&mut store, &plan, source, args)?;
    Ok(())
}

fn pin(store: &mut Store, plan_id: &str, source: &str, args: &[&str]) -> Result<usize> {
    let attempt = latest(store.state.plan(plan_id)?)?;
    let probe = Probe {
        source: source.into(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    };
    if let Some(done) = attempt.probes.iter().find(|done| done.probe == probe) {
        println!("{}", done.evidence);
        ensure!(done.passed, "it already failed on this candidate");
    } else {
        require_source(source, &attempt.head)?;
        let (passed, evidence) = run_probe(store, plan_id, &probe)?;
        println!("{evidence}");
        ensure!(
            passed,
            "the probe failed and stays pinned, correct the candidate, or propose \
             a replacement if the probe is broken, and run candidate again"
        );
    }
    let probes = &store.state.plan(plan_id)?.probes;
    let index = probes.iter().position(|pinned| *pinned == probe);
    Ok(index.context("the probe is not pinned")? + 1)
}

fn replace(
    target: &str,
    old: &str,
    source: &str,
    args: &[&str],
    wanted: Option<&str>,
    against: Option<&str>,
) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let plan_id = own_plan(&store.state, wanted, &lead, &[])?;
    not_pending(&store.state, &plan_id)?;
    let plan = store.state.plan(&plan_id)?;
    let (old, probe) = old
        .parse::<usize>()
        .ok()
        .and_then(|old| Some((old, plan.probes.get(old.checked_sub(1)?)?)))
        .context("no pinned probe has this number, see delivery status")?;
    ensure!(
        latest(plan)?
            .probes
            .iter()
            .any(|done| done.probe == *probe && !done.passed),
        "probe {old} has not failed on the current candidate"
    );
    let attempt = latest(plan)?;
    require_source(source, &attempt.head)?;
    let control = against.unwrap_or(&attempt.trusted).to_owned();
    ensure!(
        repo::commit(&control).is_ok_and(|commit| commit == control),
        "--against needs a full commit hash"
    );
    ensure!(
        repo::tree(&control)? != attempt.tree,
        "the negative control has the candidate's content, name a faulty commit with --against"
    );
    let owned: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let rejection = probe::reject(&control, source, &owned).with_context(|| {
        format!(
            "probe {old} stays required, the new probe must exit 1 on a counterexample and did \
             not on {control}, correct it or name a planted fault with --against"
        )
    })?;
    println!("{rejection}");
    let new = pin(&mut store, &plan_id, source, args)?;
    let plan = store.state.plan_mut(&plan_id)?;
    plan.replacements.retain(|proposal| proposal.old != old);
    plan.replacements.push(Replacement {
        old,
        new,
        control,
        rejection,
    });
    store.save()?;
    println!(
        "proposed to replace probe {old} by probe {new}, run candidate again for briefs \
         that ask both roles to agree"
    );
    Ok(())
}

fn sync(state: &mut State, current: Option<&Attempt>) -> Result<Vec<String>> {
    let mut outstanding = Vec::new();
    let attempts: Vec<_> = state
        .plans
        .iter()
        .flat_map(|plan| plan.attempts.iter().cloned())
        .filter(|attempt| current.is_none_or(|active| active.id != attempt.id))
        .collect();
    for attempt in attempts {
        let batch = t3::history(
            &attempt.lead,
            &attempt.id,
            &attempt.builders,
            &attempt.roles,
        )
        .unwrap_or_else(|err| t3::History {
            errors: vec![format!("{err:#}")],
            ..Default::default()
        });
        receipt::record(state, &attempt, &batch.completed);
        if batch.outstanding
            && current
                .is_none_or(|active| active.plan == attempt.plan || active.tree == attempt.tree)
        {
            outstanding.push(format!(
                "attempt {} has outstanding assignments",
                attempt.id
            ));
        }
        for role in ROLES {
            let key = format!("{}/{role}/unread", attempt.id);
            if !batch.errors.is_empty() {
                let summary = format!(
                    "the results of attempt {} could not be read, look for failures in them",
                    attempt.id
                );
                state.hold(&attempt, role, "unread", summary, batch.errors.join("\n"));
            }
            if let Some(hold) = state.holds.iter_mut().find(|hold| hold.key == key)
                && hold.closed_by.as_deref().is_none_or(|by| by == "read")
            {
                hold.closed_by = batch.errors.is_empty().then(|| "read".into());
            }
        }
    }
    Ok(outstanding)
}

fn assess(state: &mut State, attempt: &Attempt) -> Result<(receipt::Assessment, String)> {
    let reports = reports(attempt)?;
    receipt::record(state, attempt, &reports);
    let outstanding = sync(state, Some(attempt))?;
    let mut result = receipt::assess(state, attempt, &reports);
    if result.blockers.is_empty()
        && let Some(pending) = &state.pending
        && pending.attempt == attempt.id
        && pending.clearance_hash != clearance_hash(&result.clearances)?
    {
        result
            .blockers
            .push("the cleared reports changed after check".into());
    }
    result.blockers.extend(outstanding);
    if attempt.trusted != baseline(state, &attempt.plan)? {
        result
            .blockers
            .push("the trusted baseline changed, run candidate again".into());
    }
    let plan = state.plan(&attempt.plan)?;
    let current = state.obligations(plan);
    if plan.initial_tree == attempt.tree
        && !attempt.recovery
        && !attempt.probes.iter().any(|done| done.passed)
        && !state.archived.iter().any(|entry| {
            entry.plan.initial_tree != attempt.tree
                && state::overlaps(&entry.plan.criteria, &attempt.criteria)
                && entry
                    .plan
                    .attempts
                    .iter()
                    .any(|prior| prior.tree == attempt.tree)
        })
    {
        result.blockers.push("the candidate tree predates this plan. Pin an independent probe for the existing work and reissue the candidate".into());
    }
    let mut criteria = current.criteria.iter();
    if criteria.any(|text| !attempt.criteria.contains(text)) {
        result
            .blockers
            .push("criteria were added, run candidate again".into());
    }
    for probe in &current.probes {
        let covered = attempt.probes.iter().enumerate().any(|(index, done)| {
            done.probe == *probe
                && (done.passed || attempt.replacements.iter().any(|p| p.old == index + 1))
        });
        if !covered {
            result.blockers.push(format!(
                "probe {} has not passed, run candidate again",
                probe.source
            ));
        }
    }
    let evidence = reports
        .iter()
        .map(|report| {
            format!(
                "{} selected {} executed {}\n",
                report.role,
                report.model,
                report.executed.as_deref().unwrap_or("not reported")
            )
        })
        .collect();
    Ok((result, evidence))
}

fn clearance_hash(reports: &[t3::Report]) -> Result<String> {
    let encoded = serde_json::to_string(reports)?;
    Ok(state::hash([encoded.as_str()]))
}

fn list(blockers: &[String]) -> String {
    blockers.iter().map(|text| format!("\n  {text}")).collect()
}

fn check(target: &str, head: &str, wanted: Option<&str>) -> Result<()> {
    let mut store = Store::open(target)?;
    let head = repo::commit(head)?;
    let attempt = select(&store.state, wanted, |plan| {
        plan.attempts
            .last()
            .is_some_and(|attempt| attempt.head == head)
    })
    .and_then(latest)?
    .clone();
    ensure!(
        attempt.head == head && !attempt.recovery,
        "{head} is not the current candidate of {}",
        attempt.plan
    );
    if let Some(pending) = &store.state.pending {
        ensure!(
            pending.attempt == attempt.id,
            "attempt {} of {} is being merged, confirm or release it first",
            pending.attempt,
            pending.plan
        );
    }
    if let Some(quarantine) = &store.state.quarantine {
        ensure!(
            quarantine.plan == attempt.plan && quarantine.trusted == attempt.trusted,
            "the target is quarantined, see delivery status: {}",
            quarantine.reason
        );
    }
    let current = |state: &State| -> Result<()> {
        let tip = tip(state)?;
        ensure!(
            tip == attempt.base,
            "{target} moved from {} to {tip}, integrate it and run candidate again",
            attempt.base
        );
        Ok(())
    };
    current(&store.state)?;
    let (result, evidence) = assess(&mut store.state, &attempt)?;
    store.save()?;
    ensure!(
        result.blockers.is_empty(),
        "{head} is not cleared:{}",
        list(&result.blockers)
    );
    if let Some(pending) = &mut store.state.pending {
        pending.gate = None;
        store.save()?;
    }
    let gate = repo::gate(&attempt.trusted, &head)?;
    current(&store.state)?;
    store.state.pending = Some(Pending {
        clearance_hash: clearance_hash(&result.clearances)?,
        plan: attempt.plan.clone(),
        attempt: attempt.id.clone(),
        base: attempt.base.clone(),
        gate: Some(gate),
    });
    store.save()?;
    print!("{evidence}");
    println!(
        "cleared {head}\nSquash merge it into {target} with this expected head, fetch, then run:\n\
         delivery confirm {target} <merge-commit>"
    );
    Ok(())
}

fn quarantine(store: &mut Store, plan: &str, reason: &str) -> Result<()> {
    let state = &mut store.state;
    let trusted = baseline(state, plan)?;
    let plan = state
        .quarantine
        .as_ref()
        .map_or(plan, |current| &current.plan)
        .to_owned();
    state.quarantine = Some(Quarantine {
        reason: reason.into(),
        plan,
        trusted,
    });
    state.pending = None;
    store.save()
}

fn require_gate(gate: Option<&repo::Gate>, attempt: &Attempt) -> Result<()> {
    repo::require_gate(gate, &attempt.trusted, &attempt.head, &attempt.tree)
}

fn confirm(target: &str, commit: &str) -> Result<()> {
    let mut store = Store::open(target)?;
    let tip = tip(&store.state)?;
    let commit = repo::commit(commit)?;
    let state = &store.state;
    if state.pending.is_none()
        && state.quarantine.is_none()
        && state.landed.iter().any(|landed| landed.commit == commit)
    {
        println!("{commit} is already confirmed");
        return Ok(());
    }

    let mut gate = state
        .pending
        .as_ref()
        .and_then(|pending| pending.gate.clone());
    let attempt = if let Some(pending) = state.pending.clone() {
        ensure!(
            tip != pending.base,
            "{target} is still at {tip}, fetch it, or run release if nothing was merged"
        );
        let attempt = latest(state.plan(&pending.plan)?)?.clone();
        let problem = if attempt.id != pending.attempt {
            Some("the checked attempt was replaced")
        } else if repo::parents(&tip)? != [pending.base.clone()] {
            Some("it is not a single commit on the checked base")
        } else if repo::tree(&tip)? != attempt.tree {
            Some("its tree is not the cleared tree")
        } else {
            None
        };
        let problem = problem.map(str::to_owned).or_else(|| {
            let checked = require_gate(gate.as_ref(), &attempt);
            checked.err().map(|error| format!("{error:#}"))
        });
        if let Some(problem) = problem {
            let reason = format!("{tip} landed on {target}, but {problem}");
            return rejected(&mut store, &pending, &reason);
        }
        ensure!(
            commit == tip,
            "{target} is at {tip}, which is the cleared change, confirm that commit"
        );
        attempt
    } else if let Some(quarantine) = &state.quarantine {
        ensure!(commit == tip, "{target} is at {tip}, not {commit}");
        let attempt = latest(state.plan(&quarantine.plan)?)?;
        ensure!(
            attempt.recovery && attempt.head == tip,
            "the target is quarantined, run delivery recover {target} for {tip} first"
        );
        attempt.clone()
    } else {
        ensure!(commit == tip, "{target} is at {tip}, not {commit}");
        let tree = repo::tree(&tip)?;
        let Some(attempt) = state
            .plans
            .iter()
            .filter_map(|plan| plan.attempts.last())
            .find(|attempt| attempt.tree == tree)
            .cloned()
        else {
            bail!("no merge into {target} is pending and no candidate has this tree");
        };
        let reason = format!("{tip} landed on {target} without a pending check");
        return quarantine_error(&mut store, &attempt.plan, &reason);
    };

    let (result, evidence) = assess(&mut store.state, &attempt)?;
    store.save()?;
    if !result.blockers.is_empty() {
        let problems = list(&result.blockers);
        let reason = format!("{tip} on {target} is not cleared:{problems}");
        return match store.state.pending.clone() {
            Some(pending) => rejected(&mut store, &pending, &reason),
            None => bail!("{reason}\nThe target stays quarantined."),
        };
    }
    if attempt.recovery {
        let parents = repo::parents(&tip)?;
        let history = store
            .state
            .plan(&attempt.plan)?
            .attempts
            .iter()
            .rev()
            .find(|prior| {
                !prior.recovery
                    && prior.trusted == attempt.trusted
                    && prior.tree == attempt.tree
                    && parents.as_slice() == std::slice::from_ref(&prior.base)
            });
        gate = Some(repo::gate_with_history(
            &attempt.trusted,
            &tip,
            history.map_or(&tip, |prior| &prior.head),
        )?);
    }
    require_gate(gate.as_ref(), &attempt)?;
    if repo::commit(&store.state.reference)? != tip {
        return quarantine_error(
            &mut store,
            &attempt.plan,
            "the target moved during confirmation, verify the current landing",
        );
    }
    let state = &mut store.state;
    for hold in &mut state.holds {
        if hold.closed_by.is_none() && result.resolved.contains(&hold.id) {
            hold.closed_by = Some(attempt.id.clone());
        }
    }
    state.plans.retain(|plan| plan.id != attempt.plan);
    state.settle(&attempt);
    state.pending = None;
    state.quarantine = None;
    state.landed.push(Landed {
        plan: attempt.plan.clone(),
        attempt: attempt.id.clone(),
        commit: tip.clone(),
        candidate: attempt.clone(),
        clearances: result.clearances,
        gate,
    });
    store.save()?;
    print!("{evidence}");
    println!("confirmed {tip} on {target}, {} is closed", attempt.plan);
    Ok(())
}

fn rejected(store: &mut Store, pending: &Pending, reason: &str) -> Result<()> {
    quarantine_error(store, &pending.plan, reason)
}

fn quarantine_error(store: &mut Store, plan: &str, reason: &str) -> Result<()> {
    quarantine(store, plan, reason)?;
    bail!(
        "{reason}\n{} is now quarantined, run delivery recover {0}",
        store.state.target
    )
}

fn release(target: &str) -> Result<()> {
    let mut store = Store::open(target)?;
    let tip = tip(&store.state)?;
    let Some(pending) = store.state.pending.take() else {
        bail!("no merge into {target} is pending");
    };
    ensure!(
        tip == pending.base,
        "{target} moved to {tip}, run confirm instead"
    );
    store.save()?;
    println!(
        "released {target}, attempt {} was not merged",
        pending.attempt
    );
    Ok(())
}

fn abandon(target: &str, id: &str, reason: &str) -> Result<()> {
    let by = lead()?;
    let reason = reason.trim();
    ensure!(
        !reason.is_empty(),
        "give the user decision or handoff as the reason"
    );
    let mut store = Store::open(target)?;
    let state = &mut store.state;
    let plan = state.plan(id)?.clone();
    not_pending(state, id)?;
    ensure!(
        state.quarantine.as_ref().is_none_or(|q| q.plan != id),
        "{id} repairs the quarantined target, finish that first, see delivery recover --help"
    );
    if let Some(attempt) = plan.attempts.last() {
        let tip = tip(state)?;
        ensure!(
            state.landed.iter().any(|landed| landed.commit == tip)
                || repo::tree(&tip)? != attempt.tree,
            "{tip} on {target} has the tree of {id}, run confirm for it first"
        );
    }
    let mut outstanding = sync(state, None)?;
    outstanding.retain(|text| plan.attempts.iter().any(|a| text.contains(&a.id)));
    store.save()?;
    ensure!(
        outstanding.is_empty(),
        "{id} cannot be abandoned yet:{}",
        list(&outstanding)
    );

    let state = &mut store.state;
    if let Some(attempt) = plan.attempts.last() {
        let summary = format!(
            "{id} was abandoned: {reason}. Resolved needs your own evidence that this tree meets \
             each of its criteria and probes. This reason does not drop them, only the user can"
        );
        let mut evidence = String::from("criteria");
        for (index, criterion) in plan.criteria.iter().enumerate() {
            evidence.push_str(&format!("\n{}. {criterion}", index + 1));
        }
        evidence.push_str("\nprobes, argument values are in the local state");
        if plan.probes.is_empty() {
            evidence.push_str("\nnone");
        }
        for (index, probe) in plan.probes.iter().enumerate() {
            let done = attempt.probes.iter().find(|done| done.probe == *probe);
            let result = match done {
                Some(done) if done.passed => "passed",
                Some(_) => "did not pass",
                None => "did not run",
            };
            evidence.push_str(&format!(
                "\n{}. {}, {result} on the last candidate",
                index + 1,
                probe.label()
            ));
        }
        for role in ROLES {
            state.hold(
                attempt,
                role,
                "abandoned",
                summary.clone(),
                evidence.clone(),
            );
        }
    }
    let before = state
        .pending
        .iter()
        .map(|pending| &pending.plan)
        .chain(state.quarantine.iter().map(|current| &current.plan))
        .map(|plan| Ok((plan.clone(), state.obligations(state.plan(plan)?))))
        .collect::<Result<Vec<_>>>()?;
    state.plans.retain(|plan| plan.id != id);
    state.archived.push(Archived {
        plan,
        by,
        reason: reason.into(),
        closed_by: None,
    });
    for active in &before {
        let after = state.obligations(state.plan(&active.0)?);
        ensure!(
            after
                .criteria
                .iter()
                .all(|text| active.1.criteria.contains(text))
                && after
                    .probes
                    .iter()
                    .all(|probe| active.1.probes.contains(probe)),
            "{} would inherit the criteria of {id} while it awaits its merge or repairs the \
             target, finish that first",
            active.0
        );
    }
    store.save()?;
    println!("abandoned {id} on {target}, its holds stay open, see delivery status {target}");
    Ok(())
}

fn cancel(target: &str, id: &str) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let plan = &store
        .state
        .outstanding()
        .find(|entry| entry.plan.id == id)
        .with_context(|| format!("no abandoned plan {id} has open obligations"))?
        .plan;
    let directory = repo::common_dir()?;
    let content = serde_json::to_string(&(&plan.criteria, &plan.probes))?;
    let digest = state::hash([&*directory.to_string_lossy(), target, id, &content]);
    let phrase = format!("cancel {id} {}", &digest[..16]);
    let message = t3::latest_user_message(&lead)?
        .filter(|(_, text)| text.trim() == phrase)
        .with_context(|| {
            format!(
                "only the user can drop these criteria. Show them, and the user confirms by \
                 sending exactly this message in this thread: {phrase}{}",
                list(&plan.criteria)
            )
        })?
        .0;
    let decision = format!("user message {message}");
    let state = &mut store.state;
    for hold in &mut state.holds {
        if hold.closed_by.is_none() && hold.retires(id) {
            hold.closed_by = Some(decision.clone());
        }
    }
    for entry in &mut state.archived {
        if entry.plan.id == id {
            entry.closed_by = Some(decision.clone());
        }
    }
    store.save()?;
    println!("cancelled {id} on {target} by {decision}, its reported failures stay open");
    Ok(())
}

fn status(target: &str) -> Result<()> {
    let mut state = state::read(target)?;
    println!("target {target} ({}) at {}", state.reference, tip(&state)?);
    if let Some(quarantine) = &state.quarantine {
        println!(
            "QUARANTINED: {}\n  last trusted {}, repair through {} or run delivery recover {target}",
            quarantine.reason, quarantine.trusted, quarantine.plan
        );
    }
    if let Some(pending) = &state.pending {
        println!(
            "pending merge: attempt {} of {}, then confirm or release",
            pending.attempt, pending.plan
        );
    }
    for plan in state.plans.clone() {
        println!("\nplan {} by lead {}", plan.id, plan.lead);
        println!("delivery build {}", plan.build_id);
        let required = state.obligations(&plan);
        let briefed = latest(&plan).is_ok_and(|attempt| attempt.criteria == required.criteria);
        if !required.retired.is_empty() {
            println!("  inherits {}", required.retired.join(", "));
        }
        if briefed {
            println!("  criteria {}, see brief", required.criteria.len());
        } else {
            for (index, criterion) in required.criteria.iter().enumerate() {
                println!("  {}. {criterion}", index + 1);
            }
        }
        for (index, probe) in required.probes.iter().enumerate() {
            println!("  probe {}: {}", index + 1, probe.label());
        }
        for proposal in &plan.replacements {
            println!(
                "  proposed: replace probe {} by {}",
                proposal.old, proposal.new
            );
        }
        let Ok(attempt) = latest(&plan) else {
            println!("  no candidate yet");
            continue;
        };
        println!("  attempt {} head {}", attempt.id, attempt.head);
        if attempt
            .criteria
            .iter()
            .any(|text| text.starts_with("probe: "))
        {
            println!("  {}", challenge::progress(&state, &plan.id)?);
        }
        match assess(&mut state, attempt) {
            Ok((result, _)) if result.blockers.is_empty() => {
                println!("  evidence ready, use check before merge")
            }
            Ok((result, _)) => {
                for blocker in &result.blockers {
                    let shown = state
                        .open_holds()
                        .find(|hold| blocker.starts_with(&format!("hold {} was ", hold.id)))
                        .and_then(|hold| blocker.strip_suffix(&format!(": {}", hold.summary)));
                    println!("  blocked: {}", shown.unwrap_or(blocker));
                }
                let missing: Vec<_> = ROLES
                    .into_iter()
                    .filter(|role| result.blockers.contains(&receipt::missing(role)))
                    .collect();
                if missing.len() == result.blockers.len()
                    && challenge::missing(&plan, attempt).is_empty()
                {
                    for role in missing {
                        println!("\n{}", assignment(&state.target, &attempt.id, role));
                    }
                }
            }
            Err(error) => println!("  blocked: {error:#}"),
        }
    }
    for entry in state.outstanding() {
        println!(
            "retired {} still open: {} criteria, {} probes",
            entry.plan.id,
            entry.plan.criteria.len(),
            entry.plan.probes.len()
        );
    }
    println!("\nopen holds");
    if state.open_holds().next().is_none() {
        println!("  none");
    }
    for hold in state.open_holds() {
        println!(
            "  {} for the {}, from {}: {}",
            hold.id, hold.role, hold.plan, hold.summary
        );
    }
    if let Some(landed) = state.landed.last() {
        println!("last confirmed {} from {}", landed.commit, landed.plan);
    }
    Ok(())
}
