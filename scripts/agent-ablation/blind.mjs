#!/usr/bin/env node
/**
 * Blind the answers before judging: copy each answer to an opaque label,
 * interleaving conditions so the label order carries no signal, and keep the
 * mapping in a separate file the judge never sees.
 *
 * Usage: node scripts/agent-ablation/blind.mjs [--root <dir>] [--task t1]
 */
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const runsDir = path.join(runRoot, 'runs', task);
const blindDir = path.join(runRoot, 'blind', task);
mkdirSync(blindDir, { recursive: true });

const names = readdirSync(runsDir).filter((name) => existsSync(path.join(runsDir, name, 'answer.md'))).sort();
// Interleave A/B/C so consecutive labels alternate conditions.
const byCondition = { A: [], B: [], C: [] };
for (const name of names) byCondition[name[0]]?.push(name);
const order = [];
for (let i = 0; i < Math.max(...Object.values(byCondition).map((list) => list.length)); i++) {
  for (const condition of ['A', 'B', 'C']) {
    if (byCondition[condition][i]) order.push(byCondition[condition][i]);
  }
}

const mapping = {};
order.forEach((name, index) => {
  const label = `R${String(index + 1).padStart(2, '0')}`;
  const answer = readFileSync(path.join(runsDir, name, 'answer.md'), 'utf8')
    .replace(/\r\n/g, '\n')
    .replace(new RegExp(`\\b${name}\\b`, 'g'), '[run]')
    .replace(/condition [ABC]\b/gi, 'condition')
    .trim();
  writeFileSync(path.join(blindDir, `${label}.md`), answer + '\n');
  mapping[label] = name;
});
writeFileSync(path.join(runRoot, 'blind-map.json'), JSON.stringify(mapping, null, 2) + '\n');
console.log(JSON.stringify(mapping, null, 2));
