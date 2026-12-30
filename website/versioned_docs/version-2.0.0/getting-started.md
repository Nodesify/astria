---
sidebar_position: 2
title: Getting started
description: Install Astria, review a staged Git change and follow a caller to the source. Add a local graph or a coding agent when you need one.
keywords: [install, npm, code review, getting started, astria, graphify]
---

# Getting started

Install the CLI and review a staged change without building an index or configuring an agent.

## Install

Use **Node.js 22 or newer**. Leave optional dependencies enabled so npm can install the native binary.

```bash
npm install -g @nodesify/astria
```

On [supported platforms](./guides/installation-lifecycle) you can skip installing Rust. If the binary fails to load, run `astria doctor` and see [Troubleshooting](./reference/troubleshooting).

## Review staged changes

Stage the code you want to review in Git, then run this command from the repository root.

```bash
astria risk --staged
```

Astria compares `HEAD` with the Git index in memory. It leaves your working tree and any saved graph untouched. Use `astria risk` to include unstaged changes and untracked files.

1. Find the changed declaration in the report.
2. Open each direct caller at its file and line. Check how it uses the changed code.
3. Follow indirect paths and inspect related tests. Check the reported gaps before drawing a conclusion.

## Read a review

In a clone of [Astria](https://github.com/Nodesify/astria) with both commits available, review [the Rust parser fix](https://github.com/Nodesify/astria/commit/8e1b8af303fcb00cee44a288f0d9af49729aa57f).

```bash
astria risk --base 69ff55f --head 8e1b8af
```

The fix changed [`extract_callee_name`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1386-L1397) so that `from_str::<Meta>(text)` resolves to the function `from_str`. These three call sites illustrate how to read the results.

- **Direct caller** [`rust_macro_token_calls`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L497) — The macro handler also calls the changed helper.
- **Direct caller** [`walk_calls`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1188-L1195) — The helper handles ordinary Rust calls.
- **Indirect caller** [`walk_javascript_function`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/langs/javascript.rs#L244-L248) — The JavaScript branch of `walk_calls` uses `javascript_name`.

:::caution[Incomplete coverage]
This diff also changes the changelog, which is outside the structural analysis. Astria reports an unknown score and exits with code `1`. Use `--json` to inspect every finding and coverage gap.
:::

For a one-off review, you can stop here. The remaining workflows are optional.

## Build a local graph

For repeated questions about a repository, run these commands from the project root.

```bash
astria run .
astria map
astria query "where are sessions created"
```

The first command creates `.astria/db.sqlite`, `.astria/graph.json` and `.astria/graph_report.md`. If you used `@nodesify/graphify`, this builds a new index from source. Use `.astriaignore` at the project root to exclude paths with Git ignore patterns.

Take a node ID from a result and pass it to `astria explain <node-id>` or `astria affected <node-id>`. Open the cited lines to verify a relationship. See the [query reference](./reference/cli#querying) for flags and [compiler indexes](./reference/cli#compiler-indexes) for more precise call resolution.

### Refresh after edits

```bash
astria status
astria update .
```

For continuous updates use `astria watch .`. Updates reuse the saved [indexing settings](./reference/cli#building-the-graph), including any paid enrichment you enabled. If the stored graph looks wrong, run `astria doctor --integrity` for a read-only check.

## Connect a coding agent

Use this workflow when you want Astria to configure detected agents and install Git refresh hooks in your repository. To skip the hooks, use `astria setup --no-git-hooks`.

```bash
astria setup
```

Setup builds or refreshes the graph when needed. For manual MCP configuration or integration-only installation, see [Agent integration](./guides/mcp-and-agents). The [MCP tools reference](./reference/mcp-tools) lists the queries an agent can run.
