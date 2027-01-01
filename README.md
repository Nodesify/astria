<div align="center">

# astria

**Find callers and related tests before you commit.**

[![CI](https://github.com/Nodesify/astria/actions/workflows/ci.yml/badge.svg)](https://github.com/Nodesify/astria/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/@nodesify/astria)](https://www.npmjs.com/package/@nodesify/astria)
[![npm downloads](https://img.shields.io/npm/dm/@nodesify/astria)](https://www.npmjs.com/package/@nodesify/astria)
[![docs](https://img.shields.io/badge/docs-latest-blue)](https://nodesify.github.io/astria/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Node](https://img.shields.io/badge/node-22-339933?logo=nodedotjs&logoColor=white)](https://nodejs.org/)
[![Ask DeepWiki](.github/assets/deepwiki-badge.svg)](https://deepwiki.com/Nodesify/astria)

[Docs](https://nodesify.github.io/astria/) | [Getting started](https://nodesify.github.io/astria/docs/getting-started) | [CLI Reference](https://nodesify.github.io/astria/docs/reference/cli) | [Architecture](ARCHITECTURE.md) | [Worked examples](worked/) | [Changelog](CHANGELOG.md) | [Release notes](https://nodesify.github.io/astria/blog) | [Security](SECURITY.md)

Built by [Nodesify](https://nodesify.com)

</div>

Astria, formerly `@nodesify/graphify`, is a local code review tool from Nodesify. It is independent of the Python [Graphify](https://github.com/Graphify-Labs/graphify) project.

Find an implementation, inspect its relationships, and assess a change before editing. Astria builds a local SQLite knowledge graph with deterministic Rust/tree-sitter extraction. CLI and MCP queries use the same retrieval engine; source locations and evidence classes make results inspectable. Structural analysis needs no API key. Local embeddings and remote semantic enrichment are optional.

Built and maintained by [Nodesify](https://nodesify.com/), a Malaysia-based software development and IT consulting company.

## Install

```sh
npm install -g @nodesify/astria
```

Node.js >= 22 is required. Prebuilt native binaries ship with the package; installation needs no Rust toolchain. macOS/Linux can also use `brew install nodesify/tap/astria` ([tap](https://github.com/Nodesify/homebrew-tap)).

In a Git repository with staged changes, review the diff against HEAD.

```sh
astria risk --staged
```

This compares both snapshots in memory without installing hooks or writing a
persistent graph. The summary highlights up to five direct references and
points to a related test when available. Use `astria risk --staged --json`
for all direct locations, historical evidence and indirect paths. Partial
reviews list known gaps and leave the score unset. Use `--strict` for CI
to fail on partial or unavailable coverage. See the
[worked change review](packages/astria-cli/README.md#review-a-real-change).

## Explore in a terminal

Run `astria` in your repository. Choose **Build a local index** to browse code,
or **Connect a coding assistant** to select agents and preview their configuration.
Search by symbol or file, inspect impact and related tests, then choose
**Copy this page** for the displayed page or **Copy CLI command** to repeat it.
**Review Git changes** lists the symbols in your working tree or staged changes,
or in the commits since a branch you name; open one to see its callers, related
tests and coverage notes, and step from any consumer into the index. `Esc` goes
back one step and keeps what you typed and selected; `Ctrl+C` leaves Explorer.
**Open in editor** opens the symbol's file at its line through `ASTRIA_EDITOR`
(for example `code -g {file}:{line}`) or `EDITOR`. A stale page offers **Refresh
index and reload** in place.

```sh
astria explore .                       # open a specific project
astria setup --interactive             # choose scope, assistants and hooks
astria setup --platform codex --dry-run # preview changes and conflicts
astria setup --cli-only                # local indexing only
```

For automation, `astria setup --platform codex --no-git-hooks --json` applies the plan and returns a first query. Use `--no-agent-hooks` to skip editor hooks. Run `astria doctor` to check versions and see repair steps. The [agent guide](website/docs/guides/mcp-and-agents.md) covers the Codex and Claude Code plugins.

On Linux, the glibc packages (`linux-x64-gnu`, `linux-arm64-gnu`) load on systems with glibc 2.34 or newer — Ubuntu 22.04, Debian 12, RHEL 9 and later — and bring their own ONNX Runtime, so nothing else needs installing. Alpine and other musl systems use `linux-x64-musl`.

Intel Mac (`darwin-x64`), musl Linux and `windows-arm64` builds omit local embeddings because ONNX Runtime has no prebuilt runtime there. Structural analysis works; `run --embed` reports that embeddings are unsupported. Check `astria status --stats --json` for `embeddingsSupported`.

## Use the graph

```sh
astria run .                                # build .astria/
astria map                                  # orient by source modules
astria query "where is request authentication implemented"
astria query "Who calls open_db?" --budget 500
astria query "Where is open_db defined?" --view source --json
astria callers open_db
astria callees open_db
astria tests open_db --depth 3
astria source open_db
astria context open_db --budget 500 --session db-edit
astria explain <node-id>                     # inspect a returned symbol
astria path <caller-id> <callee-id>           # follow relationships
astria affected <node-id>                    # assess a proposed change
astria update .                              # refresh after editing
```

For a proposed change, use `astria context <symbol>`. One page groups the definition, production callers, related tests and verified excerpts. Choose an exact ID if names collide. Only unchanged files can supply verified source after a local edit. Recheck stale relationships before relying on them.

`--session db-edit` reuses snippet references across CLI calls for that task. Omit the flag to reread source. To diagnose setup, run `astria doctor --fix --dry-run` and review the managed files before using `astria doctor --fix`.

Substitute a symbol from your project for `open_db`. Use `--view signature` for declaration details or `--view source` for short excerpts verified against the index. Reuse `snippetRefs` with `--seen` to skip lines you have read. The default text budget is 700 tokens. Use `--json` for node IDs and follow `nextCursor` when you need more results. Confirm important results against the linked source: name-derived call/import bindings are `RESOLVED`, and ambiguous targets remain `INFERRED`. `--detail high` restricts traversal to `EXTRACTED`/`DECLARED` facts. `affected` reports graph reachability; it cannot prove runtime behavior.

Exclude files with `.astriaignore` (gitignore syntax). Graphs and reports live under `.astria/`; read `graph_report.md` for orientation. Unchanged source reuses extraction caches, while updates reconcile references across the current corpus. After upgrading, align the CLI, MCP server and Git hooks before running `astria update .`. Check `astria status` for the running and indexed rule versions.

## Guides and evidence

- [Install and first graph](https://nodesify.github.io/astria/docs/getting-started)
- [Agent integration, MCP, skills and hooks](https://nodesify.github.io/astria/docs/guides/mcp-and-agents)
- [Wiki and exports](https://nodesify.github.io/astria/docs/guides/wiki-and-exports), [semantic enrichment](https://nodesify.github.io/astria/docs/guides/semantic-enrichment), [memory and learning](https://nodesify.github.io/astria/docs/guides/memory-and-learning)
- [CLI reference](https://nodesify.github.io/astria/docs/reference/cli), [graph model](https://nodesify.github.io/astria/docs/reference/graph-model), [troubleshooting](https://nodesify.github.io/astria/docs/reference/troubleshooting)
- [Worked examples](worked/) and [retrieval validation](website/docs/explanation/retrieval-validation.md), including known limitations

The [evaluation harness](scripts/bench/quality/README.md) separates file and declaration retrieval, delivered tokens, search/read cost and graph build time. Historical comparisons used tiny, exercised external sets and a single-pass search floor. New Requests and Commander questions are source-grounded, agent-authored, reserved and unexercised until their first explicit evaluation. No result establishes broad superiority or savings over a complete agent task.

## Architecture and languages

Rust workspace with 20 crates plus a Node.js CLI. Uses 42 registered language configurations; exact parser coverage and optional `lang-*` build features are described in [language support](https://nodesify.github.io/astria/docs/reference/language-support). See [ARCHITECTURE.md](ARCHITECTURE.md) for pipeline, caching and evidence contracts.

## Build from source

```bash
# Build Rust core
cargo build --release

# Copy the native library for the source CLI (Linux)
mkdir -p packages/astria-cli/dist
cp target/release/libastria_napi.so packages/astria-cli/dist/astria.node

# Build Node.js CLI
cd packages/astria-cli && npm ci && npm run build
```

See [Contributing](CONTRIBUTING.md#development-setup) for macOS and Windows native artifact paths.

Requires Rust 1.90+ (declared as `rust-version` in the workspace) and Node.js >= 22.

On Linux with glibc, a plain build links an ONNX Runtime that needs the `libstdc++` of GCC 13 or newer, which Ubuntu 24.04 and Debian 13 ship and older releases do not. To build a module that loads on Ubuntu 22.04, Debian 12 and RHEL 9 as well, as the published packages do, build against Microsoft's ONNX Runtime and keep it beside the module:

```bash
node scripts/fetch-onnxruntime.mjs x64 ort    # arm64 on aarch64; SHA-256 checked
ORT_LIB_LOCATION="$PWD/ort" ORT_PREFER_DYNAMIC_LINK=1 \
  RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN' cargo build --release
cp target/release/libastria_napi.so packages/astria-cli/dist/astria.node
cp ort/libonnxruntime.so.1 packages/astria-cli/dist/
```

## License

MIT — see [LICENSE](LICENSE).

Contributions are welcome and accepted under the [Contributor License Agreement](CLA.md) — see [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

Installation defaults to project scope: `astria install --platform codex --scope project`. Use `--scope user` explicitly for user-wide integrations. Run `astria doctor` after setup or upgrades. See the [installation lifecycle guide](https://nodesify.github.io/astria/docs/guides/installation-lifecycle) for supported platforms, upgrade, backup/restore and complete removal.
