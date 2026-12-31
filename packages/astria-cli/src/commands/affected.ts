import { affectedNode } from '../native';

export async function affectedCommand(node: string, opts: {
  graph: string;
  depth: string;
  relation?: string;
  json?: boolean;
}) {
  try {
    const depth = Number(opts.depth);
    if (!/^\d+$/.test(opts.depth) || depth > 32) {
      throw new Error('--depth must be an integer between 0 and 32.');
    }
    const scope = `within depth ${depth} via ${opts.relation ?? 'all impact relations'}`;
    const result = affectedNode(opts.graph, node, depth, opts.relation);
    const freshness = { ...result.freshness, checkMode: 'current' };
    if (opts.json) {
      console.log(
        JSON.stringify(
          {
            freshness, depth, relation: opts.relation ?? null,
            seed: result.seed,
            seedLabel: result.seedLabel,
            seedFile: result.seedFile,
            seedDefined: result.seedDefined,
            seedLine: result.seedLine ?? null,
            total: result.total,
            hits: result.hits,
          },
          null,
          2,
        ),
      );
      return;
    }
    if (freshness.versionWarning) {
      console.warn(`Source status: ${freshness.status}. ${freshness.versionWarning}`);
    } else if (freshness.status === 'fresh') {
      console.log('Source status: fresh (checked now)');
    } else if (freshness.status === 'unknown') {
      console.warn('Source status: unknown. Run `astria status` and verify the current source.');
    } else {
      console.warn(`Source status: ${freshness.status}. Run \`astria update .\` before relying on these results.`);
    }
    const line = result.seedLine == null ? '' : `:${result.seedLine}`;
    const location = result.seedFile ? ` at ${result.seedFile}${line}` : '';
    console.log(`Target: ${result.seedLabel}${location} [${result.seed}]`);
    if (!result.seedDefined) console.warn('No source definition found. This target is a reference only.');
    if (result.total === 0) {
      console.log(`No indexed references found ${scope}. Runtime dependencies may be missing.`);
      return;
    }
    console.log(`Blast radius (${result.total} hits ${scope}):`);
    console.log();
    let lastDepth = 0;
    let sawInferred = false;
    for (const hit of result.hits) {
      if (hit.depth !== lastDepth) {
        lastDepth = hit.depth;
        console.log(`  depth ${hit.depth}:`);
      }
      // INFERRED hops have no source locus (or a name too common to bind);
      // show them as weaker evidence. RESOLVED hops (call extracted from
      // source, unique binding) are trustworthy.
      const provenance =
        hit.provenance && hit.provenance !== 'EXTRACTED' ? ` ${hit.provenance}` : '';
      if (hit.provenance === 'INFERRED') sawInferred = true;
      const sites = hit.viaLines.map(n => `${hit.viaFile}:${n}`).join(', ');
      const via = hit.viaFile ? `  [${sites || hit.viaFile}]` : '';
      console.log(`    ${hit.label} (${hit.relation}${provenance})${via}`);
    }
    if (sawInferred) {
      console.log();
      console.log('  (INFERRED marks a possible connection. Verify the caller and dispatch path in source.)');
    }
  } catch (e: any) {
    const error = e.message || String(e);
    if (opts.json) console.log(JSON.stringify({ node, error }));
    else console.error(`Error: ${error}`);
    process.exitCode = 1;
  }
}
