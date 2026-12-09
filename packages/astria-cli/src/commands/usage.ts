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
    console.log(`No agent tool usage recorded in the last ${opts.since}.`);
    console.log('The MCP server writes .astria/usage.jsonl; start a session after installing it with `astria setup`.');
    return;
  }
  console.log(`Agent tool usage (last ${opts.since}): ${summary.total} call(s)`);
  for (const row of summary.byTool) console.log(`  ${row.tool}: ${row.count}`);
  console.log(`Stale-source answers: ${summary.stale} (${(summary.staleRate * 100).toFixed(1)}%)`);
  console.log(`Average duration: ${Math.round(summary.averageMs)} ms`);
}
