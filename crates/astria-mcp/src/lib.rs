// astria-mcp: MCP (Model Context Protocol) stdio server exposing the
// knowledge graph to AI agents.
//
// Implements the MCP stdio transport (newline-delimited JSON-RPC 2.0)
// directly — no async runtime — so it can run inside the napi cdylib that
// npm distributes (`astria mcp`).

use rusqlite::Connection;
use serde_json::{json, Value};

use astria_core::Result;
pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "astria";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Default output token budget for query_graph and repo_map. One value shared
/// by the MCP schema, the MCP handler fallbacks, and the CLI defaults
/// (packages/astria-cli/src/defaults.ts must match).
pub const DEFAULT_QUERY_BUDGET: u64 = 2000;

mod freshness;
mod http;
mod query_schema;
mod usage;
pub use http::{serve_http, HttpServerConfig};

fn tools() -> Value {
    let mut definitions = json!([
        {"name": "query_graph", "description": "Answer code-locating questions (where/how/what-breaks) with a ranked subgraph: NODE records carry id + src=file:line anchors, EDGE records carry provenance (EXTRACTED/RESOLVED/INFERRED). Prefer over grep for architecture and cross-module questions. An explicit \"No confident match\" means the question's vocabulary is absent from the graph — rephrase toward symbol names or file paths. The header discloses graph age and any files changed since the build.",
         "inputSchema": {"type": "object", "properties": {
            "question": {"type": "string"},
            "mode": {"type": "string", "enum": ["bfs", "dfs"], "default": "bfs"},
            "depth": {"type": "integer", "default": 2},
            "budget": {"type": "integer", "default": DEFAULT_QUERY_BUDGET},
            "directed": {"type": "boolean", "default": false,
                "description": "Follow edges only in their stored direction (caller -> callee, importer -> module) instead of both ways."},
            "detail": {"type": "string", "enum": ["all", "high"], "default": "all",
                "description": "'high' keeps only EXTRACTED/DECLARED facts, dropping inferred and semantic edges."},
            "cursor": {"type": "integer", "default": 0,
                "description": "Continuation token from a previous truncated result: fetches the next slice of ranked nodes."},
            "seeds": {"type": "array", "items": {"type": "string"}, "maxItems": 16,
                "description": "Explicit seed nodes (id, label, or source path): the traversal starts from these instead of keyword ranking. Unresolved seeds are reported in the result; when every seed is unresolved the query returns an explicit miss rather than falling back to keywords."}},
            "required": ["question"]}},
        {"name": "repo_map", "description": "Aider-style repo map: files ranked by PageRank over the reference graph with top symbols per file. One budgeted blob to orient on a codebase.",
         "inputSchema": {"type": "object", "properties": {
            "budget": {"type": "integer", "default": DEFAULT_QUERY_BUDGET},
            "detail": {"type": "string", "enum": ["all", "high"], "default": "all"}}}},
        {"name": "explain", "description": "Explain a node: metadata plus its strongest 20 connections with real edge direction (--> it calls/imports the neighbor, <-- the neighbor points back) and evidence tier per connection.",
         "inputSchema": {"type": "object", "properties": {"node": {"type": "string"}}, "required": ["node"]}},
        {"name": "get_neighbors", "description": "List a node's neighbors, optionally filtered by relation.",
         "inputSchema": {"type": "object", "properties": {
            "node": {"type": "string"}, "relation": {"type": "string"}}, "required": ["node"]}},
        {"name": "shortest_path", "description": "Shortest path between two nodes, with relations per hop.",
         "inputSchema": {"type": "object", "properties": {
            "source": {"type": "string"}, "target": {"type": "string"},
            "directed": {"type": "boolean", "default": false,
                "description": "Follow edges only in their stored direction."},
            "detail": {"type": "string", "enum": ["all", "high"], "default": "all"}},
            "required": ["source", "target"]}},
        {"name": "affected", "description": "Find indexed consumers within depth and relation limits. Check source freshness and evidence before editing. An empty result cannot rule out runtime callers.",
         "inputSchema": {"type": "object", "properties": {
            "node": {"type": "string"}, "depth": {"type": "integer", "default": 2},
            "relation": {"type": "string"}}, "required": ["node"]}},
        {"name": "god_nodes", "description": "The highest-degree nodes — what everything connects through.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_communities", "description": "All communities with labels, sizes, and cohesion. Labels are LLM-thematic when a semantic backend ran with --label-communities, else deterministic thematic/hub terms.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "graph_stats", "description": "Node/edge/community/file counts for the graph. The `embeddings:` suffix says whether this binary supports local embeddings (`--embed`) — it is compiled out on release platforms without ONNX Runtime binaries (x86_64-apple-darwin).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "health", "description": "Code-health report: unreachable-symbol candidates, circular file dependencies, hub concentration, graph staleness — one heuristic score (0-100).",
         "inputSchema": {"type": "object", "properties": {}}}
    ]);
    definitions[0]["outputSchema"] = query_schema::output_schema();
    for tool in definitions.as_array_mut().unwrap() {
        let schema = &mut tool["inputSchema"];
        schema["additionalProperties"] = json!(false);
        if let Some(properties) = schema["properties"].as_object_mut() {
            for (key, value) in properties {
                match key.as_str() {
                    "depth" => {
                        value["minimum"] = json!(0);
                        value["maximum"] = json!(32);
                    }
                    "budget" => {
                        value["minimum"] = json!(1);
                        value["maximum"] = json!(100000);
                    }
                    "cursor" => {
                        value["minimum"] = json!(0);
                        value["maximum"] = json!(i64::MAX);
                    }
                    "question" => {
                        value["minLength"] = json!(1);
                        value["maxLength"] = json!(16384);
                    }
                    _ => {}
                }
            }
        }
    }
    definitions
}

