//! The global history: every request sent from the app, newest first, kept in
//! `.pulpo/history.jsonl` (local, never in git). By default it keeps what was sent and
//! how it went, not the bodies: those only when the person turns it on.

use crate::collection::CollectionError;
use crate::local::{ensure_local_dir, LOCAL_DIR};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const HISTORY_FILE: &str = "history.jsonl";
/// Entries kept; older ones go.
pub const MAX_ENTRIES: usize = 1000;
/// Bodies longer than this are cut when kept.
const MAX_BODY: usize = 20_000;

/// One send.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// When, as ISO 8601.
    pub at: String,
    /// The request it was (it may be gone since).
    #[serde(default)]
    pub request_id: String,
    pub name: String,
    pub method: String,
    /// As in the collection, with its `{{variables}}`: no resolved secrets.
    pub url: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub tests_passed: u32,
    #[serde(default)]
    pub tests_failed: u32,
    /// Only when the person keeps bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body: Option<String>,
}

fn file(root: &Path) -> PathBuf {
    root.join(LOCAL_DIR).join(HISTORY_FILE)
}

fn io_error(path: &Path, err: std::io::Error) -> CollectionError {
    CollectionError::Io(format!("{}: {err}", path.display()))
}

fn cut(text: String) -> String {
    if text.len() <= MAX_BODY {
        return text;
    }
    let mut end = MAX_BODY;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} bytes in all, cut)", &text[..end], text.len())
}

fn read_all(root: &Path) -> Vec<HistoryEntry> {
    fs::read_to_string(file(root))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Adds a send to the history (oldest entries go past [`MAX_ENTRIES`]).
pub fn append(root: &Path, entry: &HistoryEntry) -> Result<(), CollectionError> {
    ensure_local_dir(root)?;
    let mut entry = entry.clone();
    entry.request_body = entry.request_body.map(cut);
    entry.response_body = entry.response_body.map(cut);
    let path = file(root);
    let line = serde_json::to_string(&entry).map_err(|e| CollectionError::Io(e.to_string()))?;
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| io_error(&path, e))?;
    writeln!(out, "{line}").map_err(|e| io_error(&path, e))?;
    drop(out);
    // Trim now and then (a fifth over the limit), counting lines without parsing them.
    let bytes = fs::read(&path).map_err(|e| io_error(&path, e))?;
    let lines = bytes.iter().filter(|b| **b == b'\n').count();
    if lines > MAX_ENTRIES + MAX_ENTRIES / 5 {
        let text = String::from_utf8_lossy(&bytes);
        let kept: Vec<&str> = text.lines().skip(lines - MAX_ENTRIES).collect();
        fs::write(&path, kept.join("\n") + "\n").map_err(|e| io_error(&path, e))?;
    }
    Ok(())
}

/// The history, newest first, keeping entries whose name, URL, method, status or
/// environment have every word of `query`; at most `limit` (0 = all).
pub fn list(root: &Path, query: &str, limit: usize) -> Vec<HistoryEntry> {
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let mut out: Vec<HistoryEntry> = read_all(root)
        .into_iter()
        .rev()
        .filter(|e| {
            let text = format!(
                "{} {} {} {} {} {}",
                e.name,
                e.url,
                e.method,
                e.status.map(|s| s.to_string()).unwrap_or_default(),
                e.environment,
                e.request_id
            )
            .to_lowercase();
            words.iter().all(|w| text.contains(w))
        })
        .collect();
    if limit > 0 {
        out.truncate(limit);
    }
    out
}

/// Forgets the whole history.
pub fn clear(root: &Path) -> Result<(), CollectionError> {
    let path = file(root);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(&path, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(name: &str, status: u16) -> HistoryEntry {
        HistoryEntry {
            at: "2026-11-27T10:00:00Z".into(),
            request_id: format!("01-{name}.pulpo.yaml"),
            name: name.into(),
            method: "GET".into(),
            url: "{{base}}/".to_string() + name,
            environment: "Dev".into(),
            status: Some(status),
            duration_ms: Some(42),
            ..Default::default()
        }
    }

    #[test]
    fn keeps_sends_newest_first_and_searches_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(list(root, "", 0).is_empty());
        append(root, &sent("orders", 200)).unwrap();
        append(root, &sent("login", 401)).unwrap();
        let mut big = sent("report", 200);
        big.response_body = Some("x".repeat(MAX_BODY + 10));
        append(root, &big).unwrap();

        let all = list(root, "", 0);
        assert_eq!(
            all.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["report", "login", "orders"]
        );
        assert!(all[0].response_body.as_ref().unwrap().contains("cut"));
        assert_eq!(list(root, "401", 0)[0].name, "login");
        assert_eq!(list(root, "dev orders", 0).len(), 1);
        assert_eq!(list(root, "", 2).len(), 2);
        assert!(root.join(".pulpo/.gitignore").is_file(), "never in git");

        clear(root).unwrap();
        assert!(list(root, "", 0).is_empty());
        clear(root).unwrap();
    }

    #[test]
    fn keeps_the_last_entries_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for i in 0..(MAX_ENTRIES + MAX_ENTRIES / 5 + 1) {
            append(root, &sent(&format!("r{i}"), 200)).unwrap();
        }
        let all = list(root, "", 0);
        assert_eq!(all.len(), MAX_ENTRIES);
        assert_eq!(all[0].name, format!("r{}", MAX_ENTRIES + MAX_ENTRIES / 5));
    }
}
