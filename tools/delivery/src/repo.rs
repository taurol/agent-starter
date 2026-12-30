use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder, File};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

const CHECK: &str = ".githooks/check.sh";
const BUILD_INPUTS: [&str; 11] = [
    CHECK,
    ".cargo",
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "tools/.cargo",
    "tools/Cargo.lock",
    "tools/Cargo.toml",
    "tools/intent",
    "tools/policy",
];
const COMPILER: &str =
    r#"command -v cargo >/dev/null || PATH="$HOME/.cargo/bin:$PATH"; "${RUSTC:-rustc}" -vV"#;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub trusted: String,
    pub script: String,
    pub head: String,
    pub tree: String,
    pub status: i32,
    pub duration_ms: u64,
    pub output_sha256: String,
}

pub fn command() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1");
    command
}

fn run(args: &[&str]) -> Result<Output> {
    command().args(args).output().context("cannot run git")
}

pub fn git(args: &[&str]) -> Result<String> {
    checked(command().args(args))
}

fn checked(command: &mut Command) -> Result<String> {
    let output = command.output().context("cannot run git")?;
    if !output.status.success() {
        bail!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn find(revision: &str) -> Result<Option<String>> {
    let output = run(&[
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        revision,
    ])?;
    Ok(output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned()
    }))
}

pub fn commit(revision: &str) -> Result<String> {
    find(&format!("{revision}^{{commit}}"))?
        .with_context(|| format!("{revision:?} is not a commit in this repository, fetch it first"))
}

pub fn tree(commit: &str) -> Result<String> {
    git(&["rev-parse", "--verify", &format!("{commit}^{{tree}}")])
}

pub fn parents(commit: &str) -> Result<Vec<String>> {
    let line = git(&["rev-list", "--parents", "-1", commit])?;
    Ok(line.split_whitespace().skip(1).map(str::to_owned).collect())
}

pub fn contains(descendant: &str, ancestor: &str) -> Result<bool> {
    let output = run(&["merge-base", "--is-ancestor", ancestor, descendant])?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "cannot compare {ancestor} with {descendant}: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        ),
    }
}

pub fn file(commit: &str, path: &str) -> Result<Option<String>> {
    let object = format!("{commit}:{path}");
    if git(&["ls-tree", "--full-tree", commit, "--", path])?.is_empty() {
        return Ok(None);
    }
    git(&["cat-file", "blob", &object]).map(Some)
}

pub fn common_dir() -> Result<PathBuf> {
    git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).map(PathBuf::from)
}

fn direct(reference: String) -> Result<String> {
    if run(&["symbolic-ref", "--quiet", &reference])?.status.code() != Some(1) {
        bail!("{reference} is not a direct branch, specify the target branch by name");
    }
    Ok(reference)
}

pub fn reference(target: &str) -> Result<String> {
    let local = format!("refs/heads/{target}");
    if !run(&["check-ref-format", &local])?.status.success() {
        bail!("{target:?} is not a branch name, use a name such as main");
    }
    let tracking = format!("refs/remotes/origin/{target}");
    if find(&tracking)?.is_some() {
        return direct(tracking);
    }
    if git(&["remote"])?.lines().any(|name| name == "origin") {
        bail!("{tracking} does not exist, run git fetch origin {target} first");
    }
    if find(&local)?.is_none() {
        bail!("there is no branch {target}");
    }
    direct(local)
}

pub fn gate(trusted: &str, head: &str) -> Result<Gate> {
    gate_with_history(trusted, head, head)
}

