use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

pub const CONFIG: &str = ".agents/roles.toml";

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

pub fn overlay(selections: &mut Selections, common: &Path) -> Result<(), String> {
    let local = overrides(&Local::path(common), |role| selections.contains_key(role))?;
    selections.extend(local);
    Ok(())
}

fn overrides(path: &Path, wanted: impl Fn(&str) -> bool) -> Result<Selections, String> {
    let error = |e: String| format!("{}: {e}", path.display());
    let text = match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        text => text.map_err(|e| error(e.to_string()))?,
    };
    let table: toml::Table = toml::from_str(&text).map_err(|e| error(e.to_string()))?;
    table
        .into_iter()
        .filter(|(role, _)| wanted(role))
        .map(|(role, value)| {
            let selection: Selection = value
                .try_into()
                .map_err(|e| error(format!("{role}: {e}")))?;
            selection
                .check()
                .map_err(|e| error(format!("{role}: {e}")))?;
            Ok((role, selection))
        })
        .collect()
}

pub struct Local {
    path: PathBuf,
    pub roles: Selections,
}

impl Local {
    pub fn path(common: &Path) -> PathBuf {
        common.join("agents/roles.toml")
    }

    pub fn read(common: &Path) -> Result<Self, String> {
        let path = Self::path(common);
        let roles = overrides(&path, |_| true)?;
        Ok(Self { path, roles })
    }

    pub fn require_defined(&self, defined: impl Fn(&str) -> bool) -> Result<(), String> {
        match self.roles.keys().find(|role| !defined(role)) {
            Some(role) => Err(format!(
                "{}: role {role:?} is not defined in {CONFIG}",
                self.path.display()
            )),
            None => Ok(()),
        }
    }

    pub fn set(&mut self, role: &str, selection: Selection) -> Result<(), String> {
        selection.check().map_err(|e| format!("{role}: {e}"))?;
        self.roles.insert(role.into(), selection);
        self.save()
    }

    pub fn reset(&mut self, role: &str) -> Result<(), String> {
        if self.roles.remove(role).is_none() {
            return Err(format!("role {role:?} has no local override"));
        }
        self.save()
    }

    fn save(&self) -> Result<(), String> {
        let text = toml::to_string(&self.roles).map_err(|e| e.to_string())?;
        let write = || -> io::Result<()> {
            let directory = self.path.parent().ok_or(ErrorKind::InvalidInput)?;
            fs::create_dir_all(directory)?;
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            file.write_all(text.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist(&self.path)?;
            File::open(directory)?.sync_all()
        };
        write().map_err(|e| format!("{}: {e}", self.path.display()))
    }
}
