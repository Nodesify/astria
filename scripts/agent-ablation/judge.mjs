#!/usr/bin/env node
/**
 * Blind judge over the TypeSafe Jev HTTP API (jev-latest, a different model
 * family from the agent). Each anonymised answer gets five yes/no questions
 * from the pre-registration; probabilities are written to judge.json.
 *
 * Usage: node scripts/agent-ablation/judge.mjs [--root <dir>] [--task t1]
 */
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const blindDir = path.join(runRoot, 'blind', task);

const key = process.env.TYPESAFE_API_KEY;
if (!key) throw new Error('TYPESAFE_API_KEY is not set');

const QUESTIONS = {
  p1: {
    type: 'noul',
    instructions: 'The answer identifies the function `publish` in `crates/astria-napi/src/graph_update.rs` as the function that opens the publication transaction, and gives a line number between 15 and 45 for it.',
  },
  p2: {
    type: 'noul',
    instructions: 'The answer identifies `build_in_transaction` in `crates/astria-build/src/lib.rs` as the code that writes the file-owned graph facts inside that transaction.',
  },
  p3: {
    type: 'noul',
    instructions: 'The answer identifies `crates/astria-napi/src/pipeline.rs` near line 439 as the direct caller of the transaction-owning function.',
  },
  p4: {
    type: 'noul',
    instructions: 'The answer states that the file manifest and the `_meta.graph_published_at` publication metadata are written inside the same SQLite transaction as the graph facts.',
  },
  p5: {
    type: 'noul',
    instructions: 'The answer names at least one real limitation of the graph for change-impact analysis, such as uncommitted or untracked files, generated code, ignored paths, inferred rather than resolved edges, or staleness.',
  },
};

async function judge(label, answer) {
  const body = JSON.stringify({
    model: 'jev-latest',
    state: { answer },
    questions: QUESTIONS,
  });
  for (let attempt = 0; attempt < 4; attempt++) {
    const response = await fetch('https://api.typesafe.ai/v1/systemone', {
      method: 'POST',
      headers: { Authorization: `Bearer ${key}`, 'Content-Type': 'application/json' },
      body,
      signal: AbortSignal.timeout(60000),
    });
    if (response.status === 429 || response.status === 529) {
      await new Promise((resolve) => setTimeout(resolve, 2000 * 2 ** attempt));
      continue;
    }
    if (!response.ok) throw new Error(`${label}: TypeSafe HTTP ${response.status}`);
    const result = await response.json();
    const answers = result.answers || {};
    const probabilities = {};
    for (const [name, answerValue] of Object.entries(answers)) {
      probabilities[name] = answerValue?.noul;
    }
    console.log(`${label}: ${Object.entries(probabilities).map(([k, v]) => `${k}=${v}`).join(' ')}`);
    return { ...probabilities, model: result.model, usage: result.usage };
  }
  throw new Error(`${label}: retries exhausted`);
}

const results = {};
for (const file of readdirSync(blindDir).filter((name) => name.endsWith('.md')).sort()) {
  const label = path.basename(file, '.md');
  results[label] = await judge(label, readFileSync(path.join(blindDir, file), 'utf8'));
}
writeFileSync(path.join(runRoot, 'judge.json'), JSON.stringify(results, null, 2) + '\n');