pub fn gate_with_history(trusted: &str, head: &str, history: &str) -> Result<Gate> {
    let script = script(trusted)?.with_context(|| {
        format!("{trusted} has no regular file {CHECK}, so nothing can check {head}")
    })?;
    if history != head && tree(history)? != tree(head)? {
        bail!("the intent history does not match the landed tree");
    }
    check_intent(trusted, history)?;
    let scratch = tempfile::tempdir()?;
    let root = scratch.path().canonicalize()?;
    if root.ancestors().any(|parent| parent.join(".git").exists()) {
        bail!("TMPDIR must be outside every Git repository, {root:?} is not");
    }
    let snapshot = root.join("tree");
    fs::create_dir(&snapshot)?;
    export(trusted, &root, &snapshot)?;
    let (build, _lock) = build_directory(trusted, &snapshot)?;
    let started = Instant::now();
    let output = Command::new("bash")
        .arg(snapshot.join(CHECK))
        .arg(head)
        .env("CARGO_TARGET_DIR", &build)
        .env("CARGO_BUILD_BUILD_DIR", &build)
        .env("CARGO_NET_OFFLINE", "true")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .output()
        .with_context(|| format!("cannot run {CHECK} of {trusted}"))?;
    let duration = started.elapsed();
    if !output.status.success() {
        bail!(
            "{CHECK} of {trusted} rejects {head}:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    let digest = Sha256::new()
        .chain_update(&output.stdout)
        .chain_update(&output.stderr)
        .finalize();
    Ok(Gate {
        trusted: trusted.into(),
        script,
        head: head.into(),
        tree: tree(head)?,
        status: output
            .status
            .code()
            .context("the gate has no exit status")?,
        duration_ms: duration.as_millis().try_into()?,
        output_sha256: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
    })
}

fn script(trusted: &str) -> Result<Option<String>> {
    let entry = git(&["ls-tree", "--full-tree", trusted, "--", CHECK])?;
    Ok(entry
        .strip_prefix("100")
        .and_then(|entry| entry.split_whitespace().nth(2))
        .map(str::to_owned))
}

pub fn require_gate(gate: Option<&Gate>, trusted: &str, head: &str, tree: &str) -> Result<()> {
    let gate = gate.context("the gate result is not recorded")?;
    ensure!(
        gate.trusted == trusted
            && gate.head == head
            && gate.tree == tree
            && script(trusted)?.as_ref() == Some(&gate.script)
            && gate.status == 0
            && gate.output_sha256.len() == 64
            && gate
                .output_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "the recorded gate result does not match the cleared candidate"
    );
    Ok(())
}

fn marked(markers: &Path, commit: &str) -> Result<bool> {
    match fs::read_to_string(markers.join(commit)) {
        Ok(marker) => Ok(marker.trim_end() == commit),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot read the marker of {commit}")),
    }
}

fn current_decision(markers: &Path, trusted: &str, head: &str, path: &str) -> Result<bool> {
    let path = format!(":(top,literal){path}");
    let commit = git(&[
        "--no-literal-pathspecs",
        "rev-list",
        "-1",
        &format!("{trusted}..{head}"),
        "--",
        &path,
    ])?;
    if commit.is_empty() || !marked(markers, &commit)? {
        return Ok(false);
    }
    let base = git(&["merge-base", &commit, trusted])?;
    if base != trusted
        && !git(&[
            "--no-literal-pathspecs",
            "diff-tree",
            "-r",
            "--name-only",
            &base,
            trusted,
            "--",
            &path,
        ])?
        .is_empty()
    {
        return Ok(false);
    }
    let later = git(&[
        "--no-literal-pathspecs",
        "rev-list",
        "--full-history",
        "--ancestry-path",
        "--no-merges",
        &format!("{commit}..{head}"),
        "--",
        &path,
    ])?;
    for next in later.lines() {
        if marked(markers, next)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn check_intent(trusted: &str, head: &str) -> Result<()> {
    let changes = git(&[
        "--no-literal-pathspecs",
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-renames",
        "--no-commit-id",
        "--no-relative",
        "--ignore-submodules=none",
        trusted,
        head,
        "--",
        ":(top)INTENT.md",
        ":(top,glob)intent/**/*.md",
    ])?;
    if changes.is_empty() {
        return Ok(());
    }
    let markers = common_dir()?.join("intent-commits");
    let mut paths = Vec::new();
    for path in changes.split_terminator('\0') {
        if !current_decision(&markers, trusted, head, path)? {
            paths.push(path);
        }
    }
    if !paths.is_empty() {
        bail!(
            "no commit of the intent tool in {trusted}..{head} has current approval for {paths:?}\n\
             Restore these files, then save the changes with the intent tool in this repository. \
             Do not amend, rebase or squash its commits before delivery."
        );
    }
    Ok(())
}

fn build_directory(trusted: &str, snapshot: &Path) -> Result<(PathBuf, File)> {
    let mut args = vec!["ls-tree", "--full-tree", trusted, "--"];
    args.extend(BUILD_INPUTS);
    let inputs = git(&args)?;
    let compiler = Command::new("bash")
        .args(["-c", COMPILER])
        .current_dir(snapshot)
        .output()
        .context("cannot run bash")?;
    let key = crate::state::hash([&*inputs, &*String::from_utf8_lossy(&compiler.stdout)]);

    let delivery = common_dir()?.join("delivery");
    let builds = delivery.join("gate");
    private_directory(&delivery)?;
    let lock = File::options()
        .create(true)
        .append(true)
        .open(delivery.join("gate.lock"))?;
    lock.lock().context("cannot lock the gate builds")?;
    private_directory(&builds)?;
    for entry in fs::read_dir(&builds)? {
        let entry = entry?;
        if entry.file_name() != *key && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())
                .with_context(|| format!("cannot remove the old build {:?}", entry.path()))?;
        }
    }
    let build = builds.join(key);
    private_directory(&build)?;
    Ok((build, lock))
}

fn private_directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            return Err(error).with_context(|| path.display().to_string());
        }
        _ => {}
    }
    if !fs::symlink_metadata(path)?.is_dir() {
        bail!("{} must be a directory, not a link", path.display());
    }
    Ok(())
}

fn export(commit: &str, scratch: &Path, snapshot: &Path) -> Result<()> {
    let empty = git(&["hash-object", "-t", "tree", "/dev/null"])?;
    let git_dir = git(&["rev-parse", "--absolute-git-dir"])?;
    let prefix = format!("--prefix={}/", snapshot.display());
    for args in [
        ["read-tree", commit, ""],
        ["checkout-index", "--all", &prefix],
    ] {
        checked(
            command()
                .arg(format!("--git-dir={git_dir}"))
                .arg(format!("--work-tree={}", snapshot.display()))
                .arg(format!("--attr-source={empty}"))
                .args([
                    "-c",
                    "core.attributesFile=/dev/null",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(["-c", "core.autocrlf=false", "-c", "core.symlinks=true"])
                .args(["-c", "core.sparseCheckout=false"])
                .args(["-c", "core.splitIndex=false", "-c", "core.fsmonitor=false"])
                .args(args.iter().filter(|arg| !arg.is_empty()))
                .env("GIT_INDEX_FILE", scratch.join("index")),
        )?;
    }
    Ok(())
}
