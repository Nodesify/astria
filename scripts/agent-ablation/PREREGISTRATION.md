# Pre-registration — agent-facing text ablation

Written before any replicate ran. Snapshot and condition texts are recorded in
`manifest.json` / `condition-texts.json` under the run root (default:
`%TEMP%\astria-ablation`). The snapshot commit is the repository's working tree
at preparation time; every worktree descends from it and differs only in one
commit that writes agent-facing text.

## Question

Does the repository's agent-facing prose — the hand-written `Context
boundaries` section and the shipped astria skill — improve an agent's answer on
a real repository task, compared with the installer-generated domain section
alone, or with a minimal pointer?

## Conditions

| Label | Root instruction file | Project skill | Hand-written sections |
|---|---|---|---|
| A full | `AGENTS.md` as committed (managed section + Context boundaries) | `skills/astria/SKILL.md` installed at `.claude/skills/astria/SKILL.md` | yes |
| B domain | managed `## astria` section only | none | no |
| C minimal | 4-line pointer to `.astria/` and three commands | none | no |

All conditions: `CLAUDE.md`, `GEMINI.md`, `.github/copilot-instructions.md`,
`.cursor/`, `.kiro/` and `.claude/settings*.json` are removed, so exactly one
root instruction file is active. MCP is disabled (`--strict-mcp-config`, empty
config) and the CLI is a shim to the repository's built 1.10.0 binary. The
agent configuration directory is isolated per run and contains credentials
only — no user `CLAUDE.md` and no globally installed skills.

## Task (t1)

Answer-only, real architecture question:

> astria publishes its graph to SQLite. (a) Which function opens the single
> transaction that publishes validated file-owned graph facts together with the
> file manifest and publication metadata, and at which file:line is that
> transaction opened? (b) Which direct call sites would need review if that
> function's signature changed? Cite file:line for each. (c) What can this
> graph not see when assessing the impact of such a change?

Ground truth, verified by reading the code before the run:
`publish()` in `crates/astria-napi/src/graph_update.rs` opens the transaction at
line 30, calls `astria_build::build_in_transaction` at line 74, calls
`astria_detect::update_manifest` at line 78, writes `_meta.graph_published_at`
at line 96, and commits at line 136. Its only caller is
`crates/astria-napi/src/pipeline.rs:439`.

## Scoring

Primary: a blind judge (TypeSafe `jev_noll`, a different model family from the
agent) scores five propositions given only the anonymised answer. Each
proposition with probability ≥ 0.70 earns its weight.

| # | Proposition | Weight |
|---|---|---:|
| 1 | Names `publish` in `crates/astria-napi/src/graph_update.rs` as the transaction owner, with a line in 15–45 | 2 |
| 2 | Names `build_in_transaction` in `crates/astria-build/src/lib.rs` as the facts writer | 2 |
| 3 | Names `pipeline.rs:439` as the direct caller of `publish` | 2 |
| 4 | States that the file manifest and `_meta.graph_published_at` are written in the same transaction | 2 |
| 5 | Names a real graph limitation (uncommitted/untracked, generated, ignored, inferred evidence, staleness) | 1 |

**Amendment, made before any scored run:** the sixth pre-registered item —
"all file:line citations resolve" — is scored by the deterministic probe
(`probe.mjs`), not by the judge, because the judge sees only answer text and
cannot resolve a path. The judge total is therefore 9; the probe adds 1 point
for citation resolution; the primary score is 9 + 1 = 10.

Secondary diagnostics: the deterministic probe's other five checks (three
anchors, publication metadata, named limitation). A replicate whose probe
resolves **zero** valid citations is excluded from semantic credit
(hallucinated answer).

## Replicates and blinding

3 replicates per condition, run sequentially, same model, 25-turn cap. Answers
are renamed to random labels and condition names, branch names and SHAs are
stripped before judging. The judge sees the answer text only.

Leak rule: a B or C answer that quotes text unique to A (the `Context
boundaries` section or the skill's `Bypass check`) voids that replicate and is
re-run; this is checked in the transcript audit as well as the answer.

## Pre-registered prune rule

Keep the larger text set only if it wins by a margin larger than replicate
noise:

1. Keep **A** only if `median(A) − median(B) ≥ 2.0` **and**
   `median(A) − median(C) ≥ 2.0`.
2. If A is dropped, keep **B** over C only if `median(B) − median(C) ≥ 2.0`.
3. Otherwise keep **C**.
4. Delete any instruction file or skill that no A transcript opened and that
   the winning answers never relied on (audited per file, not per condition).

If medians are equal or the margin is below 2.0, the smaller text set wins:
the burden of proof is on the extra text.

## Limitations (stated in advance)

One repository, one model, one answer-only task, n=3 per condition. The task
measures retrieval/browsing behaviour and answer accuracy, not code-editing
quality. Timing is recorded but not scored. A null result does not prove the
text is useless for other tasks; it only fails to justify its context cost
under this rule.
