import { Command } from 'commander';
import { existsSync } from 'fs';
import { join, resolve } from 'path';
import { runPipeline, graphStats, graphFreshness, repoMap } from '../native';
import { VERSION } from '../version';
import { installPlatform } from '../install';
import { installGitHooks } from '../install/hooks';
import { parseScope, type InstallScope } from '../install/state';
import { detectPlatforms, hasExecutable, FALLBACK_PLATFORM } from '../install/detect';
import { PLATFORM_NAMES } from '../install/platforms';

export interface SetupOptions {
  platform?: string[];
  all?: boolean;
  scope: string;
  build: boolean;
  gitHooks?: boolean;
  json?: boolean;
}

interface InstallOutcome {
  platform: string;
  messages: string[];
}

interface SetupResult {
  ok: boolean;
  root: string;
  scope: InstallScope;
  detected: string[];
  platforms: string[];
  fallback: boolean;
  installs: InstallOutcome[];
  errors: Array<{ platform: string; message: string }>;
  warnings: string[];
  gitHooks: string[];
  build: { nodesAdded: number; edgesAdded: number; communities: number } | null;
  graph: {
    nodes: number;
    edges: number;
    files: number;
    communities: number;
    freshness: string;
    added: number;
    modified: number;
    deleted: number;
    builtAt: string | null;
  } | null;
  smoke: { filesShown: number; preview: string } | null;
}

function choosePlatforms(opts: SetupOptions): { platforms: string[]; detected: string[]; fallback: boolean } {
  if (opts.all) return { platforms: [...PLATFORM_NAMES], detected: [], fallback: false };
  if (opts.platform?.length) {
    for (const platform of opts.platform) {
      if (!PLATFORM_NAMES.includes(platform)) throw new Error(`Unknown platform: ${platform}`);
    }
    return { platforms: [...new Set(opts.platform)], detected: [], fallback: false };
  }
  const detected = detectPlatforms();
  if (detected.length) return { platforms: detected, detected, fallback: false };
  return { platforms: [FALLBACK_PLATFORM], detected, fallback: true };
}

function structuralBuild(root: string) {
  const previous = process.env.ASTRIA_LLM_BACKEND;
  process.env.ASTRIA_LLM_BACKEND = 'none';
  try {
    return runPipeline(root, true, false, false, false, VERSION);
  } finally {
    if (previous === undefined) delete process.env.ASTRIA_LLM_BACKEND;
    else process.env.ASTRIA_LLM_BACKEND = previous;
  }
}

