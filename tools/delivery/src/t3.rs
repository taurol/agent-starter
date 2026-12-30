use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Error, Result, bail, ensure};
use roles::{CONFIG, Selections};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde_json::Value;

const ROLES: [&str; 2] = ["reviewer", "verifier"];
const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Report {
    pub role: String,
    #[serde(skip)]
    pub prompt: String,
    pub thread: String,
    pub run: String,
    pub body: String,
    pub model: String,
    pub executed: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Completed,
    Ended,
    Outstanding,
}

struct Assignment {
    id: String,
    parent_run: Option<String>,
    child: Option<String>,
    status: String,
    provider: Option<String>,
    payload: Value,
}

struct Run {
    id: String,
    status: String,
    provider: Option<String>,
    payload: Value,
}

pub fn builders(lead: &str, ids: &[String], build_id: &str) -> Result<()> {
    let mut conn = open(&database()?)?;
    let snapshot = conn.transaction()?;
    check_builders(&snapshot, lead, ids, build_id)
}

pub fn reports(
    lead: &str,
    attempt: &str,
    builders: &[String],
    roles: &Selections,
) -> Result<Vec<Report>> {
    let mut conn = open(&database()?)?;
    let snapshot = conn.transaction()?;
    read_reports(&snapshot, lead, attempt, builders, roles)
}

#[derive(Default)]
pub struct History {
    pub completed: Vec<Report>,
    pub errors: Vec<String>,
    pub outstanding: bool,
}

pub fn history(
    lead: &str,
    attempt: &str,
    builders: &[String],
    roles: &Selections,
) -> Result<History> {
    let mut conn = open(&database()?)?;
    let snapshot = conn.transaction()?;
    collect(&snapshot, lead, attempt, builders, roles)
}

pub fn selections(project: &str, common: &Path) -> Result<Selections> {
    let mut selections = roles::project(project).map_err(Error::msg)?;
    for role in ROLES {
        ensure!(selections.contains_key(role), "no role {role} in {CONFIG}");
    }
    selections.retain(|role, _| ROLES.contains(&role.as_str()));
    roles::overlay(&mut selections, common).map_err(Error::msg)?;
    Ok(selections)
}

pub fn database() -> Result<PathBuf> {
    let home = match env::var_os("T3CODE_HOME").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => PathBuf::from(
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .context("neither T3CODE_HOME nor HOME is set")?,
        )
        .join(".t3"),
    };
    Ok(home.join("userdata").join("statev2.sqlite"))
}

fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("cannot open T3 state at {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

pub fn latest_user_message(thread: &str) -> Result<Option<(String, String)>> {
    user_message_at(&database()?, thread)
}

pub struct Direct {
    pub id: String,
    pub text: String,
    pub complete: bool,
}

pub fn user_message_at(path: &Path, thread: &str) -> Result<Option<(String, String)>> {
    let latest = direct_messages(path, thread, Some(1))?.pop();
    Ok(latest.map(|found| {
        let text = if found.complete {
            found.text
        } else {
            String::new()
        };
        (found.id, text)
    }))
}

pub fn direct_messages(path: &Path, thread: &str, limit: Option<i64>) -> Result<Vec<Direct>> {
    let db = open(path)?;
    let mut statement = db.prepare(
        "SELECT message_id, coalesce(CAST(json_extract(payload_json, '$.text') AS TEXT), ''),
                coalesce(streaming = 0, 0) AND coalesce(json_array_length(payload_json, '$.attachments'), 0) = 0
         FROM orchestration_v2_projection_messages
         WHERE thread_id = ?1 AND role = 'user'
           AND json_extract(payload_json, '$.createdBy') = 'user'
           AND json_extract(payload_json, '$.creationSource') IN ('web', 'mobile')
           AND json_extract(payload_json, '$.scheduledTaskId') IS NULL
           AND json_extract(payload_json, '$.senderThreadId') IS NULL
           AND json_extract(payload_json, '$.linkedSender') IS NULL
           AND json_extract(payload_json, '$.notification') IS NULL
         ORDER BY created_at DESC, rowid DESC LIMIT ?2",
    )?;
    let found = statement
        .query_map(params![thread, limit.unwrap_or(-1)], |row| {
            Ok(Direct {
                id: row.get(0)?,
                text: row.get(1)?,
                complete: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

fn state(status: &str) -> State {
    match status {
        "completed" => State::Completed,
        "failed" | "cancelled" | "interrupted" => State::Ended,
        _ => State::Outstanding,
    }
}

fn check_builders(conn: &Connection, lead: &str, ids: &[String], build_id: &str) -> Result<()> {
    ensure!(
        build_id.len() == 32 && build_id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid build id {build_id:?}"
    );
    require_lead(conn, lead)?;
    ensure!(!ids.is_empty(), "no builders given");
    let assignments = assignments(conn, lead)?;
    let mut seen = HashSet::new();
    for id in ids {
        ensure!(!id.trim().is_empty(), "empty builder id");
        ensure!(seen.insert(id), "builder {id} is listed twice");
        ensure!(id != lead, "the lead {lead} cannot be a builder");
        let own: Vec<_> = assignments
            .iter()
            .filter(|assignment| assignment.child.as_deref() == Some(id))
            .collect();
        ensure!(!own.is_empty(), "builder {id} is not a worker of {lead}");
        require_lineage(conn, lead, id)?;
        for assignment in &own {
            require_parent_run(conn, lead, assignment)?;
            ensure!(
                state(&assignment.status) != State::Outstanding,
                "builder {id} is still {}",
                assignment.status
            );
        }
        ensure!(
            own.iter()
                .any(|assignment| state(&assignment.status) == State::Completed),
            "builder {id} has no completed assignment"
        );
        let runs = runs(conn, id)?;
        if let Some(run) = runs
            .iter()
            .find(|run| state(&run.status) == State::Outstanding)
        {
            bail!("builder {id} still has run {} {}", run.id, run.status);
        }
        ensure!(
            runs.iter()
                .any(|run| state(&run.status) == State::Completed),
            "builder {id} has no completed run"
        );
        require_build(conn, lead, &own, &runs, build_id)
            .with_context(|| format!("builder {id} was not delegated for build {build_id}"))?;
    }
    Ok(())
}

fn require_build(
    conn: &Connection,
    lead: &str,
    own: &[&Assignment],
    runs: &[Run],
    build_id: &str,
) -> Result<()> {
    let expected = format!("delivery build {build_id}");
    for (index, assignment) in own.iter().enumerate() {
        let prompt = text(&assignment.payload, "prompt")
            .with_context(|| format!("assignment {}", assignment.id))?;
        let markers = build_markers(prompt);
        if index == 0 {
            own_runs(conn, lead, prompt, runs)?;
            ensure!(
                !markers.is_empty(),
                "the first assignment has no build marker"
            );
            ensure!(
                markers.len() == 1,
                "the first assignment has multiple build markers"
            );
        }
        ensure!(
            markers.iter().all(|marker| *marker == expected),
            "assignment {} has a different build marker",
            assignment.id
        );
    }
    Ok(())
}

fn build_markers(prompt: &str) -> Vec<&str> {
    prompt
        .lines()
        .filter(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            matches!(words[..], ["delivery", "build", _])
        })
        .collect()
}

fn read_reports(
    conn: &Connection,
    lead: &str,
    attempt: &str,
    builders: &[String],
    roles: &Selections,
) -> Result<Vec<Report>> {
    let batch = collect(conn, lead, attempt, builders, roles)?;
    ensure!(batch.errors.is_empty(), "{}", batch.errors.join("\n"));
    Ok(batch.completed)
}

fn collect(
    conn: &Connection,
    lead: &str,
    attempt: &str,
    builders: &[String],
    roles: &Selections,
) -> Result<History> {
    ensure!(
        !attempt.is_empty() && !attempt.contains(char::is_whitespace),
        "invalid attempt {attempt:?}"
    );
    require_lead(conn, lead)?;
    let mut threads = HashSet::new();
    let mut batch = History::default();
    for assignment in assignments(conn, lead)? {
        let prompt = text(&assignment.payload, "prompt")
            .with_context(|| format!("assignment {}", assignment.id))?;
        let role = match matching_role(prompt, attempt) {
            Ok(Some(role)) => role,
            Ok(None) => continue,
            Err(error) => {
                batch
                    .errors
                    .push(format!("assignment {}: {error}", assignment.id));
                batch.outstanding |= state(&assignment.status) == State::Outstanding;
                continue;
            }
        };
        let excluded = assignment
            .child
            .as_ref()
            .is_some_and(|child| child == lead || builders.contains(child));
        if excluded {
            continue;
        }
        match state(&assignment.status) {
            State::Ended => continue,
            State::Outstanding => {
                batch.outstanding = true;
                batch.errors.push(format!(
                    "{role} assignment {} is still {}",
                    assignment.id, assignment.status
                ));
                continue;
            }
            State::Completed => {}
        }
        if let Some(thread) = &assignment.child
            && !threads.insert(thread.clone())
        {
            batch.errors.push(format!(
                "worker {thread} was assigned more than once for {attempt}"
            ));
        }
        match assignment_reports(conn, lead, role, prompt, &assignment, roles) {
            Ok(reports) => batch.completed.extend(reports),
            Err(error) => batch
                .errors
                .push(format!("{role} assignment {}: {error:#}", assignment.id)),
        }
    }
    Ok(batch)
}

fn matching_role(prompt: &str, attempt: &str) -> Result<Option<&'static str>> {
    let mut found = None;
    for role in ROLES {
        if prompt
            .lines()
            .any(|line| line.split_whitespace().eq(["delivery", attempt, role]))
        {
            ensure!(found.is_none(), "the prompt names both roles");
            found = Some(role);
        }
    }
    Ok(found)
}

fn assignment_reports(
    conn: &Connection,
    lead: &str,
    role: &str,
    prompt: &str,
    assignment: &Assignment,
    roles: &Selections,
) -> Result<Vec<Report>> {
    let child = assignment.child.as_deref().context("no worker thread")?;
    require_parent_run(conn, lead, assignment)?;
    require_lineage(conn, lead, child)?;

    let expected = roles.get(role).with_context(|| format!("no role {role}"))?;
    ensure!(
        assignment.provider.as_deref() == Some(expected.provider.as_str()),
        "provider {:?} was selected instead of {}",
        assignment.provider,
        expected.provider
    );
    let selected = text(&assignment.payload, "model")?;
    ensure!(
        selected == expected.model,
        "model {selected} was selected instead of {}",
        expected.model
    );

    let runs = runs(conn, child)?;
    let own = own_runs(conn, lead, prompt, &runs)?;
    let mut completed = Vec::new();
    for run in own {
        ensure!(
            state(&run.status) != State::Outstanding,
            "run {} is still {}",
            run.id,
            run.status
        );
        let selection = &run.payload["modelSelection"];
        ensure!(
            run.provider.as_deref() == Some(expected.provider.as_str())
                && selection["instanceId"].as_str() == Some(expected.provider.as_str())
                && selection["model"].as_str() == Some(expected.model.as_str()),
            "run {} did not select {} {}",
            run.id,
            expected.provider,
            expected.model
        );
        if let (Some(option), Some(effort)) = (&expected.option, &expected.effort) {
            let recorded: Vec<_> = selection["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| entry["id"].as_str() == Some(option))
                .collect();
            ensure!(
                !recorded.is_empty(),
                "run {} has no option {option}, expected {option}={effort}",
                run.id
            );
            ensure!(
                recorded
                    .iter()
                    .all(|entry| entry["value"].as_str() == Some(effort)),
                "run {} selected a different effort than {option}={effort}",
                run.id
            );
        }
        let mut executed = None;
        for actual in executed_models(conn, &run.id)? {
            if let Some(actual) = &actual {
                ensure!(
                    same_model(actual, &expected.model),
                    "run {} used {actual} instead of {}",
                    run.id,
                    expected.model
                );
            }
            executed = actual;
        }
        if state(&run.status) == State::Completed {
            let body = final_message(conn, child, &run.id)?;
            completed.retain(|prior: &Report| prior.body != body);
            completed.push(Report {
                role: role.to_owned(),
                prompt: prompt.to_owned(),
                thread: child.to_owned(),
                run: run.id.clone(),
                body,
                model: selected.to_owned(),
                executed,
            });
        }
    }

    let last = own.last().context("no run")?;
    ensure!(
        state(&last.status) == State::Completed,
        "final run {} is {}",
        last.id,
        last.status
    );
    let recorded = text(&assignment.payload, "result")?;
    ensure!(
        completed.iter().any(|report| report.body == recorded),
        "the recorded result differs from the completed replies"
    );
    Ok(completed)
}

fn own_runs<'a>(conn: &Connection, lead: &str, prompt: &str, runs: &'a [Run]) -> Result<&'a [Run]> {
    let first = runs.first().context("the worker has no run")?;
    let request = request_of(conn, first)?;
    ensure!(
        request["role"] == "user"
            && request["createdBy"] == "agent"
            && request["creationSource"] == "mcp"
            && request["senderThreadId"].as_str() == Some(lead)
            && request["text"].as_str() == Some(prompt),
        "the worker was reused or did not start from this assignment"
    );
    let mut end = 1;
    while let Some(run) = runs.get(end) {
        if !is_continuation(&request_of(conn, run)?) {
            break;
        }
        end += 1;
    }
    Ok(&runs[..end])
}

fn is_continuation(request: &Value) -> bool {
    matches!(
        request["creationSource"].as_str(),
        Some("provider" | "server")
    ) && (request["notification"].is_object() || request["delegatedCompletion"].is_object())
}

fn same_model(actual: &str, expected: &str) -> bool {
    actual
        .strip_prefix(expected)
        .is_some_and(|rest| match rest.strip_prefix('-') {
            Some(effort) => EFFORTS.contains(&effort),
            None => rest.is_empty(),
        })
}

fn text<'a>(payload: &'a Value, key: &str) -> Result<&'a str> {
    payload[key]
        .as_str()
        .with_context(|| format!("{key} is missing"))
}

fn json(raw: &str, id: &str) -> Result<Value> {
    let value: Value =
        serde_json::from_str(raw).with_context(|| format!("invalid data in {id}"))?;
    ensure!(value.is_object(), "invalid data in {id}");
    Ok(value)
}

fn require_lead(conn: &Connection, lead: &str) -> Result<()> {
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1)",
        [lead],
        |row| row.get(0),
    )?;
    ensure!(known, "lead thread {lead:?} does not exist");
    Ok(())
}

