import { appendFileSync, existsSync, mkdirSync, readFileSync } from 'fs';
import { dirname, join } from 'path';

const triggers = ['voluntary', 'required', 'automatic', 'unknown'] as const;
const phases = ['first', 'repeat', 'afterEdit'] as const;
type Trigger = typeof triggers[number];
type Phase = typeof phases[number];

/** One recorded agent tool call. Timestamps are unix seconds, like `_meta`. */
export interface UsageEntry {
  client?: 'mcp' | 'cli' | 'tui' | 'unknown';
  queryFeatures?: string[];
  serverVersion?: string;
  extractionRules?: string;
  ts: number;
  tool: string;
  ms?: number;
  /** Whether the graph answered with a stale-source disclosure, when known. */
  stale?: boolean | null;
  trigger?: Trigger;
  failed?: boolean;
  phase?: Phase;
  queryMs?: number;
  checkMs?: number;
  renderedTokens?: number;
  responseBytes?: number;
  truncated?: boolean;
  expanded?: boolean;
  suppressedLines?: number;
  rankingMilliseconds?: number;
  renderMilliseconds?: number;
  inputTokens?: number;
  cachedInputTokens?: number;
}

/** Local numeric observations shared by CLI, Explorer and MCP. */
export function usagePath(root: string): string {
  return join(root, '.astria', 'usage.jsonl');
}

/** Best-effort append: a read-only or missing `.astria` must never fail a tool call. */
export function appendUsage(root: string, entry: UsageEntry): boolean {
  try {
    const file = usagePath(root);
    mkdirSync(dirname(file), { recursive: true });
    appendFileSync(file, JSON.stringify(entry) + '\n');
    return true;
  } catch {
    return false;
  }
}

type PageObservation = {
  text?: string; freshness?: { status: string; checkPhase?: Phase; checkMilliseconds: number } | null;
  renderedTokens?: number; suppressedLines?: number; nextCursor?: number | null;
  rankingMilliseconds?: number; renderMilliseconds?: number; elapsedMilliseconds?: number;
  expanded?: boolean; failed?: boolean;
};

/** Measure the full synchronous request, including native errors. No query
 * text, result text, paths or error messages are persisted. */
export function measure<T extends PageObservation>(root: string, client: 'cli' | 'tui', tool: string,
  work: () => T): T {
  const started = performance.now();
  let page: T | undefined;
  try {
    page = work();
    return page;
  } finally {
    if (existsSync(join(root, '.astria', 'db.sqlite'))) {
      const f = page?.freshness;
      appendUsage(root, {
        ts: Math.floor(Date.now() / 1000), client, tool, ms: Math.round(performance.now() - started),
        failed: !page || !!page.failed, phase: f?.checkPhase, checkMs: f?.checkMilliseconds, queryMs: page?.elapsedMilliseconds,
        renderedTokens: page?.renderedTokens, suppressedLines: page?.suppressedLines,
        expanded: page?.expanded, truncated: page?.nextCursor != null || !!page?.text?.includes('map truncated:'),
        rankingMilliseconds: page?.rankingMilliseconds, renderMilliseconds: page?.renderMilliseconds,
        stale: f?.status === 'fresh' ? false : ['stale', 'incomplete'].includes(f?.status ?? '') ? true : null,
      });
    }
  }
}

