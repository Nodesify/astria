import { VERSION } from '../version';

export function versionCommand(opts: { json?: boolean }) {
  if (opts.json) {
    console.log(JSON.stringify({ name: 'astria', version: VERSION }, null, 2));
    return;
  }
  console.log(`astria ${VERSION}`);
}