fn require_lineage(conn: &Connection, lead: &str, child: &str) -> Result<()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [child],
            |row| row.get(0),
        )
        .optional()?;
    let payload = json(
        &raw.with_context(|| format!("thread {child} is missing"))?,
        child,
    )?;
    let lineage = &payload["lineage"];
    ensure!(
        lineage["parentThreadId"].as_str() == Some(lead)
            && lineage["relationshipToParent"] == "subagent",
        "thread {child} is not a worker of {lead}"
    );
    Ok(())
}

fn require_parent_run(conn: &Connection, lead: &str, assignment: &Assignment) -> Result<()> {
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestration_v2_projection_runs
         WHERE run_id = ?1 AND thread_id = ?2)",
        params![assignment.parent_run, lead],
        |row| row.get(0),
    )?;
    ensure!(
        known,
        "assignment {} has no run of lead {lead}",
        assignment.id
    );
    Ok(())
}

fn assignments(conn: &Connection, lead: &str) -> Result<Vec<Assignment>> {
    let mut statement = conn.prepare(
        "SELECT subagent_id, run_id, child_thread_id, status, provider_instance_id, payload_json
         FROM orchestration_v2_projection_subagents
         WHERE thread_id = ?1 AND origin = 'app_owned'
         ORDER BY started_at, rowid",
    )?;
    let mut rows = statement.query([lead])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        found.push(Assignment {
            payload: json(&row.get::<_, String>(5)?, &id)?,
            id,
            parent_run: row.get(1)?,
            child: row.get(2)?,
            status: row.get(3)?,
            provider: row.get(4)?,
        });
    }
    Ok(found)
}

