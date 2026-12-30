use crate::proposal;
use rusqlite::{Connection, OpenFlags, params};
use std::collections::BTreeSet;
use std::env;
use std::path::PathBuf;
use std::time::Duration;

const SEND_TO_USER: &str = "mcp__t3-code__send_to_user";
const STOP_HOOK_NOTICE: &str = "Stop hook";
const APPROVALS: [&str; 6] = ["yes", "approved", "i approve", "approve", "good", "ok"];

pub fn check(proposal: &str) -> Result<(), String> {
    let approval = latest_approval()
        .map_err(|e| format!("cannot confirm what the user approved in the chat: {e}"))?;
    let reason = match approval {
        Ok(shown) if proposal::same_text(shown.trim_start(), proposal) => return Ok(()),
        Ok(_) => {
            "The message the user approved is not the exact proposal for this change to this \
             project and its current intent."
        }
        Err(reason) => reason,
    };
    Err(format!(
        "the user has not approved this change.\n\
         {reason}\n\
         Run intent propose with the same operations. Send its complete output, with \
         nothing added, as the final message of your turn. Then wait for the user's \
         reply before saving. Only a reply that is just Yes, OK, Good, Approve, \
         Approved or I approve counts."
    ))
}

fn is_approval(reply: &str) -> bool {
    let reply = reply.trim();
    let reply = reply.strip_suffix(['.', '!']).unwrap_or(reply);
    APPROVALS
        .iter()
        .any(|word| reply.eq_ignore_ascii_case(word))
}

fn latest_approval() -> Result<Result<String, &'static str>, String> {
    let variable = |name: &str| {
        env::var(name)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or(format!("{name} is not set, run this in a T3 thread"))
    };
    let thread = variable("T3CODE_THREAD_ID")?;
    let path = PathBuf::from(variable("T3CODE_HOME")?).join("userdata/statev2.sqlite");
    let sql = |e: rusqlite::Error| format!("{}: {e}", path.display());

    let mut db =
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    db.busy_timeout(Duration::from_secs(10)).map_err(sql)?;
    let db = db.transaction().map_err(sql)?;
    let known: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_messages
                            WHERE thread_id = ?1)",
            [&thread],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if !known {
        return Err(format!("{}: no thread {thread}", path.display()));
    }
    let replies = latest_replies(&db, &thread).map_err(sql)?;
    let Some(reply) = replies.first().filter(|reply| reply.approves) else {
        return Ok(Err("The user's latest message is not an approval."));
    };
    let previous = replies.get(1).map_or("", |reply| &reply.sent_at);
    let latest = presentations(&db, &thread)
        .map_err(sql)?
        .into_iter()
        .filter(|shown| shown.started_at.as_str() > previous && shown.started_at < reply.sent_at)
        .max_by(|a, b| a.finished_at.cmp(&b.finished_at));
    Ok(match latest {
        None => Err("Nothing was shown between the user's last two messages."),
        Some(shown) if shown.finished_at >= reply.sent_at => {
            Err("The user replied before the latest message was complete.")
        }
        Some(shown) => Ok(shown.text),
    })
}

struct Reply {
    sent_at: String,
    approves: bool,
}

fn latest_replies(db: &Connection, thread: &str) -> rusqlite::Result<Vec<Reply>> {
    db.prepare(
        "SELECT created_at, json_extract(payload_json, '$.text'),
                coalesce(json_array_length(payload_json, '$.attachments'), 0)
         FROM orchestration_v2_projection_messages
         WHERE thread_id = ?1 AND role = 'user' AND streaming = 0
           AND json_extract(payload_json, '$.createdBy') = 'user'
           AND json_extract(payload_json, '$.creationSource') IN ('web', 'mobile')
           AND json_extract(payload_json, '$.scheduledTaskId') IS NULL
           AND json_extract(payload_json, '$.senderThreadId') IS NULL
           AND json_extract(payload_json, '$.linkedSender') IS NULL
           AND json_extract(payload_json, '$.notification') IS NULL
         ORDER BY created_at DESC, rowid DESC LIMIT 2",
    )?
    .query_map([thread], |row| {
        let text: Option<String> = row.get(1)?;
        let attachments: i64 = row.get(2)?;
        Ok(Reply {
            sent_at: row.get(0)?,
            approves: attachments == 0 && text.is_some_and(|text| is_approval(&text)),
        })
    })?
    .collect()
}