/** Tolerates truncation, hand edits and records from an older schema. */
export function readUsage(root: string): UsageEntry[] {
  const file = usagePath(root);
  if (!existsSync(file)) return [];
  let text: string;
  try {
    text = readFileSync(file, 'utf8');
  } catch {
    return [];
  }
  const entries: UsageEntry[] = [];
  for (const line of text.split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      const value = JSON.parse(line);
      if (typeof value?.ts !== 'number' || typeof value?.tool !== 'string') continue;
      const number = (name: string) =>
        Number.isSafeInteger(value[name]) && value[name] >= 0 ? value[name] as number : undefined;
      entries.push({
        client: ['cli', 'tui', 'mcp'].includes(value.client) ? value.client : 'unknown',
        queryFeatures: Array.isArray(value.queryFeatures) ? value.queryFeatures.filter((k: unknown) => typeof k === 'string') : undefined,
        serverVersion: typeof value.serverVersion === 'string' ? value.serverVersion : undefined,
        extractionRules: typeof value.extractionRules === 'string' ? value.extractionRules : undefined,
        ts: value.ts,
        tool: value.tool,
        ms: number('ms'),
        stale: typeof value.stale === 'boolean' ? value.stale : null,
        trigger: triggers.includes(value.trigger) ? value.trigger : 'unknown',
        failed: typeof value.failed === 'boolean' ? value.failed : undefined,
        phase: phases.includes(value.phase) ? value.phase : undefined,
        queryMs: number('queryMs'),
        checkMs: number('checkMs'),
        renderedTokens: number('renderedTokens'),
        responseBytes: number('responseBytes'),
        suppressedLines: number('suppressedLines'),
        rankingMilliseconds: number('rankingMilliseconds'),
        renderMilliseconds: number('renderMilliseconds'),
        inputTokens: number('inputTokens'),
        cachedInputTokens: number('cachedInputTokens'),
        truncated: value.truncated === true,
        expanded: value.expanded === true,
      });
    } catch {
      // Skip malformed lines instead of failing the whole report.
    }
  }
  return entries;
}

/** `7d`, `24h`, `30m`, `90s` — a duration, not a date. */
export function parseSince(value: string): number | null {
  const text = value.trim().toLowerCase();
  if (text.length < 2) return null;
  const unit = text.slice(-1);
  const digits = text.slice(0, -1);
  if (!/^\d+$/.test(digits)) return null;
  const amount = Number(digits);
  if (!Number.isFinite(amount) || amount <= 0) return null;
  if (unit === 's') return amount;
  if (unit === 'm') return amount * 60;
  if (unit === 'h') return amount * 3600;
  if (unit === 'd') return amount * 86400;
  return null;
}

export interface UsageSummary {
  byClient: Record<NonNullable<UsageEntry['client']>, number>;
  outcomesKnown: number;
  sinceSeconds: number;
  total: number;
  byTool: Array<{ tool: string; count: number; failed: number; outcomesKnown: number; timed: number; p50Ms: number | null; p95Ms: number | null }>;
  stale: number;
  freshnessKnown: number;
  staleRate: number | null;
  failed: number;
  byTrigger: Record<Trigger, number>;
  queryTimings: Array<{ phase: Phase; count: number; medianMs: number; p95Ms: number; medianCheckMs: number }>;
  context: {
    measured: number; renderedTokens: number | null; responseBytes: number | null; truncated: number; expanded: number;
    suppressedLines: number; deduplicatedReplies: number; inputTokens: number | null; cachedInputTokens: number | null;
    medianRankingMs: number | null; medianRenderMs: number | null;
  };
  timed: number;
  /** NaN when nothing was timed, serialized as null in JSON. */
  averageMs: number;
}

function median(values: number[]): number {
  values.sort((a, b) => a - b);
  const mid = Math.floor(values.length / 2);
  return values.length % 2 === 0 ? (values[mid - 1] + values[mid]) / 2 : values[mid];
}

function p95(values: number[]): number {
  return values.slice().sort((a, b) => a - b)[Math.ceil(values.length * 0.95) - 1];
}

