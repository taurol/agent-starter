use rusqlite::{Connection, OpenFlags, params};
use std::cell::Cell;
use std::fs;
use std::path::Path;

pub const THREAD: &str = "current";
const FIXTURE: i32 = 0x7465_7374;

pub struct Chat {
    pub thread: String,
    db: Connection,
    clock: Cell<i64>,
}

pub fn delivered(message: &str) -> String {
    let db = Connection::open_in_memory().unwrap();
    db.query_row(
        "SELECT json_object('sentMessage', ?1, 'message', 'Shown to the user.')",
        [message],
        |row| row.get(0),
    )
    .unwrap()
}

impl Chat {
    pub fn open(home: &Path) -> Chat {
        let path = home.join("userdata/statev2.sqlite");
        if fs::create_dir(home).is_ok() {
            fs::create_dir(home.join("userdata")).unwrap();
            Connection::open(&path)
                .unwrap()
                .pragma_update(None, "application_id", FIXTURE)
                .unwrap();
        }
        let id: i32 = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .unwrap();
        assert_eq!(id, FIXTURE, "refusing a chat this fixture did not create");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_runs (
                 run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, status TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_messages (
                 message_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, run_id TEXT,
                 role TEXT NOT NULL, streaming INTEGER NOT NULL, created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL, payload_json TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_turn_items (
                 turn_item_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, run_id TEXT,
                 ordinal INTEGER NOT NULL, type TEXT NOT NULL, status TEXT NOT NULL,
                 payload_json TEXT NOT NULL);",
        )
        .unwrap();
        let clock = db
            .query_row(
                "SELECT (SELECT count(*) FROM orchestration_v2_projection_messages)
                      + (SELECT count(*) FROM orchestration_v2_projection_turn_items)
                      + (SELECT count(*) FROM orchestration_v2_projection_runs)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        Chat {
            thread: THREAD.into(),
            db,
            clock: Cell::new(clock),
        }
    }

    fn tick(&self) -> (i64, String) {
        let n = self.clock.get() + 1;
        self.clock.set(n);
        let time = format!("2026-01-01T{:02}:{:02}:00.000Z", n / 60, n % 60);
        (n, time)
    }

    fn message(&self, run: Option<&str>, role: &str, created_by: &str, text: &str) -> String {
        let (n, time) = self.tick();
        let id = format!("message-{n}");
        self.db
            .execute(
                "INSERT INTO orchestration_v2_projection_messages
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5,
                         json_object('createdBy', ?6, 'text', ?7, 'creationSource', 'web'))",
                params![id, self.thread, run, role, time, created_by, text],
            )
            .unwrap();
        id
    }

    fn item(&self, run: &str, kind: &str, payload: &str) {
        let (n, time) = self.tick();
        self.db
            .execute(
                "INSERT INTO orchestration_v2_projection_turn_items
                 VALUES (?1, ?2, ?3, ?4, ?5, 'completed', json_set(?6, '$.completedAt', ?7))",
                params![
                    format!("item-{n}"),
                    self.thread,
                    run,
                    n,
                    kind,
                    payload,
                    time
                ],
            )
            .unwrap();
    }

    fn json(&self, sql: &str, values: &[&str]) -> String {
        self.db
            .query_row(sql, rusqlite::params_from_iter(values), |row| row.get(0))
            .unwrap()
    }

    pub fn run(&self, status: &str, texts: &[&str]) -> String {
        let id = format!("run-{}", self.tick().0);
        self.db
            .execute(
                "INSERT INTO orchestration_v2_projection_runs VALUES (?1, ?2, ?3)",
                params![id, self.thread, status],
            )
            .unwrap();
        for text in texts {
            self.assistant(&id, text, None);
        }
        id
    }

    pub fn assistant(&self, run: &str, text: &str, phase: Option<&str>) {
        let id = self.message(Some(run), "assistant", "agent", text);
        let payload = self.json("SELECT json_object('messageId', ?1)", &[&id]);
        let payload = match phase {
            Some(phase) => self.json("SELECT json_set(?1, '$.phase', ?2)", &[&payload, phase]),
            None => payload,
        };
        self.item(run, "assistant_message", &payload);
    }

    pub fn stop_hook_notice(&self, run: &str) {
        let payload = r#"{"title":"Stop hook asked Claude to continue"}"#;
        self.item(run, "notification", payload);
    }

    pub fn send_to_user(&self, run: &str, message: &str, output: &str) {
        let payload = self.json(
            "SELECT json_object('toolName', 'mcp__t3-code__send_to_user',
                 'input', json_object('message', ?1), 'output', json_object('content', ?2))",
            &[message, output],
        );
        self.item(run, "dynamic_tool", &payload);
    }

    pub fn user(&self, text: &str) {
        self.message(None, "user", "user", text);
    }

    pub fn user_with_attachment(&self, text: &str) {
        let id = self.message(None, "user", "user", text);
        self.db
            .execute(
                "UPDATE orchestration_v2_projection_messages
                 SET payload_json = json_set(payload_json, '$.attachments', json('[{}]'))
                 WHERE message_id = ?1",
                [id],
            )
            .unwrap();
    }

    pub fn scheduled(&self, text: &str) {
        let id = self.message(None, "user", "user", text);
        self.db
            .execute(
                "UPDATE orchestration_v2_projection_messages
             SET payload_json = json_set(payload_json, '$.scheduledTaskId', 'job')
             WHERE message_id = ?1",
                [id],
            )
            .unwrap();
    }

    pub fn agent_message(&self, text: &str) {
        self.message(None, "user", "agent", text);
    }

    pub fn delegated_task_notice(&self) {
        self.message(None, "user", "agent", "Delegated task finished.");
    }

    pub fn answer(&self, text: &str) {
        self.run("completed", &[text]);
        self.user("Yes.");
    }

    pub fn finish_last_assistant_message_late(&self) {
        let (_, time) = self.tick();
        self.db
            .execute(
                "UPDATE orchestration_v2_projection_messages SET updated_at = ?1
                 WHERE rowid = (SELECT max(rowid) FROM orchestration_v2_projection_messages
                                WHERE role = 'assistant')",
                [time],
            )
            .unwrap();
    }

    pub fn rename_column(&self) {
        self.db
            .execute_batch(
                "ALTER TABLE orchestration_v2_projection_messages
                 RENAME COLUMN payload_json TO payload",
            )
            .unwrap();
    }
}
