use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub type Model<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

pub struct T3(Connection);

impl T3 {
    pub fn open(home: &Path) -> Self {
        fs::create_dir_all(home.join("userdata")).unwrap();
        let db = Connection::open(home.join("userdata/statev2.sqlite")).unwrap();
        db.execute_batch(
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
               payload_json TEXT, provider_instance_id TEXT);
             INSERT INTO orchestration_v2_projection_threads VALUES('lead', '{}');
             INSERT INTO orchestration_v2_projection_runs VALUES('lead-run', 'lead', 1, 'running', '{}', 'x');",
        )
        .unwrap();
        Self(db)
    }

    pub fn execute(&self, sql: &str) {
        self.0.execute_batch(sql).unwrap();
    }

    pub fn builder(&self, lead: &str, child: &str, plan: &str) {
        let marker = plan
            .lines()
            .find(|line| line.starts_with("delivery build "))
            .unwrap();
        self.worker(
            lead,
            child,
            ("claudeAgent", "claude-opus-5-6", &[]),
            &format!("Build it\n{marker}"),
            "Done",
        );
    }

    pub fn report(&self, lead: &str, role: &str, prompt: &str, reply: &str) {
        let model: Model = match role {
            "reviewer" => ("codex", "gpt-6.3-astra", &[("reasoningEffort", "high")]),
            _ => (
                "opencode",
                "opencode-go/deepseek-v4.1-flash",
                &[("variant", "high")],
            ),
        };
        self.report_from(lead, role, model, prompt, reply);
    }

    pub fn report_from(&self, lead: &str, role: &str, model: Model, prompt: &str, reply: &str) {
        let count: i64 = self
            .0
            .query_row(
                "SELECT count(*) FROM orchestration_v2_projection_threads",
                [],
                |row| row.get(0),
            )
            .unwrap();
        self.worker(lead, &format!("{role}-{count}"), model, prompt, reply);
    }

    fn worker(&self, lead: &str, child: &str, model: Model, prompt: &str, reply: &str) {
        let run = format!("{child}-run");
        let insert = |sql: &str, values: &[&str]| {
            self.0
                .execute(sql, rusqlite::params_from_iter(values))
                .unwrap();
        };
        let lineage =
            json!({"lineage": {"parentThreadId": lead, "relationshipToParent": "subagent"}});
        insert(
            "INSERT INTO orchestration_v2_projection_threads VALUES(?1, ?2)",
            &[child, &lineage.to_string()],
        );
        let assignment = json!({"prompt": prompt, "result": reply, "model": model.1});
        insert(
            "INSERT INTO orchestration_v2_projection_subagents
             VALUES(?1, ?2, ?3, ?1, 'app_owned', 'completed', '1', ?4, ?5)",
            &[
                child,
                lead,
                &format!("{lead}-run"),
                &assignment.to_string(),
                model.0,
            ],
        );
        let request = json!({"role": "user", "text": prompt, "createdBy": "agent",
            "creationSource": "mcp", "senderThreadId": lead});
        self.message(&format!("{child}-1"), child, "user", &request);
        let answer = json!({"role": "assistant", "text": reply});
        self.message(&format!("{child}-2"), child, "assistant", &answer);
        let options: Vec<_> = model
            .2
            .iter()
            .map(|(id, value)| json!({"id": id, "value": value}))
            .collect();
        let payload = json!({"userMessageId": format!("{child}-1"),
            "modelSelection": {"instanceId": model.0, "model": model.1, "options": options}});
        insert(
            "INSERT INTO orchestration_v2_projection_runs VALUES(?1, ?2, 1, 'completed', ?3, ?4)",
            &[&run, child, &payload.to_string(), model.0],
        );
        insert(
            "INSERT INTO orchestration_v2_projection_run_attempts VALUES(?1, ?1, 1)",
            &[&run],
        );
        insert(
            "INSERT INTO orchestration_v2_projection_provider_turns VALUES(?1, ?1, 1, ?2)",
            &[&run, &json!({"model": model.1}).to_string()],
        );
    }

    fn message(&self, id: &str, thread: &str, role: &str, payload: &Value) {
        self.0
            .execute(
                "INSERT INTO orchestration_v2_projection_messages VALUES(?1, ?2, ?3, ?4, 0, ?1, ?5)",
                params![id, thread, format!("{thread}-run"), role, payload.to_string()],
            )
            .unwrap();
    }
}
