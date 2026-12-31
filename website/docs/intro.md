---
sidebar_position: 1
title: Introduction
description: Choose a first Astria command for local Git change review, repository queries or coding agents.
keywords: [astria, graphify, code review, git, callers, knowledge graph, mcp]
---

# Introduction

Astria is a local code review tool. It reads a Git diff, finds the functions that changed and points you to callers and tests worth checking.

## Choose a workflow

- **[Review staged changes](./getting-started#review-staged-changes)** — `astria risk --staged` compares two Git snapshots in memory.
- **[Explore a repository](./getting-started#build-a-local-graph)** — `astria run .` saves a graph in `.astria/` for repeat queries.
- **[Connect a coding agent](./getting-started#connect-a-coding-agent)** — `astria setup` writes agent configuration, installs Git hooks in a repository and builds or refreshes the graph as needed.

New to Astria? [Install the CLI](./getting-started#install) and try a staged review. You can do this without a saved graph or an API key.

## Follow a change to its callers

A change to a Rust helper in Astria affected how the parser identified calls. The review found two direct callers, including one inside the macro handler. An indirect path also reached a JavaScript walker. Reading the source revealed that JavaScript used a different branch.

[Reproduce the review](./getting-started#read-a-review) and open the cited lines to see which callers need attention. A path in the graph describes a connection. Runtime behavior depends on the code that executes.

## Find a guide

- **Developers** can look up [CLI commands](./reference/cli), check [language support](./reference/language-support) or [diagnose a stale graph](./reference/troubleshooting).
- **Agent users** can configure an [MCP client](./guides/mcp-and-agents), look up [MCP tools](./reference/mcp-tools) or follow the [evidence workflow](./guides/ai-workflow).
- **Maintainers** can inspect the [graph model](./reference/graph-model), read about [extraction and indexing](./explanation/architecture) or check the [retrieval measurements](./explanation/retrieval-validation).

## About the Graphify name

Nodesify previously published Astria as `@nodesify/graphify`. Install `@nodesify/astria` and run `astria run .` to build a new graph from source. The Python [Graphify](https://github.com/Graphify-Labs/graphify) project inspired Astria and is developed independently.
