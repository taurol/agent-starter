use crate::answer::{self, Request};
use crate::{Selection, read, save};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const AFFIRMATIVE: &str = "Use these assignments";

pub type Assignments = BTreeMap<String, Assignment>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub primary: Selection,
    pub fallback: Option<Selection>,
}

impl Assignment {
    pub fn check(&self, role: &str) -> Result<(), String> {
        match &self.fallback {
            Some(fallback)
                if (&fallback.provider, &fallback.model)
                    == (&self.primary.provider, &self.primary.model) =>
            {
                Err(format!(
                    "{role}: the fallback must use another provider or model than the primary"
                ))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    thread: String,
    marker: String,
    assignments: Assignments,
}

impl Pending {
    fn question(&self, common: &Path) -> String {
        let project = answer::project_name(common);
        let mut text = format!("Use these role assignments in {project}?\n");
        for (role, Assignment { primary, fallback }) in &self.assignments {
            let fallback = fallback
                .as_ref()
                .map_or("none".into(), Selection::to_string);
            text += &format!("- {role}: {primary}; fallback: {fallback}\n");
        }
        text + &format!("Request {}", self.marker)
    }
}

fn settled_path(common: &Path) -> PathBuf {
    common.join("agents/settled.toml")
}

fn pending_path(common: &Path) -> PathBuf {
    common.join("agents/pending.toml")
}

pub fn settled(common: &Path) -> Result<Assignments, String> {
    let path = settled_path(common);
    read(&path)?.try_into().map_err(|e| {
        format!(
            "{}: {e}\nDelete this file to confirm every role again",
            path.display()
        )
    })
}

fn affected(current: &Assignments, settled: &Assignments) -> Assignments {
    current
        .iter()
        .filter(|(role, assignment)| settled.get(*role) != Some(assignment))
        .map(|(role, assignment)| (role.clone(), assignment.clone()))
        .collect()
}

pub fn propose(
    common: &Path,
    thread: String,
    current: &Assignments,
) -> Result<Option<String>, String> {
    let assignments = affected(current, &settled(common)?);
    if assignments.is_empty() {
        return Ok(None);
    }
    let pending = Pending {
        thread,
        marker: answer::marker(),
        assignments,
    };
    save(&pending_path(common), &pending)?;
    Ok(Some(pending.question(common)))
}

pub fn settle(
    common: &Path,
    thread: &str,
    database: &Path,
    current: &Assignments,
) -> Result<Vec<String>, String> {
    let path = pending_path(common);
    let table = read(&path)?;
    if table.is_empty() {
        return Err("nothing is proposed, run roles propose".into());
    }
    let pending: Pending = table
        .try_into()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if pending.thread != thread {
        return Err("the proposal belongs to another thread, run roles propose here".into());
    }
    let mut settled = settled(common)?;
    if pending.assignments != affected(current, &settled) {
        return Err("the selections changed after the proposal, run roles propose again".into());
    }
    answer::confirm(
        database,
        &Request {
            thread,
            marker: &pending.marker,
            question: &pending.question(common),
            affirmative: AFFIRMATIVE,
            propose: "roles propose",
        },
    )?;
    let roles = pending.assignments.keys().cloned().collect();
    settled.extend(pending.assignments);
    save(&settled_path(common), &settled)?;
    fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(roles)
}
