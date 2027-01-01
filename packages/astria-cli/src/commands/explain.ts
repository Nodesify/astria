import { measure } from '../usage';
import { writePage, type PageOptions } from './page';
import { explainNode } from '../native';

export async function explainCommand(node: string, opts: PageOptions & { graph: string; relation?: string; json?: boolean }) {
  try {
    measure(opts.graph, 'cli', 'explain', () => {
      const result = explainNode(opts.graph, node, opts.relation);
      if (!result) {
        return writePage(`Node "${node}" not found\n`, opts);
      }
      if (opts.json) {
        console.log(JSON.stringify(result, null, 2));
        return {};
      }
      const lines = [`${result.label} @ ${result.sourceFile || 'unresolved'}${result.sourceLine != null ? ':' + result.sourceLine : ''}`];
      if (result.hyperedges?.length) lines.push(`Hyperedges: ${result.hyperedges.join(', ')}`);
      lines.push(`Connections (${result.neighborCount})`);
      for (const n of result.neighbors) {
        const loc = n.neighborFile ? ` ${n.neighborFile}${n.neighborLine != null ? ':' + n.neighborLine : ''}` : '';
        lines.push(`${n.outgoing ? '-->' : '<--'} ${n.neighborLabel} [${n.relation} ${n.confidence}]${loc}`);
      }
      const remaining = result.neighborCount - result.neighbors.length;
      if (remaining > 0) lines.push(`${remaining} additional connections. Filter with --relation.`);
      return writePage(lines.join('\n') + '\n', opts);
    });
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
