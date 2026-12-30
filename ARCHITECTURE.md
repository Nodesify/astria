# Astria Architecture Reference

astria turns source code into a queryable knowledge graph. It uses AST-based extraction via tree-sitter for deterministic, fast analysis, stored in a SQLite database.

## Overview

The project is structured as a Rust workspace with 20 domain-specific crates and a Node.js CLI.

**Language**: Rust 2021
**Build system**: Cargo + npm
**Core dependencies**: `rusqlite` (persistence), `tree-sitter` (AST parsing), `petgraph` (graph algorithms), `napi-rs` (Node.js bindings)

## Pipeline

```
detect() → extract() → enrich_with_semantics() → build() → dedup_nodes() → embed() (optional --embed) → cluster() → analyze() → report()
```

The pipeline is orchestrated in `crates/astria-napi/src/pipeline.rs`.

1.  **detect()** (`astria-detect`): Discovers files, classifies them (Code, Document, etc.), and uses a SHA-256 manifest to identify changed files since the last run.
2.  **extract()** (`astria-extract`): Performs AST-based extraction using tree-sitter. Uses 42 registered language configurations; discovery and parser selection share `astria-core/src/languages.rs`, with AST rules in `src/langs/`.
3.  **enrich_with_semantics()** (`astria-semantic`, optional): When `--backend` or `ASTRIA_LLM_BACKEND` explicitly selects a backend, extracts topics, concepts, and entities (including from images via vision) concurrently and caches the results. With `--judge jev`, a TypeSafe System One judge layer wraps the engine: batch file gating before extraction, per-file re-judging of relations/node types with calibrated `confidence_score` on edges, and suggested-question ranking.
4.  **build()** (`astria-build`): Publishes extracted nodes and edges into SQLite. The extraction reference pass reconciles cross-file references before publication; semantic entity deduplication runs as a derived pass. Code and test definitions, packages, rationale nodes and file identities are excluded from fuzzy merging: identical method names in different scopes remain separate definitions.
5.  **embed()** (`astria-embed`, optional `--embed`): Computes local node embeddings (fastembed/ONNX, no API key) and adds `similar_to` edges ahead of the cluster() stage, so community detection consumes semantic similarity.
6.  **cluster()** (`astria-cluster`): Performs community detection using the deterministic label propagation algorithm (via `petgraph`) and updates the `community` attribute on nodes.
7.  **analyze()** (`astria-analyze`): Analyzes the graph to find "god nodes" (call stubs excluded), surprising cross-community connections, blast radius, and generates suggested questions.
8.  **report()** (`astria-report`): Generates a plain-language `graph_report.md` summarizing the graph's structure and insights.

Default community labels use source module/package paths (`label_source = source`); LLM labels remain when their membership fingerprint still matches. Reports separate production-source orientation from documentation and tests, link findings to source, and show relationship evidence.

## Update and query consistency

AST parsing is incremental: unchanged source reuses its versioned extraction cache. The extraction reference pass reconciles the complete current corpus, so adding, removing or renaming a definition updates references from unchanged files. Name-derived call and import bindings carry `RESOLVED` provenance: the call or import syntax is extracted, but its endpoint is inferred from source names, qualified scopes and supported imports rather than compiler resolution. A registered compiler index (`astria scip`) replaces that name inference for the documents it still covers: after extraction and before publication, `astria-ingest`'s binding pass rewrites each heuristic `calls` edge whose document content hash still matches the one the index was sealed against to the definition the index names (`RESOLVED` at score 0.9); a document edited since indexing keeps its name-derived edges until it is indexed again. A call that resolves to a definition the AST has no node for — an item a macro generated, or a helper the extractor keeps out of the graph — synthesizes that node once, in the definition's file, with a `macrogen_` id and a `contains` edge, instead of staying `INFERRED`. A type reference the index can attribute to its enclosing declaration becomes a `uses` edge to the type's definition (`RESOLVED` at 0.9). The index set a graph was published with is recorded in `_meta.scip_applied`, so registering, replacing or removing an index republishes the graph once, and a project without indexes does no binding work and writes nothing for them. Ambiguous or missing targets remain `INFERRED`; already structural-ID `EXTRACTED`/`DECLARED` facts retain their provenance. `--detail high` includes only `EXTRACTED`/`DECLARED` evidence, so it excludes `RESOLVED`, `INFERRED` and `SEMANTIC` bindings.

Validated file-owned graph facts, the file manifest, `_meta.graph_published_at`, the covered git HEAD (`_meta.git_head`), and a fresh publication generation (`_meta.graph_generation`) commit in one SQLite transaction — so a core publication can never leave snapshot caches keyed on the previous state, even if a later stage fails. Derived passes run after the core commit and advance the generation immediately after any pass that actually changes content (dedup merges, deep links, embedding edges, learned edges, community memberships, community labels); unchanged runs reuse the previous generation instead of minting a new one. Clustering-only reruns publish through the same workflow (stamped report, `graph.json`, `generation.txt`) as full pipelines. Extraction or semantic extraction errors leave that core graph and manifest unadvanced; derived passes rerun on subsequent updates, so a failed derived pass can be retried.

