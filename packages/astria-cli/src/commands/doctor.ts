import * as fs from 'fs';
import * as path from 'path';
import { cliRelease, releaseForEntry } from '../install/release';
import { nativeRelease, embeddingsSupported, getPlatformSuffix, graphBuildInfo, graphFreshness } from '../native';
import { installRoot, parseScope, readInstallState } from '../install/state';
import { PLATFORMS, PLATFORM_NAMES } from '../install/platforms';
import { inspectAgentMcp } from '../install/settings-inject';
import { statusGitHooks } from '../install/hooks';
import { createHash } from 'crypto';
import { repairInstallation, type Repair } from '../install/repair';
import { readUsage } from '../usage';
import { refreshState } from './refresh';

type Check = { name: string; status: 'ok' | 'warning' | 'error'; detail: string };

function executableOnPath(name: string): string | undefined {
  const extensions = process.platform === 'win32' ? (process.env.PATHEXT ?? '.EXE;.CMD;.BAT').split(';') : [''];
  for (const dir of (process.env.PATH ?? '').split(path.delimiter)) {
    if (!dir) continue;
    for (const extension of extensions) {
      const file = path.join(dir.replace(/^"|"$/g, ''), name + extension);
      try { fs.accessSync(file, process.platform === 'win32' ? fs.constants.R_OK : fs.constants.X_OK); if (fs.statSync(file).isFile()) return file; }
      catch { /* Try next PATH entry. */ }
    }
  }
  return undefined;
}

