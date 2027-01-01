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
    console.log(`No local calls recorded in the last ${opts.since}. Run an indexed query or connect an MCP client.`);
    return;
  }
  console.log(`Local calls (last ${opts.since}): ${summary.total} (${summary.failed} failures in ${summary.outcomesKnown} known outcomes)`);
  console.log(`  MCP ${summary.byClient.mcp} · CLI ${summary.byClient.cli} · Explorer ${summary.byClient.tui} · Unknown ${summary.byClient.unknown}`);
  for (const row of summary.byTool) {
    const durations = row.timed ? `P50 ${row.p50Ms} ms · P95 ${row.p95Ms} ms (${row.timed} timed)` : 'latency unknown';
    console.log(`  ${row.tool}: ${row.count} · ${durations} · ${row.failed} failed / ${row.outcomesKnown} known`);
  }
  console.log('Trigger counts use client labels. These calls do not measure unique users.');
  for (const [trigger, count] of Object.entries(summary.byTrigger)) console.log(`  ${trigger}: ${count}`);
  const rate = summary.staleRate === null ? 'unknown' : `${(summary.staleRate * 100).toFixed(1)}%`;
  console.log(`Stale-source answers: ${summary.stale}/${summary.freshnessKnown} known (${rate}), ${summary.total - summary.freshnessKnown} unknown or unchecked`);
  if (summary.timed) console.log(`Average call duration: ${Math.round(summary.averageMs)} ms (${summary.timed} timed)`);
  const c = summary.context;
  if (c.measured) {
    console.log(`Rendered ${c.renderedTokens} tokens across ${c.measured} measured replies, ${summary.total - c.measured} unknown. MCP response bytes ${c.responseBytes ?? "unknown"}.`);
    console.log(`Truncated ${c.truncated} replies, expanded ${c.expanded}, suppressed ${c.suppressedLines} repeated lines across ${c.deduplicatedReplies} replies.`);
    if (c.medianRankingMs != null) console.log(`Median ranking ${c.medianRankingMs} ms, rendering ${c.medianRenderMs} ms.`);
  }
  else console.log("Rendered token usage unknown.");
  if (c.inputTokens != null) console.log(`Client reported ${c.inputTokens} input tokens, ${c.cachedInputTokens ?? 'unknown'} cached.`);
  else console.log('Client input tokens unknown.');
  for (const row of summary.queryTimings) {
    console.log(`  query ${row.phase} (n=${row.count}): median ${row.medianMs} ms, P95 ${row.p95Ms} ms, median source check ${row.medianCheckMs} ms`);
  }
}
