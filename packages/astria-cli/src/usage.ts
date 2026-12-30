import { appendFileSync, existsSync, mkdirSync, readFileSync } from 'fs';
import { dirname, join } from 'path';

const triggers = ['voluntary', 'required', 'automatic', 'unknown'] as const;
const phases = ['first', 'repeat', 'afterEdit'] as const;
type Trigger = typeof triggers[number];
type Phase = typeof phases[number];

/** One recorded agent tool call. Timestamps are unix seconds, like `_meta`. */
export interface UsageEntry {
  ts: number;
  tool: string;
  ms: number;
  /** Whether the graph answered with a stale-source disclosure, when known. */
  stale?: boolean | null;
  trigger?: Trigger;
  failed?: boolean;
  phase?: Phase;
  queryMs?: number;
  checkMs?: number;
}

/** `.astria/usage.jsonl` is written by the MCP server and read by `astria usage`. */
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
      if (typeof value?.ts !== 'number' || typeof value?.tool !== 'string' || typeof value?.ms !== 'number') continue;
      entries.push({
        ts: value.ts,
        tool: value.tool,
        ms: value.ms,
        stale: typeof value.stale === 'boolean' ? value.stale : null,
        trigger: triggers.includes(value.trigger) ? value.trigger : 'unknown',
        failed: value.failed === true,
        phase: phases.includes(value.phase) ? value.phase : undefined,
        queryMs: value.queryMs,
        checkMs: value.checkMs,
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
  sinceSeconds: number;
  total: number;
  byTool: Array<{ tool: string; count: number }>;
  stale: number;
  freshnessKnown: number;
  staleRate: number | null;
  failed: number;
  byTrigger: Record<Trigger, number>;
  queryTimings: Array<{ phase: Phase; count: number; medianMs: number; medianCheckMs: number }>;
  averageMs: number;
}

function median(values: number[]): number {
  values.sort((a, b) => a - b);
  const mid = Math.floor(values.length / 2);
  return values.length % 2 === 0 ? (values[mid - 1] + values[mid]) / 2 : values[mid];
}

export function summarize(entries: UsageEntry[], sinceSeconds: number, nowSeconds = Date.now() / 1000): UsageSummary {
  const cutoff = nowSeconds - sinceSeconds;
  const byTool = new Map<string, number>();
  const byTrigger = { voluntary: 0, required: 0, automatic: 0, unknown: 0 };
  const timings = new Map<Phase, { elapsed: number[]; checks: number[] }>();
  let failed = 0;
  let freshnessKnown = 0;
  let total = 0;
  let stale = 0;
  let totalMs = 0;
  for (const entry of entries) {
    if (entry.ts < cutoff) continue;
    total++;
    totalMs += entry.ms;
    byTrigger[entry.trigger ?? 'unknown']++;
    if (entry.failed) failed++;
    if (typeof entry.stale === 'boolean') freshnessKnown++;
    if (entry.stale === true) stale++;
    const { phase, queryMs, checkMs } = entry;
    if (entry.tool === 'query_graph' && !entry.failed && phase &&
        typeof queryMs === 'number' && Number.isSafeInteger(queryMs) && queryMs >= 0 &&
        typeof checkMs === 'number' && Number.isSafeInteger(checkMs) && checkMs >= 0) {
      const samples = timings.get(phase) ?? { elapsed: [], checks: [] };
      samples.elapsed.push(queryMs);
      samples.checks.push(checkMs);
      timings.set(phase, samples);
    }
    byTool.set(entry.tool, (byTool.get(entry.tool) ?? 0) + 1);
  }
  return {
    sinceSeconds,
    total,
    byTool: [...byTool.entries()]
      .map(([tool, count]) => ({ tool, count }))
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
        medianMs: median(samples.elapsed), medianCheckMs: median(samples.checks),
      }] : [];
    }),
    averageMs: total === 0 ? 0 : totalMs / total,
  };
}