fn text_result(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": false})
}

fn error_result(message: String) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| v.as_bool())
}

fn validate_arguments(name: &str, args: &Value) -> std::result::Result<(), String> {
    let definitions = tools();
    let definition = definitions
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .ok_or_else(|| format!("unknown tool: {name}"))?;
    let schema = &definition["inputSchema"];
    let properties = schema["properties"].as_object().unwrap();
    let arguments = args.as_object().ok_or("arguments must be an object")?;
    if let Some(required) = schema["required"].as_array() {
        for key in required {
            if !arguments.contains_key(key.as_str().unwrap()) {
                return Err(format!("missing required argument: {key}"));
            }
        }
    }
    for (key, value) in arguments {
        let property = properties
            .get(key)
            .ok_or_else(|| format!("unknown argument: {key}"))?;
        let valid = match property["type"].as_str() {
            Some("string") => value
                .as_str()
                .is_some_and(|text| !text.trim().is_empty() && text.len() <= 16384),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.as_u64().is_some_and(|n| {
                n >= property["minimum"].as_u64().unwrap_or(0)
                    && n <= property["maximum"].as_u64().unwrap_or(i64::MAX as u64)
            }),
            // Arrays of bounded, non-empty strings (explicit query seeds).
            Some("array") => {
                let item_type = property["items"]["type"].as_str().unwrap_or("string");
                let max_items = property["maxItems"].as_u64().unwrap_or(16) as usize;
                value.as_array().is_some_and(|items| {
                    items.len() <= max_items
                        && items.iter().all(|item| match item_type {
                            "string" => item
                                .as_str()
                                .is_some_and(|text| !text.trim().is_empty() && text.len() <= 16384),
                            _ => false,
                        })
                })
            }
            _ => false,
        };
        if !valid {
            return Err(format!(
                "invalid argument {key}: expected {} within its declared bounds",
                property["type"]
            ));
        }
        if let Some(values) = property["enum"].as_array() {
            if !values.contains(value) {
                return Err(format!(
                    "invalid argument {key}: expected one of {values:?}"
                ));
            }
        }
    }
    Ok(())
}

/// Fidelity tier: "high" keeps only EXTRACTED/DECLARED facts (strength
/// >= 0.9); anything else keeps all facts.
fn min_strength_for(detail: &Option<String>) -> f64 {
    match detail.as_deref().map(|s| s.to_lowercase()).as_deref() {
        Some("high") => 0.9,
        _ => 0.0,
    }
}

