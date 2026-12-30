use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub type Docs = BTreeMap<String, String>;

pub fn load() -> Result<Docs, String> {
    let mut docs = Docs::new();
    for name in ["INTENT.md", "intent"] {
        let path = Path::new(name);
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{name}: {e}")),
            Ok(meta) if meta.is_dir() && name == "intent" => read_dir(path, &mut docs)?,
            Ok(meta) if meta.is_file() && name == "INTENT.md" => read_doc(path, &mut docs)?,
            _ => return Err(format!("unexpected file type or symlink at {name}")),
        }
    }
    Ok(docs)
}

fn read_dir(dir: &Path, docs: &mut Docs) -> Result<(), String> {
    let error = |e: io::Error| format!("{}: {e}", dir.display());
    for entry in fs::read_dir(dir).map_err(error)? {
        let entry = entry.map_err(error)?;
        let kind = entry.file_type().map_err(error)?;
        let path = entry.path();
        if kind.is_symlink() {
            return Err(format!("unexpected symlink at {}", path.display()));
        } else if kind.is_dir() {
            read_dir(&path, docs)?;
        } else if path.extension().is_some_and(|ext| ext == "md") {
            if !kind.is_file() {
                return Err(format!("{} is not a regular file", path.display()));
            }
            read_doc(&path, docs)?;
        }
    }
    Ok(())
}

fn read_doc(path: &Path, docs: &mut Docs) -> Result<(), String> {
    let name = path.to_str().ok_or("intent paths must be UTF-8")?;
    let text = fs::read_to_string(path).map_err(|e| format!("{name}: {e}"))?;
    docs.insert(name.replace(std::path::MAIN_SEPARATOR, "/"), text);
    Ok(())
}

fn git_command(args: &[&str], paths: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    if !paths.is_empty() {
        cmd.arg("--literal-pathspecs");
    }
    cmd.args(args);
    if !paths.is_empty() {
        cmd.arg("--").args(paths);
    }
    cmd
}

fn output(cmd: &mut Command, input: &str) -> Result<String, String> {
    let error = |e: io::Error| format!("git: {e}");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(error)?;
    let sent = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output().map_err(error)?;
    if !output.status.success() {
        let subcommand = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .find(|arg| !arg.starts_with('-'))
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!("git {subcommand} failed: {stderr}{stdout}")
            .trim_end()
            .to_owned());
    }
    sent.map_err(error)?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

fn git(args: &[&str], paths: &[&str]) -> Result<String, String> {
    output(&mut git_command(args, paths), "")
}

pub fn head() -> Result<String, String> {
    let sha = git(&["rev-parse", "--revs-only", "HEAD"], &[])?;
    Ok(if sha.is_empty() { "unborn".into() } else { sha })
}

pub fn binding(docs: &Docs) -> Result<String, String> {
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let directory = git(&["rev-parse", "--absolute-git-dir"], &[])?;
    let changed = match head()?.as_str() {
        "unborn" => String::new(),
        head => git(&["rev-list", "-1", head], &["INTENT.md", "intent"])?,
    };
    let context = format!("{root:?} {directory:?} {changed:?} {docs:?}");
    let id = output(&mut git_command(&["hash-object", "--stdin"], &[]), &context)?;
    let id = id.get(..12).ok_or("cannot identify the current intent")?;
    Ok(format!("`{}` (at `{id}`)", project_name()?))
}

fn project_name() -> Result<String, String> {
    let common = git(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        &[],
    )?;
    let common = Path::new(&common);
    let directory = if common.ends_with(".git") {
        common.parent()
    } else {
        Some(common)
    };
    let name = directory
        .and_then(Path::file_name)
        .map_or("project".into(), |name| name.to_string_lossy());
    Ok(name
        .trim_end_matches(".git")
        .chars()
        .map(|c| match c {
            '-' | '_' | '.' => c,
            c if c.is_alphanumeric() => c,
            _ => '-',
        })
        .collect())
}

fn lock() -> Result<File, String> {
    let directory = git(&["rev-parse", "--absolute-git-dir"], &[])?;
    let dir = Path::new(&directory);
    let file = File::options()
        .create(true)
        .append(true)
        .open(dir.join("intent.lock"))
        .map_err(|e| format!("opening intent lock: {e}"))?;
    file.try_lock()
        .map_err(|e| format!("cannot lock intent for editing: {e}"))?;
    for state in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
    ] {
        if dir.join(state).exists() {
            return Err(format!(
                "finish the Git operation ({state}) before changing intent"
            ));
        }
    }
    Ok(file)
}

fn intended_tree(base: &str, paths: &[&str], after: &Docs) -> Result<String, String> {
    let directory = git(&["rev-parse", "--absolute-git-dir"], &[])?;
    let index = Path::new(&directory).join(format!("intent-{}.index", std::process::id()));
    let git_in_index = |args: &[&str], input: &str| {
        let mut cmd = git_command(args, &[]);
        output(cmd.env("GIT_INDEX_FILE", &index), input)
    };
    let build = || {
        let start = if base == "unborn" { "--empty" } else { base };
        git_in_index(&["read-tree", start], "")?;
        for &name in paths {
            let Some(text) = after.get(name) else {
                git_in_index(&["update-index", "--force-remove", "--", name], "")?;
                continue;
            };
            let mode = git(&["ls-files", "--format=%(objectmode)"], &[name])?;
            let blob = git_in_index(&["hash-object", "-w", "--stdin", "--path", name], text)?;
            let entry = format!("{mode},{blob},{name}");
            git_in_index(&["update-index", "--add", "--cacheinfo", &entry], "")?;
        }
        git_in_index(&["write-tree"], "")
    };
    let tree = build();
    let _ = fs::remove_file(&index);
    tree
}

