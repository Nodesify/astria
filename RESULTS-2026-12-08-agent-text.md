# Agent-facing text audit — 2026-12-08

Scope: the text an agent is given or can cheaply open in this repository —
root instruction files, shipped skill files, agent/command prompts, and the
architecture/spec docs. Measurement snapshot: working tree at
`0b64212` (ablation snapshot). Sizes are LF-normalized bytes unless stated.

## 1. Inventory and classification

Tracked instruction surface (gitignored per-tool artifacts such as
`CLAUDE.md`, `GEMINI.md`, `.cursor/`, `.kiro/`, `.agents/`, `.zcode/` are
installer output, not repository text; see §2 for the stale-copy defect that
difference caused).

| File | Before | After | Classification | Action |
|---|---:|---:|---|---|
| `AGENTS.md` | 1,894 | 1,894 | managed block: restates tool list (now enforced); Context boundaries: judgment | kept |
| `.github/copilot-instructions.md` | 919 | 1,063 | restates managed block | regenerated: was stale |
| `skills/astria/SKILL.md` | 6,961 | 6,940 | command table: enforceable; language list/count: restates registry | list and count deleted |
| `packages/astria-cli/skills/skill.md` | 16,682 | 16,283 | staleness algorithm: restates CLI; language list: restates registry | JS block and list deleted |
| `packages/astria-cli/skills/skill-*.md` (8) | 25,962 | 23,710 | same staleness algorithm duplicated in each | 8 copies deleted |
| `agents/astria-architect.md` | 1,857 | 1,857 | procedural prompt; commands now checked | kept |
| `commands/astria.md`, `astria-risk.md` | 1,789 | 1,789 | procedural prompt | kept |
| **Total** | **54,970** | **53,474** | | **−1,496 B** |

Classification of the claims themselves:

- **Restates code or types (deleted).** The nine embedded
  `node -e "…mtimeMs…"` staleness scripts; the 22-name language list and its
  count (claimed **25**, registry defines **42**); the release procedure's
  enumeration of the three places the plugin version is written (now one
  script); the duplicated MCP tool list inside the Copilot copy.
- **Mechanically enforceable (converted, then checked).** MCP tool names
  against `crates/astria-mcp/src/lib.rs`; command names in skills, agents and
  commands against the CLI registrations; language-count claims against
  `crates/astria-core/src/languages.rs`; generated instruction blocks against
  their source constants; the supported-platform list and tool count in the
  agent-integration guide; every release-version copy against one script;
  relations, schema, env vars, CLI flags and cache contracts (existing
  `check-docs-sync`).
- **Irreducible judgment (kept).** Graph-first preference, the
  astria/OpenViking boundary policy, the evidence contract in
  `website/docs/guides/ai-workflow.md`, the hub/bridge bypass heuristic,
  release ordering and lockfile timing, and the architecture narrative.

Architecture/spec docs:

| File | Bytes | Enforcement |
|---|---:|---|
| `ARCHITECTURE.md` | 16,203 | crates, relations, counts, snapshot-cache contract checked by `scripts/check-docs-sync.mjs` |
| `website/docs/explanation/architecture.md` | 20,522 | same checks; source-to-answer walkthrough kept |
| `website/docs/guides/mcp-and-agents.md` | 11,030 | platform list, tool count, tool names now checked |
| `website/docs/reference/graph-model.md` | 9,833 | relation table checked both ways |
| `website/docs/reference/cli.md` | 42,470 | every command and long flag checked |
| `website/docs/reference/env-vars.md` | 15,139 | every read/documented variable checked both ways |
| `website/docs/reference/language-support.md` | 10,171 | generated |
| `website/docs/guides/ai-workflow.md` | 5,357 | judgment; kept |
| `docs/release-procedure.md` | 3,649 | step 1 now delegates to `scripts/check-release-versions.mjs` |
| `docs/project-review-*.md`, `docs/superpowers/plans/`, `RESULTS-*.md` | 67K | historical records; not loaded into agent context; kept |

## 2. Executable replacements

1. `packages/astria-cli/src/__tests__/agent-text.test.ts` — 205 assertions.
   Compares every generated instruction block to its source constant; every
   MCP tool named in the block to the server registry; every language-count
   claim to the registry; forbids embedded `node -e` staleness scripts; checks
   every `astria <command>` in skills, agents and commands against the CLI
   registry. Wired into `npm test`, which the CI `cli-test` job runs on three
   operating systems.
2. `scripts/check-release-versions.mjs` + 3 tests — one release-version
   contract for `package.json`, seven `optionalDependencies`, seven platform
   manifests, `plugin.json`, both marketplace declarations, `server.json` and
   the lockfile's CLI entry. It replaced two inline heredocs in
   `.github/workflows/release.yml` (~70 lines) and now also runs in CI on every
   push.
3. `scripts/check-docs-sync.mjs` check 10 — the agent-integration guide's
   supported-platform list, MCP tool count and tool names are registry facts,
   not prose to maintain.
4. Nine skill files: the staleness algorithm became
   `astria update . --if-stale 10` (verified to build a missing graph).

Defects the checks found immediately:

- `CLAUDE.md`, `GEMINI.md` and `.github/copilot-instructions.md` still listed
  six MCP tools after the tenth was added; only `AGENTS.md` was current.
