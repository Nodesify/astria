---
sidebar_position: 3
title: Agent integration
description: Connect AI coding assistants to the graph — MCP server, skill-file installers for ten platforms, git hooks, and the editor-side hook-guard.
keywords: [agents, mcp, claude, codex, cursor, hooks, hook-guard, skill files]
---

# Agent integration

The graph is most useful when your AI assistant reaches for it automatically. There are four integration surfaces, all local: the MCP server, skill-file installers, git hooks, and an editor-side guard.

## MCP server

```bash
astria mcp [--graph .]
```

Runs the MCP stdio server — ten tools for querying and assessing the graph from any MCP-capable agent. The full tool list, arguments, and example calls are in the [MCP tools reference](../reference/mcp-tools). Add it to your agent's MCP config:

```json
{
  "mcpServers": {
    "astria": { "command": "astria", "args": ["mcp"] }
  }
}
```

```mermaid
flowchart LR
  A1["Claude Code"] --> S["astria mcp · stdio"]
  A2["Codex"] --> S
  A3["Cursor"] --> S
  A4["Any MCP client"] --> S
  A5["Remote client"] --> H["HTTP MCP"]
  H --> S
  S --> Q["Shared query engine"]
  Q --> DB[(".astria/db.sqlite")]
```

## Skill files (`install`)

```bash
astria install [--platform claude] [--all]
astria uninstall [--platform claude] [--all] [--scope project|user]
```

Supported platforms: `claude`, `codex`, `gemini`, `cursor`, `copilot`, `aider`, `opencode`, `kiro`, `trae`, `zcode`, `vscode`, `windsurf`, `cline`, `roo`, `amp`, `pi`. `--all` installs (or removes) every platform in one run — multi-tool users don't need to know the flag per tool.

`install` writes the platform's skill files and injects an always-on `## astria` instruction block into `AGENTS.md` / `CLAUDE.md` — telling agents to query the graph before grepping and to run `update` after edits. The instruction block names both access paths: MCP tools when the `astria` server is connected, or the `astria` CLI from any agent. For the `claude` platform the block goes to the instructions file Claude Code already reads — an existing `CLAUDE.md`, else the existing `AGENTS.md` — because Claude Code ignores a project's `AGENTS.md` once a `CLAUDE.md` is present.

