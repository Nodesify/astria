import { appendFileSync, existsSync, mkdirSync, readFileSync } from 'fs';
import { dirname, join } from 'path';

/** One recorded agent tool call. Timestamps are unix seconds, like `_meta`. */
export interface UsageEntry {
  ts: number;
  tool: string;
  ms: number;
  /** Whether the graph answered with a stale-source disclosure, when known. */
  stale?: boolean | null;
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
  staleRate: number;
  averageMs: number;
}

export function summarize(entries: UsageEntry[], sinceSeconds: number, nowSeconds = Date.now() / 1000): UsageSummary {
  const cutoff = nowSeconds - sinceSeconds;
  const byTool = new Map<string, number>();
  let total = 0;
  let stale = 0;
  let totalMs = 0;
  for (const entry of entries) {
    if (entry.ts < cutoff) continue;
    total++;
    totalMs += entry.ms;
    if (entry.stale === true) stale++;
    byTool.set(entry.tool, (byTool.get(entry.tool) ?? 0) + 1);
  }
  return {
    sinceSeconds,
    total,
    byTool: [...byTool.entries()]
      .map(([tool, count]) => ({ tool, count }))
      .sort((a, b) => b.count - a.count || a.tool.localeCompare(b.tool)),
    stale,
    staleRate: total === 0 ? 0 : stale / total,
    averageMs: total === 0 ? 0 : totalMs / total,
  };
}
