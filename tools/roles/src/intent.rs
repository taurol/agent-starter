use crate::answer::{self, Request};
use crate::{git, read, save};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const AFFIRMATIVE: &str = "Approve intent";

const PROPOSE: &str = "roles intent propose";

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    before: String,
    after: String,
}

impl Transition {
    fn between(before: &str, after: &str) -> Result<Self, String> {
        Ok(Self {
            before: content(before)?,
            after: content(after)?,
        })
    }

    fn is_empty(&self) -> bool {
        self.before == self.after
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    marker: String,
    change: Transition,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Records {
    approved: BTreeSet<Transition>,
    proposals: BTreeMap<String, Proposal>,
}

impl Records {
    fn path(common: &Path) -> PathBuf {
        common.join("agents/intent.toml")
    }

    fn read(common: &Path) -> Result<Self, String> {
        let path = Self::path(common);
        read(&path)?
            .try_into()
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn save(&self, common: &Path) -> Result<(), String> {
        save(&Self::path(common), self)
    }

    fn covers(&self, change: &Transition) -> bool {
        change.is_empty() || self.approved.contains(change)
    }

    fn approve(&mut self, common: &Path, change: Transition) -> Result<(), String> {
        if self.approved.insert(change) {
            self.save(common)?;
        }
        Ok(())
    }
}

fn content(tree: &str) -> Result<String, String> {
    let listing = git(&[
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        tree,
        "--",
        "INTENT.md",
        "intent/",
    ])?;
    hash(&listing, "blob")
}

fn hash(bytes: &[u8], kind: &str) -> Result<String, String> {
    let run = || {
        let mut child = Command::new("git")
            .args(["hash-object", "--stdin", "-t", kind])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(bytes)?;
        child.wait_with_output()
    };
    let output = run().map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err("git hash-object failed".into());
    }
    line(output.stdout)
}

fn line(bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    Ok(text.trim_end().into())
}

struct Staged {
    base: String,
    tree: String,
    change: Transition,
}

impl Staged {
    fn read() -> Result<Self, String> {
        let base = match git(&["rev-parse", "--quiet", "--verify", "HEAD^{tree}"]) {
            Ok(tree) => line(tree)?,
            Err(_) => hash(b"", "tree")?,
        };
        let tree = line(git(&["write-tree"])?)?;
        let change = Transition::between(&base, &tree)?;
        if change.is_empty() {
            return Err("no intent change is staged".into());
        }
        Ok(Self { base, tree, change })
    }

    fn question(&self, common: &Path, marker: &str) -> Result<String, String> {
        git(&[
            "diff",
            "--no-relative",
            "--quiet",
            "--no-renames",
            "--no-ext-diff",
            &self.base,
            &self.tree,
            "--",
            ":(top,exclude)INTENT.md",
            ":(top,exclude)intent/",
        ])
        .map_err(|error| format!("Save intent separately from other changes. {error}"))?;
        let diff = git(&[
            "-c",
            "core.quotePath=false",
            "-c",
            "diff.suppressBlankEmpty=true",
            "diff",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--text",
            "-U1000000",
            &self.base,
            &self.tree,
            "--",
            ":(top)INTENT.md",
            ":(top)intent/",
        ])?;
        let diff = String::from_utf8(diff).map_err(|_| "the staged intent is not UTF-8 text")?;
        let project = answer::project_name(common);
        Ok(format!(
            "Approve this exact intent change in {project}?\n\n{diff}\nRequest {marker}"
        ))
    }
}

fn require_lead(thread: &str) -> Result<(), String> {
    if thread.starts_with("thread:delegated-task:") {
        return Err("only the lead changes intent, return this change to the lead".into());
    }
    Ok(())
}

pub fn propose(common: &Path, thread: String) -> Result<String, String> {
    require_lead(&thread)?;
    let staged = Staged::read()?;
    let mut records = Records::read(common)?;
    let marker = answer::marker();
    let question = staged.question(common, &marker)?;
    let change = staged.change;
    records
        .proposals
        .insert(thread, Proposal { marker, change });
    records.save(common)?;
    Ok(question)
}

pub fn check(common: &Path, thread: &str, database: &Path) -> Result<(), String> {
    require_lead(thread)?;
    let staged = Staged::read()?;
    let mut records = Records::read(common)?;
    let proposal = records
        .proposals
        .get(thread)
        .ok_or_else(|| format!("this thread has proposed no intent change, run {PROPOSE}"))?;
    if proposal.change != staged.change {
        return Err(format!(
            "the staged intent is not the proposed change, run {PROPOSE} again"
        ));
    }
    answer::confirm(
        database,
        &Request {
            thread,
            marker: &proposal.marker,
            question: &staged.question(common, &proposal.marker)?,
            affirmative: AFFIRMATIVE,
            propose: PROPOSE,
        },
    )?;
    records.approve(common, staged.change)
}

pub fn check_source(common: &Path, source: &str) -> Result<(), String> {
    let staged = Staged::read()?;
    let commit = format!("{source}^{{commit}}");
    let source = line(git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &commit,
    ])?)?;
    git(&["merge-base", "--is-ancestor", "HEAD", &source])
        .map_err(|_| format!("INTENT_SOURCE {source} does not descend from HEAD"))?;
    if line(git(&["rev-parse", &format!("{source}^{{tree}}")])?)? != staged.tree {
        return Err(format!(
            "the staged files are not exactly those of INTENT_SOURCE {source}"
        ));
    }
    let mut records = Records::read(common)?;
    let history = line(git(&["rev-list", "--parents", &format!("HEAD..{source}")])?)?;
    for entry in history.lines() {
        let commits: Vec<_> = entry.split(' ').collect();
        let approved = match commits[..] {
            [commit, first, second] => {
                merges_cleanly(commit, first, second)?
                    || resolution_is_approved(&records, commit, [first, second])?
            }
            [commit, parent] => records.covers(&Transition::between(parent, commit)?),
            [commit] => records.covers(&Transition::between(&hash(b"", "tree")?, commit)?),
            _ => false,
        };
        if !approved {
            return Err(format!(
                "INTENT_SOURCE contains an intent change without a recorded approval: {}",
                commits[0]
            ));
        }
    }
    records.approve(common, staged.change)
}

