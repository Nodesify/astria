import * as fs from 'fs';
import * as path from 'path';
import { writeTextAtomic } from './atomic';

export type SectionResult = 'added' | 'updated' | 'unchanged';

// Managed sections carry this marker so later installs can refresh them
// wholesale. Sections are recognized two ways: by this marker, or by a
// legacy fingerprint. Pre-1.0 installs wrote `## graphify` sections under
// the old `nodesify-graphify:managed` marker — install upgrades them in
// place and uninstall removes them. Anything else containing a heading is
// treated as user-owned and left untouched.
export const SECTION_MARKER = '<!-- astria:managed -->';

// Section written by this version of the CLI.
const HEADERS = ['## astria', '# astria'];
// Sections written by pre-1.0 nodesify-graphify installs.
const LEGACY_HEADERS = ['## graphify', '# graphify'];
const LEGACY_SECTION_MARKER = '<!-- nodesify-graphify:managed -->';

const LEGACY_SECTION_SNIPPETS = [
  // Current managed sections carry the old marker only; these fingerprints
  // catch unmarked generated sections from earlier eras.
  // "optional ... opt-in" wording (0.7.x-era)
  'optional nodesify-graphify knowledge graph',
  'maintained automatically after edits when the platform supports PostToolUse hooks',
  // "MUST read" rules wording (early releases)
  'MUST read .graphify/graph_report.md before searching files',
  // "CRITICAL RULES / FORBIDDEN" wording
  '**FORBIDDEN** from using native search tools',
];

function headingLevel(header: string): number {
  return (header.match(/^#+/) || ['#'])[0].length;
}

// Locate a section headed by `header` and bounded by the next heading at
// the same or higher level, or EOF. The heading must end the line, so
// `## astria` never matches `## astria-guide` — a prefix match here used to
// hijack both the refresh path and uninstall.
function findSection(existing: string, header: string): { start: number; end: number } | null {
  const escaped = header.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const heading = new RegExp(`(^|\\n)${escaped}[ \\t]*(?=\\r?\\n|$)`);
  const match = existing.match(heading);
  if (!match) return null;
  const start = (match.index ?? 0) + (match[1] ? 1 : 0);
  const level = headingLevel(header);
  const boundary = new RegExp(`\\n#{1,${level}} `);
  const boundaryMatch = existing.slice(start + 1).match(boundary);
  const end = boundaryMatch?.index !== undefined ? start + 1 + boundaryMatch.index : existing.length;
  return { start, end };
}

function stripMarker(sectionText: string): string {
  return sectionText
    .split('\n')
    .filter((line) => {
      const t = line.trim();
      return t !== SECTION_MARKER && t !== LEGACY_SECTION_MARKER;
    })
    .join('\n')
    .trim();
}

function isManaged(sectionText: string): boolean {
  return (
    sectionText.includes(SECTION_MARKER) ||
    sectionText.includes(LEGACY_SECTION_MARKER) ||
    LEGACY_SECTION_SNIPPETS.some((snippet) => sectionText.includes(snippet))
  );
}

function withMarker(content: string): string {
  return content.trimEnd() + '\n' + SECTION_MARKER;
}

export function injectSection(filePath: string, content: string): SectionResult {
  const dir = path.dirname(filePath);
  if (!fs.existsSync(dir)) {
    fs.mkdirSync(dir, { recursive: true });
  }

  const existing = fs.existsSync(filePath) ? fs.readFileSync(filePath, 'utf-8') : '';

  // Refresh an existing astria section in place.
  for (const h of HEADERS) {
    const bounds = findSection(existing, h);
    if (!bounds) continue;
    const sectionText = existing.slice(bounds.start, bounds.end);
    if (stripMarker(sectionText) === content.trim()) return 'unchanged';
    if (!isManaged(sectionText)) return 'unchanged';
    writeTextAtomic(
      filePath,
      existing.slice(0, bounds.start) + withMarker(content) + existing.slice(bounds.end)
    );
    return 'updated';
  }

  // Upgrade a managed pre-1.0 graphify section to the astria wording. A
  // user-customized graphify section is left untouched (treated as owned).
  for (const h of LEGACY_HEADERS) {
    const bounds = findSection(existing, h);
    if (!bounds) continue;
    const sectionText = existing.slice(bounds.start, bounds.end);
    if (!isManaged(sectionText)) return 'unchanged';
    writeTextAtomic(
      filePath,
      existing.slice(0, bounds.start) + withMarker(content) + existing.slice(bounds.end)
    );
    return 'updated';
  }

  writeTextAtomic(filePath, existing.replace(/\n*$/, '\n\n') + withMarker(content) + '\n');
  return 'added';
}

export function removeSection(filePath: string): boolean {
  if (!fs.existsSync(filePath)) return false;

  let content = fs.readFileSync(filePath, 'utf-8');
  let changed = false;
  for (const header of [...HEADERS, ...LEGACY_HEADERS]) {
    let bounds = findSection(content, header);
    while (bounds) {
      const sectionText = content.slice(bounds.start, bounds.end);
      // Uninstall removes only managed sections — an unmarked `## astria`
      // block is user-owned (inject already leaves it alone), and a heading
      // like `## astria-guide` is never matched at all thanks to the
      // end-of-line anchor in findSection.
      if (!isManaged(sectionText)) break;
      content = content.slice(0, bounds.start) + content.slice(bounds.end);
      changed = true;
      bounds = findSection(content, header);
    }
  }
  if (!changed) return false;

  if (content.trim().length === 0) {
    fs.unlinkSync(filePath);
  } else {
    writeTextAtomic(filePath, content);
  }
  return true;
}

export const PROJECT_MD_SECTION = `## astria

Check astria status when graph availability is unknown. If missing, use
astria run . to index or inspect source directly. Review a Git diff with
astria risk without building a persistent graph.

For architecture and change impact, prefer these MCP tools when connected:
repo_map, query_graph, explain, shortest_path, affected.
CLI equivalents are astria map, query, explain, path, affected.
For deeper inspection use get_neighbors, graph_stats, god_nodes,
list_communities or health as needed.
Use affected before changing shared symbols and verify evidence in source.
After editing, check freshness before requesting astria update . and let
active refreshes finish. Updates reuse the saved indexing policy, which
may include paid enrichment.

Where slash-skills are supported (Claude Code, ZCode), /astria loads the full usage skill.`;

export const SKILL_REGISTRATION = `
# astria
- **astria** (\`~/.claude/skills/astria/SKILL.md\`) - any input to knowledge graph. Trigger: \`/astria\`
When the user types \`/astria\`, invoke the Skill tool with \`skill: "astria"\` before doing anything else.
`;
