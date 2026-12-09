/**
 * Agent-facing text is generated, so drift is a defect: every instruction
 * file in this repository is either written by `astria install` or shipped
 * to it, and the claims it makes about tools, languages and commands must
 * match the code. These checks replace "remember to keep the copies in
 * sync" prose with an executable invariant — run by `npm test`.
 *
 * Run with: npx tsx src/__tests__/agent-text.test.ts
 */

import * as fs from 'fs';
import * as path from 'path';

import { PROJECT_MD_SECTION, SECTION_MARKER } from '../install/markdown-inject';
import { CURSOR_RULE, KIRO_STEERING } from '../install/settings-inject';

const repoRoot = path.resolve(__dirname, '..', '..', '..', '..');
let passed = 0;
let failed = 0;

function assert(condition: unknown, message: string): void {
  if (condition) {
    passed++;
  } else {
    failed++;
    console.error('FAIL: ' + message);
  }
}

const read = (relativePath: string): string =>
  fs.readFileSync(path.join(repoRoot, relativePath), 'utf-8').replace(/\r\n/g, '\n');

const skillFiles = (): string[] => [
  'skills/astria/SKILL.md',
  'agents/astria-architect.md',
  'commands/astria.md',
  'commands/astria-risk.md',
  ...fs.readdirSync(path.join(repoRoot, 'packages', 'astria-cli', 'skills'))
    .filter((name) => name.endsWith('.md'))
    .map((name) => path.join('packages', 'astria-cli', 'skills', name)),
];

// The installer writes `PROJECT_MD_SECTION` and then the marker; a repo that
// runs its own installer must contain exactly that block, not a paraphrase.
// AGENTS.md and the Copilot instructions are tracked, so every checkout must
// carry the block. CLAUDE.md, GEMINI.md, the cursor rule and the kiro
// steering are gitignored install artifacts: a clean checkout (CI) has none
// of them, so they are checked only where the installer has written them.
function testGeneratedSections(): void {
  const block = `${PROJECT_MD_SECTION.trimEnd()}\n${SECTION_MARKER}`;
  for (const file of ['AGENTS.md', path.join('.github', 'copilot-instructions.md')]) {
    assert(read(file).includes(block), file + ': managed astria section matches PROJECT_MD_SECTION');
  }
  for (const file of ['CLAUDE.md', 'GEMINI.md']) {
    if (!fs.existsSync(path.join(repoRoot, file))) continue;
    assert(read(file).includes(block), file + ': managed astria section matches PROJECT_MD_SECTION');
  }
  if (fs.existsSync(path.join(repoRoot, '.cursor', 'rules', 'astria.mdc'))) {
    assert(read(path.join('.cursor', 'rules', 'astria.mdc')) === CURSOR_RULE, 'cursor rule matches CURSOR_RULE');
  }
  if (fs.existsSync(path.join(repoRoot, '.kiro', 'steering', 'astria.md'))) {
    assert(read(path.join('.kiro', 'steering', 'astria.md')) === KIRO_STEERING, 'kiro steering matches KIRO_STEERING');
  }
}

// Every MCP tool the project instructions tell an agent to call must exist in
// the server's registry. A renamed or removed tool then fails here instead of
// sending agents after a tool that no longer answers.
function testMcpToolNames(): void {
  const source = read(path.join('crates', 'astria-mcp', 'src', 'lib.rs'));
  const registered = new Set([...source.matchAll(/\{"name": "([a-z_]+)"/g)].map((match) => match[1]));
  assert(registered.size > 0, 'MCP tool registry parsed from lib.rs');
  for (const tool of registered) {
    assert(PROJECT_MD_SECTION.includes(tool), 'PROJECT_MD_SECTION names registered MCP tool ' + tool);
  }
  for (const tool of ['repo_map', 'query_graph', 'explain', 'affected']) {
    assert(registered.has(tool), 'core MCP tool still registered: ' + tool);
  }
}

// A numeric language claim in shipped text is a fact about the registry.
// `skills/astria/SKILL.md` claimed 25 while the registry defined 42; the
// claim is gone now, and this stops a new one from drifting.
function testLanguageCountClaims(): void {
  const registry = read(path.join('crates', 'astria-core', 'src', 'languages.rs'));
  const count = (registry.match(/^\s*[A-Z][A-Za-z0-9]*, "/gm) || []).length;
  assert(count > 0, 'language registry count parsed');
  for (const file of skillFiles()) {
    for (const match of read(file).matchAll(/(\d+)\s+(?:language\s+)?configurations/gi)) {
      assert(Number(match[1]) === count, file + ': claims ' + match[1] + ' language configurations, registry defines ' + count);
    }
  }
}

// Staleness is a CLI concern (`astria update --if-stale`), not something a
// skill should reimplement in a one-line node script that can drift from it.
function testNoEmbeddedStalenessScripts(): void {
  for (const file of skillFiles()) {
    assert(!read(file).includes('node -e'), file + ': uses CLI flags instead of an embedded node -e script');
  }
}

// A skill that names a command the CLI does not register sends the agent into
// a dead end. Collect the registrations from the source of truth and check
// every `astria <command>` the shipped skills mention.
function testSkillCommandNames(): void {
  const sourceDir = path.join(repoRoot, 'packages', 'astria-cli', 'src');
  const sources = fs.readdirSync(sourceDir, { recursive: true })
    .filter((name) => String(name).endsWith('.ts') && !String(name).includes('__tests__'))
    .map((name) => fs.readFileSync(path.join(sourceDir, String(name)), 'utf-8'));
  const commands = new Set(
    sources.flatMap((source) => [...source.matchAll(/\.command\('([a-z][a-z-]*)'/g)].map((match) => match[1]))
  );
  assert(commands.size > 0, 'CLI command registry parsed from the CLI sources');
  for (const file of skillFiles()) {
    for (const match of read(file).matchAll(/`astria ([a-z][a-z-]*)/g)) {
      assert(commands.has(match[1]), file + ': names `astria ' + match[1] + '`, which is not a registered command');
    }
  }
}

function main(): void {
  testGeneratedSections();
  testMcpToolNames();
  testLanguageCountClaims();
  testNoEmbeddedStalenessScripts();
  testSkillCommandNames();
  console.log('\n' + passed + ' passed, ' + failed + ' failed');
  if (failed > 0) process.exit(1);
}

main();
