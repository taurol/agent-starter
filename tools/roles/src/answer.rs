use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::borrow::Cow;
use std::hash::{BuildHasher, RandomState};
use std::path::Path;

pub(crate) struct Request<'a> {
    pub thread: &'a str,
    pub marker: &'a str,
    pub question: &'a str,
    pub affirmative: &'a str,
    pub propose: &'a str,
}

pub(crate) fn marker() -> String {
    format!("{:016x}", RandomState::new().hash_one(()))
}

pub(crate) fn project_name(common: &Path) -> Cow<'_, str> {
    let directory = match common.parent() {
        Some(parent) if common.ends_with(".git") => parent,
        _ => common,
    };
    directory.file_name().unwrap_or_default().to_string_lossy()
}

pub(crate) fn confirm(database: &Path, request: &Request) -> Result<(), String> {
    let mut answers = Vec::new();
    for payload in payloads(database, request)
        .map_err(|e| format!("cannot read T3 answers from {}: {e}", database.display()))?
    {
        let payload: Value =
            serde_json::from_str(&payload).map_err(|e| format!("unreadable T3 answer: {e}"))?;
        answers.extend(affirmed(&payload, request));
    }
    if answers.is_empty() {
        return Err("T3 has no completed answer to the exact proposed question".into());
    }
    if answers.contains(&false) {
        return Err(format!(
            "the user did not answer {:?}, run {} before asking again",
            request.affirmative, request.propose
        ));
    }
    Ok(())
}

fn payloads(database: &Path, request: &Request) -> rusqlite::Result<Vec<String>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(database, flags)?
        .prepare(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items
             WHERE thread_id = ?1 AND type = 'user_input_request' AND status = 'completed'
             AND instr(payload_json, ?2)",
        )?
        .query_map([request.thread, request.marker], |row| row.get(0))?
        .collect()
}

fn affirmed(payload: &Value, request: &Request) -> Vec<bool> {
    let answer = &payload["questionAnswer"];
    let same_request =
        payload["requestId"].is_string() && payload["requestId"] == answer["requestId"];
    payload["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|asked| asked["question"] == request.question)
        .map(|asked| {
            let id = asked["id"].as_str().unwrap_or_default();
            let offered = asked["options"]
                .as_array()
                .is_some_and(|options| options.iter().any(|o| o["label"] == request.affirmative));
            same_request
                && offered
                && answer["questionTextById"][id] == request.question
                && answer["answers"][id] == request.affirmative
        })
        .collect()
}
