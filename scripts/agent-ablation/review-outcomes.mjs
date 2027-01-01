// Compare matched reviews locally. Never infer a confirmed omission from totals.
import { readFileSync } from 'node:fs';

const metrics = ['missedConsumers', 'falsePositives', 'elapsedMs', 'tokens', 'stalls', 'staleAnswers'];
const modes = ['search', 'astria'];
const pairs = new Map();
const nonnegative = n => Number.isSafeInteger(n) && n >= 0;
const label = s => typeof s === 'string' && s.trim().length > 0;

for (const [i, line] of readFileSync(process.argv[2], 'utf8').split(/\r?\n/).entries()) {
  if (!line.trim()) continue;
  const row = JSON.parse(line);
  const { repo, task, setup, mode, outcome, confirmedFinds } = row;
  if (!label(repo) || !label(task) || !['cold', 'warm'].includes(setup) || !modes.includes(mode) ||
      !['completed', 'failed', 'timeout'].includes(outcome) || !nonnegative(row.elapsedMs) ||
      (outcome === 'completed' && metrics.some(key => !nonnegative(row[key])))) {
    throw new Error(`Invalid review metadata or metrics on line ${i + 1}`);
  }
  if (outcome === 'completed' && mode === 'astria' &&
      (!Array.isArray(confirmedFinds) || !confirmedFinds.every(label) ||
       new Set(confirmedFinds).size !== confirmedFinds.length)) {
    throw new Error(`List unique, verified consumer locations in confirmedFinds on line ${i + 1}`);
  }
  const key = JSON.stringify([repo, task, setup]);
  const pair = pairs.get(key) ?? { repo, task, setup };
  if (pair[mode]) throw new Error(`Duplicate ${mode} observation for ${key}`);
  pair[mode] = row;
  pairs.set(key, pair);
}
if (!pairs.size) throw new Error('No observations');

const totals = metrics.map(metric => ({ metric, search: 0, astria: 0 }));
const comparisons = [];
const incomplete = [];
for (const { repo, task, setup, search, astria } of pairs.values()) {
  if (search?.outcome !== 'completed' || astria?.outcome !== 'completed') {
    const describe = row => row ? { outcome: row.outcome, elapsedMs: row.elapsedMs } : { outcome: 'missing' };
    incomplete.push({ repo, task, setup, search: describe(search), astria: describe(astria) });
    continue;
  }
  if (astria.confirmedFinds.length > search.missedConsumers) {
    throw new Error(`More confirmed finds than baseline misses for ${repo} / ${task}`);
  }
  for (const row of totals) {
    row.search += search[row.metric];
    row.astria += astria[row.metric];
  }
  const differenceMs = astria.elapsedMs - search.elapsedMs;
  comparisons.push({
    repo, task, setup, searchMs: search.elapsedMs, astriaMs: astria.elapsedMs, differenceMs,
    savedPercent: search.elapsedMs > 0 ? -100 * differenceMs / search.elapsedMs : null,
    inputTokenSavingsPercent: search.missedConsumers === 0 && astria.missedConsumers === 0 &&
      search.falsePositives === 0 && astria.falsePositives === 0 && search.tokens > 0
      ? 100 * (1 - astria.tokens / search.tokens) : null,
    missedDifference: astria.missedConsumers - search.missedConsumers,
    falsePositiveDifference: astria.falsePositives - search.falsePositives,
    confirmedFinds: astria.confirmedFinds,
  });
}

function summarize(rows) {
  const savings = rows.map(row => row.savedPercent).filter(n => n !== null).sort((a, b) => a - b);
  const tokenSavings = rows.map(row => row.inputTokenSavingsPercent).filter(n => n !== null).sort((a, b) => a - b);
  const n = savings.length;
  const k = tokenSavings.length;
  const middle = Math.floor(n / 2);
  return {
    pairs: rows.length, timedPairs: n,
    correctTokenPairs: k,
    medianInputTokenSavingsPercent: !k ? null : k % 2 ? tokenSavings[k >> 1] : (tokenSavings[k / 2 - 1] + tokenSavings[k / 2]) / 2,
    medianSavedPercent: !n ? null : n % 2 ? savings[middle] : (savings[middle - 1] + savings[middle]) / 2,
    pairsWithConfirmedFinds: rows.filter(row => row.confirmedFinds.length > 0).length,
    pairsWithMoreMissesOrFalsePositives: rows.filter(row =>
      row.missedDifference > 0 || row.falsePositiveDifference > 0).length,
  };
}

function groupBy(field) {
  const groups = Map.groupBy(comparisons, row => row[field]);
  return Object.fromEntries([...groups].map(([key, rows]) => [key, summarize(rows)]));
}

console.log(JSON.stringify({
  ...summarize(comparisons),
  bySetup: groupBy('setup'),
  byRepo: groupBy('repo'),
  totals: totals.map(row => ({ ...row, difference: row.astria - row.search })),
  comparisons,
  incomplete,
}, null, 2));
