import { Command } from 'commander';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { runPipeline, graphStats, graphFreshness, repoMap, symbolIndex } from '../native';
import { executeQuery } from './query';
import { measure } from '../usage';
import { VERSION } from '../version';
import { displayCommand } from '../display-command';
import { installPlatform } from '../install';
import { previewInstall } from '../install/atomic';
import { installGitHooks } from '../install/hooks';
import { parseScope } from '../install/state';
import { detectPlatforms } from '../install/detect';
import { PLATFORM_NAMES, supportsUserScope } from '../install/platforms';
import { inspectInstallation } from './doctor';
import { refreshState } from './refresh';

export interface SetupOptions {
  platform?: string[];
  all?: boolean;
  scope: string;
  build: boolean;
  cliOnly?: boolean;
  gitHooks?: boolean;
  agentHooks?: boolean;
  embed?: boolean;
  dryRun?: boolean;
  interactive?: boolean;
  json?: boolean;
}

type SetupError = { platform: string; message: string };
type Selection = ReturnType<typeof selectTargets>;

function selectTargets(pathArg: string, opts: SetupOptions) {
  const root = resolve(pathArg || '.');
  if (!statSync(root).isDirectory()) throw new Error('Expected a project directory');
  const scope = parseScope(opts.scope);
  if (opts.all && scope === 'user') throw new Error('Choose platforms for --scope user; --all is project-only.');
  if ([opts.all, opts.platform?.length, opts.cliOnly].filter(Boolean).length > 1) {
    throw new Error('Select one of --platform, --all or --cli-only.');
  }
  if (opts.embed && !opts.build) throw new Error('--embed requires indexing. Remove --no-build.');
  if (opts.cliOnly && !opts.build) throw new Error('--cli-only requires indexing. Remove --no-build.');
  const detected = detectPlatforms();
  const available = scope === 'project' ? detected : detected.filter(supportsUserScope);
  const platforms = opts.cliOnly ? [] : opts.all ? PLATFORM_NAMES : [...new Set(opts.platform ?? available)];
  if (!platforms.length && !opts.build && !opts.interactive) {
    throw new Error('No assistants selected. Choose --platform or run setup --interactive.');
  }
  for (const platform of platforms) {
    if (!PLATFORM_NAMES.includes(platform)) throw new Error('Unknown platform: ' + platform);
    if (scope === 'user' && !supportsUserScope(platform)) throw new Error(platform + ' requires project scope.');
  }
  const git = scope === 'project' && platforms.length > 0 && existsSync(join(root, '.git'));
  return { root, scope, detected, platforms, gitHooks: git && opts.gitHooks !== false,
    agentHooks: platforms.length > 0 && opts.agentHooks !== false };
}

function installSelected(targets: Selection) {
  const { platforms, scope, root } = targets;
  const installs: Array<{ platform: string; messages: string[] }> = [];
  const errors: SetupError[] = [];
  for (const platform of platforms) {
    try {
      installs.push({ platform, messages: installPlatform(platform, root, scope, targets.agentHooks) });
    } catch (error: any) {
      errors.push({ platform, message: error.message });
    }
  }
  let gitHooks: string[] = [];
  if (targets.gitHooks && !errors.length) {
    try { gitHooks = installGitHooks(root); }
    catch (error: any) { errors.push({ platform: 'git', message: error.message }); }
  }
  return { installs, errors, gitHooks };
}

