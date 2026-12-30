mod chat;
mod document;
mod proposal;
mod repo;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::{env, fs};

const HELP: &str = "\
intent validate
intent context [target]
intent propose <operation>...
intent --base <revision> -m <decision> <operation>...

Context shows the project, target (default project), direct dependencies and
dependents from the working tree. It reports validation errors without editing.

Use the full revision printed by validate or context, or unborn for a new
repository. All operations in a command are validated and committed together.
The command prints a handoff for a separate intent-gaps review after commit.
It does not run the review.

  create <target> <file>    Add a complete Markdown document
  update <target> <file>    Replace a document with its current intent
  remove <target>           Delete a document
  move <feature> <feature>  Rename a feature and update relative links

Targets are project (INTENT.md) or feature names such as notes/sharing
(intent/notes/sharing.md). Use 'feature <name>' to specify a feature
explicitly. Supply files relative to your current directory, or - for stdin.
Each document can be targeted once per command.

Use a # title followed by ## Purpose, ## Desired outcome, and ## Non-goals.
Limit body text to 250 words for project and 200 for features.

Every change needs the user's approval of its exact result. Run propose with the
operations you will save. It validates them and prints one message showing each
changed path with its complete new document, and every deletion and move. It
also names the project and a reference to its current intent. It writes nothing.
Send the whole output, with nothing added, as the final message of your turn or with send_to_user. Put explanations in an earlier message.

The user's latest message must be just Yes, OK, Good, Approve, Approved or I
approve, in any case, with at most one period or exclamation mark. It approves
only the last message shown before it, and only if that was shown after the
user's previous message. Text between tool calls is not shown. After any other
reply, or if the change, the project or its current intent differs in any way,
propose again. A final message sent
after send_to_user replaces it, so send the proposal last.

Moves alone and changes to trailing whitespace need no approval, and propose
prints nothing for them. The command refuses to save if it cannot read the T3
thread.

Examples:
  intent context notes/sharing
  intent propose create project vision.md
  intent --base unborn -m 'Set the vision' create project vision.md
  intent --base <revision> -m 'Add sharing' create feature notes/sharing -
  intent --base <revision> -m 'Retire tags' update project vision.md remove tags";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("intent: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
        return Ok(());
    }

    let cwd = env::current_dir().map_err(|e| e.to_string())?;
    let root = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !root.status.success() {
        return Err(String::from_utf8_lossy(&root.stderr).trim().to_owned());
    }
    let path = String::from_utf8(root.stdout).map_err(|e| e.to_string())?;
    env::set_current_dir(path.trim_end_matches(['\r', '\n'])).map_err(|e| e.to_string())?;

    let head = repo::head()?;
    let before = repo::load()?;
    if args == ["validate"] {
        let counts = document::validate(&before)?;
        println!("base {head}");
        for (path, words) in counts {
            println!("{path}: {words} words");
        }
        return Ok(());
    }

    let mut args = args.iter().map(String::as_str).peekable();
    if args.next_if_eq(&"context").is_some() {
        let focus = if args.peek().is_some() {
            target(&mut args, &mut BTreeSet::new())?
        } else {
            "INTENT.md".into()
        };
        if args.next().is_some() {
            return Err("context accepts only one target".into());
        }
        return context(&before, &head, &focus);
    }
    if args.next_if_eq(&"propose").is_some() {
        let plan = plan(&mut args, &cwd, &before)?;
        document::validate(&plan.after)?;
        repo::check_clean(&before)?;
        match plan.proposal(&before)? {
            Some(proposal) => println!("{proposal}"),
            None => eprintln!("No approval needed, save it directly."),
        }
        return Ok(());
    }
    let mut base = None;
    let mut message = None;
    while let Some(key) = args.next_if(|arg| arg.starts_with('-')) {
        match key {
            "--base" if base.is_none() => base = args.next(),
            "-m" | "--message" if message.is_none() => message = args.next().map(str::trim),
            _ => return Err(format!("unexpected option {key}, see intent --help")),
        }
    }
    let base = base.ok_or("supply --base from intent validate")?;
    if base != head {
        return Err(format!(
            "expected {base}, found {head}. Re-read the current intent."
        ));
    }
    let message = message
        .filter(|text| !text.is_empty())
        .ok_or("supply a decision with -m")?;
    let plan = plan(&mut args, &cwd, &before)?;
    let counts = document::validate(&plan.after)?;
    if let Some(proposal) = plan.proposal(&before)? {
        chat::check(&proposal)?;
    }
    let after = plan.after;
    let commit = repo::commit(base, &before, &after, &format!("intent: {message}"))?;
    println!("commit {commit}");
    for (path, words) in counts {
        if before.get(&path) != after.get(&path) {
            println!("{path}: {words} words");
        }
    }
    for path in before.keys().filter(|path| !after.contains_key(*path)) {
        println!("{path}: removed");
    }
    println!("Next: intent-gaps review of {commit} against the user's decision (pending).");
    Ok(())
}

