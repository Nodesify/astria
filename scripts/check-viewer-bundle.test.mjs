// Tests for check-viewer-bundle.mjs: node --test "scripts/*.test.mjs"
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { sameViewerBundle } from './check-viewer-bundle.mjs';

// A bundle as esbuild writes it from a source with line breaks of its own.
const committed = 'const view={mode:"none"};\nconst html=`<div>\n  <svg></svg>\n</div>`;\nexport{view,html};\n';
// The same bundle as git's `core.autocrlf` writes it in a Windows checkout,
// and as esbuild writes it from a source with CRLF line endings.
const crlf = committed.replace(/\n/g, '\r\n');

test('a fresh build that differs only in line endings is in sync', () => {
  assert.equal(sameViewerBundle(committed, committed), true);
  assert.equal(sameViewerBundle(committed, crlf), true);
  assert.equal(sameViewerBundle(crlf, committed), true);
  assert.equal(sameViewerBundle(crlf, crlf), true);
});

test('a stale bundle is still drift', () => {
  const stale = committed.replace('"none"', '"graph"');
  assert.equal(sameViewerBundle(committed, stale), false);
  // Line endings that differ at the same time hide nothing.
  assert.equal(sameViewerBundle(committed, stale.replace(/\n/g, '\r\n')), false);
  // A source edit that removes a line break changes the bundle.
  assert.equal(sameViewerBundle(committed, committed.replace('</svg>\n', '</svg>')), false);
});

test('only CRLF is reduced to LF', () => {
  // A CR that is not part of a line ending, and a line break one side lacks,
  // are content.
  assert.equal(sameViewerBundle('a\r\nb\n', 'a\rb\n'), false);
  assert.equal(sameViewerBundle('a\nb\n', 'a\n\nb\n'), false);
});