export function planSetup(pathArg: string, opts: SetupOptions) {
  const targets = selectTargets(pathArg, opts);
  const { root, scope } = targets;
  const { checks, versions, freshness, refresh } = inspectInstallation({ graph: root, scope });
  const errors: SetupError[] = [];
  const warnings = checks.filter(c => c.status !== 'ok' && !['installation', 'graph'].includes(c.name))
    .map(c => c.name + ': ' + c.detail);
  const files = previewInstall(() => {
    const preview = installSelected(targets);
    errors.push(...preview.errors);
    warnings.push(...preview.gitHooks.filter(message => message.includes('skipped')));
  });
  const profilePath = join(root, '.astria', 'indexing-profile.json');
  const profile = existsSync(profilePath) ? JSON.parse(readFileSync(profilePath, 'utf8')) : undefined;
  const paid = !!profile && profile.environment?.ASTRIA_LLM_BACKEND !== 'none';
  const embed = !!(opts.embed || profile?.embed);
  const hasGraph = existsSync(join(root, '.astria', 'db.sqlite'));
  const index = !opts.build ? 'skip' : !hasGraph ? 'create'
    : freshness?.status !== 'fresh' || (opts.embed && !profile?.embed) ? 'rebuild' : 'reuse';
  if (paid) warnings.push('The saved update policy may use paid enrichment, including automatic hook refreshes.');
  if (opts.build) {
    const block = (message: string) => errors.push({ platform: 'index', message });
    if (versions.native !== VERSION) block('Install the native module matching CLI ' + VERSION + ' or select --no-build.');
    if (refresh !== 'idle') block('Refresh ' + refresh + '. Wait for it to finish or use --no-build.');
    if (freshness?.versionWarning) block(freshness.versionWarning);
    if (hasGraph && !freshness) block(checks.find(c => c.name === 'graph')?.detail ?? 'Cannot inspect the existing index.');
    if (index !== 'reuse' && paid) block('Preserve the saved enrichment policy with setup --no-build and review it before astria update .');
    if (embed && index !== 'reuse' && checks.some(c => c.name === 'embeddings' && c.status !== 'ok')) {
      block('This native build cannot run local embeddings.');
    }
  }
  return { ...targets, ok: !errors.length, versions, files, errors, warnings, index, embed, refresh, paid,
    dedup: profile?.dedup !== false, freshness: freshness?.status ?? 'missing' };
}

type Plan = ReturnType<typeof planSetup>;

export function describePlan(plan: Plan): string {
  const v = plan.versions;
  const lines = [
    plan.root,
    'Detected agents: ' + (plan.detected.join(', ') || 'none'),
    'Selected: ' + (plan.platforms.length ? plan.platforms.join(', ') + ' (' + plan.scope + ')' : 'CLI only'),
    'CLI ' + v.cli + ' · native ' + (v.native ?? 'missing') + ' · PATH ' + (v.path ?? 'unknown') + ' · last MCP ' + (v.lastMcp ?? 'unknown'),
    'Index ' + (v.index ?? '—') + ' (' + (v.indexRules ?? '—') + ') · ' + plan.freshness + ' · ' + plan.index,
    ...plan.files.map(file => '  ' + file.action.padEnd(10) + file.path),
  ];
  if (plan.index === 'rebuild' || plan.index === 'create') {
    lines.push('  ' + plan.index.padEnd(10) + join(plan.root, '.astria') + ' · offline analysis, $0 API cost');
    if (plan.embed) lines.push('  Local embeddings may download a model (~615 MB).');
  }
  if (plan.index === 'reuse' && plan.files.some(file => file.action !== 'unchanged')) {
    lines.push(plan.paid ? 'Check freshness after setup. Review the paid policy before updating.'
      : 'Recheck the index after installation and refresh locally if inputs change.');
  }
  for (const warning of plan.warnings) lines.push('Warning: ' + warning);
  for (const error of plan.errors) lines.push('Blocked (' + error.platform + '): ' + error.message);
  return lines.join('\n');
}

function structuralBuild(plan: Plan) {
  const previous = process.env.ASTRIA_LLM_BACKEND;
  process.env.ASTRIA_LLM_BACKEND = 'none';
  try {
    const result = runPipeline(plan.root, !plan.dedup, plan.embed, false, false, VERSION);
    return { nodesAdded: result.nodesAdded, edgesAdded: result.edgesAdded, communities: result.communities };
  } finally {
    if (previous === undefined) delete process.env.ASTRIA_LLM_BACKEND;
    else process.env.ASTRIA_LLM_BACKEND = previous;
  }
}

function firstQuery(root: string) {
  const [symbol] = symbolIndex(root, 1);
  const args = ['--budget', '500'];
  if (root !== process.cwd()) args.push('--graph', root);
  if (symbol) {
    const result = executeQuery('context', symbol.id, { graph: root, budget: '500' });
    return { command: displayCommand(['context', ...args, '--', symbol.id]), preview: result.text,
      filesShown: new Set(result.nodes.map(n => n.sourceFile).filter(Boolean)).size };
  }
  const map = measure(root, 'cli', 'map', () => repoMap(root, 500));
  return { command: displayCommand(['map', ...args]), preview: map.text, filesShown: map.filesShown };
}

