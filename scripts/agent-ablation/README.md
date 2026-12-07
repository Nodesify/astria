# Instruction-text ablation

Measures whether extra agent-facing text earns its context cost. The protocol
and the prune rule are in `PREREGISTRATION.md`; run them in this order:

```bash
node scripts/agent-ablation/prepare.mjs --reps 3      # snapshot + worktrees + graphs
node scripts/agent-ablation/run.mjs --task t1         # 9 headless sessions
node scripts/agent-ablation/audit.mjs                 # files actually opened
node scripts/agent-ablation/probe.mjs                 # deterministic citation checks
node scripts/agent-ablation/blind.mjs                 # anonymise answers
node scripts/agent-ablation/judge.mjs                 # TypeSafe Jev, 5 propositions
node scripts/agent-ablation/score.mjs                 # medians + pre-registered decision
```

`prepare` snapshots the working tree as one commit without moving HEAD, then
creates one worktree per condition and replicate. Every worktree gets its own
graph (`astria run .`); the only committed difference is the worktree's text
commit. `run` uses an isolated Claude config directory — auth is copied,
user instructions, global skills and MCP servers are not — so condition C
cannot see A's skill.

Outputs land under `%TEMP%/astria-ablation` (override with `--root`):
`transcript.jsonl`, `answer.md`, `diff.patch`, `audit.json`,
`probe-t1.json`, `blind-map.json`, `judge.json`, `scorecard.json`.

The harness is deliberately not part of `npm test`: it spends model quota and
depends on a logged-in agent CLI. The checks it replaces in CI are in
`packages/astria-cli/src/__tests__/agent-text.test.ts`,
`scripts/check-release-versions.mjs` and `scripts/check-docs-sync.mjs`.