/// Community id -> hub label, for human/agent-readable output.
fn community_label_map(db: &Connection) -> std::collections::HashMap<i64, String> {
    let mut stmt = match db.prepare("SELECT id, label FROM communities") {
        Ok(s) => s,
        Err(_) => return Default::default(),
    };
    stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

fn call_tool(db: &Connection, db_path: &str, name: &str, args: &Value) -> Value {
    if let Err(error) = validate_arguments(name, args) {
        return error_result(error);
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match name {
        "query_graph" => {
            let question = str_arg(args, "question").unwrap_or_default();
            let mode = str_arg(args, "mode").unwrap_or_else(|| "bfs".into());
            let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(2) as u32;
            let budget = args
                .get("budget")
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_QUERY_BUDGET) as usize;
            let directed = bool_arg(args, "directed").unwrap_or(false);
            let detail = str_arg(args, "detail");
            let cursor = args.get("cursor").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let seeds: Vec<String> = args
                .get("seeds")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let started = std::time::Instant::now();
            astria_query::query_graph_with_metadata(
                db,
                db_path,
                &question,
                &mode,
                depth as usize,
                budget as i64,
                directed,
                min_strength_for(&detail),
                cursor,
                min_strength_for(&detail) >= 0.9,
                &seeds,
            )
            .map(|response| {
                if let Some(value) = &response.freshness {
                    freshness::remember(db_path, started, value);
                }
                json!({
                    "content": [{"type": "text", "text": response.text}],
                    "structuredContent": response, "isError": false
                })
            })
        }
        "repo_map" => {
            let budget = args
                .get("budget")
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_QUERY_BUDGET) as i64;
            let detail = str_arg(args, "detail");
            let _snapshot = db
                .is_autocommit()
                .then(|| db.unchecked_transaction())
                .transpose()?;
            astria_query::repo_map(db, db_path, budget, min_strength_for(&detail)).map(
                |(text, files)| {
                    // repo_map is the first call in a session, so it is where
                    // an agent should learn that the working tree moved on.
                    let freshness = freshness::for_db(db, db_path);
                    let mut out = String::new();
                    if let Some(value) = &freshness {
                        out.push_str(&value.header());
                    }
                    out.push_str(&text);
                    out.push_str(&format!("\n\n({files} files shown)"));
                    let mut result = json!({
                        "content": [{"type": "text", "text": out}],
                        "isError": false
                    });
                    if let Some(value) = freshness {
                        result["structuredContent"] = json!({"freshness": value.json()});
                    }
                    result
                },
            )
        }
        "explain" => {
            let node = str_arg(args, "node").unwrap_or_default();
            astria_query::explain_with_neighbors(db, db_path, &node).map(|r| {
                let r = match r {
                    Some(r) => r,
                    None => return error_result(format!("node not found: {node}")),
                };
                let mut out = format!(
                    "{} (id: {}, file: {})\n\nConnections ({}):\n",
                    r.label, r.id, r.source_file, r.neighbor_count
                );
                for n in &r.neighbors {
                    // Direction is the stored edge's, not display order:
                    // `--calls [RESOLVED]--> X` means this node calls X;
                    // `<-calls [RESOLVED]-- X` means X calls this node.
                    let score = n
                        .confidence_score
                        .map(|s| format!(":{s:.2}"))
                        .unwrap_or_default();
                    let line = if n.outgoing {
                        format!(
                            "  --{} [{}{}]--> {} ({})\n",
                            n.relation, n.confidence, score, n.neighbor_label, n.neighbor_file
                        )
                    } else {
                        format!(
                            "  <-{} [{}]-- {} ({})\n",
                            n.relation, n.confidence, n.neighbor_label, n.neighbor_file
                        )
                    };
                    out.push_str(&line);
                }
                text_result(out)
            })
        }
        "get_neighbors" => {
            let node = str_arg(args, "node").unwrap_or_default();
            let relation = str_arg(args, "relation");
            astria_query::explain_filtered(db, db_path, &node, relation.as_deref()).map(|r| {
                let r = match r {
                    Some(r) => r,
                    None => return error_result(format!("node not found: {node}")),
                };
                let mut out = String::new();
                for n in &r.neighbors {
                    // `->` the node points at the neighbor; `<-` the
                    // neighbor points at the node.
                    let arrow = if n.outgoing { "->" } else { "<-" };
                    out.push_str(&format!(
                        "{} {} [{}{}] ({})\n",
                        n.neighbor_label,
                        arrow,
                        n.relation,
                        n.confidence_score
                            .map(|s| format!(":{s:.2}"))
                            .unwrap_or_default(),
                        n.neighbor_file
                    ));
                }
                if out.is_empty() {
                    out.push_str("(no matching neighbors)");
                } else if r.neighbor_count > r.neighbors.len() {
                    out.push_str(&format!(
                        "Showing {} of {} connections.",
                        r.neighbors.len(),
                        r.neighbor_count
                    ));
                }
                text_result(out)
            })
        }
        "shortest_path" => {
            let source = str_arg(args, "source").unwrap_or_default();
            let target = str_arg(args, "target").unwrap_or_default();
            let directed = bool_arg(args, "directed").unwrap_or(false);
            let detail = str_arg(args, "detail");
            astria_query::find_shortest_path(
                db,
                db_path,
                &source,
                &target,
                directed,
                min_strength_for(&detail),
            )
            .map(|(found, hops, text)| {
                text_result(format!("{text}\n\n(found: {found}, hops: {hops})"))
            })
        }
        "affected" => {
            let node = str_arg(args, "node").unwrap_or_default();
            let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(2) as u32;
            let relation = str_arg(args, "relation");
            let _snapshot = db
                .is_autocommit()
                .then(|| db.unchecked_transaction())
                .transpose()?;
            astria_analyze::affected::affected(db, &node, depth, relation.as_deref()).map(|r| {
                // Stored paths are absolute; show them relative to the
                // project root so lines stay short.
                let root = std::path::Path::new(db_path)
                    .parent()
                    .and_then(|p| p.parent())
                    .map(|p| p.to_string_lossy().replace('\\', "/"));
                let rel = |path: &str| -> String {
                    match &root {
                        Some(r) => astria_paths::relative_display(path, r),
                        None => path.to_string(),
                    }
                };
                let check = freshness::for_db(db, db_path);
                let mut out = check.as_ref().map(|v| v.header()).unwrap_or_else(||
                    "# source freshness: unknown (no local source check). Verify the current source.\n".into());
                let scope = format!("within depth {depth} via {}", relation.as_deref().unwrap_or("all impact relations"));
                let seed_file = rel(&r.seed_file);
                let line = r.seed_line.map(|n| format!(":{n}")).unwrap_or_default();
                let location = if seed_file.is_empty() { String::new() } else { format!(" at {seed_file}{line}") };
                out.push_str(&format!("Target: {}{location} [{}]\n", r.seed_label, r.seed));
                if !r.seed_defined {
                    out.push_str("No source definition found. This target is a reference only.\n");
                }
                if r.total == 0 {
                    out.push_str(&format!("No indexed references found for \"{}\" {scope}. Runtime dependencies may be missing.\n", r.seed_label));
                } else {
                    out.push_str(&format!("Blast radius of {} ({}, {} hits {scope}):\n", r.seed_label, r.seed, r.total));
                }
                if r.hits.iter().any(|h| h.provenance == "INFERRED") {
                    out.push_str("(INFERRED marks a possible connection. Verify the caller and dispatch path in source.)\n");
                }
                let mut last_depth = 0;
                for h in &r.hits {
                    if h.depth != last_depth {
                        last_depth = h.depth;
                        out.push_str(&format!("\ndepth {}:\n", h.depth));
                    }
                    let provenance = if h.provenance == "EXTRACTED" {
                        String::new()
                    } else {
                        format!(" {}", h.provenance)
                    };
                    out.push_str(&format!(
                        "  {} [id={}] ({}{}) via {}\n",
                        h.label,
                        h.id,
                        h.relation,
                        provenance,
                        if h.via_lines.is_empty() {
                            rel(&h.via_file)
                        } else {
                            let file = rel(&h.via_file);
                            h.via_lines.iter().map(|line| format!("{file}:{line}")).collect::<Vec<_>>().join(", ")
                        }
                    ));
                }
                let mut result = text_result(out);
                result["structuredContent"] = json!({
                    "seed": r.seed, "seedLabel": r.seed_label, "seedFile": seed_file, "seedLine": r.seed_line, "seedDefined": r.seed_defined, "total": r.total,
                    "depth": depth, "relation": relation,
                    "freshness": check.map(|v| v.json()).unwrap_or_else(|| json!({"status": "unknown", "checkMode": "unavailable"})),
                    "hits": r.hits.iter().map(|h| json!({
                        "id": h.id, "label": h.label, "depth": h.depth, "relation": h.relation,
                        "provenance": h.provenance, "viaFile": rel(&h.via_file), "viaLines": h.via_lines
                    })).collect::<Vec<_>>()
                });
                result
            })
        }
        "god_nodes" => astria_analyze::analyze(db).map(|a| {
            let community_labels = community_label_map(db);
            let mut out = String::from("Top hubs:\n");
            for n in &a.god_nodes {
                // Print the community's hub label, never the raw Option number.
                let comm = match n.community {
                    Some(c) => community_labels
                        .get(&(c as i64))
                        .cloned()
                        .unwrap_or_else(|| c.to_string()),
                    None => "-".to_string(),
                };
                out.push_str(&format!(
                    "  {} (degree {}, community {})\n",
                    n.label, n.degree, comm
                ));
            }
            text_result(out)
        }),
        "list_communities" => {
            let mut stmt = db.prepare(
                "SELECT id, label, summary, label_source, cohesion, size
                 FROM communities ORDER BY size DESC",
            )?;
            #[allow(clippy::type_complexity)]
            let rows: Vec<(i64, String, Option<String>, String, Option<f64>, i64)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect::<std::result::Result<_, _>>()?;
            let modularity: Option<f64> = db
                .query_row(
                    "SELECT CAST(value AS REAL) FROM _meta WHERE key = 'last_modularity'",
                    [],
                    |r| r.get(0),
                )
                .ok();
            let modularity_txt = modularity
                .map(|q| format!(" (modularity {q:.3})"))
                .unwrap_or_default();
            let llm_named = rows
                .iter()
                .filter(|(_, _, _, source, _, _)| source.as_str() == "llm")
                .count();
            let mut out = format!("{} communities{modularity_txt}:\n", rows.len());
            for (id, label, summary, source, cohesion, size) in rows {
                // Provenance matters: an LLM label is a summary of the code,
                // a hub label is a fact about it.
                let source_tag = if source == "llm" { "" } else { " [hub]" };
                let summary_txt = summary.map(|s| format!(" — {s}")).unwrap_or_default();
                out.push_str(&format!(
                    "  [{id}] {label}{source_tag} - {size} nodes, cohesion {}{summary_txt}\n",
                    cohesion
                        .map(|c| format!("{c:.2}"))
                        .unwrap_or_else(|| "-".into())
                ));
            }
            if llm_named > 0 {
                out.push_str(&format!(
                    "\n{llm_named} communities carry LLM thematic labels (astria run --label-communities)."
                ));
            }
            Ok(text_result(out))
        }
        "graph_stats" => {
            let nodes: i64 = db
                .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))
                .unwrap_or(0);
            let edges: i64 = db
                .query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))
                .unwrap_or(0);
            let communities: i64 = db
                .query_row("SELECT COUNT(*) FROM communities", [], |r| r.get(0))
                .unwrap_or(0);
            let files: i64 = db
                .query_row("SELECT COUNT(*) FROM file_manifest", [], |r| r.get(0))
                .unwrap_or(0);
            let modularity: Option<f64> = db
                .query_row(
                    "SELECT CAST(value AS REAL) FROM _meta WHERE key = 'last_modularity'",
                    [],
                    |r| r.get(0),
                )
                .ok();
            let modularity_txt = modularity
                .map(|q| format!(", modularity: {q:.3}"))
                .unwrap_or_default();
            let embed_txt = if cfg!(feature = "embed") {
                ", embeddings: available"
            } else {
                ", embeddings: not supported in this build"
            };
            // Extraction completeness disclosure: an agent reading "0
            // relationships" must be able to tell missing edges from
            // partially-understood files.
            let extraction_txt: String = {
                let rows: Vec<String> = db
                    .prepare(
                        "SELECT COALESCE(extraction_status, 'unknown'), COUNT(*)
                         FROM file_manifest GROUP BY 1 ORDER BY COUNT(*) DESC",
                    )
                    .and_then(|mut stmt| {
                        stmt.query_map([], |r| {
                            Ok(format!(
                                "{} {}",
                                r.get::<_, String>(0)?,
                                r.get::<_, i64>(1)?
                            ))
                        })
                        .map(|rows| rows.filter_map(|r| r.ok()).collect())
                    })
                    .unwrap_or_default();
                if rows.is_empty() {
                    String::new()
                } else {
                    format!(", extraction: {}", rows.join(", "))
                }
            };
            Ok(text_result(format!(
                "nodes: {nodes}, edges: {edges}, communities: {communities}, files tracked: {files}{modularity_txt}{embed_txt}{extraction_txt}"
            )))
        }
        "health" => astria_analyze::health::health(db).map(|report| {
            // Stored paths are absolute; show them relative to the project
            // root so lines stay short.
            let root = std::path::Path::new(db_path)
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"));
            text_result(astria_analyze::health::render(&report, root.as_deref()))
        }),
        other => Ok(error_result(format!("unknown tool: {other}"))),
    }));

    match result {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => error_result(e.to_string()),
        Err(_) => error_result("internal error while executing tool".into()),
    }
}

