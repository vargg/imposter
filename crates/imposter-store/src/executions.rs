//! Execution history with retention by count and by stored size, oldest first.

use imposter_core::execution::{ExecutionRecord, Outcome, Timestamp, Via};
use imposter_core::ids::{ExecutionId, RequestId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::StoreError;

/// What the history list shows, read without decoding payloads.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionSummary {
    pub id: ExecutionId,
    pub request_id: Option<RequestId>,
    pub timestamp: Timestamp,
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub outcome: Outcome,
    pub elapsed: f64,
    pub environment: String,
    pub truncated: bool,
    pub via: Via,
}

fn outcome_text(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Response => "response",
        Outcome::TransportError => "transport_error",
        Outcome::Cancelled => "cancelled",
    }
}

fn outcome_from(text: &str) -> Outcome {
    match text {
        "transport_error" => Outcome::TransportError,
        "cancelled" => Outcome::Cancelled,
        _ => Outcome::Response,
    }
}

/// Store one execution, then drop the oldest beyond `max_entries` or `max_bytes` in total.
/// A single record larger than `max_bytes` is refused.
pub fn record(
    db: &Connection,
    record: &ExecutionRecord,
    max_entries: u64,
    max_bytes: u64,
) -> Result<ExecutionId, StoreError> {
    record_with_secrets(db, record.clone(), &[], max_entries, max_bytes)
}

pub fn record_with_secrets(
    db: &Connection,
    mut record: ExecutionRecord,
    secrets: &[String],
    max_entries: u64,
    max_bytes: u64,
) -> Result<ExecutionId, StoreError> {
    imposter_core::redact::history(&mut record, secrets);
    let payload = serde_json::to_string(&record)?;
    let size = payload.len() as u64;
    if size > max_bytes {
        return Err(StoreError::HistoryBudget);
    }
    db.execute(
        "INSERT INTO executions
           (request_id, timestamp, name, method, url, status, outcome, elapsed, environment,
            truncated, payload, payload_size, via, credentials_sanitized)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1)",
        params![
            record.request_id.map(|id| id.0),
            record.timestamp.0,
            record.template.template.name,
            record.resolved.template.method,
            record.resolved.template.url,
            record.response.status,
            outcome_text(record.response.outcome),
            record.response.elapsed,
            record.environment,
            record.response.truncated,
            payload,
            i64::try_from(size).unwrap_or(i64::MAX),
            via_text(record.via),
        ],
    )?;
    let id = ExecutionId(db.last_insert_rowid());
    enforce_retention(db, max_entries, max_bytes)?;
    Ok(id)
}

/// Delete the oldest executions until at most `max_entries` remain and their payloads fit
/// in `max_bytes`.
pub fn enforce_retention(
    db: &Connection,
    max_entries: u64,
    max_bytes: u64,
) -> Result<usize, StoreError> {
    let entries = i64::try_from(max_entries).unwrap_or(i64::MAX);
    let bytes = i64::try_from(max_bytes).unwrap_or(i64::MAX);
    let cutoff: Option<i64> = db
        .query_row(
            "SELECT id FROM (
               SELECT id,
                      row_number() OVER (ORDER BY id DESC) AS position,
                      sum(payload_size) OVER (ORDER BY id DESC) AS total
               FROM executions)
             WHERE position > ?1 OR total > ?2
             ORDER BY id DESC LIMIT 1",
            params![entries, bytes],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match cutoff {
        Some(cutoff) => db.execute("DELETE FROM executions WHERE id <= ?1", [cutoff])?,
        None => 0,
    })
}

/// Newest first, optionally for one request.
const SUMMARY_COLUMNS: &str = "id, request_id, timestamp, name, method, url, status, outcome, elapsed, environment, truncated, via, credentials_sanitized";