The merge gate compares `_meta.git_head` with Git HEAD and re-hashes the manifest files. A dirty snapshot, a different commit or drift in the covered files fails `graph-covers-head`.

Local queries read the published file manifest in one SQLite pass and keep it with the graph snapshot keyed by database path and publication generation. Each query repeats discovery and content hashing, including transcript sidecars. This detects changes to the set of visible files as well as edits that preserve size and timestamps. `status` also verifies the published artifacts. MCP `repo_map` and `affected` may show an observation from the same database and generation for up to 15 seconds. They give its age and mark current freshness unknown until another scan.

Semantic caches include source inputs and non-secret effective backend, endpoint, model, judge, and prompt configuration. Cached and fresh semantic results use the same merge path. Community labels and deep links also fingerprint their effective inputs and configuration. Source changes invalidate deep edges; restoring them requires another run with `--deep`, which replays matching cache entries or generates fresh links.

CLI and MCP queries share a generation-keyed bounded snapshot cache per process. The LRU defaults to 3 entries (`ASTRIA_SNAPSHOT_CACHE_ENTRIES` 1..=16), keyed by database path and publication generation (`_meta.graph_generation`). A hit shares an immutable in-memory snapshot; a generation advance invalidates it. Unstamped databases bypass the cache. Each entry holds a complete node/edge snapshot; separate CLI invocations have separate caches.

## Source-to-answer walkthrough