/// Handle one JSON-RPC message against one graph. Shared by the stdio loop
/// and the HTTP transport (http.rs); `pub(crate)` so both transports reach it.
pub(crate) fn handle_message(db: &Connection, db_path: &str, msg: &Value) -> Option<Value> {
    // Notifications (no id) get no response
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));

    let response = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            "instructions": "This server exposes a prebuilt knowledge graph of a codebase. Prefer these tools over grepping or browsing files: call repo_map first to orient, query_graph for natural-language questions about architecture or behavior, explain or get_neighbors for a specific symbol, shortest_path to trace how two things connect, and affected before changing a node to see the blast radius. If graph_stats reports 0 nodes, the graph has not been built yet — tell the user to run `astria setup` (or `astria run <path>`). After code edits, `astria update <path>` refreshes the graph; `astria setup` installs the agent and git hooks that make that automatic."
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let started = std::time::Instant::now();
            let result = call_tool(db, db_path, name, &args);
            usage::record_call(db_path, &params, started.elapsed().as_millis(), &result);
            return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        other => {
            return Some(json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("method not found: {other}")}
            }));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": response}))
}

/// Run the MCP stdio server loop against the graph at `db_path`.
/// Reads newline-delimited JSON-RPC from stdin, writes responses to stdout.
pub fn serve(db_path: &std::path::Path) -> Result<()> {
    let db = astria_core::open_db(db_path)?;
    let db_path_str = db_path.to_string_lossy().to_string();

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_loop(&db, &db_path_str, &mut stdin.lock(), &mut stdout.lock())
}

