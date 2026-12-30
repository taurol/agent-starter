use crate::repo::{self, Gate};
use anyhow::{Context, Result, bail};
use roles::Selections;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub version: u32,
    pub target: String,
    pub reference: String,
    pub counter: u64,
    pub plans: Vec<Plan>,
    pub holds: Vec<Hold>,
    pub pending: Option<Pending>,
    pub quarantine: Option<Quarantine>,
    pub landed: Vec<Landed>,
    #[serde(default)]
    pub archived: Vec<Archived>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: String,
    pub build_id: String,
    pub initial_tree: String,
    pub lead: String,
    pub base: String,
    pub criteria: Vec<String>,
    pub builders: BTreeSet<String>,
    pub probes: Vec<Probe>,
    #[serde(default)]
    pub replacements: Vec<Replacement>,
    pub attempts: Vec<Attempt>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub source: String,
    pub args: Vec<String>,
}

impl Probe {
    pub fn label(&self) -> String {
        format!("{} with {} arguments", self.source, self.args.len())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub old: usize,
    pub new: usize,
    #[serde(default)]
    pub control: String,
    #[serde(default)]
    pub rejection: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub id: String,
    pub plan: String,
    pub lead: String,
    pub recovery: bool,
    pub base: String,
    pub trusted: String,
    pub head: String,
    pub tree: String,
    pub criteria: Vec<String>,
    pub criteria_hash: String,
    #[serde(default)]
    pub other_plans: Vec<String>,
    pub builders: Vec<String>,
    pub roles: Selections,
    pub holds: Vec<String>,
    pub probes: Vec<ProbeResult>,
    #[serde(default)]
    pub replacements: Vec<Replacement>,
    #[serde(default)]
    pub challenges: Vec<Challenge>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub criterion: usize,
    pub probe: usize,
    pub control: String,
    pub rejection: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeResult {
    pub probe: Probe,
    pub passed: bool,
    pub evidence: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub id: String,
    pub key: String,
    pub plan: String,
    pub tree: String,
    pub role: String,
    pub summary: String,
    pub evidence: String,
    pub closed_by: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub plan: String,
    pub attempt: String,
    pub base: String,
    pub clearance_hash: String,
    #[serde(default)]
    pub gate: Option<Gate>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quarantine {
    pub reason: String,
    pub plan: String,
    pub trusted: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Landed {
    pub plan: String,
    pub attempt: String,
    pub commit: String,
    pub candidate: Attempt,
    pub clearances: Vec<crate::t3::Report>,
    #[serde(default)]
    pub gate: Option<Gate>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archived {
    pub plan: Plan,
    pub by: String,
    pub reason: String,
    #[serde(default)]
    pub closed_by: Option<String>,
}

pub struct Obligations {
    pub criteria: Vec<String>,
    pub probes: Vec<Probe>,
    pub retired: Vec<String>,
}

pub fn overlaps(left: &[String], right: &[String]) -> bool {
    let words = |text: &str| {
        let promise = ["probe: ", "architecture: ", "review: ", "user: "]
            .iter()
            .find_map(|kind| text.strip_prefix(kind));
        promise
            .unwrap_or(text)
            .split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    left.iter()
        .any(|text| right.iter().any(|other| words(text) == words(other)))
}

impl Hold {
    pub fn retires(&self, plan: &str) -> bool {
        self.plan == plan && self.key.ends_with("/abandoned")
    }
}

impl State {
    pub fn next(&mut self, prefix: char) -> String {
        self.counter += 1;
        format!("{prefix}{}", self.counter)
    }

    pub fn plan(&self, id: &str) -> Result<&Plan> {
        self.plans
            .iter()
            .find(|plan| plan.id == id)
            .with_context(|| format!("no open plan {id}"))
    }

    pub fn plan_mut(&mut self, id: &str) -> Result<&mut Plan> {
        self.plans
            .iter_mut()
            .find(|plan| plan.id == id)
            .with_context(|| format!("no open plan {id}"))
    }

    pub fn outstanding(&self) -> impl Iterator<Item = &Archived> {
        self.archived
            .iter()
            .filter(|entry| entry.closed_by.is_none())
    }

    pub fn obligations(&self, plan: &Plan) -> Obligations {
        let mut found = Obligations {
            criteria: plan.criteria.clone(),
            probes: plan.probes.clone(),
            retired: Vec::new(),
        };
        while let Some(entry) = self.outstanding().find(|entry| {
            !found.retired.contains(&entry.plan.id)
                && overlaps(&found.criteria, &entry.plan.criteria)
        }) {
            found.retired.push(entry.plan.id.clone());
            for criterion in &entry.plan.criteria {
                if !found.criteria.contains(criterion) {
                    found.criteria.push(criterion.clone());
                }
            }
            for probe in &entry.plan.probes {
                if !found.probes.contains(probe) {
                    found.probes.push(probe.clone());
                }
            }
        }
        found
    }

    pub fn settle(&mut self, attempt: &Attempt) {
        for entry in &mut self.archived {
            let Plan {
                criteria, probes, ..
            } = &entry.plan;
            if entry.closed_by.is_none()
                && criteria.iter().all(|text| attempt.criteria.contains(text))
                && probes
                    .iter()
                    .all(|probe| attempt.probes.iter().any(|done| done.probe == *probe))
            {
                entry.closed_by = Some(attempt.id.clone());
            }
        }
    }

    pub fn open_holds(&self) -> impl Iterator<Item = &Hold> {
        self.holds.iter().filter(|hold| hold.closed_by.is_none())
    }

    pub fn hold(
        &mut self,
        attempt: &Attempt,
        role: &str,
        key: &str,
        summary: String,
        evidence: String,
    ) {
        let key = format!("{}/{role}/{key}", attempt.id);
        if self.holds.iter().any(|hold| hold.key == key) {
            return;
        }
        let id = self.next('h');
        self.holds.push(Hold {
            id,
            key,
            plan: attempt.plan.clone(),
            tree: attempt.tree.clone(),
            role: role.into(),
            summary,
            evidence,
            closed_by: None,
        });
    }
}

pub struct Store {
    pub state: State,
    path: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(target: &str) -> Result<Self> {
        let reference = repo::reference(target)?;
        let path = path(target)?;
        let directory = path.parent().context("state directory")?;
        fs::create_dir_all(directory)?;
        let lock = File::options()
            .create(true)
            .append(true)
            .open(path.with_extension("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("another delivery command is working on {target}, retry when it finishes")
            }
            Err(TryLockError::Error(error)) => return Err(error).context("cannot lock the state"),
        }
        let state = load(&path, target, reference)?;
        Ok(Self {
            state,
            path,
            _lock: lock,
        })
    }

    pub fn save(&self) -> Result<()> {
        let directory = self.path.parent().context("state directory")?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut file, &self.state)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

pub fn read(target: &str) -> Result<State> {
    load(&path(target)?, target, repo::reference(target)?)
}

fn path(target: &str) -> Result<PathBuf> {
    let name = &hash([target])[..32];
    Ok(repo::common_dir()?
        .join("delivery")
        .join(format!("{name}.json")))
}

fn load(path: &Path, target: &str, reference: String) -> Result<State> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(State {
                version: VERSION,
                target: target.into(),
                reference,
                ..State::default()
            });
        }
        Err(error) => return Err(error).with_context(|| path.display().to_string()),
    };
    let mut state: State = serde_json::from_str(&text)
        .with_context(|| format!("{} is damaged, restore it", path.display()))?;
    if state.version != VERSION || state.target != target {
        bail!("{} belongs to another version or target", path.display());
    }
    if state.reference != reference {
        if state.reference.starts_with("refs/remotes/") {
            bail!(
                "{target} was tracked as {} and that is gone, restore the origin remote",
                state.reference
            );
        }
        state.reference = reference;
    }
    Ok(state)
}

pub fn hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn nonce() -> Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
