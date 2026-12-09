#!/usr/bin/env node
/**
 * Prepare the instruction-text ablation: snapshot the current working tree as
 * one commit, then create one clean worktree per condition and replicate.
 * Every worktree starts from that commit; the only committed difference is
 * the agent-facing text under test.
 *
 * Conditions
 *   A full     AGENTS.md as committed (managed section + hand-written
 *              Context boundaries) and the shipped astria skill installed as
 *              a project skill.
 *   B domain   AGENTS.md reduced to the installer's managed section only;
 *              no project skill.
 *   C minimal  AGENTS.md reduced to a short pointer; no project skill.
 *
 * Usage: node scripts/agent-ablation/prepare.mjs [--reps 3] [--root <dir>]
 */
import { execFileSync } from 'node:child_process';
import {
  copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync,
  rmSync, writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..', '..');
const arg = (name, fallback) => {
  const at = process.argv.indexOf(name);
  return at === -1 ? fallback : process.argv[at + 1];
};
const reps = Number(arg('--reps', '3'));
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = path.resolve(arg('--root', path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation')));

const git = (args, options = {}) =>
  execFileSync('git', args, { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], ...options }).trim();

// A snapshot commit of the working tree (tracked + untracked, ignored files
// excluded) without moving HEAD or touching any branch. Worktrees created
// from it are clean and reproducible.
function snapshot() {
  const index = path.join(os.tmpdir(), `astria-ablation-index-${process.pid}`);
  rmSync(index, { force: true });
  const env = { ...process.env, GIT_INDEX_FILE: index };
  git(['read-tree', 'HEAD'], { env });
  git(['add', '-A'], { env });
  const tree = git(['write-tree'], { env });
  const commit = git(['commit-tree', tree, '-p', 'HEAD', '-m', 'ablation snapshot'], { env });
  rmSync(index, { force: true });
  return commit;
}

const MINIMAL = `# astria

This repository has an astria knowledge graph in \`.astria/\`.
Prefer \`astria map\`, \`astria query "<question>"\`, and \`astria affected <symbol>\`
over broad file searches. After editing code, run \`astria update .\`.
`;

function managedSection(agents) {
  const start = agents.indexOf('## astria');
  const end = agents.indexOf('<!-- astria:managed -->');
  if (start === -1 || end === -1) throw new Error('AGENTS.md has no managed astria section');
  return agents.slice(start, end + '<!-- astria:managed -->'.length) + '\n';
}

function writeCondition(worktree, condition, snapshotText) {
  // Identical in every condition: single-instruction-file layouts and no
  // project hooks, so the only variable is the text below.
  for (const file of ['CLAUDE.md', 'GEMINI.md', '.github/copilot-instructions.md', '.mcp.json']) {
    rmSync(path.join(worktree, file), { force: true });
  }
  for (const dir of ['.cursor', '.kiro', '.claude/settings.json', '.claude/settings.local.json']) {
    rmSync(path.join(worktree, dir), { recursive: true, force: true });
  }
  const agentsPath = path.join(worktree, 'AGENTS.md');
  if (condition === 'A') {
    writeFileSync(agentsPath, snapshotText);
    const skillDir = path.join(worktree, '.claude', 'skills', 'astria');
    mkdirSync(skillDir, { recursive: true });
    copyFileSync(path.join(repo, 'skills', 'astria', 'SKILL.md'), path.join(skillDir, 'SKILL.md'));
  } else if (condition === 'B') {
    writeFileSync(agentsPath, managedSection(snapshotText));
  } else {
    writeFileSync(agentsPath, MINIMAL);
  }
}

// A stable `astria` for every run: the repository's built CLI (1.10.0), not
// whatever release happens to be installed globally (1.8.0 here).
function writeShim(root) {
  const bin = path.join(root, 'bin');
  mkdirSync(bin, { recursive: true });
  const cli = path.join(repo, 'packages', 'astria-cli', 'dist', 'index.js').replace(/\\/g, '/');
  writeFileSync(path.join(bin, 'astria'), `#!/bin/sh\nexec node "${cli}" "$@"\n`, { mode: 0o755 });
  writeFileSync(path.join(bin, 'astria.cmd'), `@echo off\r\nnode "${cli.replace(/\//g, '\\')}" %*\r\n`);
  return bin;
}

function main() {
  const snapshotCommit = snapshot();
  const snapshotText = readFileSync(path.join(repo, 'AGENTS.md'), 'utf8').replace(/\r\n/g, '\n');
  rmSync(runRoot, { recursive: true, force: true });
  mkdirSync(runRoot, { recursive: true });
  const bin = writeShim(runRoot);
  const manifest = { snapshot: snapshotCommit, reps, conditions: {}, worktrees: {} };

  for (const condition of ['A', 'B', 'C']) {
    manifest.worktrees[condition] = [];
    for (let rep = 1; rep <= reps; rep++) {
      const name = `${condition}${rep}`;
      const worktree = path.join(runRoot, 'wt', name);
      git(['worktree', 'add', '--detach', worktree, snapshotCommit]);
      writeCondition(worktree, condition, snapshotText);
      git(['add', '-A'], { cwd: worktree });
      git(['-c', 'user.name=ablation', '-c', 'user.email=ablation@local', 'commit', '--no-verify', '-m', `condition ${condition} replicate ${rep}`], { cwd: worktree });

      // Build the graph inside the worktree so each replicate is independent
      // and its queries describe exactly its own files.
      execFileSync(process.execPath, [path.join(repo, 'packages', 'astria-cli', 'dist', 'index.js'), 'run', '.'], {
        cwd: worktree,
        stdio: ['ignore', 'pipe', 'pipe'],
        timeout: 15 * 60 * 1000,
      });
      manifest.worktrees[condition].push(worktree);
      console.log(`${name}: ${worktree}`);
    }
  }
  manifest.bin = bin;
  writeFileSync(path.join(runRoot, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
  writeFileSync(path.join(runRoot, 'condition-texts.json'), JSON.stringify({
    A: snapshotText,
    B: managedSection(snapshotText),
    C: MINIMAL,
  }, null, 2) + '\n');
  console.log(`\nsnapshot ${snapshotCommit}\nroot ${runRoot}`);
}

main();