/** Install integrations, build a fresh graph and prove that a query works. */
export function runSetup(pathArg: string, opts: SetupOptions): SetupResult {
  const root = resolve(pathArg || '.');
  const scope = parseScope(opts.scope);
  if (opts.all && scope === 'user') throw new Error('Choose one platform for --scope user; --all is project-only.');
  const { platforms, detected, fallback } = choosePlatforms(opts);

  if (!opts.json) {
    console.log(`Installing ${scope} integrations for ${platforms.join(', ')}.`);
    if (opts.gitHooks !== false && scope === 'project' && existsSync(join(root, '.git'))) {
      console.log('Installing Git refresh hooks. Use --no-git-hooks to skip them.');
    }
  }
  const installs: InstallOutcome[] = [];
  const errors: Array<{ platform: string; message: string }> = [];
  const warnings: string[] = [];
  for (const platform of platforms) {
    try {
      installs.push({ platform, messages: installPlatform(platform, root, scope) });
    } catch (error: any) {
      errors.push({ platform, message: error?.message || String(error) });
    }
  }
  // MCP configs name `astria`; configs are broken if the CLI is only reachable
  // through npx or a local checkout.
  if (!hasExecutable('astria')) {
    warnings.push('astria is not on PATH; install it globally (npm install -g @nodesify/astria) so agent MCP configurations can start it.');
  }
  // Agent hooks refresh after edits; git hooks cover checkouts, pulls and
  // merges. Both are project-scoped, so user scope skips them.
  let gitHooks: string[] = [];
  if (opts.gitHooks !== false && scope === 'project' && existsSync(join(root, '.git'))) {
    try {
      gitHooks = installGitHooks(root);
    } catch (error: any) {
      warnings.push(`git hooks: ${error?.message || String(error)}`);
    }
  }

  let build: SetupResult['build'] = null;
  const dbPath = join(root, '.astria', 'db.sqlite');
  let checked = opts.build && existsSync(dbPath) ? graphFreshness(root) : null;
  if (opts.build && checked?.status !== 'fresh') {
    if (!opts.json) console.log('Building graph (structural, no LLM; this can take a few minutes)...');
    const result = structuralBuild(root);
    checked = null; // The published graph changed. Verify the new generation below.
    build = {
      nodesAdded: Number(result.nodesAdded ?? 0),
      edgesAdded: Number(result.edgesAdded ?? 0),
      communities: Number(result.communities ?? 0),
    };
  }

  let graph: SetupResult['graph'] = null;
  let smoke: SetupResult['smoke'] = null;
  if (existsSync(dbPath)) {
    const stats = graphStats(root);
    const freshness = checked ?? graphFreshness(root);
    graph = {
      nodes: stats.nodeCount,
      edges: stats.edgeCount,
      files: stats.fileCount,
      communities: stats.communityCount,
      freshness: freshness.status,
      added: freshness.added,
      modified: freshness.modified,
      deleted: freshness.deleted,
      builtAt: freshness.graphBuiltAt,
    };
    const map = repoMap(root, 300);
    smoke = {
      filesShown: map.filesShown,
      preview: map.text.split(/\r?\n/).find(line => line.trim().length > 0)?.slice(0, 200) ?? '',
    };
  }

  return {
    ok: errors.length === 0 && (!opts.build || build !== null || graph !== null),
    root,
    scope,
    detected,
    platforms,
    fallback,
    installs,
    errors,
    warnings,
    gitHooks,
    build,
    graph,
    smoke,
  };
}

export function registerSetupCommand(program: Command) {
  program
    .command('setup')
    .description('Install agent integrations and Git hooks, then build the graph')
    .argument('[path]', 'Project root', '.')
    .option('--platform <name...>', 'Install only these platforms (repeatable)')
    .option('--all', 'Install every supported platform')
    .option('--scope <scope>', 'project or user', 'project')
    .option('--no-build', 'Install integrations without building the graph')
    .option('--no-git-hooks', 'Do not install git hooks in a git repository')
    .option('--json', 'Machine-readable result')
    .action((pathArg: string, opts: SetupOptions) => {
      try {
        const result = runSetup(pathArg, opts);
        if (opts.json) {
          console.log(JSON.stringify(result, null, 2));
        } else {
          const detected = result.detected.length ? result.detected.join(', ') : 'none';
          console.log(`Detected agents: ${detected}${result.fallback ? ' (falling back to claude; use --platform to choose)' : ''}`);
          for (const outcome of result.installs) {
            for (const message of outcome.messages) console.log(`  ${outcome.platform}: ${message}`);
          }
          for (const failure of result.errors) console.error(`  ${failure.platform}: ${failure.message}`);
          for (const message of result.gitHooks) console.log(`  git hooks: ${message}`);
          for (const message of result.warnings) console.error(`Warning: ${message}`);
          if (result.build) {
            console.log(`Graph built: +${result.build.nodesAdded} node(s), +${result.build.edgesAdded} edge(s), ${result.build.communities} communities`);
          }
          if (result.graph) {
            console.log(`Graph: ${result.graph.nodes} nodes, ${result.graph.edges} edges, ${result.graph.files} files — ${result.graph.freshness}`);
          } else {
            console.log('Graph: missing (install only; run without --no-build to create it)');
          }
          if (result.smoke) console.log(`First query: ${result.smoke.filesShown} file(s) in a 300-token repo map`);
          console.log(`Next: restart your assistant/MCP server, then run \`astria doctor\`.`);
        }
        if (!result.ok) process.exitCode = 1;
      } catch (error: any) {
        if (opts.json) console.log(JSON.stringify({ ok: false, error: error?.message || String(error) }, null, 2));
        else console.error(`Error: ${error?.message || error}`);
        process.exitCode = 1;
      }
    });
}
