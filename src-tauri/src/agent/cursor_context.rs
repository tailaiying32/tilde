//! How full a Cursor chat's context is. Cursor doesn't say over ACP, but it
//! saves what its own screen shows with each conversation: `store.db`'s
//! `meta` row (hex-encoded JSON) names the latest checkpoint, a protobuf in
//! `blobs`, whose field 5 holds the tokens used, the most there is room for
//! and what takes them. Not documented; read from Cursor CLI 2026.11.19, and
//! unchanged in 2026.12.10.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::events::{AgentEvent, ContextPart};

/// The context reading saved in a session's database, or None when there is
/// none yet or it isn't in a form this knows.
pub fn read(store: &Path) -> Option<AgentEvent> {
    let db = Connection::open_with_flags(store, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let meta: String = db.query_row("SELECT value FROM meta LIMIT 1", [], |r| r.get(0)).ok()?;
    let meta: Value = serde_json::from_slice(&from_hex(&meta)?).ok()?;
    let root = meta["latestRootBlobId"].as_str()?;
    let blob: Vec<u8> = db.query_row("SELECT data FROM blobs WHERE id = ?1", [root], |r| r.get(0)).ok()?;
    from_checkpoint(&blob)
}

/// The reading in a checkpoint: `token_details` (field 5) with `used_tokens`
/// (1), `max_tokens` (2) and `breakdown` (3), whose `categories` (3) each
/// have a label (2) and an estimate of their tokens (3).
fn from_checkpoint(blob: &[u8]) -> Option<AgentEvent> {
    let details = fields(blob)?.into_iter().find_map(|f| f.bytes(5))?;
    let details = fields(details)?;
    let used = details.iter().find_map(|f| f.number(1))?;
    let max = details.iter().find_map(|f| f.number(2))?;
    if used == 0 || max == 0 {
        return None;
    }
    let breakdown = details.iter().find_map(|f| f.bytes(3)).and_then(fields).unwrap_or_default();
    let mut parts: Vec<ContextPart> = breakdown
        .iter()
        .filter_map(|f| f.bytes(3))
        .filter_map(|category| {
            let category = fields(category)?;
            let name = String::from_utf8(category.iter().find_map(|f| f.bytes(2))?.to_vec()).ok()?;
            let tokens = category.iter().find_map(|f| f.number(3))?;
            (tokens > 0).then_some(ContextPart { name, tokens })
        })
        .collect();
    parts.sort_by(|a, b| b.tokens.cmp(&a.tokens));
    Some(AgentEvent::ContextUsage { used, max, parts })
}

/// One protobuf field: its number and what it holds.
struct Field<'a> {
    id: u64,
    value: FieldValue<'a>,
}

enum FieldValue<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// A fixed-width number, which nothing here needs.
    Other,
}

impl<'a> Field<'a> {
    fn number(&self, id: u64) -> Option<u64> {
        match self.value {
            FieldValue::Number(n) if self.id == id => Some(n),
            _ => None,
        }
    }

    fn bytes(&self, id: u64) -> Option<&'a [u8]> {
        match self.value {
            FieldValue::Bytes(b) if self.id == id => Some(b),
            _ => None,
        }
    }
}

/// A protobuf message's fields, or None if it isn't one.
fn fields(mut at: &[u8]) -> Option<Vec<Field<'_>>> {
    fn varint(at: &mut &[u8]) -> Option<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = at.split_first()?;
            *at = rest;
            n |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }
    fn take<'a>(at: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        if len > at.len() {
            return None;
        }
        let (taken, rest) = at.split_at(len);
        *at = rest;
        Some(taken)
    }
    let mut out = Vec::new();
    while !at.is_empty() {
        let key = varint(&mut at)?;
        let value = match key & 7 {
            0 => FieldValue::Number(varint(&mut at)?),
            1 => take(&mut at, 8).map(|_| FieldValue::Other)?,
            2 => {
                let len = usize::try_from(varint(&mut at)?).ok()?;
                FieldValue::Bytes(take(&mut at, len)?)
            }
            5 => take(&mut at, 4).map(|_| FieldValue::Other)?,
            _ => return None,
        };
        out.push(Field { id: key >> 3, value });
    }
    Some(out)
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    if digits.len() % 2 != 0 {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A length-prefixed field; every length here fits one byte.
    fn message(id: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![id << 3 | 2, u8::try_from(body.len()).unwrap()];
        assert!(body.len() < 128);
        out.extend(body);
        out
    }

    /// A checkpoint as Cursor CLI 2026.11.19 saves it, cut down.
    fn checkpoint() -> Vec<u8> {
        // 1,818 tokens of "System prompt" and 55,500 of "Conversation".
        let system = [message(1, b"system_prompt"), message(2, b"System prompt"), vec![0x18, 0x9a, 0x0e, 0x20, 0xf7, 0x23]].concat();
        let chat = [message(1, b"conversation"), message(2, b"Conversation"), vec![0x18, 0xcc, 0xb1, 0x03]].concat();
        let empty = [message(1, b"rules"), message(2, b"Rules"), vec![0x20, 0x00]].concat();
        let breakdown = [message(3, &system), message(3, &chat), message(3, &empty)].concat();
        // 74,473 used of 300,000.
        let details = [vec![0x08, 0xe9, 0xc5, 0x04, 0x10, 0xe0, 0xa7, 0x12], message(3, &breakdown)].concat();
        // Other fields around it: bytes, a number, a fixed-width one.
        [message(1, b"blob"), vec![0x50, 0x01], vec![0x19, 0, 0, 0, 0, 0, 0, 0, 0], message(5, &details), message(8, b"turn")].concat()
    }

    fn reading() -> AgentEvent {
        AgentEvent::ContextUsage {
            used: 74_473,
            max: 300_000,
            parts: vec![
                ContextPart { name: "Conversation".into(), tokens: 55_500 },
                ContextPart { name: "System prompt".into(), tokens: 1_818 },
            ],
        }
    }

    #[test]
    fn a_checkpoints_tokens_are_read_largest_part_first() {
        assert_eq!(from_checkpoint(&checkpoint()), Some(reading()));
    }

    #[test]
    fn anything_else_reads_as_nothing() {
        assert_eq!(from_checkpoint(b""), None);
        assert_eq!(from_checkpoint(b"{\"not\":\"protobuf\"}"), None);
        // Cut short, and one with no tokens counted yet.
        assert_eq!(from_checkpoint(&checkpoint()[..20]), None);
        assert_eq!(from_checkpoint(&message(5, &[0x10, 0x64])), None);
        assert_eq!(read(Path::new("/nowhere/store.db")), None);
    }

    #[test]
    fn the_latest_checkpoint_is_found_in_the_database() {
        let path = std::env::temp_dir().join(format!("tilde-cursor-context-{}.db", uuid::Uuid::new_v4()));
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB); CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);").unwrap();
        let hex: String = br#"{"latestRootBlobId":"new"}"#.iter().map(|b| format!("{b:02x}")).collect();
        db.execute("INSERT INTO meta VALUES ('0', ?1)", [hex]).unwrap();
        db.execute("INSERT INTO blobs VALUES ('old', x'00'), ('new', ?1)", [checkpoint()]).unwrap();
        assert_eq!(read(&path), Some(reading()));
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}
