import { scipIndex, scipList, scipRemove } from '../native';

/** When an index was made, as a person reads it. */
function age(unixSeconds: number): string {
  if (!Number.isFinite(unixSeconds) || unixSeconds <= 0) return 'at an unknown time';
  const seconds = Math.max(0, Date.now() / 1000 - unixSeconds);
  if (seconds < 90) return 'just now';
  const minutes = Math.round(seconds / 60);
  if (minutes < 90) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 36) return `${hours} h ago`;
  return `${Math.round(hours / 24)} d ago`;
}

export async function scipCommand(path: string, opts: {
  root?: string;
  import?: string;
  download?: boolean;
  list?: boolean;
  remove?: string;
  json?: boolean;
}) {
  if (opts.list && opts.remove) {
    console.error('Error: pass either --list or --remove, not both');
    process.exitCode = 1;
    return;
  }
  if (opts.download && opts.import) {
    console.error('Error: --download applies only when astria runs the indexer; it cannot be used with --import');
    process.exitCode = 1;
    return;
  }
  try {
    if (opts.list) {
      const indexes = scipList(path);
      if (opts.json) {
        console.log(JSON.stringify(indexes, null, 2));
        return;
      }
      if (indexes.length === 0) {
        console.log('No compiler indexes are registered.');
        console.log('Run `astria scip <path>` to make one, or `astria scip <path> --import <file>` to register one made elsewhere.');
        return;
      }
      for (const index of indexes) {
        const where = index.root === '' ? '.' : index.root;
        const stale = index.stale > 0 ? `, ${index.stale} document(s) changed since indexing` : '';
        console.log(`${index.id}  ${index.tool} ${index.version}  ${where}`);
        console.log(`  ${index.documents} document(s), ${index.occurrences} occurrences, indexed ${age(index.indexedAt)}${stale}`);
        if (index.binding) {
          const synthesized = index.binding.definitionsSynthesized > 0
            ? `, ${index.binding.definitionsSynthesized} definition(s) synthesized`
            : '';
          const references = index.binding.usesBound > 0
            ? `, ${index.binding.usesBound} type reference(s) bound`
            : '';
          console.log(`  Last build: ${index.binding.callsBound} call(s) bound to their definitions, ` +
            `${index.binding.confirmed} confirmed, ${index.binding.conflicts} corrected${synthesized}${references}`);
        }
      }
      if (indexes.some((index) => index.stale > 0)) {
        console.log('Run `astria scip <path>` again where documents changed, then `astria update <path>` to re-bind them.');
      }
      return;
    }
    if (opts.remove) {
      const removed = scipRemove(path, opts.remove);
      if (!removed) {
        console.error(`Error: no compiler index ${opts.remove} is registered`);
        process.exitCode = 1;
        return;
      }
      if (opts.json) {
        console.log(JSON.stringify({ id: opts.remove, removed: true }));
        return;
      }
      console.log(`Removed compiler index ${opts.remove}.`);
      console.log(`Run \`astria update ${path}\` to republish the graph without it.`);
      return;
    }
    const result = scipIndex(path, {
      root: opts.root ?? null,
      import: opts.import ?? null,
      download: opts.download ?? null,
    });
    if (opts.json) {
      console.log(JSON.stringify(result, null, 2));
      return;
    }
    console.log(
      `Registered compiler index ${result.id}: ${result.tool} ${result.version}, ` +
      `${result.documents} document(s), ${result.occurrences} occurrences` +
      (result.seconds > 0 ? `, indexed in ${result.seconds} s` : ''),
    );
    if (result.replaced) console.log(`Replaced index ${result.replaced}.`);
    console.log(`Run \`astria update ${path}\` to bind call edges with it.`);
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
