import { Command } from 'commander';
import { installGitHooks, uninstallGitHooks, statusGitHooks } from '../install/hooks';
import { sessionStartHook } from './agent-hooks';

export function registerHookCommand(program: Command) {
  const hook = program.command('hook').description('Manage git hooks and agent hooks for auto-rebuild');

  hook
    .command('install')
    .description('Install post-commit, post-checkout, and post-merge hooks')
    .action(() => {
      try {
        const results = installGitHooks('.');
        for (const msg of results) {
          console.log(msg);
        }
      } catch (err: any) {
        console.error(err.message || err);
        process.exitCode = 1;
      }
    });

  hook
    .command('session-start')
    .description('Agent SessionStart hook: inject a budgeted repo map and graph-first guidance (internal use)')
    .option('--managed', 'Installed by astria; ignored by the hook itself')
    .action(() => {
      sessionStartHook();
    });

  hook
    .command('uninstall')
    .description('Remove astria git hooks')
    .action(() => {
      try {
        const results = uninstallGitHooks('.');
        for (const msg of results) {
          console.log(msg);
        }
      } catch (err: any) {
        console.error(err.message || err);
        process.exitCode = 1;
      }
    });

  hook
    .command('status')
    .description('Show git hook status')
    .action(() => {
      try {
        const results = statusGitHooks('.');
        for (const msg of results) {
          console.log(msg);
        }
      } catch (err: any) {
        console.error(err.message || err);
        process.exitCode = 1;
      }
    });
}
