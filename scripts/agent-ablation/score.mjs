#!/usr/bin/env node
/**
 * Combine blind judge probabilities and the deterministic citation probe into
 * the pre-registered score, then apply the pre-registered prune rule.
 * Inputs: blind-map.json, judge.json, probe-t1.json.
 *
 * Usage: node scripts/agent-ablation/score.mjs [--root <dir>]
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const read = (name) => JSON.parse(readFileSync(path.join(runRoot, name), 'utf8'));

const mapping = read('blind-map.json');
const judge = read('judge.json');
const probe = read('probe-t1.json');
const WEIGHTS = { p1: 2, p2: 2, p3: 2, p4: 2, p5: 1 };

const rows = [];
for (const [label, run] of Object.entries(mapping)) {
  const scores = judge[label] || {};
  let judgeTotal = 0;
  for (const [key, weight] of Object.entries(WEIGHTS)) {
    if (Number(scores[key] || 0) >= 0.70) judgeTotal += weight;
  }
  const citation = probe[run]?.checks?.all_citations_resolve ? 1 : 0;
  rows.push({ run, condition: run[0], label, judgeTotal, citation, total: judgeTotal + citation });
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const byCondition = {};
for (const row of rows) (byCondition[row.condition] ||= []).push(row.total);
const medians = Object.fromEntries(Object.entries(byCondition).map(([condition, values]) => [condition, median(values)]));

for (const row of rows.sort((a, b) => a.run.localeCompare(b.run))) {
  console.log(`${row.run}  judge=${row.judgeTotal}/9  citation=${row.citation}  total=${row.total}/10`);
}
console.log(`medians: A=${medians.A} B=${medians.B} C=${medians.C}`);

const keepA = medians.A - medians.B >= 2 && medians.A - medians.C >= 2;
const keepB = medians.B - medians.C >= 2;
const decision = keepA ? 'A (full)' : keepB ? 'B (domain)' : 'C (minimal)';
console.log(`prune decision: ${decision}`);

const payload = { rows, medians, decision, rule: 'A if A-B>=2 and A-C>=2; else B if B-C>=2; else C' };
import('node:fs').then(({ writeFileSync }) =>
  writeFileSync(path.join(runRoot, 'scorecard.json'), JSON.stringify(payload, null, 2) + '\n'));
