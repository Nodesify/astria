import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { describePlan, planSetup, runSetup, showSetup, type SetupOptions } from './commands/setup';
import { detectPlatforms } from './install/detect';
import { PLATFORM_NAMES, PLATFORMS, supportsUserScope } from './install/platforms';
import { parseScope } from './install/state';
import { embeddingsSupported } from './native';

export async function setupWizard(root: string, opts: SetupOptions = { scope: 'project', build: true }, offerExplorer = false) {
  const ui = await import('@clack/prompts');
  ui.intro('Astria setup · ' + root);
  const detected = detectPlatforms();
  const target = opts.cliOnly ? 'local' : await ui.select({
    message: 'Where should Astria install integrations?',
    initialValue: parseScope(opts.scope),
    options: [
      { value: 'project', label: 'This project', hint: 'project files and optional hooks' },
      { value: 'user', label: 'My account', hint: 'supported user integrations, project index' },
      ...(opts.build ? [{ value: 'local', label: 'CLI only', hint: 'local index' }] : []),
    ],
  });
  if (ui.isCancel(target)) return;
  const scope = target === 'user' ? 'user' : 'project';
  const available = PLATFORM_NAMES.filter(p => scope === 'project' || supportsUserScope(p));
  const selected = target === 'local' ? [] : await ui.multiselect({
    message: 'Choose assistants',
    options: available.map(value => ({ value, label: value, hint: detected.includes(value) ? 'detected' : undefined })),
    initialValues: opts.all ? available : (opts.platform ?? detected).filter(p => available.includes(p)),
    maxItems: 9, required: true,
  });
  if (ui.isCancel(selected)) return;

  const hooks = [];
  if (opts.agentHooks !== false && selected.some(p => p === 'pi' || (scope === 'project' && PLATFORMS[p].settingsHook !== 'none'))) {
    hooks.push({ value: 'agent', label: 'Editor hooks', hint: 'guidance or automatic refresh, depending on assistant' });
  }
  if (opts.gitHooks !== false && selected.length && scope === 'project' && existsSync(join(root, '.git'))) {
    hooks.push({ value: 'git', label: 'Git refresh hooks', hint: 'after commits, checkouts and merges' });
  }
  const enabled = hooks.length ? await ui.multiselect({
    message: 'Install optional hooks', options: hooks, required: false,
    initialValues: hooks.filter(h => h.value === 'agent').map(h => h.value),
  }) : [];
  if (ui.isCancel(enabled)) return;

  const indexing = [{ value: 'local', label: 'Local structure', hint: 'no API key' }];
  if (opts.build) {
    try {
      if (embeddingsSupported()) indexing.push({ value: 'embed', label: 'Include local embeddings', hint: '~615 MB first download' });
    } catch { /* Integration-only setup is available without a native runtime. */ }
  }
  if (selected.length) indexing.push({ value: 'skip', label: 'Skip indexing', hint: 'install integrations only' });
  const mode = !opts.build ? 'skip' : await ui.select({
    message: 'Index this project', options: indexing,
    initialValue: opts.embed && indexing.some(item => item.value === 'embed') ? 'embed' : 'local',
  });
  if (ui.isCancel(mode)) return;
  const options: SetupOptions = {
    scope, platform: selected, cliOnly: target === 'local', build: mode !== 'skip', embed: mode === 'embed',
    gitHooks: enabled.includes('git'), agentHooks: enabled.includes('agent'), dryRun: opts.dryRun,
  };
  const plan = planSetup(root, options);
  ui.note(describePlan(plan), 'Review changes');
  if (!plan.ok) {
    ui.cancel('Resolve the conflicts above and rerun setup.');
    return false;
  }
  if (opts.dryRun) {
    ui.outro('Preview complete.');
    return true;
  }
  const confirmed = await ui.confirm({ message: 'Apply these changes?', initialValue: true });
  if (ui.isCancel(confirmed) || !confirmed) {
    ui.cancel('Setup cancelled.');
    return;
  }
  const result = runSetup(root, options, plan);
  showSetup(result);
  if (result.ok) ui.outro('Setup complete.');
  else ui.cancel('Setup incomplete. Run astria doctor to inspect the installation.');
  if (offerExplorer && result.ok && result.graph &&
      await ui.confirm({ message: 'Open Explorer to inspect a symbol now?', initialValue: true }) === true) {
    const { explore } = await import('./explore.js');
    await explore(root);
  }
  return result.ok;
}