export function inspectInstallation(opts: { graph: string; scope: string }) {
  const checks: Check[] = [];
  const actions = new Set<string>();
  const scope = parseScope(opts.scope);
  const root = path.resolve(opts.graph);
  let installed: string[] = [];
  let index: ReturnType<typeof graphBuildInfo> | undefined;
  let freshness: ReturnType<typeof graphFreshness> | undefined;
  let native: string | undefined;
  const add = (name: string, status: Check['status'], detail: string) => checks.push({ name, status, detail });
  const check = (name: string, work: () => void) => { try { work(); } catch (error: any) { add(name, 'error', error.message); } };
  check('node', () => add('node', Number(process.versions.node.split('.')[0]) >= 22 ? 'ok' : 'error', `${process.version} at ${process.execPath}; requires Node 22+`));
  check('native', () => {
    const embed = embeddingsSupported();
    native = nativeRelease();
    add('native', native === cliRelease ? 'ok' : 'warning', `${getPlatformSuffix()} ${native}, CLI ${cliRelease} at ${process.argv[1]}`);
    add('embeddings', embed ? 'ok' : 'warning', embed ? 'Local embeddings supported; doctor does not download the model' : 'This build has no local embedding runtime; omit --embed');
  });
  const executable = executableOnPath('astria');
  const pathRelease = releaseForEntry(executable);
  const aligned = pathRelease === cliRelease;
  let requiresMcp = false;
  if (!aligned || native !== cliRelease) actions.add(`Align the editor PATH and CLI. For npm, run npm install -g @nodesify/astria@${cliRelease}, then restart MCP.`);
  add('executable', !executable ? 'error' : aligned ? 'ok' : 'warning', executable
    ? `PATH resolves to ${executable} (${pathRelease ?? 'unknown release'}), running CLI ${cliRelease}.${aligned ? '' : ' Align the installation and restart MCP before refreshing.'}`
    : 'astria is absent from PATH. Install globally or expose the local node_modules/.bin directory to the editor.');
  check('installation', () => {
    const root = installRoot(opts.graph, scope);
    const state = readInstallState(opts.graph, scope);
    installed = state.platforms;
    add('installation', state.platforms.length ? 'ok' : 'warning', `${scope}: ${state.platforms.join(', ') || 'no recorded integrations'}`);
    for (const platform of state.platforms.length ? state.platforms : PLATFORM_NAMES) {
      const cfg = PLATFORMS[platform];
      if (!cfg) { add(platform, 'error', 'Unknown platform in installation record'); continue; }
      if (cfg.mcp && (scope === 'project' || platform === 'codex')) check(`${platform} MCP`, () => {
        const result = inspectAgentMcp(root, cfg.mcp!);
        if (!result.present && !state.platforms.includes(platform)) return;
        if (!result.present || result.legacy) actions.add(`astria install --platform ${platform} --scope ${scope}`);
        requiresMcp = true;
        const detail = !result.present ? 'missing, rerun install' : result.legacy
          ? 'legacy nodesify-graphify command, update the MCP configuration and restart the editor' : !result.managed
          ? 'customized, inspect its command and release'
          : `configured to use PATH (${pathRelease ?? 'unverified'}). Confirm running serverInfo.version after restarting the editor.`;
        add(`${platform} MCP`, !result.present ? 'error' : result.managed && !result.legacy && aligned ? 'ok' : 'warning', `${result.file} · ${detail}`);
      });
    }
    for (const [file, expected] of Object.entries(state.files)) check('managed file', () => {
      const actual = createHash('sha256').update(fs.readFileSync(file, 'utf8')).digest('hex');
      if (actual !== expected) actions.add(`Review local edits in ${file} before reinstalling. Move the customized copy aside to use the managed version.`);
      add('managed file', actual === expected ? 'ok' : 'warning', `${file}: ${actual === expected ? 'intact' : 'customized; install/uninstall will preserve it and request manual resolution'}`);
    });
    let existing = root;
    while (!fs.existsSync(existing) && path.dirname(existing) !== existing) existing = path.dirname(existing);
    fs.accessSync(existing, fs.constants.W_OK);
    for (const file of Object.keys(state.files)) {
      let target = file;
      while (!fs.existsSync(target) && path.dirname(target) !== target) target = path.dirname(target);
      fs.accessSync(target, fs.constants.W_OK);
    }
    add('permissions', 'ok', `${existing} is writable; editor sandbox permissions may differ`);
  });
  check('git hooks', () => {
    const hooks = statusGitHooks(path.resolve(opts.graph));
    if (hooks.some(h => /legacy|gone|version mismatch/.test(h))) actions.add('Review managed Git hooks with astria doctor --fix --dry-run.');
    add('git hooks', hooks.some(h => /unsafe|legacy|gone|version mismatch|Not a git/.test(h)) ? 'warning' : 'ok', hooks.join('; '));
  });
  const refresh = refreshState(root);
  check('graph', () => {
    if (!fs.existsSync(path.join(root, '.astria', 'db.sqlite'))) {
      add('graph', 'warning', 'No graph');
      if (refresh === 'idle') actions.add('astria run . --backend none');
      return;
    }
    const info = graphBuildInfo(root);
    index = info;
    freshness = graphFreshness(root);
    const problems: string[] = [];
    if (info.astriaVersion && info.astriaVersion !== cliRelease) problems.push(`Published with ${info.astriaVersion}, running ${cliRelease}.`);
    if (freshness.versionWarning) problems.push(freshness.versionWarning);
    else if (freshness.status !== 'fresh') problems.push(freshness.sourceChangesKnown
      ? `source ${freshness.status} (${freshness.added} added, ${freshness.modified} modified, ${freshness.deleted} deleted)`
      : `source status unknown. ${freshness.error ?? 'Check astria status.'}`);
    if (refresh !== 'idle') actions.add('Wait for the active refresh, then run astria status.');
    else if (!aligned || native !== cliRelease) actions.add('Resolve runtime differences, then rerun astria status before considering a refresh.');
    else if (freshness.versionWarning) actions.add(freshness.versionWarning);
    else if (freshness.status !== 'fresh') actions.add('Check the saved indexing policy and run astria update .');
    add('graph', problems.length ? 'warning' : 'ok', problems.length ? problems.join('; ') : `Graph built by Astria ${info.astriaVersion ?? 'unknown'} (rules ${freshness.currentExtractionHashVersion}) and matches the working tree`);
    if (info.staleExternalIndexes.length) add('external indexes', 'warning', `Reimport: ${info.staleExternalIndexes.join(', ')}`);
  });
  // Never infer a live process version from a shell shim or a prior call.
  const observed = readUsage(root).reverse().find(row => row.client === 'mcp' && Number.isFinite(new Date(row.ts * 1000).getTime()));
  const expected = ['context', 'view', 'seen', 'structured'];
  const missing = expected.filter(key => !observed?.queryFeatures?.includes(key));
  const mismatch = !!observed?.serverVersion && (observed.serverVersion !== cliRelease ||
    (!!index && !!observed.extractionRules && observed.extractionRules !== index.currentExtractionHashVersion) ||
    (!!observed.queryFeatures && missing.length > 0));
  const mcp = mismatch ? 'mismatch' : observed?.serverVersion && !!observed.extractionRules && !missing.length ? 'last-call-compatible' : 'unverified';
  if (requiresMcp || observed) {
    const when = observed ? ' at ' + new Date(observed.ts * 1000).toISOString() : '';
    const features = observed?.queryFeatures?.join(', ') || 'unreported';
    add('last MCP call', mcp === 'last-call-compatible' ? 'ok' : 'warning',
      `${observed?.serverVersion ?? 'unknown version'} (rules ${observed?.extractionRules ?? 'unknown'})${when}. Query features ${features}. Live process unverified.`);
    if (mcp !== 'last-call-compatible') actions.add('Restart the editor MCP connection, call graph_stats there and compare the reported version, rules and query features.');
  }
  if (scope === 'project' && installed.includes('claude')) check('agent hooks', () => {
    const settingsPath = path.join(opts.graph, '.claude', 'settings.json');
    if (!fs.existsSync(settingsPath)) return;
    const data = JSON.parse(fs.readFileSync(settingsPath, 'utf8'));
    const hasManaged = (event: string) => ((data.hooks?.[event] ?? []) as any[]).some((h: any) => {
      const text = JSON.stringify(h?.hooks ?? null);
      // PostToolUse is still the inline debounced script, which is identified
      // by the .astria stamp path; the other two use the managed CLI form.
      if (event === 'PostToolUse' && text.includes("'.astria'")) return true;
      return text.includes('astria hook') && text.includes('--managed');
    });
    const missing = ['SessionStart', 'PreToolUse', 'PostToolUse'].filter(event => !hasManaged(event));
    if (missing.length === 3) return;
    add('agent hooks', missing.length ? 'warning' : 'ok', missing.length
      ? `missing ${missing.join(', ')} in .claude/settings.json; rerun astria install --platform claude`
      : 'SessionStart, PreToolUse and PostToolUse installed');
  });
  const incompatible = native !== cliRelease || !aligned || mismatch ||
    checks.some(c => c.name === 'git hooks' && /legacy|gone|version mismatch/.test(c.detail));
  const projectReady = !!index && native === cliRelease && freshness?.status === 'fresh' && !freshness.versionWarning;
  const integrations = incompatible ? 'mismatch' : !requiresMcp && !observed ? 'unconfigured'
    : checks.some(c => c.name.endsWith(' MCP') && c.status !== 'ok') ? 'needs-review' : mcp;
  const ok = !incompatible && !checks.some(c => c.status === 'error');
  const versions = {
    cli: cliRelease, native: native ?? null, path: pathRelease ?? null,
    index: index?.astriaVersion ?? null, indexRules: index?.extractionHashVersion ?? null,
    rules: index?.currentExtractionHashVersion ?? null, lastMcp: observed?.serverVersion ?? null,
    lastMcpAt: observed?.ts ?? null, lastMcpRules: observed?.extractionRules ?? null,
    lastMcpFeatures: observed?.queryFeatures ?? null,
  };
  return { ok, projectReady, integrations, checks, versions, actions: [...actions], refresh, freshness };
}