The [architecture walkthrough](website/docs/explanation/architecture.md#from-source-files-to-an-answer) connects discovery, scoped reference resolution, SQLite publication, generation-keyed reads, seed disambiguation, traversal, token budgeting, and CLI/MCP delivery. It documents evidence classes and failure boundaries. The [AI workflow](website/docs/guides/ai-workflow.md) specifies how agents should query, verify source, assess impact, and refresh; machine-readable site exports use the released documentation snapshot and include dated blog context.

## Crate Responsibilities

| Crate | Responsibility |
| :--- | :--- |
| `astria-bolt` | Minimal hand-rolled Bolt client (PackStream, chunked framing, HELLO/RUN/PULL) for live Neo4j pushes — no driver dependency. |
| `astria-core` | Shared types (`FileType`, `GraphStats`), `AstriaError`, SQLite schema + migrations, path validation, sanitization, sensitive-path denylist. |
| `astria-paths` | Path normalization and `.astria` directory management. |
| `astria-detect` | File system scanning, `.astriaignore` support, and incremental change detection via SHA-256 hashes. |
| `astria-extract` | Tree-sitter AST traversal logic. Each language defines its own extraction rules (nodes, edges, docstrings). |
| `astria-embed` | Local semantic embeddings (fastembed/ONNX, no API key): `similar_to` edges and embedding-backed query recall. Optional (`--embed`). |
| `astria-build` | Persistent graph assembly; entity dedup (MinHash/LSH blocking + Jaro-Winkler verify) in `dedup.rs`. |
| `astria-cluster` | Deterministic community detection (stable labels, cohesion, modularity) using `petgraph`. |
| `astria-analyze` | God nodes, ranked surprising cross-community connections, blast radius (`affected.rs`, reverse reachability), code-health report (`health.rs`). |
| `astria-query` | Query engine: BFS/DFS (optionally directed), shortest path, explain, token-based node scoring, generation-keyed bounded snapshot cache shared per process. |
| `astria-mcp` | MCP stdio server exposing the graph to AI agents. |
| `astria-report` | Markdown generation for the final user-facing report. |
| `astria-semantic` | LLM semantic extraction, multi-backend (Claude / OpenAI-compatible / Gemini) with vision, chunking, and output validation. `--judge jev` wraps the selected engine with a TypeSafe System One judge layer: batch file gating before extraction, per-file re-judging of relations/node types with calibrated `confidence_score` on edges, and suggested-question ranking. |
| `astria-ingest` | URL ingestion (arXiv/tweet/webpage/image) with SSRF protection; SCIP support: the external-symbol side-car (`add --scip`) and the registered compiler-index store, indexer runners and call-binding pass (`astria scip`). |
| `astria-audio` | Audio/video transcription via the external `whisper-cli` binary (whisper.cpp) and `ffmpeg` demux — transcript markdown feeds the document extractor. |
| `astria-office` | Office document text extraction: `.docx` (via `word/document.xml`) and `.xlsx` (via calamine) become markdown for the document extractor. |
| `astria-gws` | Google Workspace shortcut ingestion: `.gdoc`/`.gsheet`/`.gslides` links are exported through the Drive API and become document nodes. Missing credentials degrade to a notice. |
| `astria-export` | Graph export: JSON, interactive HTML, GraphML, SVG, Neo4j Cypher (with push), FalkorDB openCypher (with Redis push). |

| `astria-pdf` | PDF text extraction. |
| `astria-napi` | The bridge between Rust and Node.js: pipeline orchestration (semantic enrichment, community labeling, deep linking), query surface, merge/diff, JSON/HTML/GraphML/SVG/tree/Cypher export, live Neo4j push, health and risk reports. |
| `astria-cli` | The Node.js-based user interface, responsible for argument parsing and installing AI skills. |

## Data Models

### SQLite Schema

The graph is stored in `.astria/db.sqlite` with the tables `nodes`, `edges`, `hyperedges`, `communities`, `file_manifest`, `extraction_cache`, `pipeline_runs`, `query_history`, `node_embeddings` (populated by `--embed` builds), `query_pairs`, and `_meta`.

The column-level schema is generated from `crates/astria-core/src/db.rs` into [website/docs/explanation/architecture.md](website/docs/explanation/architecture.md) by `scripts/generate-schema-docs.mjs`; the docs-sync CI check rejects drift in either place.

### Relationship Types

Relations are stored lowercase — filter `--relation` with exactly these spellings.

Speculative nodes (`stub`, `reference`) represent names the extractors could not resolve to a definition: a `stub` is created exactly when no file defined the symbol, and a `reference` is a dependency name rather than code. Neither owns a file, so both carry an **empty `source_file`** (`crosslayer::normalize_stub_loci` enforces this over the whole graph on every run). Borrowing the referencing file's path gave these nodes a plausible-looking source location, which propagated as file-to-file dependencies that do not exist in the source — a four-crate "import cycle", a false `File:` line in `explain`, and cross-community links to bare names. Consumers must treat an empty locus as "no single owner" rather than substituting one.

Structural (AST extraction):

*   `calls`: Function or method invocation (including Ruby method and singleton-method invocations). Name-derived endpoints are `RESOLVED`; ambiguous or missing targets are `INFERRED`.
*   `contains`: File/class/symbol containment (there is no `Defines` relation).
*   `imports`: Module or file level dependency. Name-derived file endpoints are `RESOLVED`; syntax extraction alone does not establish the endpoint.
*   `uses`: Variable or type usage.
*   `references`: Document/markdown links, identifier mentions, and memory documents citing nodes (from `save-result`).
*   `rationale_for`: A comment rationale linked to the code it explains.
*   `crate_depends_on`: Cargo workspace/path-dependency topology (from `Cargo.toml` ingestion).
*   `requires_env`: An MCP server config and the environment-variable names it declares (names only, never values).
*   `scip_impl` / `scip_typed` / `scip_def` / `scip_ref`: Symbols and relations recorded from a simplified SCIP index (`add --scip`); unresolved targets become stubs.

Cross-layer (deterministic post-build passes; edges carry context `crosslayer` and are re-derived on every pipeline run):

*   `references`: A document naming a package as a whole token (crate tables, package lists) → that package's node.
*   `entry_point`: A package → its conventional entry file (`src/lib.rs`, `index.ts`, `__init__.py`, ...), so the package layer reaches code.
*   `ffi_binding`: A TS/JS symbol importing the napi binding → the Rust function behind it (napi-rs camelCase ↔ snake_case).

Semantic & learned (opt-in):

*   `similar_to`: Local embedding similarity (`--embed`); powers semantic query recall.
*   `implements`, `depends_on`, `relates_to`, `uses`, `contains`: LLM semantic extraction (validated against this allowlist; anything outside it clamps to `relates_to`). Under `--judge jev`, the TypeSafe judge layer re-chooses these relations from the allowlist and stores a calibrated existence probability in `edges.confidence_score`.
*   `learned`: Promoted from recurring query pairs (the memory feedback loop).

Hyperedges (n-ary, stored in the `hyperedges` table):

*   `participate_in`: Links a community's top-degree nodes to the community group.
*   `shares_reference`: Groups identifier-shaped string literals shared across files.

## Persistence & Performance

*   **SQLite**: Chosen for its zero-config nature and robust ACID properties, making it perfect for local analysis.
*   **Incremental Rebuilds**: The system only re-extracts files that have changed, drastically reducing analysis time for large projects.
*   **napi-rs**: Provides near-native performance for the CLI while maintaining the ease of use of an npm package.

## Language Support

Language names, extensions, and parser registration are defined once in `crates/astria-core/src/languages.rs`. Discovery and extraction consume that registry. The language-support documentation is generated by `scripts/generate-language-support.mjs` from the registry and actual AST configs; `scripts/check-docs-sync.mjs` rejects drift. Extraction rules are defined in `crates/astria-extract/src/langs/`. Each language module provides a `LanguageConfig` specifying which AST nodes represent classes, functions, and relationships.

The registry currently defines 42 language configurations; the authoritative per-language table (names, extensions, AST coverage) is generated from it into `website/docs/reference/language-support.md` — this count is drift-checked by `scripts/check-docs-sync.mjs`, and the hand-maintained list that used to live here was removed after it fell 17 languages behind the registry.
