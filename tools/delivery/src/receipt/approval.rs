use crate::state::{Attempt, State};
use crate::t3::{self, Report};
use anyhow::{Result, bail};
use std::path::Path;

pub fn reply(attempt: &Attempt, criteria: &[usize]) -> String {
    criteria
        .iter()
        .fold(format!("approve {}", attempt.id), |text, id| {
            format!("{text} {id}")
        })
}

pub fn read(
    state: &State,
    attempt: &Attempt,
    reports: &[Report],
    reply: &str,
) -> Result<Option<Report>> {
    find(&t3::database()?, state, attempt, reports, reply)
}

pub fn find(
    database: &Path,
    state: &State,
    attempt: &Attempt,
    reports: &[Report],
    reply: &str,
) -> Result<Option<Report>> {
    if let Some(pending) = &state.pending
        && pending.attempt == attempt.id
    {
        return recorded(database, attempt, reports, reply, &pending.clearance_hash).map(Some);
    }
    let Some((run, body)) = t3::user_message_at(database, &attempt.lead)? else {
        return Ok(None);
    };
    Ok(matches(&body, reply).then(|| report(attempt, run, body)))
}

fn recorded(
    database: &Path,
    attempt: &Attempt,
    reports: &[Report],
    reply: &str,
    expected: &str,
) -> Result<Report> {
    let mut reaffirmed = false;
    for message in t3::direct_messages(database, &attempt.lead, None)? {
        if message.complete && matches(&message.text, reply) {
            reaffirmed = true;
            let mut clearances = reports.to_vec();
            clearances.push(report(attempt, message.id, message.text));
            if crate::clearance_hash(&clearances)? == expected {
                return Ok(clearances.remove(reports.len()));
            }
        } else if !reaffirmed && message.text.to_ascii_lowercase().contains(&attempt.id) {
            bail!(
                "the user's later message {} about this attempt withdrew it",
                message.id
            );
        }
    }
    bail!("the cleared reports changed after check, or the recorded approval is missing or changed")
}

fn report(attempt: &Attempt, run: String, body: String) -> Report {
    Report {
        role: "user".into(),
        prompt: String::new(),
        thread: attempt.lead.clone(),
        run,
        body,
        model: String::new(),
        executed: None,
    }
}

fn matches(body: &str, reply: &str) -> bool {
    body.trim_matches(|letter: char| letter.is_whitespace() || letter == '`')
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .eq(reply.split_whitespace())
}
