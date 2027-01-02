use roles::settlement::{self, AFFIRMATIVE, Assignment, Assignments};
use roles::{CONFIG, Local, Selection, Selections, intent};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

const HELP: &str = "\
roles validate        Check the settings files only, not whether T3 can run the models
roles resolve <role>  Print the confirmed T3 delegate target as JSON, e.g. roles resolve reviewer
roles resolve <role> --fallback quota-exhausted
                      Print the confirmed fallback, only when the primary has no usage left
roles show            Print the model of every role, where it is set and what is not confirmed
roles set <role> <provider> <model> [<option>=<effort>]
                      Override a role in this clone only, e.g. roles set reviewer codex gpt-6 reasoningEffort=high
roles reset [<role>]  Drop one local override, or all of them. Fallbacks stay
roles set-fallback <role> <provider> <model> [<option>=<effort>]
                      Choose the one fallback of a role, e.g. roles set-fallback reviewer claudeAgent claude-opus-5-6 effort=high
roles clear-fallback [<role>]
                      Drop one fallback, or all of them
roles propose         Print the question that asks the user to confirm every new or changed role
roles settle          Save the confirmation once the user answered that question in T3
roles intent propose  Print the question that asks the user to approve the staged intent change
roles intent check    Pass only if the user approved exactly the staged intent change in T3
roles intent check --source <commit>
                      Pass only if the staged files are exactly those of a commit that descends
                      from HEAD and every intent change on the way was approved in this clone

No role resolves until the user confirmed its primary and fallback:
  1. roles propose
  2. Ask the printed question, unchanged, as a structured T3 question in the same
     thread. One option must be labelled exactly: Use these assignments
  3. roles settle
Any change to a role needs a new confirmation of that role only. settle reads
the answer from $T3CODE_HOME/userdata/statev2.sqlite for $T3CODE_THREAD_ID.

Intent is INTENT.md and everything in intent/. Stage the change, run roles
intent propose and ask the printed question the same way, with one option
labelled exactly: Approve intent. The pre-commit hook then runs the check.

.agents/roles.toml holds the project settings. Overrides, fallbacks,
confirmations and intent approvals are saved in the Git common directory, shared by its worktrees
and never committed. Choices for a role that only another worktree defines are
kept and ignored here.";

fn directory(kind: &str) -> Result<PathBuf, String> {
    let output = roles::git(&["rev-parse", "--path-format=absolute", kind])?;
    let path = String::from_utf8(output).map_err(|e| e.to_string())?;
    Ok(path.trim_end_matches(['\r', '\n']).into())
}

fn common() -> Result<PathBuf, String> {
    directory("--git-common-dir")
}

fn project() -> Result<Selections, String> {
    let path = directory("--show-toplevel")?.join(CONFIG);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    roles::project(&text)
}

struct State {
    common: PathBuf,
    primaries: Local,
    settled: Assignments,
    assignments: Assignments,
}

fn state() -> Result<State, String> {
    let mut selections = project()?;
    let common = common()?;
    let primaries = Local::primaries(&common)?;
    let mut fallbacks = Local::fallbacks(&common)?;
    let settled = settlement::settled(&common)?;
    let chosen = roles::chosen(&common)?;
    for local in [&primaries, &fallbacks] {
        local.require_defined(|role| {
            selections.contains_key(role) || settled.contains_key(role) || chosen.contains_key(role)
        })?;
    }
    for (role, selection) in &mut selections {
        if let Some(primary) = primaries.roles.get(role) {
            *selection = primary.clone();
        }
    }
    let assignments = selections
        .into_iter()
        .map(|(role, primary)| {
            let fallback = fallbacks.roles.remove(&role);
            (role, Assignment { primary, fallback })
        })
        .collect();
    Ok(State {
        common,
        primaries,
        settled,
        assignments,
    })
}

fn checked() -> Result<State, String> {
    let state = state()?;
    for (role, assignment) in &state.assignments {
        assignment.check(role)?;
    }
    Ok(state)
}

fn variable(name: &str) -> Result<String, String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is not set, run this inside a T3 thread"))
}

fn database() -> Result<PathBuf, String> {
    Ok(Path::new(&variable("T3CODE_HOME")?).join("userdata/statev2.sqlite"))
}

fn target(selection: &Selection) -> String {
    let options: BTreeMap<_, _> = selection.option.iter().zip(&selection.effort).collect();
    json!({
        "providerInstanceId": selection.provider,
        "model": selection.model,
        "options": options
    })
    .to_string()
}

fn resolve(role: &str, fallback: bool) -> Result<(), String> {
    let state = state()?;
    let current = state
        .assignments
        .get(role)
        .ok_or_else(|| format!("unknown role {role:?} in {CONFIG}"))?;
    let problem = match state.settled.get(role) {
        Some(settled) if settled == current => None,
        Some(_) => Some("changed since the user confirmed it"),
        None => Some("is not confirmed by the user"),
    };
    if let Some(problem) = problem {
        return Err(format!("role {role:?} {problem}, run roles propose"));
    }
    let selection = if fallback {
        current
            .fallback
            .as_ref()
            .ok_or_else(|| format!("role {role:?} has no confirmed fallback, ask the user"))?
    } else {
        &current.primary
    };
    println!("{}", target(selection));
    Ok(())
}