fn runs(conn: &Connection, thread: &str) -> Result<Vec<Run>> {
    let mut statement = conn.prepare(
        "SELECT run_id, status, provider_instance_id, payload_json
         FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal",
    )?;
    let mut rows = statement.query([thread])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        found.push(Run {
            payload: json(&row.get::<_, String>(3)?, &id)?,
            id,
            status: row.get(1)?,
            provider: row.get(2)?,
        });
    }
    Ok(found)
}

fn request_of(conn: &Connection, run: &Run) -> Result<Value> {
    let id = text(&run.payload, "userMessageId")?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    json(
        &raw.with_context(|| format!("the request of run {} is missing", run.id))?,
        id,
    )
}

fn executed_models(conn: &Connection, run: &str) -> Result<Vec<Option<String>>> {
    let mut statement = conn.prepare(
        "SELECT t.provider_turn_id, t.payload_json
         FROM orchestration_v2_projection_provider_turns t
         JOIN orchestration_v2_projection_run_attempts a ON a.attempt_id = t.run_attempt_id
         WHERE a.run_id = ?1 ORDER BY a.attempt_ordinal, t.ordinal",
    )?;
    let mut rows = statement.query([run])?;
    let mut models = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let payload = json(&row.get::<_, String>(1)?, &id)?;
        models.push(match &payload["model"] {
            Value::Null => None,
            Value::String(model) if model.is_empty() => None,
            Value::String(model) => Some(model.clone()),
            _ => bail!("invalid model in {id}"),
        });
    }
    Ok(models)
}

