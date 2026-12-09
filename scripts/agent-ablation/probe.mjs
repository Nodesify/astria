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
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const runsDir = path.join(runRoot, 'runs', task);
const wtRoot = path.join(runRoot, 'wt');

const CITATION = /([A-Za-z0-9_./\\-]+\.(?:rs|ts|tsx|js|mjs|md))(?::(\d+))?/g;

function lineCount(file) {
  try { return readFileSync(file, 'utf8').split('\n').length; } catch { return 0; }
}

// A citation may give the full path once and the bare file name afterwards
// ("at graph_update.rs:30"). Resolve a bare name against the worktree: one
// file with that basename is the referent; several make it ambiguous.
function byBasename(worktree) {
  const index = new Map();
  const all = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === '.git' || entry.name === '.astria' || entry.name === 'node_modules') continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else {
        const list = index.get(entry.name) || [];
        list.push(full);
        index.set(entry.name, list);
        all.push(path.relative(worktree, full).replace(/\\/g, '/'));
      }
    }
  };
  walk(worktree);
  return { byName: index, all };
}

// "astria-napi/src/pipeline.rs" for "crates/astria-napi/src/pipeline.rs":
// resolve an omitted root prefix only when the suffix names exactly one file.
function bySuffix(files, target) {
  const matches = files.filter((file) => file === target || file.endsWith('/' + target));
  return matches.length === 1 ? matches[0] : null;
}

const results = {};
for (const name of readdirSync(runsDir).sort()) {
  const answerFile = path.join(runsDir, name, 'answer.md');
  if (!existsSync(answerFile)) continue;
  const answer = readFileSync(answerFile, 'utf8');
  const worktree = path.join(wtRoot, name);
  const basenames = byBasename(worktree);

  const citations = [];
  const lastFull = new Map();
  for (const match of answer.matchAll(CITATION)) {
    const target = match[1].replace(/\\/g, '/');
    const line = match[2] ? Number(match[2]) : null;
    const base = path.posix.basename(target);
    let absolute = path.isAbsolute(target) ? target : path.join(worktree, target);
    let exists = existsSync(absolute);
    if (!exists && target.includes('/') && !path.isAbsolute(target)) {
      const suffix = bySuffix(basenames.all, target);
      if (suffix) {
        absolute = path.join(worktree, suffix);
        exists = true;
      }
    }
    if (!exists && lastFull.has(base)) {
      // "at graph_update.rs:30" after the full path: same directory.
      const sameDirectory = path.join(worktree, path.posix.dirname(lastFull.get(base)), base);
      if (existsSync(sameDirectory)) {
        absolute = sameDirectory;
        exists = true;
      }
    }
    if (!exists) {
      const candidates = basenames.byName.get(base) || [];
      if (candidates.length === 1) {
        absolute = candidates[0];
        exists = true;
      }
    }
    if (target.includes('/')) lastFull.set(base, target);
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
