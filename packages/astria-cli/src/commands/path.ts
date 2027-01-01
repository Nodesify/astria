import { measure } from '../usage';
import { writePage, type PageOptions } from './page';
import { findPath } from '../native';

export async function pathCommand(source: string, target: string, opts: PageOptions & {
  graph: string;
  directed?: boolean;
  detail?: string;
  json?: boolean;
}) {
  try {
    measure(opts.graph, 'cli', 'path', () => {
      const result = findPath(opts.graph, source, target, opts.directed ?? false, opts.detail);
      if (opts.json) {
        console.log(
          JSON.stringify(
            { source, target, found: result.found, hops: result.hops, text: result.text },
            null,
            2,
          ),
        );
        return {};
      }
      return writePage(result.text, opts);
    });
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
