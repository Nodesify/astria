---
sidebar_position: 5
title: Troubleshooting
description: Common issues — install problems, stale graphs, large-graph exports, and when a graph looks wrong.
keywords: [troubleshooting, faq, doctor, integrity, stale graph, native binary]
---

# Troubleshooting

```mermaid
flowchart TB
  S["Something looks wrong"] --> Q1{"Graph empty?"}
  Q1 -->|yes| R1["astria run ."]
  Q1 -->|no| Q2{"Results stale?"}
  Q2 -->|yes| R2["astria update . · watch · hook install"]
  Q2 -->|no| Q3{"No confident match?"}
  Q3 -->|yes| R3["Rephrase to code vocabulary<br/>or build with --embed"]
  Q3 -->|no| Q4{"Graph looks corrupted?"}
  Q4 -->|yes| R4["astria doctor --integrity"]
  Q4 -->|no| Q5{"Too much inferred content?"}
  Q5 -->|yes| R5["--detail high"]
  Q5 -->|no| R6["Check the section below"]
```

## The graph is empty or `graph_stats` reports 0 nodes

The graph has not been built in that directory. Read-only commands never create a `.astria/` directory — run the pipeline first:

```bash
astria run <path>
```

## Install fails or the native binary is missing

Run `astria doctor` (or `astria doctor --scope user`). It distinguishes missing native packages from binaries that are present but cannot load. Check [installation lifecycle](../guides/installation-lifecycle) for scope, permissions, lock recovery and upgrade steps.

- Node.js **>= 22** is required.
- No Rust toolchain is needed — the native core ships as prebuilt per-platform binaries via the package's optional dependencies. If your npm setup skips optional dependencies (`--no-optional`, an `omit=optional` in `.npmrc`), the binary never downloads; remove that and reinstall.

## Query results look stale

Every `query` output reports when the graph was last built, so you can judge freshness directly. To refresh:

```bash
astria update <path>          # incremental — only changed files
astria watch <path>           # or keep it fresh automatically
astria hook install           # refresh after commits, checkouts, and merges
```

The post-merge hook checks the complete `ORIG_HEAD..HEAD` range, including fast-forward pulls, rather than just the final commit. Changes to graph inputs can require a refresh even when the final commit does not touch source code. Re-run `astria hook install` after upgrading to replace installed hooks with the current implementation. Run `astria update .` once after upgrading so extraction-cache and symbol-identity changes are reflected in the graph.

## A query returns "No confident match"

The no-confident-match guard fired: none of the question's key (highest-IDF) terms appear anywhere in the graph, and no node matched even half of the question's terms — so any traversal would be seeded by an incidental word match ("handled" fuzzy-matching `handle_message()`) rather than an answer. The message names the terms it could not find.

That is the honest answer when the topic genuinely is not in the corpus (a payroll question against a repo with no payroll code). To get results anyway:

- Rephrase toward the code's own vocabulary — a symbol name, a file path, or the words a docstring would use.
- If a concept is present but shares no vocabulary with your question, build with `--embed` so semantic recall can bridge the gap (a qualifying embedding candidate bypasses the guard).
- To restore the historical always-traverse behavior for a run (e.g. measuring IR-style recall), set `ASTRIA_QUERY_SEED_FLOOR=off`. See [environment variables](./env-vars.md).

## `export --format html` refuses on a large repo

That is the safety limit: the default `--mode standard` interactive viewer is capped at 5,000 nodes and fails with an actionable message beyond that. Explicitly opt into the optimized viewer:

```bash
astria export --graph . --format html --mode large --out graph-view.html
```

## `add --postgres` fails

Postgres introspection shells out to `psql` (read-only over the pg system catalogs — no credentials are stored). Install the Postgres client and make sure it is on `PATH`.

## First `run --embed` is slow

The one-time ~615 MB local model download (jina-embeddings-v2-base-code, ONNX fp32). After it, embedding refreshes are incremental and fully offline. To relocate the cache (e.g. onto a persistent dir in CI), set `ASTRIA_EMBED_CACHE_DIR` — see [Environment variables](./env-vars).

## A graph looks wrong

Run `astria doctor --integrity` first — it is a read-only health report over the existing graph: dangling edge endpoints, self-loops, duplicate edges, unclassified files, and zero-cohesion communities. `--json` for tooling.

```bash
astria doctor --integrity --graph .
```

For noise from fixtures, generated code, or vendored assets, exclude them with a `.astriaignore` file (gitignore syntax) in the project root and rebuild.

## Too much inferred content in answers

Every edge carries a confidence class (`EXTRACTED` / `RESOLVED` / `INFERRED` / `SEMANTIC` / `AMBIGUOUS` — LLM enrichment edges are `SEMANTIC`; `RESOLVED` marks a source-extracted call uniquely bound to one definition). Use the high-fidelity tier to see declared facts only (`RESOLVED` bindings stay excluded — they are name inference, not compiler resolution):

```bash
astria query "..." --detail high
```

or `detail: "high"` on any MCP traversal tool.

## A historical token-size benchmark shows `<1×`

The historical comparison measured full-corpus size against delivered query text. On tiny corpora, that ratio may fall below 1×; it does not establish the cost of targeted source search or answer correctness. Current indexing does not print this comparison. Use the explicit retrieval-quality workflow for grounded retrieval measurements; see [Benchmarks and evidence](../explanation/benchmarks).

## The retrieval-quality numbers look low

They are measured, not estimated: the harness in `scripts/bench/quality/`
asks grounded questions through the real engine and scores whether the
expected file or symbol appears in the answer. Low recall@k usually means
the answer is *topically* right but surfaces hub nodes and doc headings
before the implementing code — a ranking problem, not an extraction one.
Re-run with `--embed` (semantic seeds change the candidate set), and prefer
`--detail high` to see declared facts only. The harness README documents
the miss mode and the ranking fixes in flight.

## Learned edges are connecting things I didn't declare

Learned edges are `INFERRED` by design — they record which node pairs your own queries keep connecting. They flow into clustering and exports, but any high-fidelity traversal filters them out. If they mislead, prefer `--detail high` for that session; they are always re-derivable from query history.
