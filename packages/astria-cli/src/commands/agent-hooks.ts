import { createHash } from 'crypto';
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'fs';
import { isAbsolute, join, resolve } from 'path';
import { graphStats, graphFreshness, repoMap } from '../native';

export interface AgentHookInput {
  session_id?: string;
  source?: string;
  cwd?: string;
}

const DEDUPE_MS = 60_000;
const SESSION_MAP_BUDGET = 400;

function readHookInput(): AgentHookInput {
  if (process.stdin.isTTY) return {};
  try {
    return JSON.parse(readFileSync(0, 'utf8'));
  } catch {
    return {};
  }
}

/// Hook payloads carry an absolute working directory. Reject anything that is
/// not an existing directory before a path is built under it.
function safeRoot(raw: string | undefined): string | null {
  if (!raw) return null;
  try {
    const root = resolve(raw);
    if (!isAbsolute(root) || !statSync(root).isDirectory()) return null;
    return root;
  } catch {
    return null;
  }
}

function projectRoot(input: AgentHookInput): string {
  return safeRoot(input.cwd) || safeRoot(process.env.CLAUDE_PROJECT_DIR) || safeRoot(process.cwd()) || process.cwd();
}

/// Plugin hooks and settings hooks can both be installed for the same event.
/// Suppress a second injection for the same session+source within a minute;
/// a later compact/resume has a different source and injects again. The marker
/// is keyed by a hash, so the session payload never becomes a path.
function shouldEmit(root: string, sessionId: string | undefined, source: string, now = Date.now()): boolean {
  if (!sessionId) return true;
  const key = createHash('sha256').update(`${sessionId}|${source}`).digest('hex').slice(0, 16);
  // Under the project's .astria dir, not the shared OS temp dir: private to
  // this user, and no predictable file name in a world-writable location.
  const marker = join(root, '.astria', 'session-start', key);
  try {
    if (now - statSync(marker).mtimeMs < DEDUPE_MS) return false;
  } catch {
    // No marker yet.
  }
  try {
    mkdirSync(join(root, '.astria', 'session-start'), { recursive: true });
    writeFileSync(marker, String(now));
  } catch {
    // A read-only project dir still gets the context; only dedupe is lost.
  }
  return true;
}

function ageLabel(builtAt: string | null): string {
  const seconds = Number(builtAt);
  if (!builtAt || !Number.isFinite(seconds)) return 'age unknown';
  const minutes = Math.max(0, Math.round(Date.now() / 1000 - seconds) / 60);
  return minutes < 60 ? `built ${Math.round(minutes)}m ago` : `built ${Math.round(minutes / 60)}h ago`;
}

/** Text injected at session start, or null when this event was already served. */
export function buildSessionContext(root: string, input: AgentHookInput, now = Date.now()): string | null {
  const source = input.source || 'startup';
  if (!shouldEmit(root, input.session_id, source, now)) return null;
  if (!existsSync(join(root, '.astria', 'graph.json'))) {
    return '[astria] No graph in this project yet. Run `astria setup` once; the MCP tools stay available after that.';
  }
  const stats = graphStats(root);
  const freshness = graphFreshness(root);
  const header = `[astria] ${stats.nodeCount} nodes / ${stats.edgeCount} edges; source ${freshness.status}; ${ageLabel(freshness.graphBuiltAt)}.`;
  const guidance = [
    'Use query_graph for architecture and affected before changing a shared symbol.',
    'Verify important claims against source. Use astria risk for a Git diff.',
  ].join(' ');
  const map = repoMap(root, SESSION_MAP_BUDGET).text.trim();
  return `${header}\n${freshness.versionWarning ? freshness.versionWarning + '\n' : ''}${guidance}\n\n${map}`;
}

export function sessionStartHook(): void {
  try {
    const input = readHookInput();
    const text = buildSessionContext(projectRoot(input), input);
    if (text) process.stdout.write(text + '\n');
  } catch {
    // Fail open: a hook must never break the agent session.
  }
}
