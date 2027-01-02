mod answer;
pub mod intent;
pub mod settlement;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const CONFIG: &str = ".agents/roles.toml";

const CHOSEN: &str = "chosen.toml";

pub type Selections = BTreeMap<String, Selection>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    pub option: Option<String>,
    pub effort: Option<String>,
}

impl Selection {
    fn check(&self) -> Result<(), String> {
        let fields = [
            ("provider", Some(&self.provider)),
            ("model", Some(&self.model)),
            ("option", self.option.as_ref()),
            ("effort", self.effort.as_ref()),
        ];
        for (name, value) in fields {
            if value.is_some_and(|text| text.is_empty() || text.contains(char::is_whitespace)) {
                return Err(format!("{name} must not be empty or contain whitespace"));
            }
        }
        if self.option.is_some() != self.effort.is_some() {
            return Err("option and effort must be set together".into());
        }
        if self.model.to_ascii_lowercase().contains("deepseek")
            && !matches!(self.effort.as_deref(), Some("high" | "xhigh" | "max"))
        {
            return Err("a DeepSeek model needs effort high, xhigh or max".into());
        }
        Ok(())
    }
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}, ", self.provider, self.model)?;
        match (&self.option, &self.effort) {
            (Some(option), Some(effort)) => write!(f, "{option}={effort}"),
            _ => write!(f, "no effort set"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    models: BTreeMap<String, Model>,
    roles: BTreeMap<String, Role>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    provider: String,
    model: String,
    minimum_effort: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    model: String,
    effort: String,
}

struct Efforts {
    key: &'static str,
    levels: &'static [&'static str],
    minimum: usize,
}

impl Efforts {
    fn for_model(model: &Model) -> Result<Self, String> {
        let (key, levels): (_, &'static [&str]) = match model.provider.as_str() {
            "codex" => (
                "reasoningEffort",
                &[
                    "low",
                    "medium",
                    "high",
                    "xhigh",
                    "max",
                    "ultra",
                    "persistent",
                ],
            ),
            "claudeAgent" => (
                "effort",
                &["low", "medium", "high", "xhigh", "max", "ultrathink"],
            ),
            "opencode" => ("variant", &["low", "high", "max"]),
            "antigravity" => ("thought_level", &["low", "medium", "high", "xhigh"]),
            provider => return Err(format!("unknown provider {provider:?}")),
        };
        let mut efforts = Self {
            key,
            levels,
            minimum: 0,
        };
        if model.model.to_ascii_lowercase().contains("deepseek") {
            efforts.minimum = efforts.rank("high")?;
        }
        if let Some(minimum) = &model.minimum_effort {
            efforts.minimum = efforts
                .rank(minimum)
                .map_err(|e| format!("minimum_effort: {e}"))?;
        }
        Ok(efforts)
    }

    fn rank(&self, effort: &str) -> Result<usize, String> {
        let level = self
            .levels
            .iter()
            .position(|&v| v == effort)
            .ok_or_else(|| {
                format!(
                    "unsupported effort {effort:?}, expected one of {}",
                    self.levels.join(", ")
                )
            })?;
        if level < self.minimum {
            return Err(format!(
                "effort {effort:?} is below the minimum {:?}",
                self.levels[self.minimum]
            ));
        }
        Ok(level)
    }
}

pub fn project(text: &str) -> Result<Selections, String> {
    let config: Config = toml::from_str(text).map_err(|e| format!("{CONFIG}: {e}"))?;
    if config.models.is_empty() || config.roles.is_empty() {
        return Err(format!("{CONFIG} requires at least one model and one role"));
    }

    let mut models = BTreeMap::new();
    for (alias, model) in config.models {
        if alias.trim().is_empty()
            || model.model.is_empty()
            || model.model.contains(char::is_whitespace)
        {
            return Err(format!(
                "models.{alias}: expected a model alias and a model ID without whitespace"
            ));
        }
        let efforts = Efforts::for_model(&model).map_err(|e| format!("models.{alias}: {e}"))?;
        models.insert(alias, (model, efforts));
    }

    let mut selections = Selections::new();
    for (name, role) in config.roles {
        if name.trim().is_empty() {
            return Err("role name cannot be empty".into());
        }
        let (model, efforts) = models
            .get(&role.model)
            .ok_or_else(|| format!("roles.{name}: unknown model alias {:?}", role.model))?;
        efforts
            .rank(&role.effort)
            .map_err(|e| format!("roles.{name} ({}): {e}", role.model))?;
        selections.insert(
            name,
            Selection {
                provider: model.provider.clone(),
                model: model.model.clone(),
                option: Some(efforts.key.into()),
                effort: Some(role.effort),
            },
        );
    }
    Ok(selections)
}

pub fn git(args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(output.stdout)
}

fn read(path: &Path) -> Result<toml::Table, String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
    }
}

fn save(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = toml::to_string(value).map_err(|e| e.to_string())?;
    let write = || -> io::Result<()> {
        let directory = path.parent().ok_or(ErrorKind::InvalidInput)?;
        fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        File::open(directory)?.sync_all()
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

pub fn lock(common: &Path) -> Result<File, String> {
    let path = common.join("agents/lock");
    let open = || -> io::Result<File> {
        fs::create_dir_all(common.join("agents"))?;
        let file = File::create(&path)?;
        file.lock()?;
        Ok(file)
    };
    open().map_err(|e| format!("{}: {e}", path.display()))
}

pub fn chosen(common: &Path) -> Result<toml::Table, String> {
    read(&common.join("agents").join(CHOSEN))
}

pub struct Local {
    path: PathBuf,
    pub roles: Selections,
}

impl Local {
    pub fn primaries(common: &Path) -> Result<Self, String> {
        Self::read(Self::primary_path(common))
    }

    pub fn fallbacks(common: &Path) -> Result<Self, String> {
        Self::read(Self::fallback_path(common))
    }

    pub fn primary_path(common: &Path) -> PathBuf {
        common.join("agents/roles.toml")
    }

    pub fn fallback_path(common: &Path) -> PathBuf {
        common.join("agents/fallbacks.toml")
    }

    fn read(path: PathBuf) -> Result<Self, String> {
        let mut roles = Selections::new();
        for (role, value) in read(&path)? {
            let error = |e: String| format!("{}: {role}: {e}", path.display());
            let selection: Selection = value.try_into().map_err(|e| error(format!("{e}")))?;
            selection.check().map_err(error)?;
            roles.insert(role, selection);
        }
        Ok(Self { path, roles })
    }

    pub fn require_defined(&self, defined: impl Fn(&str) -> bool) -> Result<(), String> {
        match self.roles.keys().find(|role| !defined(role)) {
            Some(role) => Err(format!(
                "{}: role {role:?} is not defined in {CONFIG} and was never chosen in another worktree",
                self.path.display()
            )),
            None => Ok(()),
        }
    }

    pub fn set(&mut self, role: &str, selection: Selection) -> Result<(), String> {
        selection.check().map_err(|e| format!("{role}: {e}"))?;
        let chosen = self.path.with_file_name(CHOSEN);
        let mut roles = read(&chosen)?;
        roles.insert(role.into(), true.into());
        save(&chosen, &roles)?;
        self.roles.insert(role.into(), selection);
        save(&self.path, &self.roles)
    }

    pub fn remove(&mut self, role: &str) -> Result<(), String> {
        if self.roles.remove(role).is_none() {
            return Err(format!(
                "role {role:?} has no entry in {}",
                self.path.display()
            ));
        }
        save(&self.path, &self.roles)
    }
}
