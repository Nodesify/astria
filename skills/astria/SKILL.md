---
name: astria
description: Find where code lives, trace callers and dependencies, locate related tests, or review the impact of a Git change with local, budgeted source evidence. Use for Astria requests and before changing a shared symbol.
license: MIT
---

# Astria

Start with the user's question. Prefer the connected Astria MCP tools. Use the CLI when a shell is available and the tool is missing.

- For a Git diff run `astria risk`, `astria risk --staged` or `astria risk --base <ref>` directly. Report consumers, tests and coverage gaps.
- For a broad overview use `repo_map` or `astria map`. For a focused question use `query_graph` or `astria query "<question>"`.
- For a proposed edit use `query_graph` with `question="symbol"`, `context=true`, `budget=500` or `astria context <symbol> --budget 500`. Select the exact ID on ambiguity. Check `affected` before changing shared symbols. Use `shortest_path` for connections.
- Start other queries compact. Expand with `view=signature` or `view=source`. Follow `nextCursor` for missing evidence. After publication restart paging. Stdio remembers snippets. On HTTP pass `snippetRefs` in `seen`. CLI accepts `--seen` or `--session <task>`.
- Verify the cited file and line. Treat stale relationships, inferred edges and test coverage as uncertain even when a file excerpt is verified. Use exact search for missing evidence.

If availability is unknown, check `astria status`. Build a missing local index with `astria run . --backend none` when appropriate. If the CLI is missing, suggest `npm install -g @nodesify/astria` and inspect available source. Preview managed repairs with `astria doctor --fix --dry-run`. Align CLI and hooks and reconnect MCP before rebuilding. Let active refreshes finish. Check the saved policy before `astria update .` as enrichment may cost money.
