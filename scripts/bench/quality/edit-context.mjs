// Development tasks only. The reserved quality corpus is never read.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { loadTokenizer } from '../tokenize.mjs';
import { lexicalBaseline } from './lexical-baseline.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const cli = path.join(root, 'packages/astria-cli/dist/index.js');
const tasks = {
  runSetup: [
    ['definition', 'commands/setup.ts', 'export function runSetup('],
    ['caller', 'commands/setup.ts', 'runSetup(pathArg, opts, plan)'],
    ['caller', 'wizard.ts', 'runSetup(root, options, plan)'],
    ['test', '__tests__/setup.test.ts', 'runSetup(root, { platform: [\'claude\']'],
    ['test', '__tests__/setup.test.ts', 'runSetup(root, { platform: [\'not-an-agent\']'],
    ['test', '__tests__/setup.test.ts', 'runSetup(root, { all: true'],
  ],
  installPlatform: [
    ['definition', 'install/index.ts', 'export function installPlatform('],
    ['caller', 'commands/setup.ts', 'installPlatform(platform, root, scope'],
    ['caller', 'commands/install.ts', 'installPlatform(platform, process.cwd(), scope)'],
    ['test', '__tests__/install.test.ts', 'installPlatform(\'claude\', tracked)'],
    ['test', '__tests__/install.test.ts', 'installPlatform(\'claude\', fresh)'],
  ],
  executeQuery: [
    ['definition', 'commands/query.ts', 'export function executeQuery('],
    ['caller', 'commands/setup.ts', 'executeQuery(\'context\', symbol.id'],
    ['caller', 'commands/query.ts', 'executeQuery(command, question, opts)'],
    ['caller', 'explore.ts', 'executeQuery(command, term, {'],
  ],
  readUsage: [
    ['definition', 'usage.ts', 'export function readUsage('],
    ['caller', 'commands/usage.ts', 'summarize(readUsage(opts.graph)'],
    ['caller', 'commands/doctor.ts', 'readUsage(root)'],
    ['test', '__tests__/usage.test.ts', 'readUsage(root)'],
  ],
};

function locate([kind, relative, anchor]) {
  const file = 'packages/astria-cli/src/' + relative;
  const lines = readFileSync(path.join(root, file), 'utf8').split('\n');
  const matches = lines.flatMap((line, i) => line.includes(anchor) ? [i + 1] : []);
  if (matches.length !== 1) throw Error('Update ambiguous or missing anchor in ' + file + ' for ' + anchor);
  return { kind, location: file + ':' + matches[0] };
}

// Only visible locations count. Ignore hidden JSON nodes, off-page sites,
// lexical search traces and files read internally by either implementation.
function locations(text) {
  const visible = new Set();
  let file;
  for (const line of text.replaceAll('\\', '/').split(/\r?\n/)) {
    const definition = line.match(/^Definition .* @ (.+?:\d+) \|/);
    if (definition) visible.add(definition[1]);
    const header = line.match(/^(?:FILE |@)?(packages\/\S+?\.ts)(?::\d+-\d+ .*)?$/);
    if (header) file = header[1];
    const site = line.match(/^(?:L|  )(\d+(?:,\d+)*) /);
    if (file && site) for (const n of site[1].split(',')) visible.add(file + ':' + n);
  }
  return visible;
}

function median(values) {
  const v = values.filter(Number.isFinite).sort((a, b) => a - b);
  return v.length ? (v[(v.length - 1) >> 1] + v[v.length >> 1]) / 2 : null;
}

function latency(values) {
  const v = values.filter(Number.isFinite).sort((a, b) => a - b);
  return { n: v.length, medianMs: median(v), p95Ms: v[Math.ceil(v.length * 0.95) - 1] ?? null };
}

