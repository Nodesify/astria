---
description: Look up callers, dependencies, related tests or code with a short evidence budget
argument-hint: "[question or symbol]"
---

Answer the following question about this project using Astria.

$ARGUMENTS

For a proposed edit, request `query_graph` with `context: true` for the symbol, then use `affected` before editing shared code. For other questions start with compact `query_graph` or `astria query`. If the request is empty, give a brief `repo_map` overview. For Git changes use `astria risk` directly. Follow only the relevant symbols, expand source on demand and cite file and line. Mention any unresolved or stale evidence.

Use `astria doctor` for setup issues and `astria status` for freshness. Check for active updates and paid enrichment before requesting a refresh.
