---
sidebar_position: 2
title: MCP tools reference
description: The ten tools exposed by the astria MCP stdio server, with arguments, defaults, and example calls.
keywords: [mcp, tools, query_graph, repo_map, explain, affected, model context protocol]
---

# MCP tools reference

`astria mcp` runs an MCP stdio server (newline-delimited JSON-RPC 2.0, protocol `2025-06-18`, server name `astria`). Any MCP-capable agent — Claude Code, Codex, Cursor, … — can point at it and query the graph without shelling out to the CLI.

Point your agent's MCP config at it:

```json
{
  "mcpServers": {
    "astria": {
      "command": "astria",
      "args": ["mcp"]
    }
  }
}
```

The server's own instructions tell agents the intended flow: orient with `repo_map` first, ask natural-language questions with `query_graph`, drill into symbols with `explain`/`get_neighbors`, trace connections with `shortest_path`, and check `affected` **before** changing a node.

```mermaid
flowchart LR
  subgraph Orient
    RM["repo_map"]
    GS["graph_stats"]
  end
  subgraph Ask
    QG["query_graph"]
  end
  subgraph Drill
    EX["explain"]
    GN["get_neighbors"]
    SP["shortest_path"]
  end
  subgraph Assess
    AF["affected"]
    GD["god_nodes"]
    LC["list_communities"]
    HE["health"]
  end
  Orient --> Ask --> Drill --> Assess
```

## Tools

### `query_graph`

BFS/DFS traversal of the knowledge graph for a natural-language question. Returns a compact subgraph context.

| Argument | Type | Default | Notes |
|---|---|---|---|
| `question` | string | — | **required** |
| `mode` | `bfs` \| `dfs` | `bfs` | |
| `depth` | integer | `2` | Maximum traversal depth |
| `budget` | integer | `2000` | Maximum query text tokens (`o200k_base`), including header and continuation metadata; excludes the MCP JSON envelope |
| `directed` | boolean | `false` | Follow edges only in stored direction (caller → callee, importer → module) |
| `detail` | `all` \| `high` | `all` | `high` keeps only `EXTRACTED`/`DECLARED` facts (a provenance-class filter, not a numeric threshold; inferred, semantic and learned edges are dropped) and prefers file-level nodes when ranking at equal relevance |
| `cursor` | integer | `0` | Continuation token from a previous truncated result |
| `seeds` | string[] | `[]` | Explicit node IDs, labels, symbol names, or unique source paths; ambiguous names report candidates instead of selecting one |

Structured results include `ambiguousSeeds` with candidate IDs and locations and `unresolvedSeeds` for missing names. Choose an exact candidate ID and query again to disambiguate. If no explicit seed resolves, the server returns an explicit miss; it does not substitute keyword seeds. The rendered text is budgeted, while structured candidate lists remain complete.

CLI and MCP use the same query engine, including optional embedding recall when compiled with the `embed` feature and both node embeddings and a cached model are available. Queries never download a model. Each operation reloads a consistent SQLite graph snapshot, so long-running MCP sessions see subsequent database updates.

Undirected traversal can cross an edge backwards, but returned arrows always retain the stored source and target and the exact relationship traversed.

Truncated results report the next cursor value — re-run with `cursor` set to fetch the next slice of node and edge records. CLI and MCP use the same budgeted query text: `query_graph` returns it verbatim (`repo_map` and `shortest_path` append a short summary line after their text).

Every local `query_graph` call checks current discovery and content hashes. Compare `elapsedMilliseconds` with `freshness.checkMilliseconds` for the same response. The local [usage report](./cli) separates first, repeated and post-edit scans. A client that knows the trigger may set `params._meta["io.nodesify.astria/trigger"]` on a tool call to `voluntary`, `required` or `automatic`. Missing or unrecognized labels count as `unknown`. Keep this metadata outside `arguments`.

### `repo_map`

Aider-style repo map: files ranked by PageRank over the reference graph, with top symbols per file. One budgeted blob to orient on a codebase.

| Argument | Type | Default | Notes |
|---|---|---|---|
| `budget` | integer | `2000` | Response-token budget; complete records are retained using the response tokenizer |
| `detail` | `all` \| `high` | `all` | |

### `explain`

Explain a node: its metadata and up to 20 neighbors with relations, confidence, and direction — `-->` the node calls/imports the neighbor, `<--` the neighbor points back at the node. Errors with `node not found` for unknown labels.

| Argument | Type | Notes |
|---|---|---|
| `node` | string | **required** — node label |

### `get_neighbors`

List a node's neighbors, optionally filtered by relation, each with its edge direction (`->` out, `<-` in). Returns the strongest 20 neighbors; relation filtering applies after that cap, so a filtered listing can show fewer neighbors than exist.

