# @nodesify/astria

Astria, formerly `@nodesify/graphify`, is a local code review tool from Nodesify. It is independent of the Python [Graphify](https://github.com/Graphify-Labs/graphify) project.

Find callers and related tests before you commit. In a Git repository with
staged changes, run these two commands.

```sh
npm install -g @nodesify/astria
astria risk --staged
```

Node.js 22 or newer is required. Keep optional dependencies enabled for the
native binary. The command compares HEAD to the Git index in memory. It
needs no API key, agent setup, Git hooks or persistent graph.

## Review a real change

[Commit 8e1b8af](https://github.com/Nodesify/astria/commit/8e1b8af303fcb00cee44a288f0d9af49729aa57f)
changed `extract_callee_name`. Previously a Rust call such as
`serde_json::from_str::<Meta>(text)` could bind to `Meta`.
The [fix](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1386-L1397) reads the inner function instead.
To review the same change in a clone of [Astria](https://github.com/Nodesify/astria)
with both commits available, use the following range.

```sh
astria risk --base 69ff55f --head 8e1b8af
```

The first two locations in the summary are direct calls. The JSON report
also includes indirect paths and groups repeated calls by caller.

```text
crates/astria-extract/src/walkers.rs:497  rust_macro_token_calls() calls extract_callee_name() [RESOLVED]
crates/astria-extract/src/walkers.rs:1193  walk_calls() calls extract_callee_name() [RESOLVED]
```

Review the [macro handler](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L497) as well as the
[ordinary call walker](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/walkers.rs#L1188-L1195). Both call the changed
helper. The [JavaScript walker](https://github.com/Nodesify/astria/blob/8e1b8af303fcb00cee44a288f0d9af49729aa57f/crates/astria-extract/src/langs/javascript.rs#L244-L248)
also appears in the graph, but its branch uses `javascript_name`. Inspect the
branch before assuming that the Rust fix affects JavaScript.

Use `--json` for declaration ranges, all direct call sites and evidence paths. This diff includes a changelog edit outside
the structural model. In schema version 2, this is a `partial` review with an
unknown score. Local review exits 0 when it has usable evidence and 1 when
review is unavailable. Use `--strict` in CI to reject partial coverage.
`--json` separates comparison gaps from gaps shared by both revisions.

## Explore a repository

Run `astria` in a terminal or `astria explore ./project` to search by symbol
or file, inspect impact and copy a budgeted page of evidence. For guided setup
use `astria setup --interactive`. Preview automation with
`astria setup --dry-run --platform codex --json`.

- `astria run .` builds a local index only. For a former `.graphify/` project,
  build a new index from source with this command.
- `astria setup` also writes agent configuration and installs Git refresh
  hooks in a Git repository. Use `--no-git-hooks` to skip Git hooks.

```sh
astria map
astria query "where are sessions created"
astria query "Who calls open_db?" --budget 500
astria query "Where is open_db defined?" --view source --json
astria callers open_db
astria callees open_db
astria source open_db
astria tests open_db --depth 3
astria context open_db --budget 500 --session db-edit
astria explain <node-id>
astria affected <node-id>
astria path <caller-id> <callee-id>
astria status
astria update .
```

If a name matches several definitions, copy the exact ID for the intended
file and line into `astria affected`. An empty list covers only indexed
relationships within the selected depth and relation.

See `astria --help-all` for advanced commands and
[retrieval validation](https://github.com/Nodesify/astria/blob/main/website/docs/explanation/retrieval-validation.md)
for dated measurements and their limitations.

Running `astria run .` creates `.astria/` with:

- `db.sqlite` — the graph database
- `graph.json` — full graph export
- `graph_report.md` — report with hub nodes, communities, surprising connections
- `memory/` + `reflections/LESSONS.md` — the curated memory loop (see below)

### Explicit query seeds

`astria query "..." --seed <symbol>` (repeatable; also a `seeds` argument on the MCP `query_graph` tool) anchors the traversal at known symbols instead of keyword ranking — node id, label, bare name, or a unique source path all resolve. Unresolved seeds are reported (`unresolvedSeeds` in JSON, a header line in text), and when every supplied seed fails to resolve the query returns an explicit miss rather than silently falling back to keyword search.

### Retrieval and upgrades

Scoped code definitions survive semantic deduplication. JS/TS assigned functions retain binding names and bodies; Python implementations take precedence over overload declarations. Queries favor complete identifiers while honoring explicit requests for tests or documentation. Static receiver matching does not infer runtime types or aliases.

TypeScript member calls resolve through declared types — constructor parameter properties, typed fields, locals, and `new` initializers — including inherited members; ambiguous receivers stay unresolved, and these bindings are name/type-derived (`RESOLVED`), never compiler-proven. Interfaces are extracted with their members and dispatch to every implementing class via `dispatch` edges, marked INFERRED: possible implementations, not proven runtime calls. Member calls whose receiver type is known but whose member lives in another repository retain `receiver::type::<T>::<m>` evidence that the cross-repo global resolver links on a unique name+member match.

For a proposed change, use `astria context <symbol>`. One page groups the definition, production callers, related tests and verified excerpts. Choose an exact ID if names collide. Only unchanged files can supply verified source after a local edit. Recheck stale relationships before relying on them.

`--session db-edit` reuses snippet references across CLI calls for that task. Omit the flag to reread source. To diagnose setup, run `astria doctor --fix --dry-run` and review the managed files before using `astria doctor --fix`.

Replace `open_db` with a project symbol. Start with compact results or choose `--view signature` for declaration details. Pass prior `snippetRefs` back with `--seen` to avoid repeating source lines. The default text budget is 700 tokens. Ask for `structured: true` over MCP to include typed records.

`query --budget N` caps the full query text using `o200k_base`, including metadata. CLI and MCP share that text budget; MCP transport JSON is excluded. Budgets must fit metadata and the next complete record or the query returns an error. Use the returned `--cursor N` for the next page of node and edge records.

Extraction completeness is tracked per file — complete, partial (with the first parser-error lines), unsupported, skipped, or suspicious-empty — and surfaced by `astria status --stats`, `astria doctor --integrity`, and the MCP `graph_stats` tool, so a missing relationship is distinguishable from an incompletely-understood file. Community detection weights edges by their stored evidence (EXTRACTED > RESOLVED > INFERRED > SEMANTIC) so weak links cannot outvote strong structure, and query-usage `learned` edges never shape module boundaries.

After upgrading, run `astria update .` to refresh extraction and restore definitions removed by older deduplication. Discard old pagination cursors after an upgrade or graph rebuild.

### Project configuration (`.astria.toml`)

```toml
[languages]
".inc" = "PHP"      # remap an ambiguous suffix to a registered language
".tpl" = "TypeScript"
```

Remapped suffixes flow consistently through discovery, parser selection, watch, and cache identity; invalid entries warn and are skipped, and changing a mapping re-extracts exactly the affected files.

### Memory loop: save-result and reflect

`astria save-result` records a Q/A verdict (useful / dead_end / corrected, optionally a correction and cited node ids) into `.astria/memory/`. `astria reflect` aggregates those memories into `.astria/reflections/LESSONS.md` as actionable output: preferred sources (corroborated by multiple useful memories, most recent first), corrections to apply, known dead ends, contested evidence, and tentative findings awaiting verification — with citations of deleted nodes discarded automatically.

Verdicts also gate the learned-edge loop: a node pair promoted from repeated queries must be backed by at least one question that was not judged a dead end or correction, so repeated unsuccessful exploration never becomes an authoritative edge. Lessons stay experiential — they never merge into the structural graph facts.

### HTML visualization modes

HTML export defaults to `--mode standard`, matching the original Graphify viewer's 5,000-node safety limit. Graphs above that limit require an explicit large-graph export:

```bash
astria export --graph . --format html --mode large --out graph-view.html
```

Large mode uses precomputed positions and disabled physics, starts with key nodes visible, and provides debounced search plus a “Show all nodes” toggle. The `--mode` option only affects HTML export; JSON and GraphML remain unchanged.

## Supported languages

Python, JavaScript, TypeScript, Rust, Go, Java, C, C++, Ruby, Swift, Kotlin, Scala, PHP, C#, Lua, Haskell, Elixir, Bash, Dart, Zig, CSS, Terraform/HCL, PowerShell, Verilog/SystemVerilog, and Metal. See the [generated language table](https://nodesify.github.io/astria/docs/reference/language-support) for extensions and extraction details.

## AI platform integration

```bash
astria install --platform claude   # or: codex, gemini, cursor, copilot, aider, opencode, kiro, trae, zcode
```

## .astriaignore

Place a `.astriaignore` file in your project root (gitignore syntax) to exclude files from the graph.

## License

MIT

Installation defaults to project scope: `astria install --platform codex --scope project`. Use `--scope user` explicitly for user-wide integrations. Run `astria doctor` after setup or upgrades. See the [installation lifecycle guide](https://nodesify.github.io/astria/docs/guides/installation-lifecycle) for supported platforms, upgrade, backup/restore and complete removal.
