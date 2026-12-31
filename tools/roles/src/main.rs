use roles::{CONFIG, Local, Selection, Selections};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::{env, fs};

const HELP: &str = "\
roles validate        Check the settings files only, not whether T3 can run the models
roles resolve <role>  Print the T3 delegate target as JSON, e.g. roles resolve reviewer
roles show            Print the model of every role and where it is set
roles set <role> <provider> <model> [<option>=<effort>]
                      Override a role in this clone only, e.g. roles set reviewer codex gpt-6 reasoningEffort=high
roles reset [<role>]  Drop one local override, or all of them

.agents/roles.toml holds the project settings. Overrides are saved in the Git
common directory, shared by its worktrees and never committed.";

fn directory(kind: &str) -> Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", kind])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let path = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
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

fn effective() -> Result<(Selections, Local), String> {
    let mut selections = project()?;
    let local = Local::read(&common()?)?;
    local.require_defined(|role| selections.contains_key(role))?;
    selections.extend(local.roles.clone());
    Ok((selections, local))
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

fn show() -> Result<(), String> {
    let (selections, local) = effective()?;
    for (role, selection) in &selections {
        let effort = match (&selection.option, &selection.effort) {
            (Some(option), Some(effort)) => format!("{option}={effort}"),
            _ => "no effort set".into(),
        };
        let source = if local.roles.contains_key(role) {
            "local"
        } else {
            "project"
        };
        println!(
            "{role}: {} {}, {effort} ({source})",
            selection.provider, selection.model
        );
    }
    Ok(())
}

fn set(role: &str, provider: &str, model: &str, effort: Option<&str>) -> Result<(), String> {
    if !project()?.contains_key(role) {
        return Err(format!("unknown role {role:?} in {CONFIG}"));
    }
    let effort = effort
        .map(|text| {
            text.split_once('=')
                .filter(|(_, effort)| !effort.contains('='))
                .ok_or_else(|| format!("expected <option>=<effort>, not {text:?}"))
        })
        .transpose()?;
    let selection = Selection {
        provider: provider.into(),
        model: model.into(),
        option: effort.map(|(option, _)| option.into()),
        effort: effort.map(|(_, effort)| effort.into()),
    };
    Local::read(&common()?)?.set(role, selection)
}

fn reset() -> Result<(), String> {
    let path = Local::path(&common()?);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["-h" | "--help"] => println!("{HELP}"),
        ["validate"] => println!(
            "{} roles have valid settings, T3 availability not checked",
            effective()?.0.len()
        ),
        ["resolve", role] => {
            let (selections, _) = effective()?;
            let selection = selections
                .get(*role)
                .ok_or_else(|| format!("unknown role {role:?} in {CONFIG}"))?;
            println!("{}", target(selection));
        }
        ["show"] => show()?,
        ["set", role, provider, model] => set(role, provider, model, None)?,
        ["set", role, provider, model, effort] => set(role, provider, model, Some(effort))?,
        ["reset"] => reset()?,
        ["reset", role] => Local::read(&common()?)?.reset(role)?,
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
