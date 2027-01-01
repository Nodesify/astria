// Ship one authored workflow through the CLI, Claude marketplace and Codex.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const skill = readFileSync(resolve(root, 'skills/astria/SKILL.md'), 'utf8');
for (const path of ['packages/astria-cli/skills/skill.md', 'plugins/astria/skills/astria/SKILL.md']) {
  const file = resolve(root, path);
  if (existsSync(file) && readFileSync(file, 'utf8') === skill) continue;
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, skill);
}
