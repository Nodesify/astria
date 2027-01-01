import * as fs from 'fs';
import * as path from 'path';
import * as os from 'os';
import { randomUUID, createHash } from 'crypto';
import { AsyncLocalStorage } from 'node:async_hooks';
const sleep = (ms: number) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

/** Serialize the entire read/modify/write operation, including shared user configs. */
export function withInstallLock<T>(work: () => T): T {
  if (preview.getStore()) return work();
  const user = createHash('sha256').update(os.homedir()).digest('hex').slice(0, 20);
  const lock = path.join(os.tmpdir(), `astria-install-${user}.lock`);
  let fd: number;
  try { fd = fs.openSync(lock, 'wx', 0o600); }
  catch (error: any) {
    if (error.code !== 'EEXIST') throw error;
    throw new Error(`Installation is locked: ${lock}. Wait for the other install to finish. If it crashed, verify the recorded PID is no longer running before removing this lock.`);
  }
  try {
    fs.writeFileSync(fd, JSON.stringify({ pid: process.pid, started: new Date().toISOString() }));
    return work();
  } finally { fs.closeSync(fd); fs.unlinkSync(lock); }
}

// Run the same synchronous installers for preview and apply. Reads of shared
// files (e.g. Gemini settings and the ownership record) see earlier edits.
const preview = new AsyncLocalStorage<Map<string, string | null>>();
export interface FileChange { path: string; action: 'create' | 'update' | 'remove' | 'unchanged' }

export function isInstallFile(file: string): boolean {
  const planned = preview.getStore()?.get(file);
  return planned === undefined ? fs.statSync(file, { throwIfNoEntry: false })?.isFile() === true : planned !== null;
}

export function readInstallText(file: string): string | undefined {
  const planned = preview.getStore()?.get(file);
  if (planned !== undefined) return planned ?? undefined;
  try { return fs.readFileSync(file, 'utf8'); }
  catch (error: any) { if (error.code !== 'ENOENT') throw error; }
}

export function previewInstall(work: () => void, writes = new Map<string, string | null>()): FileChange[] {
  preview.run(writes, work);
  return Array.from(writes, ([file, next]) => {
    const original = readInstallText(file);
    const action = original === next ? 'unchanged' : next === null ? 'remove'
      : original === undefined ? 'create' : 'update';
    return { path: file, action };
  });
}

export function removeInstallFile(file: string) {
  const writes = preview.getStore();
  if (writes) writes.set(file, null);
  else fs.unlinkSync(file);
}

/** A failed replacement never truncates the original. */
export function writeTextAtomic(filePath: string, text: string, initialMode = 0o600): void {
  const writes = preview.getStore();
  if (writes) {
    writes.set(filePath, text);
    return;
  }
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true });
  const tmp = path.join(dir, `.${path.basename(filePath)}.${randomUUID()}.astria-tmp`);
  let mode = initialMode;
  try { mode = fs.statSync(filePath).mode; } catch (error: any) { if (error.code !== 'ENOENT') throw error; }
  const fd = fs.openSync(tmp, 'wx', mode);
  try {
    try { fs.writeFileSync(fd, text, 'utf-8'); fs.fsyncSync(fd); }
    finally { fs.closeSync(fd); }
    for (let attempt = 0; ; attempt++) {
      try { fs.renameSync(tmp, filePath); return; }
      catch (error) { if (attempt === 2) throw error; sleep(100); }
    }
  } finally { try { fs.unlinkSync(tmp); } catch (error: any) { if (error.code !== 'ENOENT') throw error; } }
}
