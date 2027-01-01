//! Local agent-usage log: one JSONL line per MCP tool call, read by
//! `astria usage`. No question text, no network, best-effort writes.

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// Persist only explicitly supplied attribution and numeric observations.
/// Neither the client's metadata nor graph contents belong in the log.
pub fn record_call(db_path: &str, params: &Value, elapsed_ms: u128, result: &Value) {
    let tool = params["name"].as_str().unwrap_or_default();
    let trigger = params["_meta"]["io.nodesify.astria/trigger"]
        .as_str()
        .filter(|value| matches!(*value, "required" | "automatic" | "voluntary"))
        .unwrap_or("unknown");
    let content = &result["structuredContent"];
    let freshness = &content["freshness"];
    let mut fields = json!({"trigger": trigger, "failed": result["isError"] == true});
    fields["client"] = json!("mcp");
    fields["queryFeatures"] = json!(*crate::QUERY_FEATURES);
    fields["serverVersion"] = json!(crate::SERVER_VERSION.as_str());
    fields["extractionRules"] = json!(astria_core::EXTRACTION_HASH_VERSION);
    if let Some(tokens) = content["renderedTokens"].as_u64() {
        fields["renderedTokens"] = json!(tokens);
        fields["truncated"] = json!(
            content["nextCursor"].is_number()
                || result["content"][0]["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("map truncated:"))
        );
        fields["expanded"] = json!(
            params["arguments"]["cursor"].as_u64().unwrap_or(0) > 0
                || (params["arguments"]["context"] == true
                    && params["arguments"]["view"].is_null())
                || matches!(
                    params["arguments"]["view"].as_str(),
                    Some("signature" | "source")
                )
        );
        for key in [
            "rankingMilliseconds",
            "renderMilliseconds",
            "suppressedLines",
        ] {
            if let Some(n) = content[key].as_u64() {
                fields[key] = json!(n);
            }
        }
    }
    if let Ok(bytes) = serde_json::to_vec(result) {
        fields["responseBytes"] = json!(bytes.len());
    }
    // Optional client accounting is kept separate from rendered BPE counts.
    for key in ["inputTokens", "cachedInputTokens"] {
        if let Some(n) = params["_meta"][format!("io.nodesify.astria/{key}")].as_u64() {
            fields[key] = json!(n);
        }
    }
    match freshness["status"].as_str() {
        Some("fresh") => fields["stale"] = json!(false),
        Some("stale" | "incomplete") => fields["stale"] = json!(true),
        _ => {}
    }
    if tool == "query_graph" {
        if let (Some(phase), Some(elapsed), Some(check)) = (
            freshness["checkPhase"].as_str(),
            content["elapsedMilliseconds"].as_u64(),
            freshness["checkMilliseconds"].as_u64(),
        ) {
            fields["phase"] = json!(phase);
            fields["queryMs"] = json!(elapsed);
            fields["checkMs"] = json!(check);
            for (key, field) in [
                ("manifestMilliseconds", "manifestMs"),
                ("discoveryMilliseconds", "discoveryMs"),
                ("readHashMilliseconds", "readHashMs"),
                ("artifactMilliseconds", "artifactMs"),
            ] {
                if let Some(ms) = freshness[key].as_u64() {
                    fields[field] = json!(ms);
                }
            }
        }
    }
    record(db_path, tool, elapsed_ms, fields);
}

/// Append one call to `<project>/.astria/usage.jsonl`. In-memory databases and
/// unreadable directories are ignored: usage must never fail a tool call.
fn record(db_path: &str, tool: &str, elapsed_ms: u128, mut value: Value) {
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
    value["ts"] = json!(seconds);
    value["tool"] = json!(tool);
    value["ms"] = json!(elapsed_ms);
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

        record(&db_path, "query_graph", 12, json!({"stale": false}));
        record(&db_path, "repo_map", 8, json!({}));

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
        record(":memory:", "query_graph", 1, json!({}));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("db.sqlite");
        record(&path.to_string_lossy(), "query_graph", 1, json!({}));
        let text = std::fs::read_to_string(directory.path().join("usage.jsonl"));
        assert!(text.is_err());
    }
}