async function retrieve(budget) {
  if (!Number.isSafeInteger(budget) || budget < 1 || budget > 100000) throw Error('Expected a budget of 1..100000');
  const tok = await loadTokenizer();
  if (!tok) throw Error('Install js-tiktoken for exact o200k_base comparison');
  const grounded = Object.entries(tasks).map(([symbol, evidence]) => [symbol, evidence.map(locate)]);
  const rows = [];
  for (const [symbol, expected] of grounded) {
    for (const method of ['astria', 'rg']) {
      const start = performance.now();
      const result = method === 'astria'
        ? spawnSync(process.execPath, [cli, 'context', symbol, '--budget', String(budget), '--no-embed', '--json'],
          { cwd: root, encoding: 'utf8', timeout: 60000, maxBuffer: 8 * 1024 * 1024 })
        : lexicalBaseline({ root, question: symbol, tok, budget, iterative: true });
      const elapsedMs = Math.round(performance.now() - start);
      let text = '', error;
      try {
        if (result.status !== 0 || result.costs?.failures.length) throw Error(result.stderr || result.error || 'Retrieval failed');
        if (method === 'astria') {
          const page = JSON.parse(result.stdout);
          if (page.freshness?.status !== 'fresh') throw Error('Use a current local index');
          if (tok.count(page.text) > budget) throw Error('Exceeded budget');
          text = page.text;
        } else {
          for (const line of result.stdout.split('\n')) {
            if (tok.count(text + line + '\n') > budget) break;
            text += line + '\n';
          }
        }
      } catch (e) { error = e.message; process.exitCode = 1; }
      const visible = locations(text);
      const missed = expected.filter(e => !visible.has(e.location));
      rows.push({ symbol, method, elapsedMs, returnedTokens: tok.count(text), requiredSites: expected.length,
        firstEvidenceMs: missed.length < expected.length ? elapsedMs : null, missed, error });
    }
  }
  return { mode: 'single-page', budget, tokenizer: tok.name, rows };
}

// Separate from retrieval. One JSONL row per completed or failed agent task,
// including all prompt turns and tool responses, never estimated from pages.
function compare(file) {
  const pairs = new Map();
  const num = n => Number.isSafeInteger(n) && n >= 0;
  for (const line of readFileSync(file, 'utf8').split(/\r?\n/).filter(s => s.trim())) {
    const row = JSON.parse(line);
    const identity = [row.repo, row.revision, row.model, row.task, row.run, row.phase];
    if (!identity.every(v => typeof v === 'string' && v.trim()) ||
        !['first', 'repeat', 'afterEdit'].includes(row.phase) || !['astria', 'rg'].includes(row.method) ||
        !num(row.budget) || row.budget === 0 || typeof row.correct !== 'boolean' || typeof row.failed !== 'boolean' ||
        (row.failed && row.correct) || ![row.missedCallers, row.missedTests, row.elapsedMs, row.repeatedLines].every(num) ||
        !(row.firstEvidenceMs === null || (num(row.firstEvidenceMs) && row.firstEvidenceMs <= row.elapsedMs)) ||
        !(row.inputTokens === null || num(row.inputTokens))) throw Error('Incomplete or invalid task observation');
    const key = JSON.stringify([...identity, row.budget]);
    const pair = pairs.get(key) ?? {};
    if (pair[row.method]) throw Error('Duplicate method for ' + key);
    pair[row.method] = row;
    pairs.set(key, pair);
  }
  const complete = [...pairs.values()].filter(pair => pair.astria && pair.rg);
  const measured = complete.filter(pair => pair.rg.inputTokens > 0 && pair.astria.inputTokens > 0);
  function summary(method) {
    const runs = complete.map(pair => pair[method]);
    const sum = key => runs.reduce((n, row) => n + Number(row[key]), 0);
    return {
      correct: sum('correct'), failed: sum('failed'), missedCallers: sum('missedCallers'), missedTests: sum('missedTests'),
      medianInput: median(measured.map(pair => pair[method].inputTokens)),
      medianRepeatedLines: median(runs.map(row => row.repeatedLines)),
      byPhase: ['first', 'repeat', 'afterEdit'].map(phase => {
        const group = runs.filter(row => row.phase === phase);
        return { phase, elapsed: latency(group.map(r => r.elapsedMs)), firstEvidence: latency(group.map(r => r.firstEvidenceMs)) };
      }),
    };
  }
  const astria = summary('astria'), rg = summary('rg');
  const reduction = measured.length ? 1 - astria.medianInput / rg.medianInput : null;
  const eligible = measured.length > 0 && measured.length === pairs.size;
  return { mode: 'paired-tasks', matched: complete.length, unpaired: pairs.size - complete.length,
    measured: measured.length, astria, rg, medianInputReduction: reduction,
    meetsTarget: eligible ? astria.correct >= rg.correct && astria.failed <= rg.failed &&
      astria.missedCallers <= rg.missedCallers && astria.missedTests <= rg.missedTests && reduction >= 0.25 : null };
}

const [, , flag, value] = process.argv;
if (flag && !['--sessions', '--budget'].includes(flag)) throw Error('Use --budget N or --sessions FILE');
console.log(JSON.stringify(flag === '--sessions' ? compare(value) : await retrieve(Number(value ?? 500)), null, 2));