Most platforms get the astria MCP server registered automatically. Project-scoped JSON configs: `zcode` (`.zcode/config.json`), `claude` (`.mcp.json` — Claude Code asks you to approve it once), `cursor` (`.cursor/mcp.json`), `gemini` (`.gemini/settings.json`), `vscode` (`.vscode/mcp.json` — native workspace MCP, what Copilot inside VS Code uses), `trae` (`.trae/mcp.json`), `windsurf` (`.windsurf/mcp.json`), `kiro` (`.kiro/settings/mcp.json` — Kiro's documented workspace-scope config), and `opencode` (`.opencode/opencode.json`; the OpenCode freshness plugin drops into the auto-discovered `.opencode/plugins/`). The Copilot coding agent has no committed MCP config file — repository-level MCP for it is JSON pasted into the repository's Settings on github.com, so `install --platform copilot` writes the skill and instructions only. `pi` installs an auto-discovered extension (`.pi/extensions/astria.mjs (project scope; user scope uses ~/.pi/agent/extensions/)`) that registers the graph as **native pi tools** (`astria_query`, `astria_map`, `astria_explain`, `astria_path`, `astria_affected`) — pi's own philosophy is registered CLI-backed tools over MCP definitions, which also costs far less context — plus graph-refresh after write/edit and an `/astria` guidance command. Users of the `pi-mcp-adapter` extension additionally get the standard `.mcp.json` tools it reads. Codex project setup uses `.codex/config.toml`; `--scope user` selects `~/.codex/config.toml`. Installation appends a managed `[mcp_servers.astria]` table in the selected scope — never touching a hand-written one. The ten tools (`repo_map`, `query_graph`, `explain`, `get_neighbors`, `shortest_path`, `affected`, `god_nodes`, `list_communities`, `graph_stats`, `health`) then appear natively in every session for that project. Setup preserves unrelated configuration. `uninstall` removes integrations in its selected scope and retains shared resources needed by other recorded platforms. See [installation lifecycle](./installation-lifecycle) for scopes, diagnostics, upgrades, backups and removal.

Rerun install in the same scope after upgrading to refresh managed instruction blocks. Customized standalone files are retained and require manual resolution before proceeding.

## Install just the skill (skills.sh)

```bash
npx skills add Nodesify/astria
```

The repo's canonical skill - [`skills/astria/SKILL.md`](https://github.com/Nodesify/astria/blob/main/skills/astria/SKILL.md) - is indexed on [skills.sh](https://skills.sh), so any coding agent can pick it up without astria being installed. The skill is self-contained: on first use it checks for the CLI (`astria --version`); if it is missing but `.astria/` exists, it answers from the exported report and wiki as plain files; if there is no graph either, it offers the `npm install -g @nodesify/astria` install before doing any graph work - it never installs unprompted. `astria install` (below) remains the richer path for CLI users since it also wires MCP configs, hooks, and `AGENTS.md` blocks per platform.

## Claude Code plugin

In Claude Code, install the bundled MCP server, graph-first skill, slash commands and architect subagent:

```text
/plugin marketplace add Nodesify/astria
/plugin install astria@nodesify
```

Prerequisite: `npm install -g @nodesify/astria`. The plugin's MCP server and hooks run the installed `astria`, so the CLI must be on `PATH`. Then run `astria setup` once per project — it builds the graph and installs the project hooks; the plugin supplies the MCP registration, skill, `/astria` commands, subagent and the same SessionStart/PreToolUse/PostToolUse hooks (deduped against `settings.json`). See the repository's [plugin manifest](https://github.com/Nodesify/astria/blob/main/.claude-plugin/plugin.json) and [MCP Registry metadata](https://github.com/Nodesify/astria/blob/main/server.json).

## Docker and HTTP MCP

Build the repository's container image, then analyze or query a mounted checkout:

```sh
docker build -t astria .
docker run --rm -v "$PWD":/workspace astria run /workspace
docker run --rm -v "$PWD":/workspace astria query "auth flow" --graph /workspace
```

To serve MCP over HTTP on port 8620, set `ASTRIA_MCP_TOKEN` to your access token and pass it to the server:

```sh
docker run --rm -p 8620:8620 -v "$PWD":/workspace \
  astria mcp --http --host 0.0.0.0 --token "$ASTRIA_MCP_TOKEN" --graph /workspace
```

Binding a non-loopback address requires a token. Command flags, client authentication and origin settings are documented in the [CLI reference](../reference/cli).

## Git hooks

```bash
astria hook install|uninstall|status
```

Installs post-commit, post-checkout, and post-merge hooks. Relevant changes run `update . --quiet`; the hooks do not apply a time-based skip. Post-merge checks the complete `ORIG_HEAD..HEAD` range, so a fast-forward pull includes changes from every incoming commit. Changed graph inputs, including project configuration, can trigger a refresh. Indexing does not run token benchmarks automatically. Errors never break the Git operation. Re-run `astria hook install` after an upgrade to refresh the installed scripts.

Each hook runs the CLI that installed it — the absolute path recorded by `astria hook install` — so nothing is looked up in the repository or on `PATH` when you commit. If that CLI later moves or is removed, the hook says so at the next commit; `astria hook install` re-links it, and `astria hook status` and `astria doctor` report it.

The automations `astria install` writes follow the same rule. The Claude Code hooks use `astria` from `PATH`; they never run a `packages/astria-cli/dist/index.js` found in the repository being edited, nor ask `npx` to resolve one there. Three events are managed: `SessionStart` injects a budgeted repo map plus graph-first guidance, `PreToolUse` runs the grep/read guard, and `PostToolUse` refreshes the graph after edits (debounced and detached). Every managed entry carries `--managed`, so uninstall removes only what Astria wrote and a user's own `astria hook-guard …` command survives. The Claude plugin ships the same hooks in `hooks/hooks.json`; when plugin hooks and settings hooks both fire, the CLI hook commands dedupe by session/source and a shared debounce stamp. The Pi extension passes every tool argument as an array, so a question is data and is never parsed as a shell command. A Claude hook or Pi extension written before 1.7.1 is replaced the next time you run `astria install`.

Who should install them: anyone whose AI assistant queries this repo's graph — that's the workflow where staleness silently produces wrong answers. Casual CLI users can skip them without losing anything; `status` still flags a stale graph, and a deliberate `astria update .` refreshes on demand. Hooks are per-machine and per-checkout (only runs on machines where you ran `astria hook install`), and `uninstall` removes them cleanly.

## Editor guard (`hook-guard`)

```bash
astria hook-guard <mode>    # search | read | gemini
```

The editor-side companion to git hooks: a `PreToolUse` hook that nudges agents toward `query` before raw searches. `astria setup` and `astria install` wire the `search` and `read` modes into `.claude/settings.json`; the same hooks ship in the Claude plugin. Modes:

- `search` — intercepts grep-style calls (the Grep tool, or `grep`/`rg`/`ag`/`git grep` in Bash) and injects a mandatory nudge to check the graph first
- `read` — additionally watches source-file reads: when a file is newer than the graph build, it warns that the graph is stale and to run `update` before trusting answers
- `gemini` — compatibility mode for Gemini CLI, whose `BeforeTool` hook only understands allow decisions — there the guard installs but cannot nudge

Strict mode (opt-in, via `--strict` or `ASTRIA_HOOK_STRICT=1`) additionally denies **one** un-indexed read per session until the agent orients with a graph query (`query`/`explain`/`path`); after that, reads proceed uninterrupted for `ASTRIA_HOOK_STRICT_TTL` seconds (default `1800` — 30 minutes). The guard always **fails open**: any error means the tool call proceeds untouched. See [Environment variables](../reference/env-vars#hook-guard).

## The intended loop

1. `astria setup` once per repo — it detects installed agents, installs their integrations, builds the graph and proves a query works. `astria install` remains available when you want integration changes only.
2. Agents `query`/`explain`/`affected` instead of grepping (see [MCP tools reference](../reference/mcp-tools)); `SessionStart` puts the graph and that guidance in front of them.
3. Git hooks, the `PostToolUse` hook (or `watch`) keep the graph fresh after edits.
4. Repeated queries compound into `learned` edges — see [Memory and learning](./memory-and-learning).
5. `astria usage` summarizes local MCP calls, client-supplied triggers and timing. It lists calls without a current freshness check separately. It records no question text.
