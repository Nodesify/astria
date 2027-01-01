// Ship one authored workflow through the CLI, Claude marketplace and Codex.
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, rmdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const skill = readFileSync(resolve(root, 'skills/astria/SKILL.md'), 'utf8');
for (const path of ['packages/astria-cli/skills/skill.md', 'plugins/astria/skills/astria/SKILL.md']) {
  const file = resolve(root, path);
  try {
    if (readFileSync(file, 'utf8') === skill) continue;
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
  }
  const directory = dirname(file);
  mkdirSync(directory, { recursive: true });
  const temporary = mkdtempSync(join(directory, '.astria-skill-'));
  const output = join(temporary, 'SKILL.md');
  try {
    writeFileSync(output, skill, { flag: 'wx' });
    renameSync(output, file);
  } finally {
    rmSync(output, { force: true });
    rmdirSync(temporary);
  }
}
