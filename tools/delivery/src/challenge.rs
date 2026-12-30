use crate::receipt::{self, Kind};
use crate::state::{Attempt, Challenge, Plan, Probe, State, Store};
use crate::{latest, lead, not_pending, own_plan, probe, repo, state};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;

const DIAGNOSTIC: &str = "| probe: ";

pub fn run(
    target: &str,
    criterion: &str,
    number: &str,
    control: &str,
    wanted: Option<&str>,
) -> Result<()> {
    let lead = lead()?;
    let mut store = Store::open(target)?;
    let plan_id = own_plan(&store.state, wanted, &lead, &[])?;
    not_pending(&store.state, &plan_id)?;
    let plan = store.state.plan(&plan_id)?;
    let attempt = latest(plan)?.clone();
    ensure!(
        attempt.lead == lead,
        "attempt {} belongs to lead {}",
        attempt.id,
        attempt.lead
    );
    let criterion = criterion
        .parse::<usize>()
        .ok()
        .filter(|id| executable(&attempt).any(|known| known == *id))
        .context("the criterion must be the number of a probe: criterion in the current brief")?;
    let (number, pinned) = number
        .parse::<usize>()
        .ok()
        .and_then(|number| Some((number, passing(plan, &attempt, number)?.clone())))
        .context("the probe must be the number of a pinned probe that passed on this candidate")?;
    ensure!(
        attempt
            .challenges
            .iter()
            .all(|done| done.criterion != criterion),
        "criterion {criterion} is already challenged on this candidate"
    );
    distinct(&attempt, control)?;

    let key = format!("challenge/{criterion}/{}", state::nonce()?);
    store.state.hold(
        &attempt,
        "verifier",
        &key,
        format!("probe {number} did not reject the fault {control} for criterion {criterion}"),
        "challenge started, but no result was recorded".into(),
    );
    store.save()?;

    let key = format!("{}/verifier/{key}", attempt.id);
    let outcome = probe::reject(control, &pinned.source, &pinned.args)
        .and_then(|rejection| explained(rejection, &attempt, &pinned));
    let rejection = match outcome {
        Ok(rejection) => rejection,
        Err(error) => {
            let evidence = format!("{error:#}");
            let hold = store.state.holds.iter_mut().find(|hold| hold.key == key);
            hold.context("the started challenge is not recorded")?
                .evidence
                .clone_from(&evidence);
            store.save()?;
            bail!(
                "{evidence}\nthe challenge failed and stays recorded, correct the probe or the \
                 fault and run candidate again"
            );
        }
    };
    store.state.holds.retain(|hold| hold.key != key);
    let current = store.state.plan_mut(&plan_id)?.attempts.last_mut();
    current.context("no candidate")?.challenges.push(Challenge {
        criterion,
        probe: number,
        control: control.into(),
        rejection: rejection.clone(),
    });
    store.save()?;
    println!("{rejection}\nchallenged criterion {criterion} with probe {number}");
    println!("{}", progress(&store.state, &attempt.plan)?);
    Ok(())
}

fn executable(attempt: &Attempt) -> impl Iterator<Item = usize> {
    (1..)
        .zip(&attempt.criteria)
        .filter(|(_, text)| receipt::kind(text).is_ok_and(|kind| kind == Kind::Probe))
        .map(|(id, _)| id)
}

fn passing<'a>(plan: &'a Plan, attempt: &Attempt, number: usize) -> Option<&'a Probe> {
    let probe = plan.probes.get(number.checked_sub(1)?)?;
    attempt
        .probes
        .iter()
        .any(|done| done.probe == *probe && done.passed)
        .then_some(probe)
}

fn distinct(attempt: &Attempt, control: &str) -> Result<()> {
    ensure!(
        repo::commit(control).is_ok_and(|commit| commit == control),
        "the fault needs a full commit hash of this repository"
    );
    let tree = repo::tree(control)?;
    ensure!(
        control != attempt.head && tree != attempt.tree,
        "the fault has the candidate's content, plant a fault for this criterion"
    );
    for done in &attempt.challenges {
        ensure!(
            repo::tree(&done.control)? != tree,
            "criterion {} already uses this fault, plant a different one",
            done.criterion
        );
    }
    let planted = match repo::parents(control)?.as_slice() {
        [parent] => repo::tree(parent)? == attempt.tree,
        _ => false,
    };
    ensure!(
        planted,
        "the fault must be one commit whose only parent has the candidate's content, \
         plant it on this candidate"
    );
    Ok(())
}

fn explained(rejection: String, attempt: &Attempt, pinned: &Probe) -> Result<String> {
    let passes = attempt
        .probes
        .iter()
        .filter(|done| done.passed && done.probe == *pinned)
        .map(|done| done.evidence.as_str());
    ensure!(
        probe::complete(&rejection) && passes.clone().all(probe::complete),
        "{rejection}inconclusive, a passing or rejecting run lost 'probe: ' lines, print fewer or \
         shorter ones and pass no arguments with line breaks"
    );
    ensure!(
        names_cause(&rejection, passes),
        "{rejection}the rejection has no 'probe: ' line that names its cause, \
         lines that the passing run also prints do not count"
    );
    Ok(rejection)
}

fn names_cause<'a>(rejection: &'a str, passes: impl Iterator<Item = &'a str>) -> bool {
    let progress: BTreeSet<&str> = passes.flat_map(causes).collect();
    causes(rejection).any(|cause| !progress.contains(cause))
}

fn causes(evidence: &str) -> impl Iterator<Item = &str> {
    evidence
        .lines()
        .filter_map(|line| line.strip_prefix(DIAGNOSTIC))
        .map(str::trim)
        .filter(|cause| !cause.is_empty())
}

pub fn missing(plan: &Plan, attempt: &Attempt) -> Vec<usize> {
    let ready = |id: usize| {
        attempt
            .challenges
            .iter()
            .any(|done| done.criterion == id && passing(plan, attempt, done.probe).is_some())
    };
    executable(attempt).filter(|id| !ready(*id)).collect()
}

pub fn progress(state: &State, plan: &str) -> Result<String> {
    let plan = state.plan(plan)?;
    let attempt = latest(plan)?;
    let missing = missing(plan, attempt);
    let total = executable(attempt).count();
    let mut text = format!("challenges {} of {total}", total - missing.len());
    if !missing.is_empty() {
        let missing: Vec<_> = missing.iter().map(usize::to_string).collect();
        text.push_str(&format!(", missing criteria {}", missing.join(", ")));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::names_cause;

    #[test]
    fn only_a_line_that_no_passing_run_prints_names_the_cause() {
        let passes = [
            "probe passed\n| probe: saving\n| probe: loading\n",
            "probe passed\n| probe: retrying\n",
        ];
        for (rejection, named) in [
            ("| probe: saving\n| probe: the save is lost\n", true),
            ("| probe: saving failed\n", true),
            ("| probe: saving\n", false),
            ("| probe:  loading \n| probe: saving\n", false),
            ("| probe: retrying\n", false),
            ("| probe:   \n| test saves ... FAILED\n", false),
            ("probe: the save is lost\n", false),
            ("", false),
        ] {
            assert_eq!(
                names_cause(rejection, passes.into_iter()),
                named,
                "{rejection}"
            );
        }
        assert!(names_cause("| probe: saving\n", std::iter::empty()));
    }
}
