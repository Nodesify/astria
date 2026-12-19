---
name: astria
description: Turn any directory into a queryable knowledge graph of a codebase - hub files, communities, blast radius, and natural-language questions like "how does authentication work". Use before exploring an unfamiliar repo, tracing how modules connect, or assessing what breaks if a symbol changes. Self-contained - detects whether the astria CLI is installed and guides a one-command install when it isn't; reading an existing graph needs no install at all.
license: MIT
metadata:
  author: Nodesify
  version: "1.0.0"
  homepage: https://nodesify.github.io/astria
---

# astria: query the codebase as a knowledge graph

astria turns a folder of source code into a queryable graph stored in `.astria/` - deterministic AST extraction via tree-sitter, PageRank hub ranking, community detection, and a plain-language report. Document bodies (markdown, transcripts) are chunked and searchable alongside code. Questions that cost grep-and-read sessions ("where does auth live?", "what breaks if I change this?") become one graph query that answers within the token budget you set (default 2,000, `--budget`).

Scope: this skill teaches the core graph-first surface (`run`, `update`, `query`, `map`, `explain`, `path`, `affected`, `risk`, `status`, `setup`) and intentionally not every current flag and export. For the full surface, install the packaged skill (`astria install`) or see the [CLI reference](https://nodesify.github.io/astria/docs/reference/cli).

## Step 0 - Check the environment (do this first)

Run the CLI check via your shell:

```bash
astria --version
```

Then branch on the result:

**A. Command found** - astria is installed. Continue to the workflow below.

**B. Command not found, but `.astria/` exists** - the graph is still usable in read-only mode with no install: `.astria/graph_report.md` is a self-contained report (hub nodes, communities, surprising connections), and if `.astria/wiki/` exists it is a plain-markdown wiki you can navigate by reading files. Answer from those files directly and say the graph may be stale; offer the install below if the user wants queries.

**C. Command not found and no `.astria/`** - tell the user astria isn't installed in this environment and offer the install. Ask before installing - do not install unprompted:

> astria isn't installed here. Install it with `npm install -g @nodesify/astria` (prebuilt binaries, no Rust toolchain, needs Node >= 22)? After that I can build the graph and answer graph questions.

If the user declines, stop cleanly and leave the command for later. Do not fake graph answers by guessing from file reads - say the graph is unavailable instead.

## The graph-first workflow (when installed)

If `.astria/` exists in the project, prefer the graph over grep/glob for architecture questions. The graph tells you *which* files matter (hubs, blast radius, cross-module paths) and every answer carries `file:line` anchors - then read those files directly for exact logic.

| User asks | Command |
|-----------|---------|
| What might my staged diff affect? | `astria risk --staged` (no graph setup required) |
| Where is X implemented? | `astria query "X"` |
| How does X connect to Y? | `astria path "X" "Y"` |
| What breaks if X changes? | `astria affected "X"` |
| What does X do? | `astria explain "X"` |
| Architecture overview? | Read `.astria/graph_report.md` (or `.astria/wiki/index.md`) |
| Best first orientation | `astria map` |

Keep native search for what the graph can't see: predicate-level bugs, exact-string audits, and cold discovery when no symbol name is known yet.

If an `astria` MCP server is connected (registered by `astria install` for most coding tools — claude, cursor, gemini, zcode, vscode, codex, trae, kiro, windsurf, opencode, and the Copilot coding agent)), prefer its native tools - `repo_map`, `query_graph`, `explain`, `get_neighbors`, `shortest_path`, `affected`, `god_nodes`, `list_communities`, `graph_stats`, `health` - over shell commands.

**Bypass check (hub/bridge questions only).** A hub question's neighbour listing (`astria explain`, `astria god-nodes`) only shows code that already has an edge to the hub - it cannot show code that does the hub's job without ever calling it. When answering why a node bridges communities or has unusually many edges: pick one or two literal, distinctive things the hub does (a hard-coded constant it wraps, a specific string it returns, the exact computation in its body), then grep the corpus for that literal text in files with no edge to the hub in the traversed subgraph. Report hits separately, labelled "Bypasses" - each is a file that reimplements the hub instead of using it. Also check whether the hub's community label names its heaviest consumer rather than the hub itself (a shared utility is often clustered into its biggest user's community); if so, say so plainly instead of letting the label stand.

## Build or refresh the graph

```bash
astria run .       # full build, creates .astria/ (db.sqlite, graph.json, graph_report.md)
astria update .    # incremental refresh after code changes
```

If the project has no `.astria/` yet, run `astria run .` first (ask the user if the repo is large). Supported file types come from the extractor language registry; `astria status --stats` reports what was detected for this project, and the published language-support reference lists names, extensions and AST coverage.

After editing, check `astria status`. If stale and idle, run `astria update .` using the saved policy. `astria hook install` automates this as post-commit/post-merge git hooks; semantic enrichment backends accept `--judge jev` for a calibrated second opinion on the generated graph.

## Command quick reference

- `astria query "<question>"` - BFS traversal from matching nodes (`--dfs`, `--depth`, `--budget`, `--directed`, `--detail high` for `EXTRACTED`-facts-only). Add `--seed <symbol>` (repeatable) to anchor the traversal at known symbols: unresolved seeds are reported and all-unresolved returns an explicit miss, never a keyword fallback
- `astria map` - PageRank-ranked repo map with each file's top symbols; best first command on an unfamiliar repo
- `astria explain <node>` - node details with all connections and `file:line` anchors
- `astria path <A> <B>` - shortest path; add `--directed` for call direction
- `astria affected <node>` - blast radius (reverse reachability over calls/imports/uses)
- `astria status --stats` / `astria status` - graph health and staleness
- `astria export wiki --graph .` - markdown wiki any agent can read without the CLI

## Troubleshooting

- **Empty graph (0 nodes)** - run `astria run .`; check the directory has supported file types
- **Query finds nothing** - use broader/partial terms ("auth" not "authenticateUserWithOAuth"); verify with `astria status --stats`
- **Answers look stale** - run `astria update .`, or `astria run .` for a full rebuild

## Links

- Docs: https://nodesify.github.io/astria
- Repo: https://github.com/Nodesify/astria
- npm: `@nodesify/astria`
