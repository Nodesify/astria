---
sidebar_position: 4
title: Evaluation metrics
description: Consolidated comparison of every measured astria metric — token economy, retrieval quality, budget compliance, answer correctness, build and query latency — against baselines, with protocol and limitations.
keywords: [evaluation, metrics, benchmarks, recall, token reduction, comparison]
---

import MetricBars from '@site/src/components/MetricBars';
import RecallChart from '@site/src/components/RecallChart';

# Evaluation metrics

How astria is measured, what each number means, and how it compares — consolidated from the dated runs in [Benchmarks and evidence](./benchmarks) and [Retrieval validation](./retrieval-validation). Every figure below is a single observation from a dated run on one workstation; read the protocol and limitations before quoting any of them.

```mermaid
flowchart LR
  subgraph Cost
    T1["Token economy"] --> T2["Budget compliance"]
  end
  subgraph Quality
    Q1["File recall@k"] --> Q2["Definition recall@5"] --> Q3["Answer correctness"]
  end
  subgraph Speed
    S1["Build time"] --> S2["Query latency"]
  end
  subgraph Memory
    M1["LoCoMo recall@5 · MRR"]
  end
  Cost ~~~ Quality ~~~ Speed ~~~ Memory
```

## Scorecard — latest paired run (December 6, 2026)

astria 1.8.0 development tree vs Graphify 0.9.119, ten non-reserved suites, structural extraction only, shared `o200k_base` tokenizer, one observation per condition.

| Metric | astria | Graphify 0.9.119 | Reading |
|---|---:|---:|---|
| File recall@5, suites won or tied | **10 / 10** (6 wins, 4 ties) | — | Ordering replicated across every paired run |
| Definition recall@5 | **18 / 28** grounded definitions | 5 / 28 | Exact declaration inside the top five |
| Budget compliance | **0 over-budget / 128 responses** | 88 / 128 raw over budget | Graphify averages 8,185 raw tokens on self at a 4,000 request |
| Mean query latency (with process startup) | 0.67 s | **0.55 s** | Graphify is faster per query; astria stays inside one second |
| Build time, this repository | **7.5 s** | 20.2 s | astria faster on all four corpora this run |
| Build time, Click / Express / ripgrep | **1.3–3.7 s** | 3.6–6.5 s | — |
| Symbol preservation | **100%** of extraction-cache IDs | not reported | No ID shared by definitions at distinct locations |

## Token economy

Two different measurements answer two different questions.

**Context compression (v0.8.0, canonical).** Two corpora, fresh runs, same machine:

| Corpus | Files | Corpus tokens | Nodes / edges | Communities | Avg query cost | Reduction | Build time |
|---|---|---:|---|---|---:|---:|---:|
| this repository @ `44560ae` | 191 | ~333,000 | 2,063 / 7,546 | 428 | ~3,043 | **109.6×** | 5.8 s |
| Python Graphify @ `91f4d12` | 90 entries | ~158,000 | 1,479 / 5,789 | 161 | ~3,058 | **51.6×** | 4.7 s |

**Same-tokenizer parity (October 16, 2026).** Both tools' answers re-counted with one shared `o200k_base` tokenizer on the same corpus — the absolute numbers are directly comparable:

| Measurement | astria | Graphify | Delta |
|---|---:|---:|---|
| Avg tokens per answer | **1,597** | 1,783 | ~11% fewer |
| Corpus / query reduction | 2,875× | 2,575× | +11.7% |
| Questions answered | 5 / 5 | 5 / 5 | — |

<MetricBars
  title="Average tokens per answer — shared o200k_base tokenizer"
  caption="Same corpus, same five questions, October 16, 2026 parity snapshot."
  primaryLabel="astria 1.2.0"
  secondaryLabel="Graphify"
  max={1783}
  rows={[{ label: 'Avg answer tokens', primary: 1597, secondary: 1783, primaryText: '1,597 tok', secondaryText: '1,783 tok' }]}
  footnote="Ratios, not absolute tokens, are the comparable metric when each tool uses its own estimator. Both sides here used one tokenizer."
/>

## Retrieval quality

### Self-corpus quality gate (schema v3)