export function summarize(entries: UsageEntry[], sinceSeconds: number, nowSeconds = Date.now() / 1000): UsageSummary {
  const cutoff = nowSeconds - sinceSeconds;
  const byTool = new Map<string, { count: number; times: number[]; failed: number; outcomesKnown: number }>();
  let outcomesKnown = 0;
  const byClient = { mcp: 0, cli: 0, tui: 0, unknown: 0 };
  const byTrigger = { voluntary: 0, required: 0, automatic: 0, unknown: 0 };
  const timings = new Map<Phase, { elapsed: number[]; checks: number[] }>();
  let failed = 0;
  let freshnessKnown = 0;
  let total = 0;
  let stale = 0;
  let totalMs = 0;
  let timed = 0;
  const ranking: number[] = [];
  const rendering: number[] = [];
  const context: UsageSummary['context'] = {
    measured: 0, renderedTokens: null, responseBytes: null, truncated: 0, expanded: 0,
    suppressedLines: 0, deduplicatedReplies: 0, inputTokens: null, cachedInputTokens: null, medianRankingMs: null, medianRenderMs: null,
  };
  for (const entry of entries) {
    if (entry.ts < cutoff) continue;
    total++;
    byClient[entry.client ?? 'unknown']++;
    if (entry.ms != null) { totalMs += entry.ms; timed++; }
    if (entry.renderedTokens != null) {
      context.measured++;
      context.renderedTokens = (context.renderedTokens ?? 0) + entry.renderedTokens;
    }
    if (entry.responseBytes != null) context.responseBytes = (context.responseBytes ?? 0) + entry.responseBytes;
    if (entry.expanded) context.expanded++;
    if (entry.truncated) context.truncated++;
    context.suppressedLines += entry.suppressedLines ?? 0;
    if (entry.suppressedLines) context.deduplicatedReplies++;
    for (const key of ['inputTokens', 'cachedInputTokens'] as const) {
      if (entry[key] != null) context[key] = (context[key] ?? 0) + entry[key];
    }
    if (entry.rankingMilliseconds != null) ranking.push(entry.rankingMilliseconds);
    if (entry.renderMilliseconds != null) rendering.push(entry.renderMilliseconds);
    if (entry.client === 'mcp' || entry.client === 'unknown' || !entry.client) byTrigger[entry.trigger ?? 'unknown']++;
    if (entry.failed) failed++;
    if (typeof entry.stale === 'boolean') freshnessKnown++;
    if (entry.stale === true) stale++;
    const { phase, queryMs, checkMs } = entry;
    if (!entry.failed && phase &&
        typeof queryMs === 'number' && Number.isSafeInteger(queryMs) && queryMs >= 0 &&
        typeof checkMs === 'number' && Number.isSafeInteger(checkMs) && checkMs >= 0) {
      const samples = timings.get(phase) ?? { elapsed: [], checks: [] };
      samples.elapsed.push(queryMs);
      samples.checks.push(checkMs);
      timings.set(phase, samples);
    }
    const summary = byTool.get(entry.tool) ?? { count: 0, times: [], failed: 0, outcomesKnown: 0 };
    summary.count++;
    if (entry.ms != null) summary.times.push(entry.ms);
    if (entry.failed) summary.failed++;
    if (entry.failed != null) { summary.outcomesKnown++; outcomesKnown++; }
    byTool.set(entry.tool, summary);
  }
  if (ranking.length) context.medianRankingMs = median(ranking);
  if (rendering.length) context.medianRenderMs = median(rendering);
  return {
    context,
    byClient, outcomesKnown,
    sinceSeconds,
    total,
    byTool: [...byTool.entries()]
      .map(([tool, row]) => ({ tool, count: row.count, timed: row.times.length, failed: row.failed, outcomesKnown: row.outcomesKnown,
        p50Ms: row.times.length ? median(row.times) : null, p95Ms: row.times.length ? p95(row.times) : null }))
      .sort((a, b) => b.count - a.count || a.tool.localeCompare(b.tool)),
    stale,
    freshnessKnown,
    staleRate: freshnessKnown ? stale / freshnessKnown : null,
    failed,
    byTrigger,
    queryTimings: phases.flatMap(phase => {
      const samples = timings.get(phase);
      return samples ? [{
        phase, count: samples.elapsed.length,
        medianMs: median(samples.elapsed), p95Ms: p95(samples.elapsed), medianCheckMs: median(samples.checks),
      }] : [];
    }),
    timed, averageMs: timed ? totalMs / timed : Number.NaN,
  };
}
