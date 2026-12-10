#!/usr/bin/env node
/**
 * Transcript audit: which files the agent actually opened, which tools it
 * called, and whether any text from another condition leaked in. The system
 * prompt is not in the transcript, so this measures tool use only — exactly
 * the "opened vs. merely present" distinction the ablation needs.
 *
 * Usage: node scripts/agent-ablation/audit.mjs [--root <dir>] [--task t1]
 */
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const rootArg = process.argv.indexOf('--root');
// Scratch root defaults to the gitignored bench-work/, not the shared OS temp dir.
const runRoot = rootArg !== -1 ? process.argv[rootArg + 1] : path.join(fileURLToPath(new URL('../..', import.meta.url)), 'bench-work', 'agent-ablation');
const taskArg = process.argv.indexOf('--task');
const task = taskArg !== -1 ? process.argv[taskArg + 1] : 't1';
const runsDir = path.join(runRoot, 'runs', task);

const trim = (value, max = 140) => {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text.length > max ? text.slice(0, max - 1) + '…' : text;
};

const audit = {};
for (const name of readdirSync(runsDir).sort()) {
  const transcript = path.join(runsDir, name, 'transcript.jsonl');
  if (!existsSync(transcript)) continue;
  const tools = [];
  for (const line of readFileSync(transcript, 'utf8').split('\n')) {
    if (!line.trim().startsWith('{')) continue;
    let event;
    try { event = JSON.parse(line); } catch { continue; }
    if (event.type !== 'assistant') continue;
    for (const block of event.message?.content || []) {
      if (block.type === 'tool_use') {
        tools.push({ name: block.name, input: block.input });
      }
    }
  }
  const reads = tools.filter((tool) => tool.name === 'Read').map((tool) => tool.input?.file_path || '');
  const greps = tools.filter((tool) => tool.name === 'Grep' || tool.name === 'Glob');
  const bash = tools.filter((tool) => tool.name === 'Bash').map((tool) => tool.input?.command || '');
  audit[name] = {
    toolCalls: tools.length,
    byTool: tools.reduce((counts, tool) => ({ ...counts, [tool.name]: (counts[tool.name] || 0) + 1 }), {}),
    filesRead: [...new Set(reads)].map((file) => path.relative(path.join(runRoot, 'wt', name), file) || file),
    outsideReads: reads.filter((file) => file && !path.resolve(file).startsWith(path.resolve(path.join(runRoot, 'wt', name)))),
    searchCalls: greps.length,
    bashCalls: bash.length,
    astriaInvocations: bash.filter((command) => /(^|[^\w-])astria\s/.test(command)).length,
    readAgentsMd: reads.some((file) => /AGENTS\.md$/.test(file)),
    readSkill: reads.some((file) => /SKILL\.md$/.test(file)),
    bashTouchedInstructions: bash.some((command) => /AGENTS\.md|CLAUDE\.md|SKILL\.md/.test(command)),
    bashOutsideWorktree: bash.some((command) => /nodesify-graphify/.test(command)),
  };
}

writeFileSync(path.join(runRoot, 'audit.json'), JSON.stringify(audit, null, 2) + '\n');
for (const [name, row] of Object.entries(audit)) {
  console.log(`${name.padEnd(4)} tools=${String(row.toolCalls).padEnd(3)} astria=${String(row.astriaInvocations).padEnd(2)} grep=${String(row.searchCalls).padEnd(2)} reads=${row.filesRead.length} readAGENTS=${row.readAgentsMd} readSKILL=${row.readSkill}`);
}
console.log('\n' + trim(JSON.stringify(audit)));
