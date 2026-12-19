import * as fs from 'fs';
import * as path from 'path';
import { refresh } from './refresh';

// The watcher does not second-guess discovery: the pipeline's detect pass
// already classifies every supported input (code, docs, manifests, media,
// office, PDFs) and honors .gitignore/.astriaignore, so any event outside
// the known-irrelevant directories schedules a rebuild. Filtering to a
// small language subset here used to miss Ruby/PHP/Kotlin edits, Markdown
// and manifest changes, and directory renames entirely.
const SKIP_DIRS = new Set([
  '.astria',
  'node_modules',
  'target',
  '.git',
  'dist',
  '__pycache__',
  '.cache',
]);

export async function watchCommand(
  watchPath: string,
  opts: { debounce: string; maxWait?: string; timeout?: string }
) {
  const debounceMs = Number(opts.debounce || '3000');
  if (!Number.isFinite(debounceMs) || debounceMs <= 0) {
    console.error(`Error: invalid --debounce value "${opts.debounce}" (must be a positive number of milliseconds)`);
    process.exitCode = 1;
    return;
  }
  const maxWaitMs = Number(opts.maxWait ?? Math.max(debounceMs, Math.min(debounceMs * 5, 30_000)));
  if (!Number.isFinite(maxWaitMs) || maxWaitMs <= 0) {
    console.error('Error: --max-wait must be a positive number of milliseconds');
    process.exitCode = 1;
    return;
  }
  // Each rebuild is bounded so a hung one cannot stall the watcher: the
  // child is killed after the cap and watching continues with the next
  // queued rebuild. `0` disables the bound. Default 600s, overridable via
  // ASTRIA_REBUILD_TIMEOUT; an explicit --timeout wins.
  const timeoutSec = Number(
    opts.timeout ?? process.env.ASTRIA_REBUILD_TIMEOUT ?? '600'
  );
  if (!Number.isFinite(timeoutSec) || timeoutSec < 0) {
    console.error(`Error: invalid --timeout value "${opts.timeout}" (must be 0 or a positive number of seconds)`);
    process.exitCode = 1;
    return;
  }

  const resolved = path.resolve(watchPath);

  if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
    console.error(`Error: "${resolved}" is not a valid directory`);
    process.exitCode = 1;
    return;
  }

  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  let maxWaitTimer: ReturnType<typeof setTimeout> | null = null;
  const clearTimers = () => {
    if (debounceTimer) clearTimeout(debounceTimer);
    if (maxWaitTimer) clearTimeout(maxWaitTimer);
    debounceTimer = maxWaitTimer = null;
  };

  const runRebuild = () => {
    clearTimers();
    if (stopped) return;
    void refresh(resolved, { ifStale: 30 }, timeoutSec).then(code => {
      if (code) console.error('[astria] Rebuild failed. Watching for the next change.');
    }).catch(error => console.error('[astria] Refresh failed:', error.message));
  };

  const scheduleRebuild = () => {
    if (debounceTimer) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(runRebuild, debounceMs);
    // Continuous edits cannot postpone reconciliation indefinitely.
    if (!maxWaitTimer) maxWaitTimer = setTimeout(runRebuild, maxWaitMs);
  };

  let watcher: fs.FSWatcher;
  try {
    watcher = fs.watch(resolved, { recursive: true }, (_event, filename) => {
      // A missing filename or an extension-less name is usually a
      // directory event (create/rename/delete): schedule a rebuild and
      // let discovery reconcile the tree.
      if (filename) {
        const filePath = filename.replace(/\\/g, '/');
        if (filePath.split('/').some((p: string) => SKIP_DIRS.has(p))) return;

      }
      scheduleRebuild();
    });
    watcher.on('error', (err) => {
      console.error(`[astria] Watcher failed:`, err.message || err);
      console.error('[astria] Stopping; restart the watcher to continue.');
      stop(1);
    });
  } catch (err: any) {
    console.error(`Error: Failed to watch "${resolved}": ${err.message || err}`);
    process.exitCode = 1;
    return;
  }

  console.log(`[astria] Watching ${resolved} (debounce: ${debounceMs}ms)`);
  console.log('[astria] Press Ctrl+C to stop');

  const stop = (exitCode = 0) => {
    if (stopped) return;
    stopped = true;
    clearTimers();
    watcher.close();
    process.exitCode = exitCode;
    rl?.close();
    console.log('\n[astria] Stopped.');
  };
  let rl: import('readline').Interface | undefined;
  process.once('SIGINT', () => stop());
  process.once('SIGTERM', () => stop());
  if (process.platform === 'win32') {
    const readline = require('readline');
    rl = readline.createInterface({ input: process.stdin });
    rl!.on('SIGINT', () => stop());
  }
  // Install the watcher first so edits during startup are queued too.
  runRebuild();
}
