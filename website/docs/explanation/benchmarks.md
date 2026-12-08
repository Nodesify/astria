---
sidebar_position: 2
title: Benchmarks and evidence
description: Measured token-reduction numbers, methodology, the head-to-head against the original Python Graphify, and the embedding experiment — all reproducible.
keywords: [benchmarks, token reduction, performance, methodology, evidence]
---

import BenchmarkSnapshot from '@site/src/components/BenchmarkSnapshot';

# Benchmarks and evidence

For the latest source validation, see [retrieval validation](./retrieval-validation.md) — latest paired run December 6, 2026: the 1.8.0 development tree vs Graphify 0.9.119, ten suites, astria winning or tying all ten — including symbol diagnostics and performance tradeoffs.

The tables below are historical measurements with the methodology and limitations recorded here. This page collects the canonical numbers (v0.8.0), the methodology behind them, and a head-to-head against the Python Graphify project that inspired it.

## Validation after the 1.8.0 review (6 December 2026)

The review of 1.8.0 recommended five fixes; all were implemented and measured
on one Windows workstation. Complete data with reproduction commands lives
in `RESULTS-2026-12-06.md` in the repository; the headlines:

| Measurement | Result |
|---|---|
| Cold build, this repository's graph | **57 s → 8 s**; the cluster stage alone 42.4 s → 1.0 s on an identical graph |
| Cold build, 47,800-node Vue monorepo | **170–185 s → 80–91 s**; the cluster stage alone 81.5 s → 2.1 s |
| Paired retrieval vs Graphify **0.9.119**, 10 non-reserved suites | astria **wins or ties all 10** on file recall@5 (6 wins, 4 ties); definition recall@5 18 of 28 vs 5 of 28; 0 over-budget responses vs Graphify over on 88 of 128 |
| Build time in the paired run | astria faster on every corpus (self 7.5 s vs 20.2 s); in October Graphify was faster on 7 of 8 conditions |
| Qualified Rust calls left unbound, this repository | workspace-rooted **537 → 69**; the rest have no definition node or sit in `#[path]` modules |

Single observations throughout, as in every section of this page: each cold
build cell is one observation, repeated across two to five runs per variant
in both orders; each retrieval cell is one observation, and the external
sets are small.

## Release-candidate validation (16 October 2026)

The full pre-release battery ran on one Windows workstation against the
develop tree carrying all thirteen Graphify-inspired backlog features
(typed receiver resolution, interface dispatch, project-aware imports,
evidence-weighted clustering, extraction completeness reporting, memory
gating, and the rest). Complete data with reproduction commands lives in
`RESULTS-2026-10-16.md` in the repository; the headlines:

| Measurement | Result |
|---|---|
| Token parity vs Graphify (same corpus, same o200k_base tokenizer) | astria **1,597 avg tokens / 2,875x reduction** vs Graphify 1,783 / 2,575x (~11% fewer tokens per answer) |
| Paired retrieval, 10 non-reserved suites | astria **wins or ties all 10** on file recall@5; definition recall@5 40–100% vs ~0%; 0 over-budget responses vs Graphify over on 6/10 suites |
| Self-corpus quality gate | **PASSED** — hit@5 0.800, recall@5 0.743 (floor 0.50), 35/35 answered, 0 budget violations |
| LoCoMo memory, full 1,977 questions | recall@5 **83.6%**, MRR 0.717 — within a point of the shipped 1.0.6 |
| Version A/B, v1.2.0 → this build | **no regressions**: build 0.99x, no-op update 0.93x, queries 0.78–0.91x, explain 0.63x |
| Functional tests | 618 Rust + 621 TypeScript, **0 failures** |

The same token-parity snapshot regeneration also ran locally
(`scripts/bench/run-snapshot.mjs`); the published snapshot below comes
from the CI workflow on dedicated runners.

## How the token benchmark works

The historical token-size benchmark measured this comparison:

```mermaid
flowchart LR
  subgraph Corpus side
    M["File manifest sizes"] --> CT["Corpus token estimate<br/>4 chars per token"]
  end
  subgraph Query side
    Q["Five fixed questions"] --> E["Query engine"]
    E --> AT["Answer text tokens"]
  end
  CT --> R["Reduction ratio<br/>corpus ÷ query"]
  AT --> R
  subgraph Parity check
    C2["Same corpus, both tools"] --> T["Shared o200k_base tokenizer"]
    A2["Both tools' answers"] --> T
    T --> P["token_parity block<br/>directly comparable"]
  end
```

- **Corpus side** — the real file sizes from the extraction manifest, converted with a fixed chars-per-token estimate. This is a full-corpus size reference; agents typically use targeted search and read only selected files.
- **Query side** — five fixed questions are run through the actual query engine and the answer text is counted. No sampling, no hand-picked best case.

On tiny corpora this ratio can fall below 1×. Indexing no longer runs or prints this synthetic benchmark automatically; current retrieval checks run through the explicit quality workflow below.

The historical estimate used a 4-chars-per-token heuristic. The [live snapshot](#live-benchmark-snapshot) additionally reports a `token_parity` block: both tools' corpus and query tokens re-counted with **one shared tokenizer** (o200k_base via js-tiktoken), so the snapshot's absolute numbers are directly comparable — the divergence between the two tools' own corpus estimates (~87k vs ~158k on the same files) is estimator, not bytes.

## Canonical numbers (v0.8.0)

Two corpora, fresh runs, same machine:

| Corpus | Files | Corpus tokens | Nodes / edges | Communities | Avg query cost | **Reduction** | Build time |
|---|---|---|---|---|---|---|---|
| this repository @ `44560ae` | 191 | ~333,000 | 2,063 / 7,546 | 428 | ~3,043 | **109.6×** | 5.8 s |
| original Python Graphify @ `91f4d12` | 90 entries | ~158,000 | 1,479 / 5,789 | 161 | ~3,058 | **51.6×** | 4.7 s |

Numbers vary per run and per corpus (file mix, repo size, and how chatty query answers are all matter). Older pages and release notes quote measurements from earlier versions and smaller file sets — for example 73–79× and 40.2× in the original worked examples. Treat those as dated records; the table above is canonical for v0.8.0.

## Head-to-head vs the original Python Graphify

The [original Graphify](https://github.com/safishamsi/graphify) (© Graphify Labs, dual-licensed Apache-2.0/MIT) is the Python project that inspired astria — an independent implementation, not affiliated with or endorsed by Graphify Labs. Both tools were run **on the same corpus** — the original's own repository at commit `91f4d12` — with the structural pipeline only (no LLM enrichment on either side), each driven the way its own documentation drives it.

| Metric | original Graphify (`91f4d12`) | astria 0.8.0 |
|---|---|---|
| Build time (wall) | 21.9 s (20.3 s of it build+cluster+analyze in Python/networkx) | 4.7 s |
| Nodes | 719 | 1,479 |
| Edges | 1,196 | 5,789 |
| Communities | 45 | 161 |
| Token benchmark (own methodology) | 50.1× (~1,738 tok/query) | 51.6× (~3,058 tok/query) |

Honest reading:

- **Speed**: ~4.7× faster end-to-end. The original spends most of its time in Python/networkx build and clustering; ours is a native Rust core with SQLite persistence.
- **Graph density**: ours extracts ~2× the nodes and ~4.8× the edges — `Imports`/`Uses`/`Defines` edges in addition to calls, plus file-aggregate nodes. That yields finer communities (161 vs 45); the original's Leiden clustering merges more aggressively. Denser is not automatically better — it is a different granularity trade-off.
- **Token reduction**: effectively identical (50.1× vs 51.6×). Each tool measured with its own benchmark implementation (ours follows the same methodology); the absolute corpus-token estimates differ (~87k vs ~158k) because the estimators differ, so the ratio — not the absolute tokens — is the comparable metric.

## Version-to-version A/B (October 2026)

The head-to-head above compares tools; this section compares **astria against itself** across the 3 October 2026 project-review backlog (`d43bc92` → `e12af80`): 36 defects and 6 engineering improvements, then a validation pass that found and fixed 17 incomplete items plus one performance regression. The harness lives in `scripts/bench/ab/` — same corpus, same machine (local Windows box, release builds), interleaved rounds, medians of three after a warmup. Corpus: this repository's own source (1,193 files, ~30 MB).

| Phase (median, ms) | `d43bc92` (before) | `e12af80` (after) | Delta |
|---|---:|---:|---:|
| Cold `run` (full build) | 14,833 | 15,279 | +3.0% |
| No-op `update` | 14,023 | 13,947 | −0.5% |
| First query (loads graph) | 774 | 609 | −21% |
| Warm queries 2–5, same process | 264–308 | 181–194 | −29% to −40% |
| Repo map | 57 | 8.6 | **−85%** |
| Explain node | 67 | 13 | **−80%** |
| God nodes | 107 | 90 | −16% |
| Export JSON | 205 | 194 | −6% |
| Export HTML | 58 | 62 | +6% (noise) |

Graph output is equivalent: 21,039 edges on both sides, 4,486 vs 4,483 nodes (case-preserving ids keep previously-merged case-twin definitions distinct), 242 vs 245 communities.

Reading:

- **Builds at parity.** The backlog added correctness work (edge provenance, `_meta` in exports, publication generation stamping) but no hot-path overhead; the +3% cold-build figure is within run-to-run noise on this box.
- **Reads 1.2–7× faster.** The gains come from the publication-generation snapshot cache (R02): graph-loading tools stop paying an O(V+E) reload per call within a process. Repo map ~7×, explain ~5×, repeated queries ~1.4× (scoring, not loading, dominates the rest).
- **The harness earned its keep.** It caught that no-op updates republished the entire graph on every run: files with no extractor (svg/png) are labeled `media` by the engine and were counted as deferred media waiting on tooling, so the pending-retry set never emptied. Fixed in `e12af80` — deferred extraction now applies only to actionable files (transcribable media, workspace shortcuts).
- **A pre-existing cost, unchanged by the backlog:** a no-op update takes ~14s in both versions because clustering, analysis, report, and artifact export rerun on every pipeline invocation even when nothing was rebuilt — a future optimization target.

### Follow-up A/B (72c469a + follow-up review fixes, 4 October 2026)

A second review pass over the backlog's result found six further issues (publication-time cache invalidation, timestamp-only freshness, containment-blind health heuristics, single-slot snapshot cache thrashing under multi-project MCP, retrieval evidence gaps, documentation drift) — tracked as U1–U6 in `docs/project-review-2026-10-03.md`. The same harness re-measured the fixed tree against `72c469a` (the backlog exactly as shipped). Corpus refreshed to the current source (1,205 files, ~59 MB; the repo's committed prebuilt npm binaries excluded); release builds, warmup plus three interleaved rounds, medians.

| Phase (median, ms) | follow-up fixes | `72c469a` (baseline) | Delta |
|---|---:|---:|---:|
| Cold `run` (full build) | 15,013 | 14,391 | +4.3% |
| No-op `update` | 13,154 | 12,794 | +2.8% |
| graphStats | 5.8 | 8.0 | −28% |
| First query | 356 | 357 | −0.5% |
| Warm queries 2–5, same process | 122–144 | 125–150 | −2% to −12% (mixed) |
| Repo map | 6.8 | 6.2 | +9% (noise) |
| Explain node | 11.5 | 12.6 | −8% |
| God nodes | 53.9 | 55.0 | −2% |
| Export JSON | 156 | 155 | parity |
| Export HTML | 44 | 45 | −3% |

Graph output is identical on both sides: 4,589 nodes, 21,499 edges, 231 communities — the follow-up changes behavior (generation stamping, coverage verification, health scoring), not extraction.

Reading:

- **Build paths pay a small, deliberate cost.** Cold +4.3% and no-op update +2.8% (~0.4–0.6 s) buy correctness: one `git rev-parse` spawn to stamp commit provenance inside the publication transaction, the before/after community-membership comparison that decides whether clustering changed content, and the edge-count probes that gate mid-run generation advances. No-op updates still skip all re-extraction.
- **Reads at parity or slightly better.** Both sides already carry the publication-generation snapshot cache (the first A/B's win), so parity is the expected result — it confirms the single-slot-to-LRU change adds multi-project capacity at no single-project latency cost.
- **The health-score drop is the fix, not a regression.** On this same graph the old heuristics score 75 with **zero** unreachable symbols (containment edges made every definition "reachable") and always exactly five hubs; the corrected ones score 55, surface 15 genuine dead-code candidates, and flag only hubs whose usage degree clears max(10, the graph's 95th percentile). The score's meaning changed deliberately — see the health section of the architecture notes.

## Live benchmark snapshot

The table below is **regenerated automatically**: run **Benchmark snapshot → Run workflow** from the [Actions tab](https://github.com/Nodesify/astria/actions/workflows/bench-snapshot.yml), and the workflow runs both tools on a fresh GitHub runner, commits the updated snapshot JSON, and redeploys this site. The snapshot measures the installed release; proposed-source quality is checked separately.

<BenchmarkSnapshot />

CI runners are shared hardware, so treat snapshot numbers as trend data; the manual workstation run in the table above remains the detailed reference (it also includes the embedding experiment below).

## The embedding experiment

`--embed` adds a local embedding model (no API key, offline after a one-time ~615 MB download; `jina-embeddings-v2-base-code` since the 2026-09 model swap — code + English trained, chosen because a natural-language description must rank its true function among thousands of code nodes, the exact failure measured for the previous general-prose model). The off/on numbers below predate the swap (v0.8.0, bge-small-en-v1.5) and are kept for the structure-size comparison:

| Corpus | without `--embed` | with `--embed` |
|---|---|---|
| this repository | 428 communities, 7,546 edges | **201** communities, 10,781 edges (**+3,235** `similar_to`) |
| original Graphify corpus | 161 communities | **91** communities (**+2,453** `similar_to`) |

Findings: `similar_to` edges consolidate communities by **44–53%** on both corpora, and the token ratio is unchanged (~109× / ~51.5×) — this experiment shows different graph structure and similar output size; it does not establish a retrieval-quality improvement. The model swap's retrieval effect is measured by the RepoQA embed arm (`scripts/bench/open/repoqa.mjs`, `EMBED=1`) — the reserved semantic-seed needle hit that was 0/10 under bge-small is its headline metric.

## Retrieval quality — not just compression

Cost says the graph is cheap; retrieval quality says whether it answers *well*. Three measurements live under `scripts/bench/`:

**Repository retrieval (schema v3)** (`scripts/bench/quality/`) reports exact-file hit@k, true recall@k across all expected files and MRR, plus separate exact-declaration recall/MRR when grounded declaration locations are supplied. All questions remain in the denominator, including failed queries. Historical scores labeled “recall” measured first file-or-symbol hits and omitted errors; they are not schema v2 measurements. Historical September measurements retain their schema-v2 protocol. The new schema-v3 iterative baseline and reserved cases have not been evaluated; see [retrieval validation](./retrieval-validation.md).

**External comparison** (scripts/bench/external/) pins Click, Express, ripgrep, Requests and Commander to immutable commits and supplies source-grounded questions. The 24 new Requests/Commander cases are agent-authored, reserved and unexercised. The external suite compares graph retrieval, a separately versioned single-pass floor and bounded iterative source search at equal budgets. The paired runner compares Astria with the original Graphify at 1000- and 4000-token budgets using the same o200k_base tokenizer and clipping rules. See [retrieval validation](./retrieval-validation.md) for published results and limitations (latest paired run: astria 1.1.0 vs Graphify 0.9.77, October 6, 2026); these small sets do not establish broad reasoning quality.

Full-corpus/query ratios measure context size, not actual agent token savings. Schema v3 records graph construction separately from retrieval and captures bounded search-output/read costs; filesystem bytes scanned and end-to-end task completion remain unmeasured. See [the harness methodology](https://github.com/Nodesify/astria/tree/main/scripts/bench/quality) for reproduction and limitations.

**Source quality gate** (`quality.yml`) builds the native module and CLI from each proposed checkout and requires self-corpus recall@5 of at least 50%. Reports record CLI version, checkout commit and dirty state, corpus revision, golden hash and query settings. The installed-release snapshot is a separate workflow and cannot validate proposed changes.

**Blind LLM judging** (`scripts/bench/quality/promptfoo/`) — astria and the original Graphify answer the same golden questions; an LLM rubric grades each answer without knowing which tool produced it. Wired into the benchmark snapshot workflow as a gated step, and **deliberately restricted to the maintainer**: it runs only on a manual `Run workflow` dispatch by the maintainer account with the `OPENROUTER_API_KEY` secret set to an **OpenRouter** key (judge model: any OpenRouter model — set the repo variable `JUDGE_MODEL` under Settings → Actions → Variables, e.g. `openrouter:anthropic/claude-3.5-haiku`; default `openai/gpt-4o-mini`), uploading the graded results as a workflow artifact. Automated runs and pull requests never call a paid API: fork PRs neither trigger this workflow nor receive secrets, and push-triggered snapshots skip judging.

First verdicts landed September 28 via the deterministic blind judge `scripts/bench/quality/blind-judge.mjs` (TypeSafe System One, `jev-latest`): on the 35 self-corpus questions, astria answers graded 100% PASS against Graphify's 77.1% PASS (mean score 1.92 vs 1.61 of 2). The same answer pairs re-graded the same day by the organizationally independent promptfoo/OpenRouter judge (`gpt-4o-mini`, strict rubric) put astria at 77.1% pass vs Graphify 65.7% — a narrower but agreeing ordering, stricter on both tools. Single judge, single run each — not statistical claims. Details and limitations: [retrieval validation](./retrieval-validation.md#blind-answer-correctness-judging-typesafe-september-28). The key was funded again in September 2026; a maintainer dispatch can re-run the independent grader at any time.

**Memory retrieval — LoCoMo** (`scripts/bench/memory/`) — the evidence-referenced protocol the original publishes (snap-research LoCoMo, ACL 2024): ~2,000 QA pairs over 10 long conversations, ingested as `.astria/transcripts/` sidecars. `prepare-locomo.mjs` fetches and converts (1,977 pairs with resolvable evidence); `run-locomo.mjs` builds the graph and scores evidence-file recall@k / MRR, optionally with LLM-judged answer correctness. Dataset is CC BY-NC 4.0 — research use.

## Worked examples, including what went wrong

Two full runs with generated reports, graphs, and honest reviews of failure modes (unhelpful community labels, fixture noise, stub-noise connections):

- [The tool on itself](https://github.com/Nodesify/astria/tree/main/worked/astria) — 78.8× on the (then smaller) tree
- [The tool on the original Python Graphify](https://github.com/Nodesify/astria/tree/main/worked/graphify-python) — 40.2×, pinned commit
- [Head-to-head raw data](https://github.com/Nodesify/astria/tree/main/worked/head-to-head) — methodology, machine-readable `results.json`, the original tool's own benchmark output

## Reproduce

```bash
npm install -g @nodesify/astria

# self corpus
git clone https://github.com/Nodesify/astria && cd astria
astria run . --backend none
node scripts/bench/quality/run-quality.mjs --astria astria
astria run . --embed    # embedding experiment

# Graphify's repository — the head-to-head corpus
git clone https://github.com/safishamsi/graphify corpus && cd corpus && git checkout 91f4d12
astria run .            # ours
# the original is driven per its skill.md: detect -> extract -> build -> cluster -> analyze -> report
# and measured with its own: graphify benchmark graphify-out/graph.json
```
