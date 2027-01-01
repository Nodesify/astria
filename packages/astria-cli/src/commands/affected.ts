import { measure } from '../usage';
import { affectedNode } from '../native';
import { pageOptions, type PageOptions } from './page';

export async function affectedCommand(node: string, opts: PageOptions & {
  graph: string;
  depth: string;
  relation?: string;
  json?: boolean;
}) {
  try {
    measure(opts.graph, 'cli', 'affected', () => {
      const depth = Number(opts.depth);
      if (!/^\d+$/.test(opts.depth) || depth > 32) throw new Error('--depth must be an integer between 0 and 32.');
      const { budget, cursor } = pageOptions(opts);
      const result = affectedNode(opts.graph, node, depth, opts.relation, budget, cursor);
      if (opts.json) {
        console.log(JSON.stringify({ ...result, nextCursor: result.nextCursor ?? null, depth, relation: opts.relation ?? null }, null, 2));
      } else process.stdout.write(result.text);
      return result;
    });
  } catch (e: any) {
    const error = e.message || String(e);
    if (opts.json) console.log(JSON.stringify({ node, error }));
    else console.error(`Error: ${error}`);
    process.exitCode = 1;
  }
}