fn via_text(via: Via) -> &'static str {
    match via {
        Via::App => "app",
        Via::CommandLine => "command_line",
    }
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExecutionSummary> {
    let mut url: String = row.get(5)?;
    if !row.get::<_, bool>(12)? {
        let parts = imposter_core::url::split(&url);
        let host = parts.netloc.rsplit('@').next().unwrap_or_default();
        url = if parts.scheme.is_empty() || host.is_empty() {
            String::new()
        } else {
            format!("{}://{host}", parts.scheme)
        };
    }
    Ok(ExecutionSummary {
        id: ExecutionId(row.get(0)?),
        request_id: row.get::<_, Option<i64>>(1)?.map(RequestId),
        timestamp: Timestamp(row.get(2)?),
        name: row.get(3)?,
        method: row.get(4)?,
        url,
        status: row.get(6)?,
        outcome: outcome_from(&row.get::<_, String>(7)?),
        elapsed: row.get(8)?,
        environment: row.get(9)?,
        truncated: row.get(10)?,
        via: if row.get::<_, String>(11)? == "command_line" {
            Via::CommandLine
        } else {
            Via::App
        },
    })
}

pub fn page(
    db: &Connection,
    request: Option<RequestId>,
    offset: u64,
    limit: u64,
) -> Result<Vec<ExecutionSummary>, StoreError> {
    let mut statement = db.prepare(&format!(
        "SELECT {SUMMARY_COLUMNS} FROM executions WHERE (?1 IS NULL OR request_id = ?1)
         ORDER BY id DESC LIMIT ?2 OFFSET ?3"
    ))?;
    let rows = statement.query_map(
        params![
            request.map(|id| id.0),
            i64::try_from(limit).unwrap_or(i64::MAX),
            i64::try_from(offset).unwrap_or(i64::MAX)
        ],
        summary,
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A page of the summaries `matches` accepts, newest first, skipping the first `offset`
/// matches. Reads summary columns only, never payloads, and stops once the page is full.
pub fn search(
    db: &Connection,
    request: Option<RequestId>,
    matches: impl Fn(&ExecutionSummary) -> bool,
    offset: u64,
    limit: u64,
) -> Result<Vec<ExecutionSummary>, StoreError> {
    let mut statement = db.prepare(&format!(
        "SELECT {SUMMARY_COLUMNS} FROM executions WHERE (?1 IS NULL OR request_id = ?1)
         ORDER BY id DESC"
    ))?;
    let mut found = Vec::new();
    let mut skipped = 0;
    for row in statement.query_map(params![request.map(|id| id.0)], summary)? {
        let row = row?;
        if !matches(&row) {
            continue;
        }
        if skipped < offset {
            skipped += 1;
            continue;
        }
        found.push(row);
        if found.len() as u64 == limit {
            break;
        }
    }
    Ok(found)
}

pub fn execution(db: &Connection, id: ExecutionId) -> Result<Option<ExecutionRecord>, StoreError> {
    let payload: Option<(String, bool)> = db
        .query_row(
            "SELECT payload, credentials_sanitized FROM executions WHERE id = ?1",
            [id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((text, sanitized)) = payload else {
        return Ok(None);
    };
    let mut record = serde_json::from_str(&text)?;
    if !sanitized {
        imposter_core::redact::history(&mut record, &[]);
    }
    Ok(Some(record))
}

/// How much history holds, measured as retention counts it: executions and payload bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub entries: u64,
    pub bytes: u64,
}

pub fn usage(db: &Connection) -> Result<Usage, StoreError> {
    let (entries, bytes): (i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(payload_size), 0) FROM executions",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(Usage {
        entries: u64::try_from(entries).unwrap_or(0),
        bytes: u64::try_from(bytes).unwrap_or(0),
    })
}

pub fn count(db: &Connection) -> Result<u64, StoreError> {
    let count: i64 = db.query_row("SELECT count(*) FROM executions", [], |row| row.get(0))?;
    Ok(u64::try_from(count).unwrap_or(0))
}

pub fn clear(db: &Connection) -> Result<(), StoreError> {
    db.execute("DELETE FROM executions", [])?;
    Ok(())
}