fn final_message(conn: &Connection, thread: &str, run: &str) -> Result<String> {
    let row: Option<(String, bool, String)> = conn
        .query_row(
            "SELECT message_id, streaming, payload_json FROM orchestration_v2_projection_messages
             WHERE thread_id = ?1 AND run_id = ?2 AND role = 'assistant'
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [thread, run],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let (id, streaming, raw) = row.with_context(|| format!("run {run} has no reply"))?;
    ensure!(!streaming, "the reply of run {run} is unfinished");
    let payload = json(&raw, &id)?;
    let body = text(&payload, "text")?;
    ensure!(!body.trim().is_empty(), "the reply of run {run} is empty");
    Ok(body.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use roles::Selection;
    use serde_json::json;

    const TOML: &str = r#"
[models.astra]
provider = "codex"
model = "gpt-6.3-astra"
[models.deepseek]
provider = "opencode"
model = "opencode-go/deepseek-v4.1-flash"
minimum_effort = "high"
[roles.reviewer]
model = "astra"
effort = "high"
[roles.verifier]
model = "deepseek"
effort = "high"
"#;
    type Model<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

    const HIGH: &[(&str, &str)] = &[("reasoningEffort", "high")];
    const ASTRA: Model = ("codex", "gpt-6.3-astra", HIGH);
    const DEEPSEEK: Model = (
        "opencode",
        "opencode-go/deepseek-v4.1-flash",
        &[("variant", "high")],
    );
    const REVIEW: &str = "Review it.\ndelivery a1 reviewer\nReply with JSON.";
    const BUILD: &str = "0123456789abcdef0123456789abcdef";
    const STALE: &str = "fedcba9876543210fedcba9876543210";
    const ASSIGNED: &str = "Build it.\ndelivery build 0123456789abcdef0123456789abcdef\nReport.";

    struct Fixture {
        conn: Connection,
        clock: i64,
    }

    impl Fixture {
        fn new() -> Self {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE orchestration_v2_projection_threads(thread_id TEXT PRIMARY KEY, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_runs(run_id TEXT PRIMARY KEY, thread_id TEXT,
                   ordinal INTEGER, status TEXT, payload_json TEXT, provider_instance_id TEXT);
                 CREATE TABLE orchestration_v2_projection_run_attempts(attempt_id TEXT PRIMARY KEY,
                   run_id TEXT, attempt_ordinal INTEGER);
                 CREATE TABLE orchestration_v2_projection_provider_turns(provider_turn_id TEXT PRIMARY KEY,
                   run_attempt_id TEXT, ordinal INTEGER, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_messages(message_id TEXT PRIMARY KEY, thread_id TEXT,
                   run_id TEXT, role TEXT, streaming INTEGER, created_at TEXT, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_subagents(subagent_id TEXT PRIMARY KEY, thread_id TEXT,
                   run_id TEXT, child_thread_id TEXT, origin TEXT, status TEXT, started_at TEXT,
                   payload_json TEXT, provider_instance_id TEXT);",
            )
            .unwrap();
            let mut fixture = Self { conn, clock: 0 };
            fixture.thread("lead", None);
            fixture.thread("other", None);
            for lead in ["lead", "other"] {
                fixture
                    .conn
                    .execute(
                        "INSERT INTO orchestration_v2_projection_runs VALUES(?1, ?2, 1, 'running', '{}', 'x')",
                        [format!("{lead}-run"), lead.to_owned()],
                    )
                    .unwrap();
            }
            fixture
        }

        fn tick(&mut self) -> String {
            self.clock += 1;
            format!("{:06}", self.clock)
        }

        fn thread(&mut self, id: &str, parent: Option<&str>) {
            let payload = json!({"lineage": {
                "parentThreadId": parent,
                "relationshipToParent": parent.map(|_| "subagent"),
            }});
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO orchestration_v2_projection_threads VALUES(?1, ?2)",
                    params![id, payload.to_string()],
                )
                .unwrap();
        }

        fn message(&mut self, run: &str, thread: &str, role: &str, mut payload: Value) -> String {
            let at = self.tick();
            let id = format!("message-{at}");
            payload["role"] = json!(role);
            self.conn
                .execute(
                    "INSERT INTO orchestration_v2_projection_messages VALUES(?1, ?2, ?3, ?4, 0, ?5, ?6)",
                    params![id, thread, run, role, at, payload.to_string()],
                )
                .unwrap();
            id
        }

        fn run(&mut self, thread: &str, model: Model, status: &str, request: Value, reply: &str) {
            let count: i64 = self
                .conn
                .query_row(
                    "SELECT count(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
                    [thread],
                    |row| row.get(0),
                )
                .unwrap();
            let run = format!("{thread}-run{}", count + 1);
            let request = self.message(&run, thread, "user", request);
            self.message(&run, thread, "assistant", json!({"text": "working"}));
            self.message(&run, thread, "assistant", json!({"text": reply}));
            let options: Vec<_> = model
                .2
                .iter()
                .map(|(id, value)| json!({"id": id, "value": value}))
                .collect();
            let payload = json!({
                "userMessageId": request,
                "modelSelection": {"instanceId": model.0, "model": model.1, "options": options},
            });
            self.conn
                .execute(
                    "INSERT INTO orchestration_v2_projection_runs VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                    params![run, thread, count + 1, status, payload.to_string(), model.0],
                )
                .unwrap();
            self.conn
                .execute(
                    "INSERT INTO orchestration_v2_projection_run_attempts VALUES(?1, ?1, 1)",
                    [&run],
                )
                .unwrap();
            self.turn(&run, json!({"model": model.1}));
        }

        fn turn(&mut self, run: &str, payload: Value) {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO orchestration_v2_projection_provider_turns VALUES(?1, ?1, 1, ?2)",
                    params![run, payload.to_string()],
                )
                .unwrap();
        }

        fn assignment(
            &mut self,
            (lead, child): (&str, &str),
            model: Model,
            status: &str,
            prompt: &str,
            result: &str,
        ) {
            let at = self.tick();
            let payload = json!({"prompt": prompt, "result": result, "model": model.1});
            self.conn
                .execute(
                    "INSERT INTO orchestration_v2_projection_subagents
                     VALUES(?1, ?2, ?3, ?4, 'app_owned', ?5, ?6, ?7, ?8)",
                    params![
                        format!("task-{at}"),
                        lead,
                        format!("{lead}-run"),
                        child,
                        status,
                        at,
                        payload.to_string(),
                        model.0
                    ],
                )
                .unwrap();
        }

        fn worker(&mut self, child: &str, model: Model, status: &str, prompt: &str, reply: &str) {
            self.thread(child, Some("lead"));
            self.assignment(("lead", child), model, status, prompt, reply);
            self.run(child, model, status, sent("lead", prompt), reply);
        }

        fn read(&self) -> Result<Vec<Report>> {
            read_reports(
                &self.conn,
                "lead",
                "a1",
                &["builder".to_owned()],
                &project(),
            )
        }

        fn fails(&self, expected: &str) {
            let error = format!("{:#}", self.read().unwrap_err());
            assert!(error.contains(expected), "{error}");
        }

        fn set(&self, sql: &str) {
            assert!(self.conn.execute(sql, []).unwrap() > 0);
        }
    }

    fn project() -> Selections {
        selections(TOML, Path::new("/nonexistent")).unwrap()
    }

    fn sent(lead: &str, prompt: &str) -> Value {
        json!({"text": prompt, "createdBy": "agent", "creationSource": "mcp", "senderThreadId": lead})
    }

    fn notice() -> Value {
        json!({"text": "done", "createdBy": "agent", "creationSource": "provider", "notification": {}})
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn returns_every_report_of_the_attempt() {
        let mut db = Fixture::new();
        db.worker("r1", ASTRA, "completed", REVIEW, "hold");
        db.worker("r2", ASTRA, "completed", REVIEW, " {\"x\":1}\n");
        db.worker(
            "v1",
            DEEPSEEK,
            "completed",
            "delivery a1 verifier\r\nGo",
            "ok",
        );
        db.turn("v1-run1", json!({}));
        db.worker("old", ASTRA, "completed", "delivery a0 reviewer", "stale");
        let reports = db.read().unwrap();
        let threads: Vec<_> = reports.iter().map(|r| r.thread.as_str()).collect();
        assert_eq!(threads, ["r1", "r2", "v1"]);
        assert_eq!(
            reports[1],
            Report {
                role: "reviewer".into(),
                prompt: REVIEW.into(),
                thread: "r2".into(),
                run: "r2-run1".into(),
                body: " {\"x\":1}\n".into(),
                model: ASTRA.1.into(),
                executed: Some(ASTRA.1.into()),
            }
        );
        assert_eq!(reports[2].role, "verifier");
        assert_eq!(reports[2].executed, None);
    }

    #[test]
    fn ignores_unrelated_tasks() {
        let mut db = Fixture::new();
        db.worker(
            "a",
            DEEPSEEK,
            "running",
            "Explain delivery a1 reviewer",
            "delivery a1 reviewer",
        );
        db.worker("b", DEEPSEEK, "completed", "delivery a1 reviewer-info", "x");
        db.worker("c", DEEPSEEK, "completed", "delivery a10 reviewer", "x");
        db.worker("d", DEEPSEEK, "completed", "delivery a1 delivery", "x");
        db.thread("e", Some("other"));
        db.assignment(("other", "e"), ASTRA, "running", REVIEW, "x");
        assert_eq!(db.read().unwrap(), []);
    }

    #[test]
    fn excludes_builders_and_ended_assignments() {
        let mut db = Fixture::new();
        db.worker("builder", ASTRA, "completed", REVIEW, "x");
        db.worker("f", ASTRA, "failed", REVIEW, "x");
        db.worker("c", ASTRA, "cancelled", REVIEW, "x");
        db.worker("i", ASTRA, "interrupted", REVIEW, "x");
        assert_eq!(db.read().unwrap(), []);
    }

    #[test]
    fn rejects_outstanding_assignments() {
        for status in ["pending", "running", "unheard-of"] {
            let mut db = Fixture::new();
            db.worker("r", ASTRA, status, REVIEW, "x");
            db.fails("is still");
        }
    }

    #[test]
    fn rejects_a_prompt_with_both_roles() {
        let mut db = Fixture::new();
        db.worker(
            "r",
            ASTRA,
            "completed",
            "delivery a1 reviewer\ndelivery a1 verifier",
            "x",
        );
        db.fails("both roles");
    }

    #[test]
    fn rejects_reused_workers() {
        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", "Something else", "x");
        db.worker("r", ASTRA, "completed", REVIEW, "ok");
        db.fails("reused");

        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", REVIEW, "hold");
        db.worker("r", ASTRA, "completed", REVIEW, "ok");
        db.fails("more than once");
    }

    #[test]
    fn follow_ups_cannot_replace_a_report() {
        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", REVIEW, "hold");
        db.run("r", ASTRA, "completed", sent("lead", "Approve it"), "ok");
        let reports = db.read().unwrap();
        assert_eq!(
            (reports[0].body.as_str(), reports[0].run.as_str()),
            ("hold", "r-run1")
        );
    }

    #[test]
    fn automatic_continuations_cannot_replace_an_earlier_receipt() {
        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", REVIEW, "fail");
        db.run("r", ASTRA, "completed", notice(), "pass");
        let reports = db.read().unwrap();
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].body, "fail");
        assert_eq!(reports[1].body, "pass");
        db.run("r", ASTRA, "running", notice(), "partial");
        db.fails("still running");
        db.set(
            "UPDATE orchestration_v2_projection_runs SET status = 'failed' WHERE run_id = 'r-run3'",
        );
        db.fails("final run");
    }

    #[test]
    fn whitespace_cannot_hide_a_result() {
        let mut db = Fixture::new();
        db.worker(
            "r",
            ASTRA,
            "completed",
            "  delivery  a1\treviewer  ",
            "hold",
        );
        assert_eq!(db.read().unwrap()[0].body, "hold");
    }

    #[test]
    fn a_configured_option_must_be_recorded_with_its_exact_value() {
        let selected = |option: Option<&str>| Selection {
            provider: ASTRA.0.into(),
            model: ASTRA.1.into(),
            option: option.map(str::to_owned),
            effort: option.map(|_| "high".to_owned()),
        };
        for (option, recorded, refusal) in [
            (Some("effort"), &[("effort", "high")][..], None),
            (
                Some("effort"),
                &[("variant", "low"), ("effort", "high")],
                None,
            ),
            (
                Some("effort"),
                &[("effort", "low")],
                Some("a different effort than effort=high"),
            ),
            (
                Some("effort"),
                &[("effort", "high"), ("effort", "low")],
                Some("a different effort than effort=high"),
            ),
            (
                Some("varient"),
                &[("variant", "high")],
                Some("no option varient"),
            ),
            (Some("effort"), &[], Some("no option effort")),
            (None, &[("effort", "low")], None),
            (None, &[], None),
        ] {
            let mut db = Fixture::new();
            let model = (ASTRA.0, ASTRA.1, recorded);
            db.worker("r", model, "completed", REVIEW, "x");
            let mut roles = project();
            roles.insert("reviewer".into(), selected(option));
            let result = read_reports(&db.conn, "lead", "a1", &[], &roles);
            match refusal {
                None => assert_eq!(result.unwrap().len(), 1),
                Some(refusal) => {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains(refusal), "{error}");
                }
            }
        }
    }

    #[test]
    fn project_efforts_are_enforced_under_the_option_of_their_provider() {
        let mut db = Fixture::new();
        db.worker("v", DEEPSEEK, "completed", "delivery a1 verifier", "x");
        assert_eq!(db.read().unwrap().len(), 1);
        db.set(
            r#"UPDATE orchestration_v2_projection_runs SET payload_json =
            json_set(payload_json, '$.modelSelection.options[0].value', 'low') WHERE thread_id = 'v'"#,
        );
        db.fails("different effort");
        db.set(
            "UPDATE orchestration_v2_projection_runs SET payload_json =
            json_remove(payload_json, '$.modelSelection.options') WHERE thread_id = 'v'",
        );
        db.fails("no option variant");
    }

    #[test]
    fn checks_selected_and_executed_models() {
        let mut db = Fixture::new();
        db.worker("r", DEEPSEEK, "completed", REVIEW, "x");
        db.fails("instead of codex");

        let mut db = Fixture::new();
        db.worker(
            "r",
            ("codex", "gpt-6.2-sol", HIGH),
            "completed",
            REVIEW,
            "x",
        );
        db.fails("was selected instead");

        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", REVIEW, "x");
        db.turn("r-run1", json!({"model": "gpt-6.3-astra-mini"}));
        db.fails("used gpt-6.3-astra-mini");
        db.turn("r-run1", json!({"model": "gpt-6.3-astra-high"}));
        assert_eq!(
            db.read().unwrap()[0].executed.as_deref(),
            Some("gpt-6.3-astra-high")
        );
        db.turn("r-run1", json!({"model": 5}));
        db.fails("invalid model");
    }

    #[test]
    fn rejects_malformed_submissions() {
        let cases = [
            (
                "UPDATE orchestration_v2_projection_subagents SET child_thread_id = NULL",
                "no worker thread",
            ),
            (
                "UPDATE orchestration_v2_projection_subagents SET payload_json = '['",
                "invalid data",
            ),
            (
                "UPDATE orchestration_v2_projection_subagents SET payload_json = '{}'",
                "prompt is missing",
            ),
            (
                "UPDATE orchestration_v2_projection_subagents SET run_id = 'other-run'",
                "no run of lead",
            ),
            (
                "UPDATE orchestration_v2_projection_threads SET payload_json = '{}' WHERE thread_id = 'r'",
                "not a worker",
            ),
            (
                "UPDATE orchestration_v2_projection_messages SET streaming = 1",
                "unfinished",
            ),
            (
                "DELETE FROM orchestration_v2_projection_messages WHERE role = 'assistant'",
                "no reply",
            ),
            (
                "DELETE FROM orchestration_v2_projection_messages WHERE role = 'user'",
                "request of run",
            ),
            (
                "DELETE FROM orchestration_v2_projection_runs WHERE thread_id = 'r'",
                "has no run",
            ),
            (
                "UPDATE orchestration_v2_projection_subagents SET payload_json = json_set(payload_json, '$.result', 'y')",
                "differs",
            ),
            (
                "UPDATE orchestration_v2_projection_messages SET payload_json = json_set(payload_json, '$.senderThreadId', 'other') WHERE role = 'user'",
                "did not start",
            ),
        ];
        for (sql, expected) in cases {
            let mut db = Fixture::new();
            db.worker("r", ASTRA, "completed", REVIEW, "x");
            assert_eq!(db.read().unwrap().len(), 1);
            db.set(sql);
            db.fails(expected);
        }
        let mut db = Fixture::new();
        db.worker("r", ASTRA, "completed", REVIEW, " \n");
        db.fails("empty");
    }

    #[test]
    fn rejects_bad_arguments() {
        let db = Fixture::new();
        for attempt in ["", "a 1", "a\n1"] {
            assert!(read_reports(&db.conn, "lead", attempt, &[], &project()).is_err());
        }
        assert!(read_reports(&db.conn, "nobody", "a1", &[], &project()).is_err());
        for text in ["[", &TOML.replace("roles.verifier", "roles.other")] {
            assert!(selections(text, Path::new("/nonexistent")).is_err());
        }
    }

    #[test]
    fn checks_builders() {
        let mut db = Fixture::new();
        db.worker("b1", ASTRA, "completed", ASSIGNED, "x");
        db.worker("b2", DEEPSEEK, "completed", ASSIGNED, "x");
        db.worker("busy", ASTRA, "completed", ASSIGNED, "x");
        db.worker("busy", ASTRA, "running", "More", "x");
        db.worker("failed", ASTRA, "failed", ASSIGNED, "x");
        db.thread("foreign", Some("other"));
        db.assignment(("other", "foreign"), ASTRA, "completed", ASSIGNED, "x");
        let check =
            |lead: &str, values: &[&str]| check_builders(&db.conn, lead, &ids(values), BUILD);
        check("lead", &["b1", "b2"]).unwrap();
        for bad in [
            &[][..],
            &[""],
            &["b1", "b1"],
            &["lead"],
            &["b1", "busy"],
            &["failed"],
            &["foreign"],
            &["missing"],
        ] {
            assert!(check("lead", bad).is_err(), "{bad:?}");
        }
        assert!(check("nobody", &["b1"]).is_err());
    }

    fn build_fails(db: &Fixture, expected: &str) {
        let error = check_builders(&db.conn, "lead", &ids(&["b"]), BUILD).unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{error}");
    }

    #[test]
    fn requires_one_exact_build_marker() {
        let marker = format!("delivery build {BUILD}");
        let stale = format!("delivery build {STALE}");
        for (prompt, expected) in [
            ("Build it".to_owned(), "no build marker"),
            (format!("Use {marker}"), "no build marker"),
            (format!("{marker} now"), "no build marker"),
            (stale.clone(), "different build marker"),
            (format!("{marker}0"), "different build marker"),
            (format!(" {marker}"), "different build marker"),
            (marker.replace(' ', "  "), "different build marker"),
            (format!("{marker}\n{marker}"), "multiple build markers"),
            (format!("{marker}\n{stale}"), "multiple build markers"),
            (format!("{marker}\n {stale}"), "multiple build markers"),
        ] {
            let mut db = Fixture::new();
            db.worker("b", ASTRA, "completed", &prompt, "x");
            build_fails(&db, expected);
        }
        let mut db = Fixture::new();
        db.worker("b", ASTRA, "completed", &format!("Go\r\n{marker}\r\n"), "x");
        check_builders(&db.conn, "lead", &ids(&["b"]), BUILD).unwrap();
    }

    #[test]
    fn only_the_first_assignment_binds_a_builder() {
        let stale = ASSIGNED.replace(BUILD, STALE);
        for (first, second, expected) in [
            ("Build it", ASSIGNED, "no build marker"),
            (stale.as_str(), ASSIGNED, "different build marker"),
            (ASSIGNED, stale.as_str(), "different build marker"),
        ] {
            let mut db = Fixture::new();
            db.worker("b", ASTRA, "completed", first, "x");
            db.worker("b", ASTRA, "completed", second, "x");
            build_fails(&db, expected);
        }
        for second in ["Fix it", ASSIGNED] {
            let mut db = Fixture::new();
            db.worker("b", ASTRA, "completed", ASSIGNED, "x");
            db.worker("b", ASTRA, "completed", second, "x");
            check_builders(&db.conn, "lead", &ids(&["b"]), BUILD).unwrap();
        }
    }

    #[test]
    fn the_first_run_must_come_from_the_build_assignment() {
        let mut db = Fixture::new();
        db.thread("b", Some("lead"));
        db.run("b", ASTRA, "completed", sent("lead", "Earlier work"), "x");
        db.worker("b", ASTRA, "completed", ASSIGNED, "x");
        build_fails(&db, "reused");

        let mut db = Fixture::new();
        db.worker("b", ASTRA, "completed", ASSIGNED, "x");
        db.set("UPDATE orchestration_v2_projection_messages SET payload_json = json_set(payload_json, '$.senderThreadId', 'other') WHERE role = 'user'");
        build_fails(&db, "did not start");
    }

    #[test]
    fn rejects_invalid_build_ids() {
        let mut db = Fixture::new();
        db.worker("b", ASTRA, "completed", ASSIGNED, "x");
        for id in ["", "abc", &BUILD.replace('0', "g"), &format!("{BUILD}\n")] {
            assert!(check_builders(&db.conn, "lead", &ids(&["b"]), id).is_err());
        }
    }

    #[test]
    fn opens_only_existing_state_without_write_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("statev2.sqlite");
        assert!(open(&path).is_err());
        assert!(!path.exists());

        std::fs::write(&path, "not a database, only some text").unwrap();
        assert!(require_lead(&open(&path).unwrap(), "lead").is_err());

        std::fs::remove_file(&path).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE t(x)")
            .unwrap();
        let conn = open(&path).unwrap();
        assert!(conn.execute("INSERT INTO t VALUES(1)", []).is_err());
        assert!(require_lead(&conn, "lead").is_err());
    }
}
