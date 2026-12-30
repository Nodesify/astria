import { readUsage, parseSince, summarize } from '../usage';

export function usageCommand(opts: { graph: string; since: string; json?: boolean }) {
  const sinceSeconds = parseSince(opts.since);
  if (sinceSeconds === null) {
    console.error('Error: --since must be a duration such as 24h, 7d or 30m.');
    process.exitCode = 1;
    return;
  }
  const summary = summarize(readUsage(opts.graph), sinceSeconds);
  if (opts.json) {
    console.log(JSON.stringify(summary, null, 2));
    return;
  }
  if (summary.total === 0) {
    console.log(`No local MCP calls recorded in the last ${opts.since}.`);
    console.log('The MCP server writes .astria/usage.jsonl; start a session after installing it with `astria setup`.');
    return;
  }
  console.log(`Local MCP calls (last ${opts.since}): ${summary.total} (${summary.failed} failed)`);
  for (const row of summary.byTool) console.log(`  ${row.tool}: ${row.count}`);
  console.log('Trigger counts use client labels. These calls do not measure unique users.');
  for (const [trigger, count] of Object.entries(summary.byTrigger)) console.log(`  ${trigger}: ${count}`);
  const rate = summary.staleRate === null ? 'unknown' : `${(summary.staleRate * 100).toFixed(1)}%`;
  console.log(`Stale-source answers: ${summary.stale}/${summary.freshnessKnown} known (${rate}), ${summary.total - summary.freshnessKnown} unknown or unchecked`);
  console.log(`Average call duration: ${Math.round(summary.averageMs)} ms`);
  for (const row of summary.queryTimings) {
    console.log(`  query_graph ${row.phase} (n=${row.count}): median ${row.medianMs} ms, median source check ${row.medianCheckMs} ms`);
  }
}
