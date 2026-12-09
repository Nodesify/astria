import { existsSync, readdirSync } from 'fs';
import { homedir } from 'os';
import { delimiter, join } from 'path';
import { PLATFORM_NAMES } from './platforms';

/** Environment the detector reads; injected in tests. */
export interface DetectEnvironment {
  home?: string;
  /** PATH-like string, split on the platform delimiter. */
  pathValue?: string;
  platform?: NodeJS.Platform;
  /** PATHEXT-like list used on Windows; defaults to .EXE/.CMD/.BAT. */
  pathExtensions?: string[];
}

interface PlatformProbe {
  /** Executable names that indicate the agent is installed. */
  binaries?: string[];
  /** Home-relative directories that indicate the agent is installed. */
  directories?: string[];
  /** Names of VS Code extensions that indicate the agent is installed. */
  vscodeExtensions?: string[];
}

// Detection is deliberately conservative: a probe only has to find one
// signal. `install --platform` and `setup --all` remain available when a
// host is not detected (a GUI app without a command on PATH, for example).
const PROBES: Record<string, PlatformProbe> = {
  claude: { binaries: ['claude'], directories: ['.claude'] },
  codex: { binaries: ['codex'], directories: ['.codex'] },
  gemini: { binaries: ['gemini'], directories: ['.gemini'] },
  opencode: { binaries: ['opencode'], directories: ['.config/opencode'] },
  cursor: { binaries: ['cursor'], directories: ['.cursor'] },
  kiro: { binaries: ['kiro'], directories: ['.kiro'] },
  aider: { binaries: ['aider'], directories: ['.aider'] },
  copilot: { directories: ['.config/github-copilot'] },
  trae: { binaries: ['trae'], directories: ['.trae'] },
  zcode: { binaries: ['zcode'], directories: ['.zcode'] },
  vscode: { binaries: ['code'], directories: ['.vscode'] },
  windsurf: { binaries: ['windsurf'], directories: ['.windsurf'] },
  cline: { directories: ['.clinerules'], vscodeExtensions: ['cline', 'claude-dev'] },
  roo: { directories: ['.roo'], vscodeExtensions: ['roo'] },
  pi: { binaries: ['pi'], directories: ['.pi'] },
  amp: { binaries: ['amp'], directories: ['.amp'] },
};

function executableNames(name: string, platform: NodeJS.Platform, extensions: string[]): string[] {
  if (platform !== 'win32') return [name];
  const lower = extensions.map(extension => extension.toLowerCase());
  return [name, ...lower.map(extension => name + extension)];
}

function findOnPath(name: string, env: DetectEnvironment): boolean {
  const platform = env.platform ?? process.platform;
  const extensions = env.pathExtensions ?? ['.EXE', '.CMD', '.BAT'];
  const directories = (env.pathValue ?? process.env.PATH ?? '').split(delimiter);
  const names = executableNames(name, platform, extensions);
  return directories.some(directory => {
    if (!directory) return false;
    const clean = directory.replace(/^"|"$/g, '');
    return names.some(candidate => existsSync(join(clean, candidate)));
  });
}

function hasDirectory(home: string, relative: string): boolean {
  return existsSync(join(home, ...relative.split('/')));
}

function hasVSCodeExtension(home: string, needle: string): boolean {
  const extensions = join(home, '.vscode', 'extensions');
  if (!existsSync(extensions)) return false;
  try {
    return readdirSync(extensions).some(entry => entry.toLowerCase().includes(needle));
  } catch {
    return false;
  }
}

/** True when `name` is executable on PATH in the given environment. */
export function hasExecutable(name: string, env: DetectEnvironment = {}): boolean {
  return findOnPath(name, env);
}

/** Platforms whose binaries or configuration directories exist on this host. */
export function detectPlatforms(env: DetectEnvironment = {}): string[] {
  const home = env.home ?? homedir();
  return PLATFORM_NAMES.filter(platform => {
    const probe = PROBES[platform];
    if (!probe) return false;
    if (probe.binaries?.some(binary => findOnPath(binary, env))) return true;
    if (probe.directories?.some(directory => hasDirectory(home, directory))) return true;
    if (probe.vscodeExtensions?.some(extension => hasVSCodeExtension(home, extension))) return true;
    return false;
  });
}

/** The platform used when detection finds nothing: the most common host. */
export const FALLBACK_PLATFORM = 'claude';