struct Presentation {
    started_at: String,
    finished_at: String,
    text: String,
}

fn presentations(db: &Connection, thread: &str) -> rusqlite::Result<Vec<Presentation>> {
    let mut marked = BTreeSet::new();
    let mut rejected_by_stop_hook = BTreeSet::new();
    let mut asynchronous = BTreeSet::new();
    let mut previous: Option<(String, String)> = None;
    let mut items = db.prepare(
        "SELECT run_id, type, json_extract(payload_json, '$.messageId'),
                json_extract(payload_json, '$.phase'),
                json_extract(payload_json, '$.delivery'),
                json_extract(payload_json, '$.title')
         FROM orchestration_v2_projection_turn_items
         WHERE thread_id = ?1 AND run_id IS NOT NULL
           AND type IN ('assistant_message', 'notification')
         ORDER BY run_id, ordinal",
    )?;
    let mut rows = items.query([thread])?;
    while let Some(row) = rows.next()? {
        let run: String = row.get(0)?;
        if row.get_ref(1)?.as_str()? == "assistant_message" {
            let id: String = row.get(2)?;
            if row.get::<_, Option<String>>(3)?.as_deref() == Some("final_answer") {
                marked.insert(id.clone());
            }
            if row.get::<_, Option<String>>(4)?.as_deref() == Some("async") {
                asynchronous.insert(id.clone());
            }
            previous = Some((run, id));
        } else if row
            .get::<_, Option<String>>(5)?
            .is_some_and(|title| title.starts_with(STOP_HOOK_NOTICE))
            && let Some((_, id)) = previous.take_if(|(owner, _)| *owner == run)
        {
            rejected_by_stop_hook.insert(id);
        }
    }

    let mut shown = Vec::new();
    let mut finished = BTreeSet::new();
    let mut messages = db.prepare(
        "SELECT m.message_id, m.run_id, r.status, m.created_at, m.updated_at,
                json_extract(m.payload_json, '$.text')
         FROM orchestration_v2_projection_messages m
         JOIN orchestration_v2_projection_runs r ON r.run_id = m.run_id
         WHERE m.thread_id = ?1 AND m.role = 'assistant' AND m.streaming = 0
         ORDER BY m.created_at DESC, m.rowid DESC",
    )?;
    let mut rows = messages.query([thread])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if asynchronous.contains(&id) {
            continue;
        }
        let last = finished.insert(row.get::<_, String>(1)?);
        let complete = row.get_ref(2)?.as_str()? == "completed";
        if rejected_by_stop_hook.contains(&id) {
            continue;
        }
        if last && complete || marked.contains(&id) {
            shown.push(Presentation {
                started_at: row.get(3)?,
                finished_at: row.get(4)?,
                text: row.get(5)?,
            });
        }
    }

    let mut sent = db.prepare(
        "SELECT completed_at, json_extract(output, '$.sentMessage') FROM (
             SELECT json_extract(payload_json, '$.output.content') AS output,
                    json_extract(payload_json, '$.completedAt') AS completed_at
             FROM orchestration_v2_projection_turn_items
             WHERE thread_id = ?1 AND type = 'dynamic_tool' AND status = 'completed'
               AND json_extract(payload_json, '$.toolName') = ?2)
         WHERE completed_at IS NOT NULL
           AND CASE WHEN json_valid(output)
               THEN json_type(output, '$.sentMessage') = 'text' ELSE 0 END",
    )?;
    let sent = sent.query_map(params![thread, SEND_TO_USER], |row| {
        let sent_at: String = row.get(0)?;
        Ok(Presentation {
            started_at: sent_at.clone(),
            finished_at: sent_at,
            text: row.get(1)?,
        })
    })?;
    for message in sent {
        shown.push(message?);
    }
    Ok(shown)
}