- `skills/astria/SKILL.md` claimed 25 language configurations; the registry
  defines 42.
- The nine staleness scripts duplicated CLI behaviour and disagreed with it
  (30-minute file mtime vs the CLI's publication stamp).

## 3. Ablation design

Full protocol and the pre-registered prune rule live in
`scripts/agent-ablation/PREREGISTRATION.md`, written before any scored run.
Conditions, all from the same snapshot commit, differing only in one commit
that writes text:

| Condition | Root text | Project skill | Always-on tokens | If skill loads |
|---|---|---|---|---:|
| A full | `AGENTS.md` as committed (managed block + Context boundaries) | shipped skill installed | **~543** (443 + ~100 skill listing) | +1,655 |
| B domain | managed `## astria` section only | none | 247 | — |
| C minimal | 4-line pointer | none | 56 | — |

The skill body (1,655 tokens) is loaded only when the model invokes the
skill; the always-on cost is its name and description. Per-file costs for
docs an agent may open: `ARCHITECTURE.md` 3,557, site architecture 5,127,
`mcp-and-agents.md` 2,665, `graph-model.md` 2,301, `ai-workflow.md` 1,092,
`cli.md` 9,940, packaged skill 4,013.

Task t1 (answer-only): identify the single SQLite publication transaction, its
direct caller, and a graph limitation, with file:line citations. Ground truth
verified before the run: `publish()` in `crates/astria-napi/src/graph_update.rs`
opens the transaction at line 30, calls `build_in_transaction` at 74,
`update_manifest` at 78, writes `_meta.graph_published_at` at 96, commits at
136; its only caller is `crates/astria-napi/src/pipeline.rs:439`.

Three replicates per condition, isolated agent config (no user instructions,
no global skills, no MCP), answers blinded to `R01…R09`, five TypeSafe
propositions plus one deterministic citation point.

## 4. Results

The nine runs are queued behind the agent proxy's five-hour usage reset
(01:08). Scorecard, tool-use audit and leak check are appended in the follow-up
commit; the harness that produces them is in `scripts/agent-ablation/`.

## 5. Prune decision

Pending the pre-registered run. The enforceable parts of this audit do not
depend on it and are already in CI.

## 6. Limitations

One repository, one model, one answer-only task, n=3. The task measures
retrieval/browsing and answer accuracy, not code-editing quality. Timing is
recorded but not scored. A null result does not prove the text is useless for
other tasks; under the pre-registered rule it fails to justify its context
cost for this one.

## Appendix — every documentation file

Checked = a script fails when the claim drifts; how-to/judgment = procedures
and interpretation; record = dated measurements or history, not loaded into
agent context.

| File | Bytes | Class |
|---|---:|---|
| `ARCHITECTURE.md` | 16,203 | checked (crates, relations, counts, cache contract) + narrative |
| `README.md` | 7,795 | overview; crate/language counts checked |
| `CONTRIBUTING.md` | 10,456 | how-to (setup, release pointer) |
| `SECURITY.md` | 4,517 | policy |
| `CLA.md` | 3,937 | legal |
| `CODE_OF_CONDUCT.md` | 2,791 | policy |
| `CHANGELOG.md` | 130,385 | record (release notes) |
| `docs/release-procedure.md` | 3,649 | how-to; version step checked |
| `docs/project-review-2026-10-03.md` | 37,028 | record (historical review) |
| `docs/project-review-2026-10-07.md` | 5,696 | record |
| `docs/review-improvements.md` | 3,819 | record |
| `docs/superpowers/plans/*.md` (5) | 11,095 | record (historical plans) |
| `RESULTS-2026-10-16.md` | 9,899 | record |
| `RESULTS-2026-12-06.md` | 20,165 | record |
| `website/docs/explanation/architecture.md` | 20,522 | checked + walkthrough |
| `website/docs/explanation/benchmarks.md` | 20,182 | record |
| `website/docs/explanation/retrieval-validation.md` | 26,999 | record |
| `website/docs/getting-started.md` | 7,199 | how-to |
| `website/docs/guides/ai-workflow.md` | 5,357 | judgment (evidence contract) |
| `website/docs/guides/global-graph.md` | 2,367 | how-to |
| `website/docs/guides/installation-lifecycle.md` | 7,650 | how-to; install tests cover behaviour |
| `website/docs/guides/mcp-and-agents.md` | 11,030 | checked (platforms, tool count, tool names) |
| `website/docs/guides/memory-and-learning.md` | 2,668 | how-to |
| `website/docs/guides/semantic-enrichment.md` | 9,378 | how-to |
| `website/docs/guides/wiki-and-exports.md` | 7,612 | how-to |
| `website/docs/intro.md` | 3,683 | overview |
| `website/docs/reference/cli.md` | 42,470 | checked (commands, flags) |
| `website/docs/reference/directory-layout.md` | 3,658 | how-to |
| `website/docs/reference/env-vars.md` | 15,139 | checked both ways |
| `website/docs/reference/graph-model.md` | 9,833 | checked (relations) |
| `website/docs/reference/language-support.md` | 10,171 | generated |
| `website/docs/reference/mcp-tools.md` | 8,066 | checked (tool names) |
| `website/docs/reference/troubleshooting.md` | 6,233 | judgment |
