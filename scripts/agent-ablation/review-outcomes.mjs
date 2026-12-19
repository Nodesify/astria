// Summarize matched, independently reviewed changes. No project data leaves disk.
import { readFileSync } from 'node:fs';

const metrics = ['missedConsumers', 'falsePositives', 'elapsedMs', 'tokens', 'stalls', 'staleAnswers'];
const pairs = new Map();
for (const line of readFileSync(process.argv[2], 'utf8').split(/\r?\n/).filter(Boolean)) {
  const row = JSON.parse(line);
  if (!row.task || !['search', 'astria'].includes(row.mode) ||
      metrics.some(key => !Number.isSafeInteger(row[key]) || row[key] < 0)) {
    throw new Error('Expected task, mode and nonnegative integer metrics for each observation');
  }
  const pair = pairs.get(row.task) ?? {};
  if (pair[row.mode]) throw new Error(`Duplicate observation for ${row.task} / ${row.mode}`);
  pair[row.mode] = row;
  pairs.set(row.task, pair);
}
if (!pairs.size) throw new Error('No observations');
const totals = metrics.map(metric => ({ metric, search: 0, astria: 0 }));
for (const [task, pair] of pairs) {
  if (!pair.search || !pair.astria) throw new Error(`Missing comparison for ${task}`);
  for (const row of totals) {
    row.search += pair.search[row.metric];
    row.astria += pair.astria[row.metric];
  }
}
console.log(JSON.stringify({ pairs: pairs.size, totals: totals.map(row => ({
  ...row, difference: row.astria - row.search,
})) }, null, 2));
