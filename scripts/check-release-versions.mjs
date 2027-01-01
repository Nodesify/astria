#!/usr/bin/env node
/**
 * Release version contract: a release version is written in several places
 * and every copy must agree before a tag exists. `release.yml` used to carry
 * two inline copies of this check; they ran only on a manual dispatch or tag,
 * after the build matrix had already spent its time. This script is the one
 * implementation — CI runs it on every push, and the release workflow runs it
 * again before building.
 *
 * Checked: packages/astria-cli/package.json, its seven optionalDependencies,
 * the seven packages/astria-cli/npm/* manifests, Claude and Codex plugins,
 * both marketplace version declarations, server.json (name, version, description
 * length, npm identifier) and the lockfile's CLI entry.
 *
 * Usage: node scripts/check-release-versions.mjs [--root <dir>]
 */
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const rootFlag = process.argv.indexOf('--root');
const root = rootFlag !== -1
  ? path.resolve(process.argv[rootFlag + 1])
  : path.resolve(here, '..');

const problems = [];
const fail = (message) => problems.push(message);
const readJson = (relative) => {
  const file = path.join(root, relative);
  try {
    return JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    fail(`${relative}: cannot read or parse (${error.message})`);
    return null;
  }
};

const pkg = readJson('packages/astria-cli/package.json');
if (!pkg) {
  report();
} else {
  const version = pkg.version;
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version || '')) {
    fail(`packages/astria-cli/package.json version "${version}" is not semver`);
  }
  if (!pkg.mcpName) fail('packages/astria-cli/package.json declares no mcpName');

  // The plugin is installed from this repository and updates only when its
  // version changes; 1.6.0, 1.7.0 and 1.7.1 shipped it at 1.4.0.
  const plugin = readJson('.claude-plugin/plugin.json');
  if (plugin && plugin.version !== version) {
    fail(`.claude-plugin/plugin.json version ${plugin.version} != package.json version ${version}`);
  }
  if (existsSync(path.join(root, '.agents/plugins/marketplace.json'))) {
    const codex = readJson('plugins/astria/plugin.json');
    if (codex && codex.version !== version) {
      fail(`plugins/astria/plugin.json version ${codex.version} != package.json version ${version}`);
    }
  }
  const marketplace = readJson('.claude-plugin/marketplace.json');
  if (plugin && marketplace) {
    const entry = (marketplace.plugins || []).find((candidate) => candidate.name === plugin.name);
    if (!entry) fail(`.claude-plugin/marketplace.json lists no plugin named ${plugin.name}`);
    else if (entry.version !== version) {
      fail(`.claude-plugin/marketplace.json lists ${plugin.name} at ${entry.version}, package.json is ${version}`);
    }
    if (marketplace.metadata?.version !== version) {
      fail(`.claude-plugin/marketplace.json metadata version ${marketplace.metadata?.version} != package.json version ${version}`);
    }
  }

  // The MCP Registry compares server.json against package.json, and npm is
  // immutable: a mismatch is only discoverable after publish.
  const server = readJson('server.json');
  if (server) {
    // The MCP Registry caps descriptions at 100 Unicode code points.
    if (typeof server.description === 'string' && [...server.description].length > 100) {
      fail('server.json description exceeds the MCP Registry limit of 100 characters');
    }
    if (server.version !== version) fail(`server.json version ${server.version} != package.json version ${version}`);
    if (server.name !== pkg.mcpName) fail(`server.json name ${server.name} != package.json mcpName ${pkg.mcpName}`);
    const npm = (server.packages || []).find((candidate) => candidate.registryType === 'npm');
    if (!npm) fail('server.json declares no npm package entry');
    else {
      if (npm.identifier !== pkg.name) fail(`server.json npm identifier ${npm.identifier} != package.json name ${pkg.name}`);
      if (npm.version !== version) fail(`server.json npm version ${npm.version} != package.json version ${version}`);
    }
  }

  // The CLI's exact optional dependencies are the platform packages; all
  // seven must move together or npm installs a mixture.
  const optional = pkg.optionalDependencies || {};
  const optionalNames = Object.keys(optional).filter((name) => name.startsWith('@nodesify/astria-'));
  if (optionalNames.length !== 7) fail(`package.json has ${optionalNames.length} astria optionalDependencies, expected 7`);
  for (const name of optionalNames) {
    if (optional[name] !== version) fail(`optionalDependencies ${name} is ${optional[name]}, expected ${version}`);
  }

  // The workspace manifests the release publishes, compared by name and
  // version so a directory rename cannot silently publish the wrong package.
  const npmDir = path.join(root, 'packages', 'astria-cli', 'npm');
  if (!existsSync(npmDir)) {
    fail('packages/astria-cli/npm does not exist');
  } else {
    const platforms = readdirSync(npmDir).filter((name) =>
      existsSync(path.join(npmDir, name, 'package.json'))
    );
    if (platforms.length !== 7) fail(`packages/astria-cli/npm holds ${platforms.length} manifests, expected 7`);
    for (const platform of platforms) {
      const manifest = readJson(path.join('packages', 'astria-cli', 'npm', platform, 'package.json'));
      if (!manifest) continue;
      const expectedName = `@nodesify/astria-${platform}`;
      if (manifest.name !== expectedName) fail(`${platform}/package.json name ${manifest.name} != ${expectedName}`);
      if (manifest.version !== version) fail(`${platform}/package.json version ${manifest.version} != package.json version ${version}`);
    }
  }

  // The lockfile's own CLI entry follows package.json; the seven platform
  // lock entries deliberately lag until npm serves them (release step 5).
  const lock = readJson('package-lock.json');
  const lockedCli = lock?.packages?.['packages/astria-cli']?.version;
  if (lockedCli && lockedCli !== version) {
    fail(`package-lock.json packages/astria-cli version ${lockedCli} != package.json version ${version}`);
  }

  report(version);
}

function report(version) {
  for (const problem of problems) console.error(`::error::${problem}`);
  if (problems.length) {
    console.error(`\n${problems.length} release version problem(s); nothing was changed.`);
    process.exit(1);
  }
  console.log(`release metadata agrees: astria @ ${version} (plugin, marketplace, server.json, 7 platform packages, lockfile)`);
}
