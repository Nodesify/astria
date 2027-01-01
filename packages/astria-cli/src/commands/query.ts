import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { queryDefaults, queryGraph } from '../native';
import { DEFAULT_QUERY_BUDGET } from '../defaults';
import { measure } from '../usage';
import { writeTextAtomic } from '../install/atomic';

export type SymbolCommand = 'callers' | 'callees' | 'source' | 'tests' | 'affected';
export type QueryCommand = SymbolCommand | 'query' | 'context';

export interface QueryOptions {
  graph: string;
  dfs?: boolean;
  depth?: string;
  budget?: string;
  directed?: boolean;
  detail?: string;
  cursor?: string;
  embed?: boolean;
  seed?: string[];
  view?: string;
  seen?: string[];
  session?: string;
  json?: boolean;
}

export function executeQuery(command: QueryCommand, question: string, opts: QueryOptions, client: 'cli' | 'tui' = 'cli') {
  return measure(opts.graph, client, command, () => runQuery(command, question, opts));
}

// Keep a small per-project history for explicitly named tasks. Store only
// opaque source references, never session names, questions or source text.
function taskHistory(root: string, name: string) {
  const key = createHash('sha256').update(name).digest('hex');
  const file = join(root, '.astria', 'seen.json');
  let history: Array<{ key: string; refs: string[] }> = [];
  try {
    const data: unknown = JSON.parse(readFileSync(file, 'utf8'));
    if (Array.isArray(data)) history = data.slice(-8).filter(item =>
      /^[a-f0-9]{64}$/.test(item?.key) && Array.isArray(item.refs) && item.refs.length <= 128 &&
      item.refs.every((ref: unknown) => typeof ref === 'string' && /^[a-f0-9]{16}:\d+-\d+$/.test(ref)));
  } catch { /* absent or invalid history starts empty */ }
  const refs = history.find(item => item.key === key)?.refs ?? [];
  return {
    refs,
    remember(added: string[]) {
      if (!added.length || !existsSync(join(root, '.astria', 'db.sqlite'))) return;
      const updated = [...new Set([...refs, ...added])].slice(-128);
      const next = [...history.filter(item => item.key !== key), { key, refs: updated }].slice(-8);
      try { writeTextAtomic(file, JSON.stringify(next)); }
      catch { console.error('warning: could not save snippet references for this task.'); }
    },
  };
}

function runQuery(command: QueryCommand, question: string, opts: QueryOptions) {
  const mode = opts.dfs ? 'dfs' : 'bfs';
  const project = queryDefaults(opts.graph);
  if (project.warning) console.error('warning: ' + project.warning);
  const operation = command === 'query' ? null : command;
  const view = opts.view ?? (command === 'source' || command === 'context' ? 'source' : 'compact');
  const budget = Number(opts.budget ?? project.budget ?? DEFAULT_QUERY_BUDGET);
  const cursor = Number(opts.cursor ?? 0);
  const depth = opts.depth === undefined ? project.depth : Number(opts.depth);
  if (!Number.isSafeInteger(cursor) || cursor < 0 || !Number.isSafeInteger(budget)
      || (depth != null && (!Number.isSafeInteger(depth) || depth < 0))) {
    throw new Error('depth, budget and cursor must be integers; depth and cursor must be nonnegative');
  }
  const seeds = (opts.seed ?? []).map(s => s.trim()).filter(Boolean);
  const history = opts.session && view === 'source' ? taskHistory(opts.graph, opts.session) : undefined;
  const seen = history ? [...new Set([...history.refs, ...(opts.seen ?? [])])].slice(-128) : opts.seen;
  const previousEmbed = process.env.ASTRIA_EMBED;
  if (opts.embed === false) process.env.ASTRIA_EMBED = 'off';
  let result: ReturnType<typeof queryGraph>;
  try {
    result = queryGraph(opts.graph, question, mode, depth, budget, opts.directed ?? false,
      opts.detail, cursor, seeds, view, seen, operation);
  } finally {
    if (opts.embed === false) {
      if (previousEmbed === undefined) delete process.env.ASTRIA_EMBED;
      else process.env.ASTRIA_EMBED = previousEmbed;
    }
  }
  const defaultDepth: Record<string, number> = { callers: 1, callees: 1, definition: 0 };
  const response = {
    ...result, question, mode, view, budget, seeds, expanded: view !== 'compact' || cursor > 0,
    depth: ['path', 'risk'].includes(result.route) ? null : depth ?? defaultDepth[result.route] ?? 2,
    directed: result.route === 'path' || result.route === 'callees' || !!opts.directed,
    nextCursor: result.nextCursor ?? null,
    graphBuiltAt: result.graphBuiltAt ?? null,
    graphGeneration: result.graphGeneration ?? null,
    freshness: result.freshness ?? null,
    unresolvedSeeds: result.unresolvedSeeds ?? [],
  };
  history?.remember(result.snippetRefs);
  return response;
}

export function queryCommand(question: string, opts: QueryOptions, command: QueryCommand = 'query') {
  try {
    const result = executeQuery(command, question, opts);
    if (opts.json) console.log(JSON.stringify(result, null, 2));
    else process.stdout.write(result.text);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (opts.json) console.log(JSON.stringify({ question, error: message }));
    else console.error('Error: ' + message);
    process.exitCode = 1;
  }
}
