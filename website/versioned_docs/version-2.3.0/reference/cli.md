---
sidebar_position: 1
title: CLI reference
description: Every astria command and flag — building, querying, exporting, memory, the cross-repo global graph, and assistant integration.
keywords: [cli, commands, flags, reference]
---

# CLI reference

Start with `astria risk --staged` to review changes without a persistent graph.
Use `astria --help-all` for advanced commands and `astria export --help` for
wiki, tree and callflow exports. Refresh requests share a per-repository
queue. Check `astria status` for running or queued updates. Rerun
`astria hook install` to replace previously installed Git workers.

## Common commands

| Task | Command |
| --- | --- |
| [Review a staged change](#graph-health) | `astria risk --staged` |
| [Build a graph](#building-the-graph) | `astria run .` |
| [Refresh after edits](#building-the-graph) | `astria update .` |
| [Find callers or tests](#querying) | `astria callers <symbol>` or `astria tests <symbol>` |
| [Browse a project](../getting-started#open-explorer) | `astria explore [path]` |
| [Configure an agent](#assistant-integration) | `astria setup` |
| [Check an installation](#installation-diagnostics) | `astria doctor` |

Query and read commands use the current directory by default. Use `--graph <path>` to select a project that already has an `.astria/` directory. Commands that write data take their own path arguments. The `add`, `save-result` and `reflect` commands also accept `--graph`.

## Building the graph

```bash
astria run <path>                 # Full pipeline: detect → extract → build → cluster → analyze → report
astria run <path> --wiki          # ...also export a markdown wiki to .astria/wiki
astria run <path> --embed         # ...also compute local embeddings (similar_to edges + semantic query recall)
astria run <path> --backend openai --model gpt-4o-mini  # ...with LLM semantic enrichment (see Semantic enrichment)
astria run <path> --global --as <tag>  # ...also merge this repo into the cross-repo global graph (see Global graph)
astria update <path>              # Reuse cached ASTs, reconcile current corpus; regenerate an existing wiki
astria watch <path> [--debounce 3000] [--max-wait 15000] [--timeout 600]  # Reconcile at startup and after file changes; kill a rebuild that exceeds the timeout (0 disables)
astria cluster-only <path> [--resolution 0.5] [--exclude-hubs]  # Re-cluster + analyze + report without re-extracting
astria merge <pathA> <pathB> <outPath> [--same-repo]  # Merge two graphs (namespaced per repo; --same-repo shares ids and errors on conflicts)
astria diff <pathA> <pathB>       # Compare two graphs
astria merge-driver install       # Union-merge .astria/graph.json on parallel-branch commits (see Team serving & CI)
```

`cluster-only` accepts two clustering controls: `--resolution <r>` (0.0–1.0, default 0.0 = classic label propagation) requires a minimum share of a node's neighbors to agree on the winning community before the node joins it — higher values produce more, smaller communities — and `--exclude-hubs` keeps high-degree hub nodes out of propagation so they cannot glue every community into one (hubs are attached to their strongest community afterwards, so every node still lands in one).

`run` and `update` accept `--backend <claude|openai|gemini|none>`, `--model <name>`, and `--judge <name>` (per-run LLM enrichment without env vars; `--judge jev` layers the TypeSafe judge over the backend), `--no-dedup` (skip near-duplicate semantic entity merging), `--label-communities` (LLM thematic names for changed communities), and `--deep` (per-file concept linking) — the two LLM features require `--backend` and are described in [Semantic enrichment](../guides/semantic-enrichment). `--judge` requires `--backend`. `update` additionally accepts `--embed` (compute/recompute local embeddings, same as `run --embed`), `--quiet` (suppress progress lines and the token benchmark, used by git hooks), and `--if-stale <minutes>` (skip a recent, fresh graph when its recorded Git baseline is current or no HEAD is available). Code definitions retain their identities even when labels match across classes or files.

Backend selection must be explicit through `--backend` or `ASTRIA_LLM_BACKEND`; credentials alone do not activate it. `none` disables enrichment. Cached ASTs avoid reparsing unchanged files, while references are reconciled across the current corpus. Graph facts and the manifest commit together after successful extraction; derived passes rerun after that commit and can be retried on the next update.

The published indexing policy is saved in `.astria/indexing-profile.json` without credentials. Ordinary `update`, watch, hook and ingestion updates reuse its backend, model, endpoint, budget and feature flags. A project with no saved policy defaults to structural indexing during automatic updates. Changing a paid policy requires `--refresh-policy`; selecting a paid replacement also requires `--llm-budget <positive tokens>`. For example, `astria update . --backend openai --model <name> --refresh-policy --llm-budget 50000`. To disable enrichment, use `astria update . --backend none --refresh-policy`. Project writers hold one OS-backed lock across indexing and publication; readers can continue using database snapshots. Artifact writes use unique temporary siblings and atomic replacement, with generation stamps to detect different publications.

Watch installs its listener before startup reconciliation, coalesces changes, and bounds continuous debounce with `--max-wait`. It runs one owned update child at a time, queues another when needed, and stops that child on shutdown.

`update` can explicitly disable saved options with `--no-embed`, `--no-label-communities`, and `--no-deep`, and re-enable merging with `--dedup`. Disabling embeddings removes stored vectors and similarity edges; a cached model does not trigger embedding work when the effective policy disables it. Use `--embed` to enable it again. Paid-option changes follow the refresh/budget rules above.

### Compiler indexes (call precision) {#compiler-indexes}

A `calls` edge the name heuristic cannot place ends at a stub named after the method, so the callers of every same-named `area()` share one target. `astria scip` registers a compiler index that the next build uses to bind those calls to the definitions the compiler names:

```bash
astria scip <path>                  # Index a Cargo project with rust-analyzer scip, or a tsconfig project with scip-typescript, and register it
astria scip <path> --json           # ...machine-readable registration (id, tool, version, documents, occurrences, seconds)
astria scip <path> --root <dir>     # ...index a subdirectory instead of the project root (with --import: the index's own root)
astria scip <path> --download       # ...let npx fetch @sourcegraph/scip-typescript when the project has not installed it
astria scip <path> --import <file>  # Register an index made elsewhere (e.g. in CI) instead of running an indexer
astria scip <path> --list           # Show the registered indexes and what the last build bound through them
astria scip <path> --remove <id>    # Forget an index; the next update republishes the graph without it
```

Running the indexer needs the tool once: `rust-analyzer` ships with the Rust toolchain (`rustup component add rust-analyzer`), and `scip-typescript` installs as a devDependency (`npm install --save-dev @sourcegraph/scip-typescript`) — `--download` fetches it with `npx` for that run only, never during `update`. An imported index is matched to the local checkout by document path, so an index built in CI binds the project it is imported into; `--root` names a subdirectory when the index was made for one.

Binding is per document and never touches the extraction: a document whose content hash still matches the one the index was sealed against binds, and one edited since indexing keeps its name-derived edges until it is indexed again — the rest of the index stays in use. Bound calls are `RESOLVED` at score 0.9 (the name heuristic uses 0.85), a name-derived edge the index confirms keeps its 0.85, and an edge the index contradicts is rewritten to the compiler's target and counted as a correction. A call the index resolves to a definition the AST has no node for — an item a macro generated, or a helper the extractor keeps out of the graph — creates that definition node instead of staying `INFERRED`: once per definition, in its file, with an id in a `macrogen_` namespace and a `contains` edge from the file; a definition no call reaches adds no node. A type named in a signature, field or generic argument binds to the type's definition the same way when the index records the declaration enclosing it (`usesBound` in the statistics). Calls into std or external crates stay `INFERRED`: the index names only the project's own definitions. On ripgrep the share of calls bound to a definition went from 24.2% to 50.7%, with 14 heuristic bindings corrected; on astria's own repository 330 calls bound, 4,611 name bindings were confirmed and none were wrong, the 11.3 MB index taking 44 s to make and 126 ms of an 11 s build to apply.

Registered indexes live in `.astria/scip/` (the raw index plus a JSON sidecar of tool, version, time and per-document hashes), and registering one for the same directory and toolchain replaces the previous one. `astria status` lists them with their age, stale-document count and last binding. `astria scip` chooses the indexer from the directory's manifest, and a project without a `Cargo.toml` or `tsconfig.json` can name a known SCIP indexer in `.astria.toml`:

```toml
[scip]
auto = true            # re-index changed documents during update
indexer = "scip-go"    # scip-go, scip-java or scip-clang
```

The configured indexer is one of those names, run with `--output <file>` and the directory as its working directory — an arbitrary command line is never executed; a tool that is missing reports its install hint. `[scip] auto = true` indexes changed documents again during `update`; without it, `astria scip` is the only way an index changes. This layer is separate from `astria add --scip`, which files an index's symbols as nodes of their own.

Builds also pick up, automatically:

- **Cargo workspaces** — when a `Cargo.toml` is present, workspace members and internal path dependencies become `crate::*` nodes with `crate_depends_on` edges (honoring `package =` renames and `workspace = true` inheritance). No LLM involved — dependency structure is fact. A member or path dependency is read only when it stays inside the scanned tree.
- **Maven projects** — a `pom.xml` becomes a `package` node for the project's own artifact with `depends_on` edges to its dependencies. The file is parsed as XML: default and prefixed namespaces are understood, tags in a foreign namespace are ignored, a `<parent>` supplies inherited coordinates rather than the project's name, `dependencyManagement` and plugin dependencies are not dependencies, and `${...}` placeholders resolve from `<properties>`.
- **MCP configs** — `.mcp.json`, `mcp_servers.json`, and `claude_desktop_config.json` become `mcp_server`/`mcp_command`/`mcp_package` nodes with `requires_env` edges (env **names only** — values are never read).
- **Video/audio transcription** — `mp4`/`mov`/`webm`/`mkv`/`avi` video and `mp3`/`wav`/`m4a`/`flac`/`ogg`/`opus`/`aac`/`wma` audio files are transcribed during `run`/`update` when [whisper.cpp](https://github.com/ggml-org/whisper.cpp)'s `whisper-cli` is on PATH (video also needs `ffmpeg`); the transcript becomes document and chunk nodes exactly like a markdown file. The model comes from `ASTRIA_WHISPER_MODEL` or the first `*.bin` in `<project>/.astria/models/` or `~/.astria/models/`. Missing binaries or model skip the files with a one-line notice — builds never fail on media. Each `ffmpeg` and `whisper-cli` run has a deadline, so a file that stalls a decoder cannot hold the build open: a run that passes it is killed and the file is skipped the same way ([`ASTRIA_TRANSCRIBE_TIMEOUT`](./env-vars.md#media-transcription) changes or removes the bound).
- **Media URLs** — `astria add <url>` accepts YouTube/Youtube-music, Vimeo, Dailymotion and Twitch links (plus direct `.mp4`/`.mp3`/… URLs): the audio track is downloaded with [yt-dlp](https://github.com/yt-dlp/yt-dlp) (16 kHz mono WAV when `ffmpeg` is available) and transcribed by the same whisper pipeline as local media. The destination is vetted before any media byte moves: yt-dlp first resolves it in metadata-only mode and every media URL that resolution names must pass the same private/internal-network policy as the regular fetch path; one that would land inside your network is refused. The download itself then runs inside yt-dlp, with redirects of its own that the check cannot see: a host that answers the two requests differently is outside what it covers. yt-dlp missing degrades to a stub node with the install hint.
- **Office documents** — `.docx` (headings, paragraphs, lists, tables) and `.xlsx` (one markdown table per sheet, capped at 500 rows / 30 columns) are extracted locally and become document nodes.
- **Google Workspace** — `.gdoc`/`.gsheet`/`.gslides` Drive shortcut files resolve to a file id and export as text/CSV → markdown through the Drive API; see [Google Workspace env vars](./env-vars.md#google-workspace). Missing credentials skip the file with a one-line notice. Cloud edits never change the local shortcut bytes, so plain `run`/`update` probe the remote revision for unchanged shortcuts and rebuild when it has moved — remote edits are picked up without touching the file. Offline (or without credentials) the cached extraction stands: remote freshness requires connectivity.
- **More doc formats** — `.qmd` rides the markdown path; `.html`/`.htm` are tag-stripped (scripts/styles dropped); `.yaml`/`.yml` are chunked as text.
- **More languages** — 42 registered languages: SQL (tables, views, functions/procedures, triggers incl. `CREATE TRIGGER`), Julia, R, Fortran, Solidity, Groovy, Luau, Objective-C, OCaml (`.ml`) + OCaml Interface (`.mli`), Common Lisp, BYOND DreamMaker, Astro; Vue and Svelte extract their embedded `<script>` TS/JS through the JavaScript/TypeScript grammars; VB.NET and Pascal/Delphi use regex-declaration extraction (no grammar crate exists upstream).
- **Transcript sidecars** — any `.txt`/`.md` you drop into `.astria/transcripts/` is ingested as document nodes on the next run/update (handy for tools or languages the built-in transcription does not cover). The contract for external transcribers: run any tool you like, write the text there, let the graph index it — or pipe it through the built-in writer: `astria add --transcript <file>` keeps the file's name, `astria add --transcript -` reads piped stdin (e.g. `whisper ... | astria add --transcript -`) and stores it under a timestamped name.

## Querying

Run `astria` in an interactive terminal to open Explorer. In a pipeline, the bare command prints help. `astria explore [path]` opens a specific project. Search by name or path, select an exact symbol, and copy the rendered context or shell command. Explorer keeps a per-session budget and recent snippet references.

```bash
astria callers open_db                 # incoming calls
astria callees open_db                 # outgoing calls
astria tests open_db --depth 3         # related tests through production code
astria source open_db                  # verified lines around a definition
astria context open_db --budget 500 --session db-edit
```

For a proposed change, pass a symbol to `context`. A single budget covers its definition, direct production callers, related tests, indirect impact, limitations and optional excerpts. If several definitions match, select an exact ID from the candidates. A question such as `"Who calls open_db?"` requests that specific view. Use `--view compact` to spend more of the page on locations.

Symbol commands accept a label or exact node ID. `tests` filters the indexed consumers before pagination. Fixtures, benchmarks and examples have separate groups. Test detection relies on file types and paths. Static relationships cannot establish runtime coverage. `source` and `context` default to source view. All five commands accept `--graph`, `--depth`, `--detail`, `--budget`, `--view`, `--cursor`, `--session`, repeated `--seen` and `--json`. `context` also accepts the search options of `query`.

AST citations use one-based lines. Queries return qualifying relationships between all selected nodes, including relationships between seeds and cycles; depth controls node discovery. Repo maps exclude unlocated references and stubs and budget complete records using the response tokenizer. Lexical corpus data is cached per graph generation. Markdown frontmatter can set `status: current`, `resolved`, or `superseded`, plus `resolution` and `superseded_by`; document sections, chunks and enriched concepts inherit this metadata. Rendered answers disclose it, and historical documents receive less relevance unless the question asks for history.

```bash
astria explain <node> [--budget N] [--cursor N] [--graph .] [--json]      # Explain a node and its connections
astria query <question> [--view compact|signature|source] [--session <name>] [--seen <ref>]... [--seed <symbol>]... [--dfs] [--depth 2] [--budget 700] [--directed] [--detail high] [--cursor N] [--no-embed] [--json] [--graph .]  # BFS/DFS traversal; --seed anchors it at known symbols
astria path <A> <B> [--budget N] [--cursor N] [--directed] [--detail high] [--json] [--graph .]   # Shortest path between two concepts
astria affected <node> [--budget N] [--cursor N] [--depth 2] [--relation R] [--json] [--graph .]  # Indexed consumers within the chosen scope
astria map [--budget 700] [--detail high] [--json] [--graph .]  # PageRank-ranked repo map with top symbols
astria status --stats [--graph .] [--json]               # Node/edge/community counts
astria god-nodes [--graph .] [--json]           # Highest-degree hub nodes (MCP god_nodes parity)
astria communities [--graph .] [--json]         # Communities with labels, size, cohesion (MCP list_communities parity)
astria explain <node> [--budget N] [--cursor N] [--relation R] [--json] [--graph .]  # Filter before ranking
astria status [--graph .] [--json]              # Graph freshness, staleness, and build provenance
astria export callflow <node> [--depth 2] [--direction out|in|both] [--out flow.md] [--graph .]  # Mermaid call graph
astria history [--limit 20] [--graph .]        # Show recent query history
```

### Query flags {#query-flags}

Start with a short question. The CLI routes specific questions about definitions, incoming and outgoing calls, dependencies, directed paths and Git changes to the corresponding operation. Natural-language queries can use English or Chinese alongside code identifiers. Explicit seeds and DFS request graph traversal.

```sh
astria query "Who calls open_db?" --budget 500
astria query "谁调用了 open_db？" --view source --json
astria query "Where is open_db defined?" --view signature
astria query "What changed?"
```

- `--view compact` is the default. It returns locations and relationship evidence. `--view signature` reserves room for signatures. `--view source` adds short excerpts from current indexed code files, with file and line references. A changed or unavailable file cannot supply a verified excerpt. A local edit elsewhere can leave an excerpt verifiable when the index rules match. Relationships may still be stale.
- `--seen <ref>` accepts one of the previous answer's `snippetRefs`. Repeat it for multiple excerpts. These references depend on the project, extraction rules, path, file digest and lines. Only previously delivered source lines are suppressed. The client chooses which references to retain.
- `--session <name>` remembers up to 128 references in each of eight recent project tasks in `.astria/seen.json`. Only hashed task names and opaque references are saved. Omit both options to reread. Restart pagination after publication. References to unchanged files can still be reused.
- `affected`, `explain`, `path` and `risk` also accept `--budget` and `--cursor` for text. For `query` and `affected`, JSON describes the current page and includes `nextCursor`. Other commands retain complete machine-readable output. Repeat the same request with the returned offset while the source and graph stay unchanged.


- `--seed <symbol>` — repeatable explicit entry point: a node ID, label, bare symbol name, or unique source path. Ambiguous names return candidate IDs and locations instead of choosing a declaration. Re-run with the exact candidate ID. JSON exposes complete `ambiguousSeeds` and `unresolvedSeeds`; rendered diagnostics stay within the text budget. When no explicit seed resolves, the query reports a miss rather than falling back to keywords.
- `--dfs` — depth-first instead of breadth-first traversal
- `--depth N` — maximum traversal depth (calls default to 1, definitions to 0 and traversal to 2, or `[query] depth` in `.astria.toml`; an explicit flag always wins)
- `--budget N` — maximum query text tokens using `o200k_base`, including headers and continuation metadata (default 700, or `[query] budget` in `.astria.toml`; an explicit flag always wins). A malformed `[query]` entry warns and falls back to the built-in default
- `--directed` — follow edge direction instead of treating the graph as undirected
- `--detail high` — fidelity tier: only `EXTRACTED`/`DECLARED` facts (a provenance-class filter, not a numeric threshold), dropping inferred, semantic and learned edges, regardless of usage-adjusted confidence scores
- `--cursor N` — continuation cursor for truncated traversals; use the returned value, which advances through node and edge records
- `--no-embed` — skip auto-merged embedding seeds even when the graph carries vectors (same switch as `ASTRIA_EMBED=off`; see [Environment variables](./env-vars))
- `--json` — machine-readable output instead of prose: `query` reports counts, the continuation cursor, build provenance, and the answer text; `explain` returns the strongest 20 neighbors, each with its edge direction in `outgoing` (the native layer caps the list — `explain --json` also reports `neighborCount`, the true total); `affected` returns every hit with depth, relation, and edge provenance; `status --stats` returns counts and type breakdown

`path` reports conservative confidence: among equal-length shortest routes it returns the one whose weakest hop is weakest, marks that hop with `*`, and ends with a summary naming it (plus the equal-route count when there was a tie). Each hop prints its evidence — `[EXTRACTED]`/`[DECLARED]` stay bare; other classes show their numeric score, e.g. `[INFERRED 0.75]`. Weaker parallel edges between the same pair are preserved as `also seen` lines instead of being dropped.

Use an exact node ID for overloaded methods and repeated names. An ambiguous name produces candidate IDs with file and line locations. Check the resolved `seedFile` and `seedLine` in JSON or the target in text. References to a shared unresolved name cannot identify any one definition.

When you give `affected` a name such as `env_var`, a located code definition takes priority over a string reference. Use the full ID to choose a specific node. The `seedDefined` field tells you whether the target has a definition. Each hit includes `viaFile` and `viaLines` with the known line numbers for the reported relationship. A caller with two call sites counts once.

`affected` shows source status, depth (0–32) and the relation filter even when no consumers match. Depth zero follows no edges. Empty results only cover the indexed relationships in that scope. Check dynamic dispatch and runtime configuration separately. When source status is unknown, run `astria status`. For a stale index, run `astria update .` and repeat the lookup.

`affected` reports the evidence tier of every hop. `RESOLVED` (the default case) marks a call expression extracted from source whose name bound to exactly one definition — trustworthy for impact analysis. `EXTRACTED` marks directly-verified facts (contains/imports). Hops reached through `INFERRED` edges — no source locus, or a name too common to bind — are marked with a legend line, so a blast radius never presents guesswork as verified. A seed expands to every member nested under it — a file's classes and the methods inside them — so callers of a method are reported from the file's own blast radius. A file path is a valid seed (`astria affected crates/core/src/lib.rs`): it names that file's node, so the result starts from the file's own edges — the files that import it included — and then expands to the symbols the file declares.

`god-nodes`, `communities`, and `explain --relation` give the CLI the same answers the [MCP tools](./mcp-tools) expose, so scripts and non-MCP agents can reach them too.

TypeScript import resolution uses project metadata: exact and wildcard `tsconfig` path aliases with `baseUrl`, workspace package entries, and scoped subpaths can resolve to authored source files. Generated build output is not substituted for authored source. Changes to graph-input configuration refresh affected bindings on the next update. A project on NodeNext writes relative imports with a `.js` or `.jsx` extension; such a specifier binds to the TypeScript source it is compiled from (`.ts`, `.tsx`, `.d.ts`), not to a missing file. A barrel's `export … from './x'` and a side-effect `import './x'` are import edges like any other import.

Rust binds qualified paths through the module layout rather than by name: `crate::…`, `self::…`, `super::…`, a workspace crate name, and `pub use` re-exports each land on the defining file's item when exactly one definition answers, and stay unresolved otherwise. The result shows in `affected` — a call written as `crate::config::load()` is a `RESOLVED` call from the calling function, so that caller appears in `load`'s blast radius instead of ending at a stub.

`astria status --json` shows the running CLI and the CLI that built the index (`runningAstriaVersion`, `astriaVersion`), together with `currentExtractionHashVersion` and `extractionHashVersion`. A rule change sets `extractionOutdated`. Source checks use the version stored with the manifest so a changed rule alone does not count every file as edited.

If `sourceChangesKnown` is false, treat file counts as unavailable. Read `versionWarning` or `error` before rebuilding. When the index uses newer rules, upgrade the CLI, restart the MCP server and check which executable the Git hooks run. Writers with the version check refuse to replace that index. Once the tools agree, run `astria update .` if the index still needs a refresh.

CLI and MCP queries reuse a graph snapshot and its published file manifest while the database path and generation match. They rediscover local files and check content hashes on each query. `status` also checks the report and exported graph. See [learning from usage](#learning-from-usage) for how recurring node pairs become `learned` edges.

Query ranking favors complete identifier matches and implementing definitions. Explicit requests for tests, examples, or documentation retain those results; inline Rust test functions are classified from their test attributes and modules. JavaScript and TypeScript extraction includes functions assigned to variables, object properties, members, and CommonJS exports. TypeScript receivers can resolve through declared types, constructor parameter properties, typed fields and locals, and `new` assignments. Bindings remain scoped to their function or block; unambiguous instance-field assignments can supply type evidence, while conflicting, deleted, computed-unknown, static, or shadowed bindings remain unresolved. These are source-derived bindings, not proof of runtime dispatch. Python overload declarations yield to a concrete implementation in the same scope, preserving its body and documentation.

Query budgets must be positive and large enough for metadata and the next complete record; otherwise the query returns an error. Continuation cursors address the current result's node and edge records. Start a new query after rebuilding the graph, and do not reuse cursors from older versions that counted only nodes.

### Query log (for tooling)

Every query can also append a JSONL line (ts, kind, question, nodes, duration_ms) to a log file for agent/tooling consumption:

- `ASTRIA_QUERY_LOG=<path>` — log to a specific file (any non-empty value is used verbatim as the path)
- `ASTRIA_QUERY_LOG_ENABLE=1` — turn on logging with the default location (`~/.cache/astria-queries.log`)
- `ASTRIA_QUERY_LOG_DISABLE=1` — always wins; logging never breaks a query (fails silent)

## Exports and visualization

```bash
astria export [--graph .] [--out graph.json] [--format json|html|graphml|cypher|svg|falkordb] [--mode standard|large]
astria export tree [--out tree.html] [--max-children 40]   # Collapsible filesystem tree of all symbols (HTML)
astria export wiki [--out .astria/wiki] [--max-nodes 25] [--format markdown|obsidian] [--graph .]  # Wikipedia-style markdown wiki, or an Obsidian vault
astria prs [20] [--conflicts] [--triage] [--queue] [--json] [--graph .]  # Revision-aware PR review queue (requires gh and local base/head Git objects)
```

Every `run`/`update` also writes two machine-readable artifacts next to the report: `.astria/graph.json` (the full graph — nodes, edges, hyperedges, communities; the file the git merge driver union-merges) and `.astria/cost.json` (the run's measured LLM spend — this run plus lifetime totals, with a dollar estimate when `ASTRIA_COST_*_PER_MTOK` are set; see [Environment variables](./env-vars)).

`export --format html` creates a self-contained interactive graph view. The default `--mode standard` accepts graphs of at most 5,000 nodes and fails with an actionable message for larger graphs; `--mode large` lifts the cap. The viewer opens as community bubbles (click to expand into member nodes), supports search over symbols and community names, 1-hop neighborhood focus with relation-labeled links and direction arrows, and a level-of-detail "All nodes" mode that stays responsive on any repo size because positions are precomputed, physics is disabled, and only what is on screen is drawn. The page is a single file that embeds the whole graph, so very large repositories produce proportionally large HTML files.

`--format cypher` writes an idempotent Neo4j import script (MERGE statements — safe to re-run):

```bash
astria export --graph . --format cypher --out astria.cypher
cypher-shell -u neo4j -p <password> -f astria.cypher
```

See [Wiki and exports](../guides/wiki-and-exports) for details.

`--format svg` creates a deterministic static diagram. `--format falkordb` writes openCypher for FalkorDB; add `--redis-push <host:port>` and optionally `--graph-name <name>` to send it through `redis-cli`. `--neo4j-push <bolt://host:port>` sends Cypher directly to Neo4j, with `--neo4j-user` and `--neo4j-pass` (or their environment variables). `wiki --format` only distinguishes `obsidian`; any other value (including the default) produces the markdown wiki.

## Graph health

```bash
astria doctor --integrity [--graph .] [--json]
astria health [--graph .] [--json] [--min-score <n>]
astria risk [--budget N] [--cursor N] [--graph .] [--staged | --base <ref> [--head <ref>]] [--strict] [--json]
astria merge-gate [--max-age-hours 24] [--min-health <n>] [--max-risk <n>] [--staged] [--base <ref> --head <ref>] [--json]  # CI merge gate (see Team serving & CI)
astria digest [--out .astria/digest.md] [--json]  # Engineering digest brief (see Team serving & CI)
```

Read-only health report over an existing graph: dangling edge endpoints (stub vs actionable), self-loops, duplicate edges, unclassified files, and zero-cohesion communities. `--json` emits machine-readable output. Never mutates the graph.

`health` scores code-health heuristics (unreachable-symbol candidates, file cycles, hub concentration, and staleness) from 0 to 100. `--min-score <n>` exits non-zero when the score falls below `n`, which is the direct CI form (`astria health --min-score 70 || exit 1`); without it the command always exits 0, since a report that only prints is not a gate.

`risk` produces a source-based change review using the same engine as `merge-gate` and `prs`. It reads Git objects and source bytes into memory, without checking out revisions or updating the published graph. The default compares HEAD with the working tree, including untracked files; `--staged` compares HEAD with the index. `--base origin/main --head HEAD` compares the merge base with the specified head; head defaults to HEAD, and range mode cannot be combined with `--staged`.

Read the coverage summary first. The default view lists up to five direct locations. It highlights calls, uses and inheritance ahead of broad imports, shows a related test when available and flags former consumers of missing targets. For the complete review, run `astria risk --staged --json` or add `--json` to the original command.

Changed hunks select their innermost declarations using syntax ranges. A single-line replacement can distinguish closures on the same line. A type change includes member consumers. A method-only edit does not select unrelated siblings. The full report includes declaration ranges, per-revision evidence, file-based CODEOWNERS matches, commit IDs and source digests.

- `consumers[].directSites` lists direct references with the file, line, relation and evidence. `path` is a representative chain. Multiple calls from one function do not increase the number of callers.
- `relationship` marks new-snapshot evidence as `current`. An old record is `previous` when the same consumer and target still have a connection of the same depth class (direct or indirect). Other old records are `before-only`, `target-removed` or `caller-removed`. A missing target may have moved or become unresolved. Inspect its old sites before drawing conclusions.
- `currentConsumers`, `directConsumers`, `directCallers`, `directImporters`, `inferredConsumers` and `testConsumers` describe the new snapshot. Categories can overlap. `impacted` counts distinct surviving consumers across both snapshots for scoring. `beforeOnlyConsumers` and `removedTargetConsumers` count surviving consumers with those historical relationships.
- `timings` includes `gitMs`, `parseBindMs`, `traversalMs`, `verificationMs`, `renderMs` and `totalMs`. Total time ends after native summary rendering and excludes JSON serialization, CLI startup and terminal output.

### Review results

`risk --json` returns schema version 2. Local exit codes tell you whether a usable review was produced.

| Status | Meaning | Score | Local exit |
| --- | --- | --- | --- |
| `complete` | Supported declarations were mapped with no known coverage gaps | 0–100 | 0 |
| `no-changes` | The selected Git diff is empty. No source files were parsed. | 0 | 0 |
| `partial` | Some declarations were mapped, with gaps that could hide callers | `null` | 0 |
| `unavailable` | No reliable review, for example when the snapshot changes during analysis | `null` | 1 |

For a graph-free CI check, use `astria risk --strict` to exit 1 on partial coverage too. In JSON, require `coverageComplete === true` and a numeric score. Both `merge-gate` and `prs` reject partial and unavailable results. A Git or engine error returns an unavailable result with an `error` message.

`coverageIssues` includes differences in coverage, unsupported edits and unresolved calls that share a changed name. `baselineIssues` lists persistent gaps once, such as a tracked fixture excluded from both revisions. Either list can prevent scoring. Check `unresolvedBefore` and `unresolvedAfter` for the total unresolved relationship counts. Even a complete review can miss runtime dependencies.

Each revision supplies its own source, root TypeScript or JavaScript path settings, workspace manifests and Rust crate names. Typed receiver calls, interface dispatch and language-specific bindings use these snapshots. When a path and its bytes match in both revisions, Astria parses the file once and resolves each revision independently.

Review uses compiled tree-sitter code grammars. Embedded-component and regex-only languages, unsupported changes, malformed or excluded source and ambiguous spans can limit coverage. Each source file is limited to 2 MiB and each snapshot to 256 MiB. The uncalibrated score counts two points per changed declaration plus one per surviving consumer, capped at 100.

`prs` reads each PR's immutable base/head commit IDs and files through `gh`, then runs that same local revision comparison. The required commits and merge base must already be available locally; the command does not fetch, switch branches or create checkouts. API failures, changed PR heads and missing Git objects appear as unavailable coverage and produce exit 1 instead of zero impact. The ranked queue combines CI/review state with source-based impact. `--conflicts` shows overlapping changed/affected symbols as review-coordination signals; overlap is not proof of a Git merge conflict. Actual merge-conflict status is identified separately as GitHub's report. `--json` includes each complete review and any coverage error.

## Memory and reflection

The feedback loop that complements [learned edges](#learning-from-usage): learned edges are automatic, memory is curated. Full walkthrough in [Memory and learning](../guides/memory-and-learning).

```bash
astria save-result <question> --answer <text> [--answer-file <path>] \
    [--outcome useful|dead_end|corrected] [--correction <text>] [--nodes <ids>] [--graph .]
astria reflect [--graph .]
```

- `save-result` writes a Q/A memory doc (with outcome and corrections) into `.astria/memory/`, and immediately inserts it into the graph as a document node with `references` edges to the cited code — settled questions become part of the graph right away. (Rebuilding the database does not re-ingest saved memory docs, so keep `.astria/memory/` when recreating a graph from scratch.)
- `reflect` aggregates outcomes into `.astria/reflections/LESSONS.md` with outcome tallies.

## Global graph (cross-repo)

Merge many repo graphs into one queryable store at `~/.astria/global.db` — merging behavior in detail in [Global graph](../guides/global-graph):

```bash
astria run <path> --global --as <tag>   # build, then merge into the global store
astria global add <path> [--as <tag>]   # same merge, standalone (idempotent per tag)
astria global remove <tag>              # prune a repo from the global graph
astria global list                      # registered repos
astria global path <A> <B>              # shortest path across repos
```

Design notes: sourced node ids are prefixed with the repo tag (`<tag>::<id>`); external/stub symbols stay unprefixed and dedupe by label, so `serde_json::Value` means the same thing in every repo. Same-label type declarations across repos get `same_type_as` edges (name-based unification), and parked unresolved calls are resolved when exactly one cross-repo candidate exists (fail closed on ambiguity). Query against the merged store with the usual `--graph` flag pointed at the global db:

```bash
astria query "where is the shared auth type" --graph ~/.astria/global.db
```

## Knowledge ingestion

```bash
astria add <url> [--author <name>] [--contributor <name>]  # Fetch arXiv/tweet/webpage/image/PDF into ./raw + update graph
astria add --scip <index.scip>                      # Ingest a standard SCIP protobuf index (or protobuf JSON)
astria add --postgres <dsn>                         # Introspect a live PostgreSQL schema (requires psql on PATH)
astria add --transcript <file|->                    # Save a transcript into .astria/transcripts/ + update graph
```

Both `--scip` and `--postgres` are offline/local alternatives to URL fetching: SCIP indexes bring external toolchain symbols into the graph (`scip_impl`/`scip_typed`/`scip_def`/`scip_ref` edges, deterministic ids); Postgres introspection is read-only over the pg system catalogs (`pg_class`/`pg_namespace`/`pg_constraint` — tables/views/FKs → `contains` + `references` edges, no credentials stored). The Postgres DSN is opt-in by flag — nothing calls the network by default.

SCIP uses the official protocol's `metadata.project_root` file URI, document `relative_path`, symbol information, and occurrence ranges. Source citations point to the indexed document at one-based definition or reference lines. Global symbols share an identity across documents; local symbols remain scoped to their document. All enabled relationship flags produce their own edge. Native `.scip` protobuf and standard protobuf JSON are accepted; the former custom JSON shape is unsupported. Re-importing an index replaces its owned facts independently of the symbol's source location. External symbols without a definition occurrence have no fabricated source citation.

URL fetching is SSRF-guarded: only `http`/`https` schemes are accepted; each host is checked by name *and* DNS-resolved, and any loopback/private/CGNAT/link-local address (IPv4 or IPv6, including mapped forms like `::ffff:127.0.0.1`) is rejected — so cloud metadata endpoints and localhost services are unreachable no matter how the URL is spelled. Redirects are followed manually (max 5 hops) and every hop is re-validated, meaning a public server cannot bounce a fetch to an internal address. Downloads are capped at 50 MB with a 30-second timeout, and saved filenames are slugified from the URL, so a hostile URL segment cannot escape the output directory.

## Assistant integration

```bash
astria mcp [--graph .]                    # MCP over stdio (the default)
astria mcp --http [--port 8620] [--host 127.0.0.1] [--token <t>] [--projects a=./b name2=./c] [--allow-origin http://localhost:5173]  # MCP over HTTP, multi-project
astria setup [path] [--interactive] [--dry-run] [--platform <name...> | --all | --cli-only]
  [--scope project|user] [--no-build] [--embed] [--no-agent-hooks] [--no-git-hooks] [--json]
astria install [--platform claude] [--all] [--scope project|user]  # Skill + MCP registration for one AI platform or all (claude, codex, gemini, cursor, copilot, aider, opencode, kiro, trae, zcode, vscode, windsurf, cline, roo, amp, pi)
astria uninstall [--platform claude] [--all] [--scope project|user] [--purge-project] [--purge-global]
astria hook install|uninstall|status  # Git hook management
astria hook session-start            # Agent SessionStart hook with freshness and query guidance (internal)
astria hook-guard <mode>            # Editor PreToolUse guard (search | read | gemini) — installed into .claude/settings.json
astria usage [--graph .] [--since 7d] [--json]  # Local MCP, CLI and Explorer context usage
astria version [--json]             # Long-form counterpart of -V
astria merge-driver install|uninstall|run  # Gitattributes merge driver for the graph file
```

`setup --interactive` requires a terminal. Choose assistants, project or user scope, editor hooks, Git hooks and indexing. Review changes and confirm. `--dry-run` previews planned files, indexing, conflicts and version differences. Combine it with `--json` in automation. Interactive mode and JSON are mutually exclusive.

Plain `setup` applies detected integrations. `--platform` selects specific assistants. `--all` selects every project integration. With no detected assistants or with `--cli-only`, setup indexes locally. Project integrations include supported editor hooks and Git refresh hooks by default. Omit them with `--no-agent-hooks` and `--no-git-hooks`. These options skip installation of hooks. For existing hooks see [removal](../guides/installation-lifecycle).

`--no-build` stops after configuration and requires at least one assistant. The `--cli-only` option always enables indexing. `--embed` includes local embeddings where supported. Setup reuses a fresh index and protects saved paid indexing policies. After indexing, the first query shows callers for a real symbol or a small repository map for document projects.

`astria usage --since 7d` reads `.astria/usage.jsonl`. Choose a window like `30m`, `24h` or `7d`. Counts include local MCP calls and indexed CLI and Explorer requests, including failures. Git review without an index leaves no usage file. Unknown client, timing, outcome and token values stay separate from measured calls. MCP trigger labels come from the client. The stale rate uses calls with known freshness.

The context totals separate measured rendered tokens from serialized result bytes. They include truncated replies, requests for another page or more detail, and skipped source lines. Absent client usage stays unknown. MCP clients may report input and cached input separately through numeric `params._meta` keys `io.nodesify.astria/inputTokens` and `io.nodesify.astria/cachedInputTokens`. No prompts or source lines are added to the usage log.

For local queries with timing data the report gives median and P95 query time and median source-check time by phase. `first` starts a new snapshot, `repeat` sees the same source state, and `afterEdit` sees a different state since the previous check on that snapshot. A newly published graph starts a new snapshot. These phases reflect a process and index snapshot. Separate CLI processes usually start at `first`.

### Team serving & CI {#team-serving}

**MCP over HTTP.** `astria mcp --http` serves one or many project graphs over MCP Streamable HTTP (JSON responses): `POST /mcp` speaks the same JSON-RPC as stdio, `GET /healthz` is a liveness probe. Clients pick a project with the `x-astria-project` header or a `?project=` query parameter (unlisted names 404 — no silent fallback); the `--graph` root is the default project and `--projects name=path` adds more. Requests must carry `--token` (or `ASTRIA_MCP_TOKEN`) as a bearer token whenever the server binds a non-loopback host — unauthenticated remote serving is refused at startup, never allowed. Requests carrying an `Origin` header (browsers) are refused unless their origin is listed with `--allow-origin` — native clients send no `Origin` and always pass — and loopback serving validates the `Host` header as a DNS-rebinding defense.

**Git merge driver for the graph file.** Parallel branches both rebuild and both commit `.astria/graph.json`; `astria merge-driver install` wires a three-way union-merge driver into `.gitattributes` + git config (`merge.astria.*`) so those commits merge instead of conflicting: additions from both sides survive, a side's deletion is respected, community renumbering resolves to whichever side changed (the next `update` re-clusters anyway). `astria/graph_report.md` gets git's built-in `union` driver. `uninstall` removes the wiring.

**Merge gate.** `astria merge-gate` fails (exit 1) when the graph is missing, older than `--max-age-hours`, extracted by outdated rules, does not cover the current HEAD, or the source-based review has incomplete coverage. Scores are advisory unless you set `--min-health` or `--max-risk`. Text output summarizes the review. JSON includes the complete evidence. Use `--base origin/main --head HEAD` for committed PR changes; the default reviews working-tree changes and `--staged` reviews the index. Run `astria update .` on a clean HEAD before editing. A local gate verifies the graph's recorded commit and manifest against HEAD blobs. Staged and unstaged edits can then be reviewed independently of that baseline. Range mode checks the current checkout and requires a clean work tree. `astria status --json` lists `currentHead`, `recordedHead` and `commitStatus` separately from source freshness. An update on unchanged content can verify a new commit without resetting graph age. The source review builds its own before/after graphs in memory, so removed symbols remain available even when the published graph represents only HEAD. An unknown review score never passes the gate.

**Engineering digest.** `astria digest` renders a deterministic markdown brief — graph overview, health score, hub concentration, largest communities, LLM spend from `cost.json` — for stdout or `--out <file>`. Schedule it in cron/CI for a weekly cadence.

**Docker.** A Dockerfile ships in the repo root: `docker build -t astria .` produces a slim image running the same CLI — analyze a mounted workspace (`docker run --rm -v "$PWD":/workspace astria run /workspace`) or serve the HTTP MCP on the exposed port 8620. Build with `--build-arg NAPI_FEATURES=--no-default-features` for a smaller image without the local embedding runtime (`--embed` then fails loudly, everything else works).

The hosted tier (app.graphify.com) builds on these same primitives — hosted MCP, merge-gate verification, graph-aware review, and the engineering digest — for teams that do not want to run them.

Supported platforms for `install`: `claude`, `codex`, `gemini`, `cursor`, `copilot`, `aider`, `opencode`, `kiro`, `trae`, `zcode`, `vscode`, `windsurf`, `cline`, `roo`, `amp`, `pi`. Setup walkthrough in [Agent integration](../guides/mcp-and-agents); the ten MCP tools are documented in the [MCP tools reference](./mcp-tools).

`install` also injects an always-on `## astria` instruction block into `AGENTS.md`/`CLAUDE.md` (query before grep, run `update` after edits) — idempotent, removed by `uninstall`. The `claude` platform writes its block to the instructions file Claude Code already reads: an existing `CLAUDE.md`, else the existing `AGENTS.md`. A new `CLAUDE.md` is created only when neither exists, because Claude Code ignores a project's `AGENTS.md` once a `CLAUDE.md` is present. Claude also receives three managed hooks: `SessionStart` injects a budgeted repo map and graph-first guidance, `PreToolUse` nudges grep/rg toward the graph and discloses a stale graph before a read, and `PostToolUse` refreshes after edits (debounced). Managed entries carry `--managed`, so uninstall removes only what Astria wrote; the Claude plugin ships the same hooks in `hooks/hooks.json`, and the CLI hook commands dedupe a plugin+settings double registration by session/source. `hook-guard` is the editor-side companion to git hooks: it nudges agents toward `query` before raw searches and can (strict mode, opt-in) gate un-indexed reads. It fails open — any error means the tool call proceeds untouched.

## Learning from usage {#learning-from-usage}

The graph compounds in value as you query it. Every query records which (seed, discovered) node pairs its traversal connected; when the same pair recurs across **at least 2 distinct questions with 3+ total hits**, the next `run`/`update` promotes it to a `learned` edge (`INFERRED`, hits-scored, provenance `query_history`). Learned edges flow into clustering, analysis, and every export — the graph remembers which connections you actually keep asking about. High-fidelity traversals (`--detail high`) can filter them like any `INFERRED` fact.

## Installation diagnostics

```bash
astria doctor [--graph .] [--scope project|user] [--json]
astria doctor --fix --dry-run
astria doctor --fix
```

The report separates `projectReady` from `integrations` and compares the running CLI, native build, PATH executable, configured servers, hook targets and index rules. `versions.lastMcpFeatures` describes the most recent recorded MCP request. To check a running server, inspect `serverInfo` or call `graph_stats` in the editor. Conflicts and errors exit 1.

Preview a repair with `--fix --dry-run`. Use `--fix` from the intended CLI to refresh owned files, restore registered settings and relink existing managed Git hooks. Customized files and disabled hooks stay in place. The command never installs global packages, restarts editors or rebuilds the index. Resolve any remaining PATH differences and run `astria status` before refreshing. See [Install, upgrade and remove Astria](../guides/installation-lifecycle).

## Retrieval explanations and refresh recommendations

Query JSON reports `retrievalReason` and optional `matchLine`. A match near a declaration is a navigation hint. Only recorded edges carry relationship evidence. Compact text keeps the locations and leaves the detailed ranking fields in JSON.

`astria status --json` includes a `recommendations` array. Regenerate stale SCIP
indexes from current source and reimport them with `astria add --scip <index-file>`;
`astria update .` refreshes structural facts but does not regenerate compiler indexes.