The gate that proposed changes must pass (recall@5 of at least 50%). Snapshot: CLI 1.0.6, 1,279 files, 35 grounded questions, 4,000-token budget, depth 3. All 35 questions stay in the denominator, failed queries included.

<RecallChart />

### Paired suite comparison (December 6, 2026)

File recall@5 / MRR at the 4,000-token budget (recall@5 is the same at 1,000):

| Corpus / split | Questions | astria | Graphify 0.9.119 |
|---|---:|---:|---:|
| Astria self (frozen v1) | 35 | **72.9% / 0.565** | 60.0% / 0.455 |
| Click (frozen v1) | 3 | 100% / **1.000** | 100% / 0.667 |
| Click heldout v1 | 2 | **100.0% / 0.417** | 50.0% / 0.500 |
| Click heldout v2 | 5 | **80.0% / 0.800** | 60.0% / 0.625 |
| Express (frozen v1) | 2 | 100% / **1.000** | 100% / 0.625 |
| Express heldout v1 | 2 | **100.0% / 0.667** | 50.0% / 0.500 |
| Express heldout v2 | 5 | **100.0% / 0.700** | 80.0% / 0.600 |
| ripgrep (frozen v1) | 3 | 100% / 0.778 | 100% / **0.833** |
| ripgrep heldout v1 | 3 | **100.0% / 0.833** | 33.3% / 0.422 |
| ripgrep heldout v2 | 4 | 75.0% / **0.563** | 75.0% / 0.438 |

<MetricBars
  title="File recall@5 by suite — astria vs Graphify 0.9.119"
  caption="Ten non-reserved suites, 4,000-token budget, December 6, 2026."
  primaryLabel="astria"
  secondaryLabel="Graphify 0.9.119"
  max={100}
  unit="%"
  rows={[
    { label: 'Astria self', primary: 72.9, secondary: 60.0 },
    { label: 'Click (frozen)', primary: 100, secondary: 100 },
    { label: 'Click heldout v1', primary: 100, secondary: 50.0 },
    { label: 'Click heldout v2', primary: 80.0, secondary: 60.0 },
    { label: 'Express (frozen)', primary: 100, secondary: 100 },
    { label: 'Express heldout v1', primary: 100, secondary: 50.0 },
    { label: 'Express heldout v2', primary: 100, secondary: 80.0 },
    { label: 'ripgrep (frozen)', primary: 100, secondary: 100 },
    { label: 'ripgrep heldout v1', primary: 100, secondary: 33.3 },
    { label: 'ripgrep heldout v2', primary: 75.0, secondary: 75.0 },
  ]}
  footnote="External suites carry two to five questions; one observation per cell. Ordering replicated across every paired run, not a general superiority claim."
/>

### Budget-response curve (September 28)

50 questions × 4 budgets × 2 tools, identical tokenizer and clipping:

| Budget (tokens) | astria MRR | astria recall@5 | Graphify MRR | Graphify recall@5 | Graphify raw over budget |
|---:|---:|---:|---:|---:|---:|
| 250 | 0.680 | 74% | 0.522 | 66% | 48/50 |
| 500 | 0.717 | 84% | 0.530 | 69% | 48/50 |
| 1,000 | 0.722 | 85% | 0.531 | 69% | 41/50 |
| 2,000 | 0.725 | 85% | 0.531 | 69% | 11/50 |

Headline: astria's 250-token answers outscore Graphify's 2,000-token answers on every metric — an 8× budget advantage at equal quality, with the curve nearly flat above 500 tokens.

## Answer correctness

Blind judging on the 35 self-corpus questions — each judge grades without knowing which tool produced the answer:

| Judge | astria PASS | Graphify PASS | mean score (0–2) |
|---|---:|---:|---:|
| TypeSafe `jev-latest` (Sept 28) | **100%** | 77.1% | 1.92 vs 1.61 |
| promptfoo / `gpt-4o-mini` (Sept 28) | **77.1%** | 65.7% | — |

Both graders agree on the ordering; the external judge is stricter on both tools. Single judge, single run each — a point estimate, not a statistical claim.

## Build and query performance

### Cold build after the 1.8.0 review (December 6)