fn show() -> Result<(), String> {
    let state = state()?;
    for (role, assignment) in &state.assignments {
        let source = if state.primaries.roles.contains_key(role) {
            "local"
        } else {
            "project"
        };
        let mut line = format!("{role}: {} ({source})", assignment.primary);
        if let Some(fallback) = &assignment.fallback {
            line += &format!("; fallback: {fallback}");
        }
        if state.settled.get(role) != Some(assignment) {
            line += "; not confirmed";
        }
        println!("{line}");
    }
    Ok(())
}

fn selection(provider: &str, model: &str, effort: &[&str]) -> Result<Selection, String> {
    let effort = effort
        .first()
        .map(|text| {
            text.split_once('=')
                .filter(|(_, effort)| !effort.contains('='))
                .ok_or_else(|| format!("expected <option>=<effort>, not {text:?}"))
        })
        .transpose()?;
    Ok(Selection {
        provider: provider.into(),
        model: model.into(),
        option: effort.map(|(option, _)| option.into()),
        effort: effort.map(|(_, effort)| effort.into()),
    })
}

fn set(role: &str, selection: Selection, as_fallback: bool) -> Result<(), String> {
    let common = common()?;
    let _lock = roles::lock(&common)?;
    let mut primaries = Local::primaries(&common)?;
    let mut fallbacks = Local::fallbacks(&common)?;
    let default = project()?
        .remove(role)
        .ok_or_else(|| format!("unknown role {role:?} in {CONFIG}"))?;
    let (primary, fallback) = if as_fallback {
        let primary = primaries.roles.get(role).cloned().unwrap_or(default);
        (primary, Some(selection.clone()))
    } else {
        (selection.clone(), fallbacks.roles.get(role).cloned())
    };
    Assignment { primary, fallback }.check(role)?;
    if as_fallback {
        fallbacks.set(role, selection)
    } else {
        primaries.set(role, selection)
    }
}

fn clear(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

fn propose() -> Result<(), String> {
    let thread = variable("T3CODE_THREAD_ID")?;
    let _lock = roles::lock(&common()?)?;
    let state = checked()?;
    match settlement::propose(&state.common, thread, &state.assignments)? {
        Some(question) => {
            println!("{question}");
            eprintln!("Ask this in T3 with an option {AFFIRMATIVE:?}, then run roles settle.");
        }
        None => eprintln!("Every role is already confirmed."),
    }
    Ok(())
}

fn settle() -> Result<(), String> {
    let thread = variable("T3CODE_THREAD_ID")?;
    let database = database()?;
    let _lock = roles::lock(&common()?)?;
    let state = checked()?;
    let roles = settlement::settle(&state.common, &thread, &database, &state.assignments)?;
    println!("Confirmed by the user: {}", roles.join(", "));
    Ok(())
}

fn propose_intent() -> Result<(), String> {
    let thread = variable("T3CODE_THREAD_ID")?;
    let common = common()?;
    let _lock = roles::lock(&common)?;
    let question = intent::propose(&common, thread)?;
    println!("{question}");
    eprintln!(
        "Check related promises in INTENT.md and intent/. Show the user any weakened promise and
resolve open choices first. Then ask this unchanged in T3 with an option {:?}.
Commit the intent alone after that answer. Any edit needs a new proposal.",
        intent::AFFIRMATIVE
    );
    Ok(())
}

fn check_intent(source: Option<&str>) -> Result<(), String> {
    let common = common()?;
    let _lock = roles::lock(&common)?;
    match source {
        Some(source) => intent::check_source(&common, source),
        None => intent::check(&common, &variable("T3CODE_THREAD_ID")?, &database()?),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["-h" | "--help"] => println!("{HELP}"),
        ["validate"] => println!(
            "{} roles have valid settings, T3 availability not checked",
            checked()?.assignments.len()
        ),
        ["resolve", role] => resolve(role, false)?,
        ["resolve", role, "--fallback", "quota-exhausted"] => resolve(role, true)?,
        ["show"] => show()?,
        ["set", role, provider, model, effort @ ..] if effort.len() < 2 => {
            set(role, selection(provider, model, effort)?, false)?;
        }
        ["set-fallback", role, provider, model, effort @ ..] if effort.len() < 2 => {
            set(role, selection(provider, model, effort)?, true)?;
        }
        [command @ ("reset" | "clear-fallback"), role @ ..] if role.len() < 2 => {
            let common = common()?;
            let _lock = roles::lock(&common)?;
            match (*command, role) {
                ("reset", [role]) => Local::primaries(&common)?.remove(role)?,
                ("reset", _) => clear(&Local::primary_path(&common))?,
                (_, [role]) => Local::fallbacks(&common)?.remove(role)?,
                _ => clear(&Local::fallback_path(&common))?,
            }
        }
        ["propose"] => propose()?,
        ["settle"] => settle()?,
        ["intent", "propose"] => propose_intent()?,
        ["intent", "check"] => check_intent(None)?,
        ["intent", "check", "--source", source] => check_intent(Some(source))?,
        _ => return Err(format!("invalid arguments\n{HELP}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("roles: {error}");
            ExitCode::FAILURE
        }
    }
}
