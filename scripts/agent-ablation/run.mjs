#!/usr/bin/env node
/**
 * Run one headless agent session per worktree, with an isolated configuration
 * directory (no user CLAUDE.md, no global skills) and no MCP servers. Saves the
 * stream-json transcript, the final answer and the post-run diff.
 *
 * Usage: node scripts/agent-ablation/run.mjs [--task t1] [--conditions A,B,C]
 */
import { spawnSync } from 'node:child_process';
import {
  copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const manifest = JSON.parse(readFileSync(path.join(runRoot, 'manifest.json'), 'utf8'));
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const condArg = process.argv.indexOf('--conditions');
const conditions = condArg !== -1 ? process.argv[condArg + 1].split(',') : ['A', 'B', 'C'];
const namesArg = process.argv.indexOf('--names');
const onlyNames = namesArg !== -1 ? new Set(process.argv[namesArg + 1].split(',')) : null;

const PROMPTS = {
  t1: `You are working in this repository. Answer from evidence in the working tree; do not modify any file.

Question: astria publishes its graph to SQLite. (a) Which function opens the single transaction that publishes validated file-owned graph facts together with the file manifest and publication metadata, and at which file:line is that transaction opened? (b) Which direct call sites would need review if that function's signature changed? Cite file:line for each. (c) What can this graph not see when assessing the impact of such a change?

Answer in under 400 words. Every structural claim must carry a file:line citation.`,
};

function claudeCommand() {
  return process.platform === 'win32' ? 'claude.cmd' : 'claude';
}

const emptyMcp = path.join(runRoot, 'empty-mcp.json');
writeFileSync(emptyMcp, '{"mcpServers":{}}\n');

for (const condition of conditions) {
  for (const [index, worktree] of manifest.worktrees[condition].entries()) {
    const name = `${condition}${index + 1}`;
    if (onlyNames && !onlyNames.has(name)) continue;
    const out = path.join(runRoot, 'runs', task, name);
    mkdirSync(out, { recursive: true });

    // Isolated config: auth and model routing come from the live settings
    // (a proxy endpoint), but user instructions, global skills and plugins do
    // not. Without this, ~/.claude/CLAUDE.md and every globally installed
    // skill would leak into all conditions.
    const config = path.join(out, 'claude-config');
    mkdirSync(config, { recursive: true });
    for (const file of ['.credentials.json', '.claude.json']) {
      const source = path.join(os.homedir(), '.claude', file);
      if (existsSync(source)) copyFileSync(source, path.join(config, file));
    }
    const liveSettings = path.join(os.homedir(), '.claude', 'settings.json');
    if (existsSync(liveSettings)) {
      const live = JSON.parse(readFileSync(liveSettings, 'utf8'));
      writeFileSync(path.join(config, 'settings.json'), JSON.stringify({
        env: live.env || {},
        ...(live.model ? { model: live.model } : {}),
      }, null, 2) + '\n');
    }

    const before = spawnSync('git', ['status', '--porcelain'], { cwd: worktree, encoding: 'utf8' }).stdout;
    const started = Date.now();
    const result = spawnSync(claudeCommand(), [
      '-p',
      '--output-format', 'stream-json',
      '--verbose',
      '--max-turns', '25',
      '--allowedTools', 'Read,Grep,Glob,Bash',
      '--strict-mcp-config',
      '--mcp-config', emptyMcp,
    ], {
      cwd: worktree,
      encoding: 'utf8',
      input: PROMPTS[task],
      timeout: 15 * 60 * 1000,
      maxBuffer: 64 * 1024 * 1024,
      shell: process.platform === 'win32',
      env: {
        ...process.env,
        CLAUDE_CONFIG_DIR: config,
        PATH: manifest.bin + path.delimiter + (process.env.PATH || ''),
      },
    });
    const elapsed = Date.now() - started;

    writeFileSync(path.join(out, 'transcript.jsonl'), result.stdout || '');
    if (result.stderr) writeFileSync(path.join(out, 'stderr.txt'), result.stderr);

    let answer = '';
    let usage = null;
    for (const line of (result.stdout || '').split('\n')) {
      if (!line.trim().startsWith('{')) continue;
      try {
        const event = JSON.parse(line);
        if (event.type === 'result') {
          answer = event.result || '';
          usage = event.usage || null;
        }
      } catch { /* a stream line that is not JSON */ }
    }
    writeFileSync(path.join(out, 'answer.md'), answer + '\n');
    const after = spawnSync('git', ['diff'], { cwd: worktree, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 }).stdout;
    writeFileSync(path.join(out, 'diff.patch'), after || '');
    writeFileSync(path.join(out, 'meta.json'), JSON.stringify({
      condition, replicate: index + 1, task, exit: result.status, elapsedMs: elapsed,
      dirtyBefore: before.trim() !== '', dirtyAfter: after.trim() !== '', usage,
    }, null, 2) + '\n');
    console.log(`${task}/${name}: exit ${result.status}, ${(elapsed / 1000).toFixed(0)}s, answer ${answer.length} chars`);
  }
}
