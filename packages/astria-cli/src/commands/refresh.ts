import { fork } from 'node:child_process';
import { existsSync, mkdirSync, rmdirSync, statSync, utimesSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { UpdateOptions } from './update';

// The native writer lock protects publication. This separate directory elects
// one supervisor across Git, editors, watch and interactive update commands.
// A pending file prevents rmdir until we consume the last arriving request.
export function refreshState(root: string) {
  const lock = join(root, '.astria', 'update.lock');
  return existsSync(join(lock, 'pending')) ? 'queued' : existsSync(lock) ? 'running' : 'idle';
}

function runWorker(root: string, opts: UpdateOptions, seconds: number): Promise<number> {
  return new Promise(resolve => {
    const child = fork(require.resolve('./update'), [], { stdio: 'inherit', windowsHide: true });
    let grace: NodeJS.Timeout | undefined;
    const terminate = () => {
      child.kill('SIGTERM');
      grace ??= setTimeout(() => child.kill('SIGKILL'), 5000);
    };
    const deadline = seconds ? setTimeout(() => {
      console.error(`[astria] Refresh exceeded ${seconds}s. The graph may be stale.`);
      terminate();
    }, seconds * 1000) : undefined;
    process.once('SIGINT', terminate);
    process.once('SIGTERM', terminate);
    child.once('error', error => console.error(error.message));
    child.once('close', code => {
      clearTimeout(deadline);
      clearTimeout(grace);
      process.off('SIGINT', terminate);
      process.off('SIGTERM', terminate);
      resolve(code ?? 1);
    });
    child.send({ root, opts });
  });
}

export async function refresh(root: string, opts: UpdateOptions, seconds = Number(process.env.ASTRIA_HOOK_TIMEOUT) || 900) {
  const dir = join(root, '.astria');
  const lock = join(dir, 'update.lock');
  const pending = join(lock, 'pending');
  const explicit = Object.entries(opts).some(([key, value]) =>
    key !== 'quiet' && key !== 'ifStale' && value !== undefined);
  if (!Number.isFinite(seconds) || seconds < 0 || seconds > 2147483) seconds = 900;
  if (!statSync(root).isDirectory()) throw new Error('Expected a project directory');
  mkdirSync(dir, { recursive: true });
  for (;;) {
    try {
      mkdirSync(lock);
      break;
    } catch (err: any) {
      if (err.code !== 'EEXIST') throw err;
      try {
        // Only reclaim an abandoned, empty lock. A live supervisor updates
        // its directory timestamp on every pass.
        if (Date.now() - statSync(lock).mtimeMs > Math.max(1200000, (seconds + 60) * 1000)) {
          if (existsSync(pending)) unlinkSync(pending);
          rmdirSync(lock);
          continue;
        }
        if (explicit) throw new Error('Refresh active. Retry the explicit indexing options after it finishes.');
        writeFileSync(pending, '', { flag: 'wx' });
      } catch (e: any) {
        if (e.code === 'ENOENT') continue;
        if (e.code !== 'EEXIST') throw e;
      }
      if (!opts.quiet) console.log('Refresh already running. Follow-up queued. Check astria status.');
      return 0;
    }
  }

  // Even a long watch rebuild with its timeout disabled must keep ownership.
  let code = 0;
  for (;;) {
    try {
      const heartbeat = setInterval(() => {
        const now = new Date();
        try { utimesSync(lock, now, now); } catch { /* release reports lost ownership */ }
      }, 30000);
      const result = await runWorker(root, opts, seconds).finally(() => clearInterval(heartbeat));
      if (result) code = result;
    } catch (error) {
      console.error(error);
      code = 1;
    }
    try {
      rmdirSync(lock);
      return code;
    } catch (error: any) {
      if (!existsSync(pending)) throw error;
      unlinkSync(pending);
      opts = { quiet: opts.quiet, ifStale: 30 };
    }
  }
}