export function runSetup(pathArg: string, opts: SetupOptions, plan = planSetup(pathArg, opts)) {
  const { root, scope, platforms, detected } = plan;
  const apply = plan.ok && !opts.dryRun;
  const result = apply ? installSelected(plan) : { installs: [], errors: plan.errors, gitHooks: [] };
  let build = null;
  let graph = null;
  let smoke = null;
  if (apply && !result.errors.length && opts.build) {
    try {
      if (refreshState(root) !== 'idle') throw new Error('Refresh in progress. Wait for it to finish.');
      if (plan.index !== 'reuse' || graphFreshness(root).status !== 'fresh') {
        if (plan.paid) throw new Error('Inputs changed during setup. Review your enrichment policy before astria update .');
        if (!opts.json) console.log('Building the local index…');
        build = structuralBuild(plan);
      }
      const stats = graphStats(root);
      const fresh = graphFreshness(root);
      graph = { nodes: stats.nodeCount, edges: stats.edgeCount, files: stats.fileCount, communities: stats.communityCount,
        freshness: fresh.status, added: fresh.added, modified: fresh.modified, deleted: fresh.deleted, builtAt: fresh.graphBuiltAt };
      if (stats.nodeCount > 0) {
        try { smoke = firstQuery(root); }
        catch (error: any) { plan.warnings.push('First query unavailable. ' + error.message); }
      } else plan.warnings.push('The index is empty. Check supported files and .astriaignore.');
    } catch (error: any) {
      result.errors.push({ platform: 'index', message: error.message });
    }
  }
  return { ok: !result.errors.length, root, scope, detected, platforms, ...result, build, graph, smoke,
    warnings: plan.warnings, dryRun: !!opts.dryRun, plan };
}

export function showSetup(result: ReturnType<typeof runSetup>) {
  if (result.dryRun) return;
  for (const outcome of result.installs) {
    for (const message of outcome.messages) console.log('  ' + outcome.platform + ': ' + message);
  }
  for (const message of result.gitHooks) console.log('  git hooks: ' + message);
  if (result.plan.ok) {
    for (const failure of result.errors) console.error(failure.platform + ': ' + failure.message);
  }
  if (result.graph) {
    const { nodes, edges, files, freshness } = result.graph;
    console.log(`Graph: ${nodes} nodes, ${edges} edges, ${files} files · ${freshness}`);
    if (result.smoke) console.log(result.smoke.command + '\n' + result.smoke.preview);
    else console.log(result.warnings.at(-1));
  }
  if (result.installs.length) console.log('Restart your assistant/MCP server, then run astria doctor --scope ' + result.scope + '.');
}

export function registerSetupCommand(program: Command) {
  program.command('setup')
    .description('Choose integrations, preview changes and build a local graph')
    .argument('[path]', 'Project root', '.')
    .option('--interactive', 'Choose scope, assistants, hooks and indexing in a terminal')
    .option('--dry-run', 'Preview files, conflicts and indexing without applying the plan')
    .option('--cli-only', 'Index only, without integrations or hooks')
    .option('--platform <name...>', 'Install only these platforms (repeatable)')
    .option('--all', 'Install every supported platform')
    .option('--scope <scope>', 'project or user', 'project')
    .option('--no-build', 'Install integrations without building the graph')
    .option('--embed', 'Include local embeddings (first use may download ~615 MB)')
    .option('--no-agent-hooks', 'Skip editor hooks and the OpenCode hook plugin')
    .option('--no-git-hooks', 'Skip Git refresh hooks')
    .option('--json', 'Machine-readable result')
    .action(async (pathArg: string, opts: SetupOptions) => {
      try {
        if (opts.interactive) {
          if (opts.json || !process.stdin.isTTY || !process.stdout.isTTY) {
            throw new Error('--interactive requires a terminal. Use setup --dry-run --json for automation.');
          }
          const { root } = selectTargets(pathArg, opts);
          const { setupWizard } = await import('../wizard.js');
          if (await setupWizard(root, opts, true) === false) process.exitCode = 1;
          return;
        }
        const plan = planSetup(pathArg, opts);
        if (!opts.json) console.log(describePlan(plan));
        const result = runSetup(pathArg, opts, plan);
        if (opts.json) console.log(JSON.stringify(result, null, 2));
        else showSetup(result);
        if (!result.ok) process.exitCode = 1;
      } catch (error: any) {
        if (opts.json) console.log(JSON.stringify({ ok: false, error: error.message }, null, 2));
        else console.error('Error: ' + error.message);
        process.exitCode = 1;
      }
    });
}
