---
sidebar_position: 2
title: Getting started
description: Install @nodesify/astria, build your first knowledge graph, query it, and keep it fresh — in under five minutes.
keywords: [install, npm, getting started, quickstart, astria]
---

# Getting started

Astria, formerly `@nodesify/graphify`, is a local code review tool from Nodesify. It is independent of the Python [Graphify](https://github.com/Graphify-Labs/graphify) project.

## Install

```bash
npm install -g @nodesify/astria
```

Requires no Rust toolchain on supported platforms — ships prebuilt native binaries via napi-rs. Node.js >= 22. Keep optional dependencies enabled. See [installation lifecycle](./guides/installation-lifecycle) for supported targets, upgrades and removal.

## Complete your first change investigation

For an existing Git repository, try `astria risk --staged` on a staged
change. It reads Git snapshots directly. Check the affected declarations,
callers and tests, then verify any coverage gaps in source.

This review needs no setup or persistent index. See the [worked change review](https://github.com/Nodesify/astria/blob/main/packages/astria-cli/README.md#review-a-real-change).

For local exploration alone use `astria run .`. If you previously used
`@nodesify/graphify`, this builds a new index in `.astria/` from source.
Run `astria setup` to write agent configuration and install Git hooks in
a Git repository. Use `--no-git-hooks` to skip Git hooks.
It detects installed coding agents, registers
the ones it finds, builds the graph when it is missing or stale, and runs a
budgeted repo-map query as a smoke test:

```bash
astria setup
astria status
astria query "where is request authentication implemented"
```

`astria setup` is the shortest path from install to a working agent session.
Use `--platform <name>` (repeatable), `--all`, `--scope user` or `--no-build`
when you want to control a step; `astria install` remains the integration-only
command. The first build is structural and needs no API key.

```mermaid
flowchart LR
  S["astria setup"] --> B["Build or refresh graph"]
  B --> Q["query · explain · affected"]
  Q --> V["Verify cited source"]
  V --> E["Edit code"]
  E --> U["astria update ."]
  U --> Q
```

Take an exact node ID from the answer, then run `astria explain <node-id>`
and `astria affected <node-id>` before editing its implementation. Open the
cited source to verify the behavior. After editing, run `astria update .`
(or let the installed hooks refresh it).

Each query node includes a retrieval reason in text and `retrievalReason` in
structured CLI/MCP output. This describes selection evidence, not a probability
that the answer is correct. Relationship confidence describes a separate fact:
`RESOLVED` is name-derived binding; `INFERRED` requires additional source review.
An absent relationship does not establish that no runtime dependency exists.

For compiler-backed precision, run `astria scip .` — it indexes a Cargo
project with `rust-analyzer scip` and a project with a `tsconfig.json` with
`scip-typescript` — then `astria update .`: receiver-method calls bind to the
definition the compiler names instead of a same-named stub, as `RESOLVED` at
score 0.9. An index made in CI is registered with
`astria scip --import <index-file>`, and `[scip] auto = true` in
`.astria.toml` indexes changed documents again during `update`. Run
`astria status` after source changes: it lists every registered index with
its stale-document count, and JSON status includes `recommendations` for
automation. `astria add --scip <index-file>` is the separate path that files
an index's external symbols as nodes of their own. See the CLI reference for
graph selection.

## Build your first graph

Drop into any project folder and run:

```bash
astria run .
```

This runs the full pipeline — detect → extract → build → cluster → analyze → report — and creates a `.astria/` directory containing:

- `db.sqlite` — the graph database
- `graph.json` — full graph export
- `graph_report.md` — report with hub nodes, communities, surprising connections

Combine building with a wiki export or embeddings in one step:

```bash
astria run . --wiki    # ...also export a markdown wiki to .astria/wiki
astria run . --embed   # ...also compute local embeddings (similar_to edges + semantic query recall)
```

## Keep it fresh

```bash
astria update <path>                    # Incremental rebuild (only changed files; regenerates an existing wiki)
astria watch <path> [--debounce 3000]   # Watch for file changes, auto-rebuild
```

`update` only re-extracts files that changed since the last run, so large repos rebuild in seconds.

## Query it

```bash
astria explain <node>                  # Explain a node and its connections
astria query "where does auth live"    # BFS traversal with a token budget
astria path <A> <B>                    # Shortest path between two concepts
astria affected <node>                 # Blast radius - what breaks if you change this node
astria map                             # PageRank-ranked repo map with top symbols
```

See the [CLI reference](./reference/cli) for every command and flag.

## Use it from AI agents

```bash
astria mcp          # Run MCP stdio server - query the graph from any AI agent
astria install --scope project  # Install integrations in this project
astria doctor                   # Verify runtime and setup
```

`mcp` exposes the graph over the Model Context Protocol, so any MCP-capable agent (Claude Code, Codex, Cursor, …) can query it — see the [MCP tools reference](./reference/mcp-tools) for the tool list. `install` writes skill files for your assistant of choice; the full setup (platforms, git hooks, the editor guard) is on [Agent integration](./guides/mcp-and-agents).

Supported platforms: `claude`, `codex`, `gemini`, `cursor`, `copilot`, `aider`, `opencode`, `kiro`, `trae`, `zcode`.

Git hooks can keep the graph fresh automatically:

```bash
astria hook install|uninstall|status
```

## Health, memory, and many repos at once

Three more loops worth knowing about (full flags in the [CLI reference](./reference/cli)):

```bash
astria doctor --integrity                        # read-only graph integrity report (--json for tooling)
astria health                          # code-health heuristics and staleness score
astria risk                            # impact of the current git diff
astria save-result "Q" --answer "A"    # curate a settled Q/A into graph memory
astria reflect                         # aggregate memory outcomes into LESSONS.md
astria run . --global --as myrepo      # merge this repo into the cross-repo global graph
```

`astria doctor --integrity` is the first stop when a graph looks wrong (see [Troubleshooting](./reference/troubleshooting)); `health` scores code-health heuristics, and `risk` assesses changed files before a PR. The memory loop (`save-result` → `update` → `reflect`) turns settled questions into graph nodes — curated, on top of the automatic learned edges (see [Memory and learning](./guides/memory-and-learning)). The [global graph](./guides/global-graph) merges many repos into one queryable store, unifying shared external symbols across repos.

## Excluding files

Place a `.astriaignore` file in your project root (gitignore syntax) to exclude files from the graph.

## Where the token savings come from

Indexing does not run token benchmarks automatically. The historical v0.8.0 benchmark compared about 333,000 corpus tokens versus 3,000 per query on this repository. That ratio describes delivered text size; it does not measure savings against targeted source search or establish answer correctness. On tiny corpora it may be below 1×. Run the explicit retrieval-quality workflow in the repository to measure grounded file and declaration retrieval.

Numbers vary per run and per corpus. See [Benchmarks and evidence](./explanation/benchmarks) for the historical measurements and [Retrieval validation](./explanation/retrieval-validation) for paired file recall, symbol retrieval, budget, and latency results.
