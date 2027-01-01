import * as fs from 'fs';
import * as path from 'path';
import { cliRelease, releaseForEntry } from '../install/release';
import { nativeRelease, embeddingsSupported, getPlatformSuffix, graphBuildInfo, graphFreshness } from '../native';
import { installRoot, parseScope, readInstallState } from '../install/state';
import { PLATFORMS, PLATFORM_NAMES } from '../install/platforms';
import { inspectAgentMcp } from '../install/settings-inject';
import { statusGitHooks } from '../install/hooks';
import { createHash } from 'crypto';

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

export function doctorCommand(opts: { graph: string; scope: string; json?: boolean }): void {
  const checks: Check[] = [];
  const add = (name: string, status: Check['status'], detail: string) => checks.push({ name, status, detail });
  const check = (name: string, work: () => void) => { try { work(); } catch (error: any) { add(name, 'error', error.message); } };
  check('node', () => add('node', Number(process.versions.node.split('.')[0]) >= 22 ? 'ok' : 'error', `${process.version} at ${process.execPath}; requires Node 22+`));
  check('native', () => {
    const embed = embeddingsSupported();
    const release = nativeRelease();
    add('native', release === cliRelease ? 'ok' : 'warning', `${getPlatformSuffix()} ${release}, CLI ${cliRelease} at ${process.argv[1]}`);
    add('embeddings', embed ? 'ok' : 'warning', embed ? 'Local embeddings supported; doctor does not download the model' : 'This build has no local embedding runtime; omit --embed');
  });
  const executable = executableOnPath('astria');
  const pathRelease = releaseForEntry(executable);
  const aligned = pathRelease === cliRelease;
  add('executable', !executable ? 'error' : aligned ? 'ok' : 'warning', executable
    ? `PATH resolves to ${executable} (${pathRelease ?? 'unknown release'}), running CLI ${cliRelease}.${aligned ? '' : ' Align the installation and restart MCP before refreshing.'}`
    : 'astria is absent from PATH. Install globally or expose the local node_modules/.bin directory to the editor.');
  check('installation', () => {
    const scope = parseScope(opts.scope);
    const root = installRoot(opts.graph, scope);
    const state = readInstallState(opts.graph, scope);
    add('installation', state.platforms.length ? 'ok' : 'warning', `${scope}: ${state.platforms.join(', ') || 'no recorded integrations'}`);
    for (const platform of state.platforms.length ? state.platforms : PLATFORM_NAMES) {
      const cfg = PLATFORMS[platform];
      if (!cfg) { add(platform, 'error', 'Unknown platform in installation record'); continue; }
      if (cfg.mcp && (scope === 'project' || platform === 'codex')) check(`${platform} MCP`, () => {
        const result = inspectAgentMcp(root, cfg.mcp!);
        if (!result.present && !state.platforms.includes(platform)) return;
        const detail = !result.present ? 'missing, rerun install' : result.legacy
          ? 'legacy nodesify-graphify command, update the MCP configuration and restart the editor' : !result.managed
          ? 'customized, inspect its command and release'
          : `configured to use PATH (${pathRelease ?? 'unverified'}). Confirm running serverInfo.version after restarting the editor.`;
        add(`${platform} MCP`, !result.present ? 'error' : result.managed && !result.legacy && aligned ? 'ok' : 'warning', `${result.file} · ${detail}`);
      });
    }
    for (const [file, expected] of Object.entries(state.files)) check('managed file', () => {
      const actual = createHash('sha256').update(fs.readFileSync(file, 'utf8')).digest('hex');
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
    add('git hooks', hooks.some(h => /unsafe|legacy|gone|version mismatch|Not a git/.test(h)) ? 'warning' : 'ok', hooks.join('; '));
  });
  check('graph', () => {
    if (!fs.existsSync(path.join(opts.graph, '.astria', 'db.sqlite'))) { add('graph', 'warning', 'No graph; run astria setup or astria run . --backend none'); return; }
    const info = graphBuildInfo(path.resolve(opts.graph));
    const freshness = graphFreshness(path.resolve(opts.graph));
    const problems: string[] = [];
    if (info.astriaVersion && info.astriaVersion !== cliRelease) problems.push(`Published with ${info.astriaVersion}, running ${cliRelease}.`);
    if (freshness.versionWarning) problems.push(freshness.versionWarning);
    else if (freshness.status !== 'fresh') problems.push(freshness.sourceChangesKnown
      ? `source ${freshness.status} (${freshness.added} added, ${freshness.modified} modified, ${freshness.deleted} deleted), run astria update .`
      : `source status unknown. ${freshness.error ?? 'Check astria status.'}`);
    add('graph', problems.length ? 'warning' : 'ok', problems.length ? problems.join('; ') : `Graph built by Astria ${info.astriaVersion ?? 'unknown'} (rules ${freshness.currentExtractionHashVersion}) and matches the working tree`);
    if (info.staleExternalIndexes.length) add('external indexes', 'warning', `Reimport: ${info.staleExternalIndexes.join(', ')}`);
  });
  check('agent hooks', () => {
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
    add('agent hooks', missing.length ? 'warning' : 'ok', missing.length
      ? `missing ${missing.join(', ')} in .claude/settings.json; rerun astria setup`
      : 'SessionStart, PreToolUse and PostToolUse installed');
  });
  const ok = !checks.some(c => c.status === 'error');
  if (opts.json) console.log(JSON.stringify({ ok, checks }, null, 2));
  else for (const c of checks) console.log(`${c.status.toUpperCase()} ${c.name}: ${c.detail}`);
  if (!ok) process.exitCode = 1;
}