export function doctorCommand(opts: { graph: string; scope: string; json?: boolean; fix?: boolean; dryRun?: boolean; integrity?: boolean }): void {
  try {
    if (opts.integrity) throw new Error('--integrity cannot be combined with repairs.');
    if (opts.dryRun && !opts.fix) throw new Error('Use doctor --fix --dry-run to preview repairs.');
    const apply = !!opts.fix && !opts.dryRun;
    const root = path.resolve(opts.graph);
    const show = (plan: Repair) => {
      if (opts.json) return;
      console.log(apply ? 'Planned repairs' : 'Repair preview');
      for (const file of plan.files) console.log('  ' + file.action + ' ' + file.path);
      for (const message of plan.skipped) console.log('  Skipped · ' + message);
      if (!plan.files.length) console.log('  No managed files to repair.');
    };
    let repair: Repair;
    try {
      repair = repairInstallation(root, parseScope(opts.scope), apply, opts.fix ? show : undefined);
    } catch (error: any) {
      if (opts.fix) throw error;
      repair = { applied: false, files: [], skipped: ['Repair preview unavailable. ' + error.message] };
    }
    const report = { ...inspectInstallation(opts), repair };
    if (!apply && repair.files.length) report.actions.push('Preview managed changes with astria doctor --fix --dry-run, then apply with astria doctor --fix.');
    if (apply && repair.files.length) report.actions.push('Restart the affected editors. No package installation or indexing was performed.');
    if (repair.skipped.length && !opts.fix) report.actions.push(...repair.skipped);
    if (opts.json) console.log(JSON.stringify(report, null, 2));
    else {
      console.log('Project index ' + (report.projectReady ? 'ready' : 'needs attention') + ' · integrations ' + report.integrations);
      for (const c of report.checks) console.log(`${c.status.toUpperCase()} ${c.name}: ${c.detail}`);
      if (report.actions.length) console.log('Next steps in ' + path.resolve(opts.graph));
      for (const action of report.actions) console.log('  ' + action);
    }
    if (!report.ok) process.exitCode = 1;
  } catch (error: any) {
    if (opts.json) console.log(JSON.stringify({ ok: false, error: error.message }));
    else console.error(error.message);
    process.exitCode = 1;
  }
}