<MetricBars
  title="Cold build time — before vs after the 1.8.0 review fixes"
  caption="Single observation per cell, repeated across two to five runs per variant in both orders; ranges shown at their upper bounds."
  primaryLabel="after (1.8.0 tree)"
  secondaryLabel="before"
  max={185}
  unit=" s"
  rows={[
    { label: 'This repository', primary: 8, secondary: 57 },
    { label: 'Vue monorepo (47,800 nodes)', primary: 91, secondary: 185 },
    { label: 'Cluster stage, this repository', primary: 1.0, secondary: 42.4 },
    { label: 'Cluster stage, Vue monorepo', primary: 2.1, secondary: 81.5 },
  ]}
  footnote="The cluster write-back moved from 42 of 57 seconds to one transaction; the Vue range was 170–185 s before and 80–91 s after."
/>

### Version A/B — October 2026 (`d43bc92` → `e12af80`)

| Phase (median, ms) | before | after | Delta |
|---|---:|---:|---:|
| Cold `run` (full build) | 14,833 | 15,279 | +3.0% |
| No-op `update` | 14,023 | 13,947 | −0.5% |
| First query (loads graph) | 774 | 609 | −21% |
| Warm queries 2–5 | 264–308 | 181–194 | −29% to −40% |
| Repo map | 57 | 8.6 | −85% |
| Explain node | 67 | 13 | −80% |
| God nodes | 107 | 90 | −16% |

### Query latency in the paired run

| Corpus | astria build | Graphify build | astria mean query | Graphify mean query |
|---|---:|---:|---:|---:|
| Astria self | 10.92 s | 13.59 s | 1.01 s | 2.76 s |
| Click | 8.29 s | 11.55 s | 0.45 s | 1.13 s |
| Express | 12.29 s | 9.55 s | 0.53 s | 0.82 s |
| ripgrep | 14.16 s | 14.10 s | 0.56 s | 1.19 s |

(September 27 protocol, before the 1.8.0 build fixes; included for the query-latency comparison.)

## Conversational memory (LoCoMo, full set)

| recall@1 | recall@3 | recall@5 | recall@10 | MRR |
|---:|---:|---:|---:|---:|
| 63.5% | 79.3% | 84.5% | 84.5% | 0.717 |

The October 16 release-candidate run scored 64.0% / 78.4% / 83.6% / 83.6% at MRR 0.717 — within a point. Graphify's published LoCoMo recall@10 (~0.497) grades LLM-synthesized answers on a 300-question subset — a different protocol, not directly comparable.

## Metric definitions

| Metric | Definition | Protocol | Limitation |
|---|---|---|---|
| File recall@k | Fraction of expected files among the first k distinct files returned | Exact budget, shared tokenizer | A file hit with the wrong symbol is a silent failure |
| Definition recall@k | Fraction of grounded declarations inside the top k returned nodes | Line-exact declaration locations | Lexical declaration detection may miss multiline syntax |
| MRR | Mean reciprocal rank of the first correct file or declaration | Failed queries count | Small n on external suites |
| Hit@k | Any expected file in the top k | All questions in denominator | Coarser than recall |
| Budget compliance | Responses exceeding the requested token budget, counted raw before clipping | Same budgets for both tools | Each tool counts its own output |
| Token reduction | Corpus tokens ÷ average answer tokens | Fixed five questions | Describes output size, not agent savings |
| Blind PASS | Rubric-graded answer correctness without tool identity | Two independent judges | One judge, one run each |

## What is not measured

- **End-to-end task completion.** No downstream-task benchmark exists; retrieval metrics are proxies.
- **Filesystem bytes scanned.** Bounded search-output and read costs are recorded per run, but total search effort is not.
- **General superiority.** External suites carry two to five questions each; every cell is one observation.
- **Reserved splits.** The Requests/Commander and v2 validation cases remain reserved and unexercised until their first explicit evaluation.

## Reproduce

```bash
npm install -g @nodesify/astria

# self corpus quality gate
git clone https://github.com/Nodesify/astria && cd astria
astria run . --backend none
node scripts/bench/quality/run-quality.mjs --astria astria

# paired comparison against the pinned Graphify release
node scripts/bench/paired/run-paired.mjs --config scripts/bench/paired/config.example.json
```

Full protocol, corpus pins, and dated results: [Benchmarks and evidence](./benchmarks) · [Retrieval validation](./retrieval-validation) · the repository's `RESULTS-*.md` files and `scripts/bench/`.