struct Plan {
    current: repo::Docs,
    after: repo::Docs,
    moves: BTreeMap<String, String>,
}

impl Plan {
    fn proposal(&self, before: &repo::Docs) -> Result<Option<String>, String> {
        proposal::render(
            &repo::binding(before)?,
            &self.current,
            &self.after,
            &self.moves,
        )
    }
}

fn plan<'a>(
    args: &mut impl Iterator<Item = &'a str>,
    cwd: &Path,
    before: &repo::Docs,
) -> Result<Plan, String> {
    let mut current = before.clone();
    let mut after = before.clone();
    let mut moves = BTreeMap::new();
    let mut targets = BTreeSet::new();
    let mut stdin_used = false;
    while let Some(action) = args.next() {
        let path = target(args, &mut targets)?;
        match action {
            "create" | "update" => {
                match (action, after.contains_key(&path)) {
                    ("create", true) => return Err(format!("{path} already exists")),
                    ("update", false) => return Err(format!("{path} does not exist")),
                    _ => {}
                }
                let file = args.next().ok_or("supply a Markdown file or - for stdin")?;
                let content = read_document(cwd, file, &mut stdin_used)?;
                if after.get(&path) == Some(&content) {
                    return Err(format!("{path} is unchanged"));
                }
                after.insert(path, content);
            }
            "remove" => {
                after
                    .remove(&path)
                    .ok_or_else(|| format!("{path} does not exist"))?;
            }
            "move" => {
                let to = target(args, &mut targets)?;
                if path == "INTENT.md" || to == "INTENT.md" {
                    return Err("only features can be moved".into());
                }
                document::move_document(&mut after, &path, &to)?;
                document::move_document(&mut current, &path, &to)?;
                moves.insert(path, to);
            }
            _ => return Err(format!("unknown operation {action}, see intent --help")),
        }
    }

    if *before == after {
        return Err("no changes requested".into());
    }
    Ok(Plan {
        current,
        after,
        moves,
    })
}

fn context(docs: &repo::Docs, head: &str, focus: &str) -> Result<(), String> {
    println!("base {head}");
    if let Err(reason) = repo::check_clean(docs) {
        eprintln!("warning: working tree may differ from base: {reason}");
    }

    let mut related = BTreeMap::new();
    let validation = document::inspect(docs, |source, dest| {
        if source == focus {
            related.entry(dest.to_owned()).or_insert((false, false)).0 = true;
        }
        if dest == focus {
            related.entry(source.to_owned()).or_insert((false, false)).1 = true;
        }
    });
    let show = |path: &str, role: &str| match docs.get(path) {
        Some(body) => println!("\n{role} {path}\n{}", body.trim_end()),
        None => println!("\n{role} {path} (missing)"),
    };
    show("INTENT.md", "project");
    if focus != "INTENT.md" {
        show(focus, "feature");
    }
    for (path, relation) in related {
        if path != focus && path != "INTENT.md" {
            let role = match relation {
                (true, true) => "dependency and dependent",
                (true, false) => "dependency",
                _ => "dependent",
            };
            show(&path, role);
        }
    }
    validation.map(|_| ())
}

fn target<'a>(
    args: &mut impl Iterator<Item = &'a str>,
    targets: &mut BTreeSet<String>,
) -> Result<String, String> {
    let raw = args.next().ok_or("expected project or feature name")?;
    let path = if raw == "project" {
        "INTENT.md".to_owned()
    } else {
        let name = if raw == "feature" {
            args.next().ok_or("expected a feature name")?
        } else {
            raw
        };
        if name.split('/').any(|part| {
            part.is_empty()
                || !part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        }) {
            return Err(format!(
                "invalid feature name {name:?}. Use letters, digits, - or _ in each path component."
            ));
        }
        format!("intent/{name}.md")
    };
    if !targets.insert(path.clone()) {
        return Err(format!("duplicate operation on {path}"));
    }
    Ok(path)
}

fn read_document(cwd: &Path, file: &str, stdin_used: &mut bool) -> Result<String, String> {
    if file != "-" {
        return fs::read_to_string(cwd.join(file)).map_err(|e| format!("{file}: {e}"));
    }
    if *stdin_used {
        return Err("stdin can only supply one document".into());
    }
    *stdin_used = true;
    let mut content = String::new();
    io::stdin()
        .read_to_string(&mut content)
        .map_err(|e| e.to_string())?;
    Ok(content)
}
