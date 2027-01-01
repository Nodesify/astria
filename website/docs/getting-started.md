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

1. Check the coverage summary and the changed symbols.
2. Open the suggested files at the reported lines. A caller can use the same function in several branches.
3. Use `astria risk --staged --json` to inspect all direct sites, indirect paths and related tests. Check coverage gaps before drawing a conclusion.

## Read a review

### Try a complete review

In a new directory, use a Bash shell with Git and a configured commit author. This example changes a price calculation that one other function calls.

```bash
mkdir astria-demo && cd astria-demo
git init -q
printf '%s\n' 'function subtotal(price) { return price }' \
  'function invoice(price) { return subtotal(price) }' > billing.js
git add billing.js
git commit -qm "Add invoice calculation"

printf '%s\n' 'function subtotal(price) { return price * 0.9 }' \
  'function invoice(price) { return subtotal(price) }' > billing.js
git add billing.js
astria risk --staged
```

Look for `subtotal` on line 1 and its direct caller `invoice` on line 2. Check whether every invoice should receive the discount. In this small repository the expected JSON status is `complete`. Run `astria risk --staged --json` to see the evidence for both revisions. An empty index diff gives `no-changes` and skips parsing.

### Review a mixed change

In a clone of [Astria](https://github.com/Nodesify/astria) with both commits available, review [the Rust parser fix](https://github.com/Nodesify/astria/commit/8e1b8af303fcb00cee44a288f0d9af49729aa57f).

```bash
astria risk --base 69ff55f --head 8e1b8af
```

The fix changed [`extract_callee_name`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1386-L1397) so that `from_str::<Meta>(text)` resolves to the function `from_str`. The summary highlights two direct calls. Add `--json` to inspect the indirect path as well.

- **Direct caller** [`rust_macro_token_calls`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L497) — The macro handler also calls the changed helper.
- **Direct caller** [`walk_calls`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1188-L1195) — The helper handles ordinary Rust calls.
- **Indirect caller** [`walk_javascript_function`](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/langs/javascript.rs#L244-L248) — The JavaScript branch of `walk_calls` uses `javascript_name`.

:::caution[Partial coverage]
The changelog edit is outside the structural model. The report still lists callers, with `status: "partial"` and `score: null`. In JSON, `coverageIssues` describes gaps specific to the comparison and `baselineIssues` lists gaps shared by both revisions. Local review exits successfully for partial results. For CI, add [`--strict`](./reference/cli#review-results) to reject partial coverage.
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

When several definitions share a name such as `run`, choose the candidate with the expected file and line. Copy its exact ID into `astria affected <node-id> --depth 1 --relation calls`. Confirm the target location in the response. An empty list means Astria found no direct calls to that definition in this index. Check source freshness, unresolved calls and runtime wiring before removing it. See the [query reference](./reference/cli#querying) for flags and [compiler indexes](./reference/cli#compiler-indexes) for more precise call resolution.

### Refresh after edits

```bash
astria status
astria update .
```

For continuous updates use `astria watch .`. Updates reuse the saved [indexing settings](./reference/cli#building-the-graph), including any paid enrichment you enabled. If the stored graph looks wrong, run `astria doctor --integrity` for a read-only check.

## Open Explorer

Run `astria` in a terminal, or use `astria explore ./project`. **Build a local index** is the first choice for a new project. **Review Git changes** also works before indexing: choose the working tree, the staged changes, or **Against a branch** for the commits since a base you pick from your branches, then open any changed symbol to see its callers, related tests and coverage notes and inspect a consumer in the index. A symbol the index does not know yet is reported; choose **Refresh index** to include working-tree changes.

1. Choose **Find a symbol** and type part of its name or file path. Every match shows its file and line; the focused one shows the full path.
2. Open **Edit context** for the definition, callers and related tests. Source excerpts start collapsed: choose **Show source excerpts** to read them on the same page. Use **Analyze impact** or **Related tests** to focus on one group.
3. For an open-ended question, choose **Ask a code question**. Start with the compact page and expand signatures or verified source as needed.
4. **Copy this page** copies what the page shows, so it includes source excerpts only after you opened them. **Copy CLI command** gives you a repeatable shell command that names the symbol. If no clipboard is available, the page is saved to a file in your temporary directory and the path is printed.
5. **Open in editor** opens the symbol's file at its line. Set `ASTRIA_EDITOR` to a command template such as `code -g {file}:{line}` or `vim {file} +{line}`; without it, `EDITOR` or `VISUAL` is used with the usual `+line` argument.

`Esc` goes back one step: from a followed symbol to the result you came from, with the same row selected, then to the symbol's **Inspect symbol** menu and the search you typed. `Ctrl+C` leaves Explorer at any prompt. **Back to Explorer** returns to the main menu. Copying keeps the menu open. When the index is stale, a page offers **Refresh index and reload** so you do not lose your place.

The session budget starts at your project setting or 700 tokens per page. On a terminal shorter than 50 rows it is fitted to the screen so a list page and its menu fit together; the **Session token budget** entry marks this, and a budget you set yourself is used as is. Explorer remembers the last 128 source references in memory. Choose **Show previously read source** to see skipped lines again. **Context usage** summarizes recent local calls.

## Connect a coding agent

Choose project or user scope, select assistants and opt into the hooks you want. Review the files, versions, indexing policy and possible conflicts before applying. Local embeddings may need a model download.

```bash
astria setup --interactive
astria doctor
```

Setup prints a 500-token edit context for an indexed symbol when available. Interactive setup offers to open Explorer after indexing. To preview a scripted installation, run `astria setup --platform codex --dry-run --json`. For Codex and Claude Code plugins, see [Agent integration](./guides/mcp-and-agents).
