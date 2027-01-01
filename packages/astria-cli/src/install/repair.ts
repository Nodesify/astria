import { createHash } from 'node:crypto';
import { lstatSync, statSync } from 'node:fs';
import { isAbsolute, relative, resolve, sep } from 'node:path';
import { generatedFiles } from './index';
import { previewInstall, readInstallText, withInstallLock, writeTextAtomic, type FileChange } from './atomic';
import { repairGitHooks } from './hooks';
import { PLATFORMS, PLATFORM_NAMES, supportsUserScope } from './platforms';
import { repairAgentSettings } from './settings-inject';
import { installRoot, readInstallState, saveInstallState, type InstallScope } from './state';

const digest = (text: string) => createHash('sha256').update(text).digest('hex');

function editable(root: string, file: string): boolean {
  const rel = relative(root, file);
  if (isAbsolute(rel) || rel.split(sep).includes('..')) return false;
  let current = root;
  for (const part of rel.split(sep)) {
    current = resolve(current, part);
    if (lstatSync(current, { throwIfNoEntry: false })?.isSymbolicLink()) return false;
  }
  return true;
}

export interface Repair {
  applied: boolean;
  files: FileChange[];
  skipped: string[];
}

/** Plan from registered destinations only. A path in an ownership record
 * cannot authorize a write. Never invoke a package manager or indexer here. */
export function repairInstallation(project: string, scope: InstallScope, apply: boolean,
  announce?: (plan: Repair) => void): Repair {
  const root = installRoot(project, scope);
  if (!statSync(project).isDirectory()) throw new Error('Select a project directory.');
  const work = () => {
    const writes = new Map<string, string | null>();
    const skipped: string[] = [];
    const changes = previewInstall(() => {
      const state = readInstallState(project, scope);
      let changed = false;
      for (const platform of new Set(state.platforms)) {
        if (!PLATFORM_NAMES.includes(platform) || (scope === 'user' && !supportsUserScope(platform))) {
          skipped.push('Unknown integration ' + platform);
          continue;
        }
        const cfg = PLATFORMS[platform];
        const hooks = state.agentHooks?.[platform];
        // A missing hook preference must never opt an existing project into
        // automatic refresh. Recover an older Pi extension's explicit setting.
        const enabled = hooks ?? (platform === 'pi'
          ? Object.keys(generatedFiles(platform, root, scope)).some(file =>
            editable(root, file) && readInstallText(file)?.includes('const autoRefresh = true;'))
          : true);
        const expected = generatedFiles(platform, root, scope, true, enabled);
        for (const [file, content] of Object.entries(expected)) {
          const owner = state.files[file];
          if (!owner && platform === 'opencode' && file.endsWith('.js') && !hooks) continue;
          if (!editable(root, file)) {
            skipped.push('Linked destination retained ' + file);
            continue;
          }
          const existing = readInstallText(file);
          if (existing !== undefined && existing !== content && digest(existing) !== owner) {
            skipped.push('Customized file retained ' + file);
            continue;
          }
          if (existing !== content) writeTextAtomic(file, content);
          if (owner !== digest(content)) {
            state.files[file] = digest(content);
            changed = true;
          }
        }
        try {
          if (scope === 'project' || platform === 'codex') {
            repairAgentSettings(root, platform, cfg.mcp, scope === 'project' ? hooks : false, skipped);
          }
        } catch (error: any) {
          skipped.push(platform + ' configuration retained. ' + error.message);
        }
      }
      if (changed) saveInstallState(project, scope, state);
      if (scope === 'project') repairGitHooks(project, skipped);
    }, writes).filter(file => file.action !== 'unchanged');
    // Git allows a custom hooks directory outside the project.
    const files = changes.filter(item => {
      if (item.action !== 'remove' && editable(root, item.path)) return true;
      skipped.push('Out-of-scope or linked destination retained ' + item.path);
      return false;
    });
    const plan = { files, applied: false, skipped };
    announce?.(plan);
    if (apply) {
      for (const file of files) writeTextAtomic(file.path, writes.get(file.path)!);
      plan.applied = true;
    }
    return plan;
  };
  return apply ? withInstallLock(work) : work();
}