| Argument | Type | Notes |
|---|---|---|
| `node` | string | **required** |
| `relation` | string | exact, case-sensitive relation name, e.g. `calls`, `imports`, `uses` |

### `shortest_path`

Shortest path between two nodes, with the relation of each hop.

| Argument | Type | Default | Notes |
|---|---|---|---|
| `source` | string | — | **required** |
| `target` | string | — | **required** |
| `directed` | boolean | `false` | |
| `detail` | `all` \| `high` | `all` | |

### `affected`

Find indexed consumers by following incoming impact relations (`calls`, `references`, `imports`, `imports_from`, `uses`, `depends_on`, `requires`, `dispatch` and `inherits` where a graph carries them). The `relation` argument accepts only these values. A file or class seed expands to every member nested under it, so callers of a method inside a class are reported too.

Names prefer source definitions over strings and placeholders. `seedDefined: false` indicates a reference without a located definition. For each hit, open `viaFile` at the one-based lines in `viaLines`. An empty array means no line was recorded. A caller is counted once even when the same relationship occurs on several lines.

An ambiguous name returns candidate IDs with locations. Repeat the request with the exact node ID. The response includes the requested depth, relation filter, seed, `seedFile`, `seedLine`, hit count and source freshness in text and `structuredContent`. A zero count covers only this scope. Runtime dependencies can be absent from the graph.

For local graphs, `affected` and `repo_map` share recent source checks. A current check reports `checkMode: "current"`. If the graph generation matches a check less than 15 seconds old, the response gives `checkMode: "recent"`, `ageMilliseconds` and `lastCheck`. Current status is then `unknown`. Run `astria status` to verify. If `versionWarning` reports newer index rules, align your CLI, MCP server and Git hooks first. File counts are unavailable when `sourceChangesKnown` is false. For a stale graph with matching versions, run `astria update .` and repeat the query. Without a local source tree, `affected` reports an unavailable check.

Every hop reports the evidence tier of the edge it was reached through: `RESOLVED` (a call expression extracted from source, name bound to exactly one definition — trustworthy), `EXTRACTED` (directly verified), or `INFERRED` (no source locus, or a name too common to bind — marked with a legend line; treat as weaker evidence when deciding what a change touches).

| Argument | Type | Default | Notes |
|---|---|---|---|
| `node` | string | — | **required** |
| `depth` | integer | `2` | 0–32 hops. Zero follows no edges. |
| `relation` | string | — | Filter to one relation type |

### `god_nodes`

The highest-degree nodes — what everything connects through. No arguments.

### `list_communities`

All communities with labels (hub-based by default; thematic LLM labels when produced by `run --label-communities`), sizes, and cohesion. No arguments.

### `graph_stats`

Node/edge/community/file counts for the graph, plus the graph's modularity when recorded, and an `embeddings:` suffix disclosing whether this binary supports local embeddings (`--embed`) — it is compiled out on platforms without ONNX Runtime binaries (x86_64-apple-darwin). No arguments. If it reports 0 nodes, the graph has not been built yet — run `astria run <path>` first.

### `health`

Code-health report with unreachable-symbol candidates, circular file dependencies, hub concentration, and graph staleness. Returns a heuristic score from 0 to 100. No arguments.

## Example session

```json
{"jsonrpc": "2.0", "id": 1, "method": "tools/call",
 "params": {"name": "query_graph",
            "arguments": {"question": "where does auth live?", "budget": 1500}}}
```

```text
Traversal: BFS depth=2 | Start: [authenticate_user] | 2 nodes found
NODE authenticate_user [id=src_auth_auth::authenticate_user src=src/auth/auth.rs:45 community=3]
NODE AuthMiddleware [id=src_auth_middleware::authmiddleware src=src/auth/middleware.rs:12 community=3]
EDGE AuthMiddleware --calls [EXTRACTED]--> authenticate_user @src/auth/middleware.rs:28
```

The real output shape: a `Traversal:` header line, `NODE` lines carrying `src=file:line` (plus id and community), and `EDGE` lines carrying the provenance class in brackets (with a calibrated score appended when present, e.g. `[SEMANTIC:0.82]`) and `@file:line`. Truncated results end with a `(continuation: re-run with cursor N …)` footer — see [CLI reference → Query flags](./cli#query-flags) for the same output shape from the command line.

## Fidelity tiers

The tools that expose `detail` (`query_graph`, `repo_map`, `shortest_path` — plus the CLI's `query`/`path`/`map`) accept `detail: "high"` to keep only `EXTRACTED`/`DECLARED` facts — a provenance-class filter, not a numeric threshold — and drop everything inferred, including `learned` edges and `similar_to` embeddings. Use it when an answer must be defensible; use the default `all` for recall.