fn resolution_is_approved(
    records: &Records,
    merge: &str,
    parents: [&str; 2],
) -> Result<bool, String> {
    let target = Transition::between("HEAD", merge)?;
    if records.approved.contains(&target) {
        return Ok(true);
    }
    let changes = [
        Transition::between(parents[0], merge)?,
        Transition::between(parents[1], merge)?,
    ];
    if !changes
        .iter()
        .any(|change| records.approved.contains(change))
    {
        return Ok(false);
    }
    let delivered =
        parents.map(|parent| git(&["merge-base", "--is-ancestor", parent, "HEAD"]).is_ok());
    let none_delivered = !delivered.contains(&true);
    Ok(changes
        .iter()
        .zip(delivered)
        .all(|(change, delivered)| !(delivered || none_delivered) || records.covers(change)))
}

fn merges_cleanly(merge: &str, first: &str, second: &str) -> Result<bool, String> {
    let no_attributes = format!("--attr-source={}", hash(b"", "tree")?);
    let output = Command::new("git")
        .args([
            &no_attributes,
            "merge-tree",
            "--write-tree",
            "--strategy-option=no-renames",
            "--allow-unrelated-histories",
            "--name-only",
            "--no-messages",
            "-z",
            first,
            second,
        ])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let mut fields = output.stdout.split(|&byte| byte == 0);
    let tree = line(fields.next().unwrap_or_default().to_vec())?;
    let conflict = fields.any(|path| path == b"INTENT.md" || path.starts_with(b"intent/"));
    Ok(!conflict && Transition::between(&tree, merge)?.is_empty())
}