pub fn check_clean(before: &Docs) -> Result<(), String> {
    let scoped = |cmd, a, b| {
        git(
            &[
                "--no-optional-locks",
                cmd,
                a,
                b,
                "--",
                "INTENT.md",
                ":(glob)intent/**/*.md",
            ],
            &[],
        )
    };
    let status = scoped("status", "--porcelain", "-uno")?;
    if !status.is_empty() {
        return Err(format!("uncommitted intent changes:\n{status}"));
    }
    let tracked = scoped("ls-files", "-v", "-z")?;
    let entries = tracked.split_terminator('\0').map(|s| s.strip_prefix("H "));
    if !entries.eq(before.keys().map(|s| Some(s.as_str()))) {
        return Err("untracked or hidden intent files; reconcile them before editing".into());
    }
    Ok(())
}

fn write_doc(name: &str, text: Option<&String>) -> io::Result<()> {
    let path = Path::new(name);
    let Some(text) = text else {
        return fs::remove_file(path);
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = File::create_new(&tmp)?;
    let write = || {
        file.write_all(text.as_bytes())?;
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        drop(file);
        fs::rename(&tmp, path)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn marker_directory() -> Result<PathBuf, String> {
    let common = git(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        &[],
    )?;
    let directory = Path::new(&common).join("intent-commits");
    fs::create_dir_all(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    Ok(directory)
}

fn check_commit(base: &str, paths: &mut [&str], tree: &str) -> Result<String, String> {
    let head = git(&["rev-list", "--parents", "-1", "HEAD"], &[])?;
    let mut ids = head.split_whitespace();
    let sha = ids.next().ok_or("cannot identify HEAD")?;
    if !ids.eq((base != "unborn").then_some(base)) {
        return Err(format!("unexpected parent of {sha}, inspect Git history"));
    }
    let changed = git(
        &[
            "diff-tree",
            "--root",
            "-r",
            "-z",
            "--no-renames",
            "--no-commit-id",
            "--name-only",
            sha,
        ],
        &[],
    )?;
    paths.sort_unstable();
    if !changed.split_terminator('\0').eq(paths.iter().copied()) {
        return Err(format!("unexpected files in {sha}, inspect the diff"));
    }
    if git(&["rev-parse", &format!("{sha}^{{tree}}")], &[])? != tree {
        return Err(format!("unexpected content in {sha}, inspect the diff"));
    }
    Ok(sha.into())
}

pub fn commit(base: &str, before: &Docs, after: &Docs, message: &str) -> Result<String, String> {
    let _lock = lock()?;
    if head()? != base || load()? != *before {
        return Err("stale intent base; read the current documents and retry".into());
    }
    check_clean(before)?;
    let new: Vec<_> = after
        .keys()
        .filter(|k| !before.contains_key(*k))
        .map(String::as_str)
        .collect();
    let mut paths = new.clone();
    paths.extend(
        before
            .keys()
            .filter(|k| before.get(*k) != after.get(*k))
            .map(String::as_str),
    );
    if paths.is_empty() {
        return Err("no intent changes".into());
    }
    let markers = marker_directory()?;

    let mut written = Vec::new();
    let mut index_touched = false;
    let result: Result<String, String> = (|| {
        for &name in &paths {
            write_doc(name, after.get(name)).map_err(|e| format!("{name}: {e}"))?;
            written.push(name);
        }
        if !new.is_empty() {
            index_touched = true;
            git(&["add", "--intent-to-add"], &new)?;
        }
        if head()? != base {
            return Err("HEAD changed while preparing intent commit".into());
        }
        let tree = intended_tree(base, &paths, after)?;
        let mut commit = git_command(&["commit", "--only", "-m", message], &paths);
        output(commit.env("INTENT_COMMIT_TREE", &tree), "")?;
        Ok(tree)
    })();
    let tree = match result {
        Ok(tree) => tree,
        Err(mut error) => {
            if index_touched && let Err(e) = git(&["reset", "-q"], &new) {
                error.push_str(&format!("\nindex rollback: {e}"));
            }
            for name in written.into_iter().rev() {
                if let Err(e) = write_doc(name, before.get(name)) {
                    error.push_str(&format!("\nrollback {name}: {e}"));
                }
            }
            return Err(error);
        }
    };
    let sha =
        check_commit(base, &mut paths, &tree).map_err(|e| format!("already committed; {e}"))?;
    fs::write(markers.join(&sha), format!("{sha}\n"))
        .map_err(|e| format!("already committed {sha}, but cannot record its approval: {e}"))?;
    Ok(sha)
}
