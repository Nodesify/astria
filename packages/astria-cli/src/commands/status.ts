import { refreshState } from './refresh';
import { VERSION } from '../version';
import { existsSync } from 'fs';
import { join } from 'path';
import { graphStats, graphBuildInfo, graphFreshness, scipList } from '../native';

export async function statusCommand(opts: { graph: string; json?: boolean }) {
  try {
    const refresh = refreshState(opts.graph);
    if (!existsSync(join(opts.graph, '.astria', 'db.sqlite'))) {
      console.log(opts.json ? JSON.stringify({ status: 'missing', refresh }) : `Status: missing (refresh: ${refresh}) — run astria run . to index`);
      return;
    }
    const stats = graphStats(opts.graph);
    const build = graphBuildInfo(opts.graph);
    const freshness = graphFreshness(opts.graph);
    // Compiler indexes live in the same project but are read separately: a
    // project that never registered one still has a status.
    let compilerIndexes: ReturnType<typeof scipList> = [];
    let compilerIndexesError: string | null = null;
    try {
      compilerIndexes = scipList(opts.graph);
    } catch (error: any) {
      compilerIndexesError = error?.message || String(error);
    }
    const published = Number(freshness.graphBuiltAt);
    const ageMinutes = freshness.graphBuiltAt && Number.isFinite(published)
      ? Math.max(0, (Date.now() / 1000 - published) / 60) : null;
    const commitStatus = !build.currentHead ? 'unavailable' : !build.recordedHead ? 'unverified'
      : build.recordedHead === build.currentHead ? 'current' : 'different';
    const recommendations: string[] = [];
    if (freshness.versionWarning) recommendations.push(freshness.versionWarning);
    if (!freshness.versionWarning && (commitStatus === 'different' || commitStatus === 'unverified')) {
      recommendations.push('Run `astria update .` on a clean HEAD before staging changes to verify the Git baseline.');
    }
    if (!freshness.versionWarning && (stats.nodeCount === 0 || freshness.status !== 'fresh')) recommendations.push('Run astria update with this project path to refresh structural evidence.');
    if (freshness.staleExternalIndexes.length) recommendations.push('Regenerate each stale compiler index from current source, then run astria add --scip <index-file> with this project as --graph. Structural update does not regenerate compiler indexes.');
    if (!freshness.versionWarning && compilerIndexes.some((index) => index.stale > 0)) recommendations.push('Index the changed files again with `astria scip .`, then run `astria update .` so their calls bind to definitions again.');
    const result = {
      ...freshness, refresh, commitStatus,
      currentHead: build.currentHead ?? null,
      recordedHead: build.recordedHead ?? null,
      recommendations,
      compilerIndexes,
      compilerIndexesError,
      status: stats.nodeCount === 0 ? 'empty' : freshness.status,
      ageMinutes,
      nodes: stats.nodeCount, edges: stats.edgeCount, communities: stats.communityCount, files: stats.fileCount,
      builtAt: freshness.graphBuiltAt,
      astriaVersion: build.astriaVersion,
      runningAstriaVersion: VERSION,
      extractionHashVersion: build.extractionHashVersion,
      currentExtractionHashVersion: build.currentExtractionHashVersion,
    };
    if (opts.json) console.log(JSON.stringify(result, null, 2));
    else {
      console.log(`Status: ${result.status} (refresh: ${refresh})`);
      console.log(`Git baseline: ${commitStatus} (graph ${build.recordedHead?.slice(0, 12) ?? 'unknown'}, HEAD ${build.currentHead?.slice(0, 12) ?? 'unknown'})`);
      console.log(`CLI: ${VERSION} (rules ${freshness.currentExtractionHashVersion}). Index: ${build.astriaVersion ?? 'unknown'} (rules ${freshness.extractionHashVersion ?? 'unknown'}).`);
      console.log(freshness.sourceChangesKnown
        ? `Source changes: ${freshness.added} added, ${freshness.modified} modified, ${freshness.deleted} deleted`
        : 'Source changes: unknown');
      console.log(`Graph age: ${ageMinutes === null ? 'unknown' : `${Math.round(ageMinutes)} min`}`);
      console.log(`Nodes: ${stats.nodeCount}; edges: ${stats.edgeCount}; communities: ${stats.communityCount}; files: ${stats.fileCount}`);
      console.log(`Artifacts: ${!freshness.artifactsChecked ? 'not checked' : freshness.artifactsConsistent ? 'consistent' : 'incomplete or mismatched'}`);
      console.log(`Source check: ${freshness.filesChecked} files, ${freshness.checkMilliseconds} ms (manifest ${freshness.manifestMilliseconds}, discovery ${freshness.discoveryMilliseconds}, read and hash ${freshness.readHashMilliseconds}, artifacts ${freshness.artifactMilliseconds} ms)`);
      if (compilerIndexes.length) {
        console.log(`Compiler indexes: ${compilerIndexes.length} registered`);
        for (const index of compilerIndexes) {
          const where = index.root === '' ? '.' : index.root;
          const stale = index.stale > 0 ? `, ${index.stale} document(s) changed since indexing` : '';
          const bound = index.binding ? `, last build bound ${index.binding.callsBound} call(s)` : '';
          console.log(`  ${index.id}  ${index.tool} ${index.version}  ${where}  ${index.documents} document(s)${stale}${bound}`);
        }
      }
      if (compilerIndexesError) console.log(`Compiler indexes unavailable: ${compilerIndexesError}`);
      if (freshness.staleExternalIndexes.length) console.log(`Compiler indexes need reimport: ${freshness.staleExternalIndexes.join(', ')}`);
      if (freshness.error) console.log(`Freshness unavailable: ${freshness.error}`);
      for (const recommendation of recommendations) console.log(`Recommendation: ${recommendation}`);
    }
    if (freshness.error) process.exitCode = 1;
  } catch (error: any) {
    if (opts.json) console.log(JSON.stringify({ status: 'unknown', error: error.message || String(error) }));
    else console.error(`Error reading graph status: ${error.message || error}`);
    process.exitCode = 1;
  }
}