/// The transport-independent server loop: one JSON-RPC message per input
/// line, one flushed response line per handled message, empty and malformed
/// lines skipped silently. Split from `serve` so the framing behavior agents
/// depend on (newline termination, no response for notifications/malformed
/// input, stop-at-EOF) is testable without spawning a real process.
fn serve_loop<R: std::io::BufRead, W: std::io::Write>(
    db: &Connection,
    db_path: &str,
    reader: &mut R,
    writer: &mut W,
) -> Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break; // stdin closed
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue, // skip malformed lines
        };
        if let Some(response) = handle_message(db, db_path, &msg) {
            let mut out = serde_json::to_string(&response)?;
            out.push('\n');
            writer.write_all(out.as_bytes())?;
            writer.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(v: Value) -> Value {
        v
    }

    #[test]
    fn initialize_returns_capabilities() {
        let db = astria_core::open_db_in_memory().unwrap();
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                         "params": {"protocolVersion": "2025-06-18"}});
        let resp = handle_message(&db, ":memory:", &msg(req)).unwrap();
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["serverInfo"]["name"], SERVER_NAME);
        assert!(resp["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn initialize_includes_usage_instructions() {
        let db = astria_core::open_db_in_memory().unwrap();
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
        let resp = handle_message(&db, ":memory:", &msg(req)).unwrap();
        let instructions = resp["result"]["instructions"].as_str().unwrap_or("");
        assert!(
            instructions.contains("repo_map") && instructions.contains("query_graph"),
            "instructions should steer agents to the graph tools, got: {instructions}"
        );
        assert!(
            instructions.contains("astria setup"),
            "instructions should tell agents how to set up a missing graph, got: {instructions}"
        );
    }

    #[test]
    fn notifications_get_no_response() {
        let db = astria_core::open_db_in_memory().unwrap();
        let req = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(handle_message(&db, ":memory:", &msg(req)).is_none());
    }

    #[test]
    fn tools_list_has_all_tools() {
        let db = astria_core::open_db_in_memory().unwrap();
        let req = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let resp = handle_message(&db, ":memory:", &msg(req)).unwrap();
        let names: Vec<&str> = resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for expected in [
            "query_graph",
            "repo_map",
            "explain",
            "get_neighbors",
            "shortest_path",
            "affected",
            "god_nodes",
            "list_communities",
            "graph_stats",
            "health",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
    }

    #[test]
    fn unknown_method_is_jsonrpc_error() {
        let db = astria_core::open_db_in_memory().unwrap();
        let req = json!({"jsonrpc": "2.0", "id": 3, "method": "no/such/method"});
        let resp = handle_message(&db, ":memory:", &msg(req)).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn graph_stats_tool_works() {
        let db = astria_core::open_db_in_memory().unwrap();
        db.execute(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('a', 'A', 'code', 'f.rs')",
            [],
        )
        .unwrap();
        let args = json!({});
        let result = call_tool(&db, ":memory:", "graph_stats", &args);
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("nodes: 1"));
        // The embed disclosure must always be present; its value follows the
        // feature flag, so the assertion holds under default and --no-default-
        // features builds alike.
        let expected_embed = if cfg!(feature = "embed") {
            "embeddings: available"
        } else {
            "embeddings: not supported in this build"
        };
        assert!(
            text.contains(expected_embed),
            "graph_stats should disclose embed capability, got: {text}"
        );
    }

    #[test]
    fn unknown_tool_is_tool_error() {
        let db = astria_core::open_db_in_memory().unwrap();
        let result = call_tool(&db, ":memory:", "bogus", &json!({}));
        assert_eq!(result["isError"], true);
    }

    #[test]
    fn query_graph_accepts_string_seeds_and_rejects_bad_ones() {
        let db = astria_core::open_db_in_memory().unwrap();
        db.execute(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('a', 'A', 'code', 'f.rs')",
            [],
        )
        .unwrap();
        // Valid seeds reach the query and are reported back when unresolved.
        let result = call_tool(
            &db,
            ":memory:",
            "query_graph",
            &json!({"question": "anything", "seeds": ["missing_node"]}),
        );
        assert_eq!(result["isError"], false);
        let unresolved = result["structuredContent"]["unresolvedSeeds"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            unresolved,
            vec![json!("missing_node")],
            "unresolved seeds must surface in structuredContent"
        );

        // Non-string items and non-array values are rejected by validation.
        for bad in [
            json!({"question": "q", "seeds": ["ok", 5]}),
            json!({"question": "q", "seeds": "not-an-array"}),
            json!({"question": "q", "seeds": [""]}),
        ] {
            let result = call_tool(&db, ":memory:", "query_graph", &bad);
            assert_eq!(
                result["isError"], true,
                "seeds {:?} should fail validation",
                bad["seeds"]
            );
        }
    }

    #[test]
    fn serve_loop_speaks_jsonrpc_over_lines() {
        // Drives the real loop — not handle_message — so the framing agents
        // rely on is covered: response-per-line, flush per response, silent
        // skip of empty and malformed lines.
        let db = astria_core::open_db_in_memory().unwrap();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n",
            "not json at all\n",
            "\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
        );
        let mut reader = std::io::Cursor::new(input.as_bytes());
        let mut out: Vec<u8> = Vec::new();
        serve_loop(&db, ":memory:", &mut reader, &mut out).unwrap();

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "malformed and empty lines must produce no response, got: {text}"
        );
        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["id"], 1);
        assert_eq!(first["result"]["serverInfo"]["name"], SERVER_NAME);
        let second: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["id"], 2);
        let names: Vec<&str> = second["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"graph_stats"));
        assert!(text.ends_with('\n'), "every response is newline-terminated");
    }

    #[test]
    fn serve_loop_stops_at_eof_without_error() {
        let db = astria_core::open_db_in_memory().unwrap();
        let mut reader = std::io::Cursor::new("\n\n".as_bytes().to_vec());
        let mut out: Vec<u8> = Vec::new();
        serve_loop(&db, ":memory:", &mut reader, &mut out).unwrap();
        assert!(out.is_empty(), "no input lines, no responses");
    }
}
