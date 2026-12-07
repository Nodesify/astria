//! Local agent-usage log: one JSONL line per MCP tool call, read by
//! `astria usage`. No question text, no network, best-effort writes.

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

/// Append one call to `<project>/.astria/usage.jsonl`. In-memory databases and
/// unreadable directories are ignored: usage must never fail a tool call.
pub fn record(db_path: &str, tool: &str, elapsed_ms: u128, stale: Option<bool>) {
    if db_path == ":memory:" {
        return;
    }
    let Some(directory) = Path::new(db_path).parent() else {
        return;
    };
    if directory.file_name().and_then(|name| name.to_str()) != Some(".astria") {
        return;
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let mut value = json!({"ts": seconds, "tool": tool, "ms": elapsed_ms});
    if let Some(stale) = stale {
        value["stale"] = json!(stale);
    }
    let file = directory.join("usage.jsonl");
    let Ok(mut handle) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    else {
        return;
    };
    let _ = writeln!(handle, "{value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_one_line_per_call() {
        let directory = tempfile::tempdir().unwrap();
        let graph = directory.path().join(".astria");
        std::fs::create_dir_all(&graph).unwrap();
        let db_path = graph.join("db.sqlite").to_string_lossy().to_string();

        record(&db_path, "query_graph", 12, Some(false));
        record(&db_path, "repo_map", 8, None);

        let text = std::fs::read_to_string(graph.join("usage.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["tool"], "query_graph");
        assert_eq!(first["ms"], 12);
        assert_eq!(first["stale"], false);
        let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["tool"], "repo_map");
        assert!(second.get("stale").is_none());
        assert!(first["ts"].as_u64().unwrap() > 1_600_000_000);
    }

    #[test]
    fn ignores_memory_databases_and_foreign_paths() {
        record(":memory:", "query_graph", 1, None);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("db.sqlite");
        record(&path.to_string_lossy(), "query_graph", 1, None);
        let text = std::fs::read_to_string(directory.path().join("usage.jsonl"));
        assert!(text.is_err());
    }
}
