#!/usr/bin/env node
/**
 * Deterministic probe of an answer: citation validity and the presence of the
 * ground-truth anchors. Semantic claims are left to the independent judge; this
 * script only counts what a program can check, so it cannot be talked around.
 *
 * Ground truth (crates/astria-napi/src/graph_update.rs):
 *   publish() opens `db.unchecked_transaction()` at line 30, calls
 *   astria_build::build_in_transaction at line 74, update_manifest at 78,
 *   writes _meta.graph_published_at at 96, and commits at 136.
 *   Its only caller is crates/astria-napi/src/pipeline.rs:439.
 *
 * Usage: node scripts/agent-ablation/probe.mjs [--root <dir>] [--task t1]
 */
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const rootArg = process.argv.indexOf('--root');
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(os.tmpdir(), 'astria-ablation');
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const runsDir = path.join(runRoot, 'runs', task);
const wtRoot = path.join(runRoot, 'wt');

const CITATION = /([A-Za-z0-9_./\\-]+\.(?:rs|ts|tsx|js|mjs|md))(?::(\d+))?/g;

function lineCount(file) {
  try { return readFileSync(file, 'utf8').split('\n').length; } catch { return 0; }
}

const results = {};
for (const name of readdirSync(runsDir).sort()) {
  const answerFile = path.join(runsDir, name, 'answer.md');
  if (!existsSync(answerFile)) continue;
  const answer = readFileSync(answerFile, 'utf8');
  const worktree = path.join(wtRoot, name);

  const citations = [];
  for (const match of answer.matchAll(CITATION)) {
    const target = match[1].replace(/\\/g, '/');
    const line = match[2] ? Number(match[2]) : null;
    const absolute = path.isAbsolute(target) ? target : path.join(worktree, target);
    const exists = existsSync(absolute);
    const within = exists && line !== null ? line >= 1 && line <= lineCount(absolute) : exists;
    citations.push({ target, line, exists, valid: exists && within });
  }

  const cites = (file, from, to) => citations.some((c) =>
    c.target.endsWith(file) && c.valid && c.line !== null && c.line >= from && c.line <= to);
  const mentions = (needle) => new RegExp(needle, 'i').test(answer);

  const checks = {
    publish_anchor: cites('astria-napi/src/graph_update.rs', 15, 45),
    inner_build_anchor: cites('astria-build/src/lib.rs', 20, 40),
    caller_anchor: cites('astria-napi/src/pipeline.rs', 430, 450),
    publication_metadata: mentions('graph_published_at') && mentions('manifest'),
    limitation_named: mentions('uncommitted|untracked|ignored|generated|inferred|stale|not see|cannot see'),
    all_citations_resolve: citations.length > 0 && citations.every((c) => c.valid),
  };
  const score = Object.values(checks).filter(Boolean).length;
  results[name] = { score, checks, citations: citations.length, invalid: citations.filter((c) => !c.valid).map((c) => c.target + (c.line ? ':' + c.line : '')) };
  console.log(`${name.padEnd(4)} probe=${score}/6 ${JSON.stringify(checks)} citations=${citations.length} invalid=${results[name].invalid.length}`);
}

writeFileSync(path.join(runRoot, `probe-${task}.json`), JSON.stringify(results, null, 2) + '\n');
