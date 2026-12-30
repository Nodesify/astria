import React, {useEffect, useRef, useState} from 'react';
import Link from '@docusaurus/Link';
import spotlight from './spotlight/moment';
import './spotlight/moment.css';
import styles from './styles.module.css';

// Selected call sites from the same 2.0.0 review as packages/astria-cli/README.md.
const revision = '8e1b8af303fcb00cee44a288f0d9af49729aa57f';
const repo = 'https://github.com/Nodesify/astria';
const source = `${repo}/blob/${revision}/crates/astria-extract/src`;
const nodes = [
  {
    label: 'Changed function',
    name: 'extract_callee_name',
    path: 'walkers.rs',
    line: 1386,
    end: 1397,
    detail: <>The fix identifies <code>from_str</code> as the function in <code>from_str::&lt;Meta&gt;(text)</code>.</>,
  },
  {
    label: 'Direct caller',
    name: 'rust_macro_token_calls',
    path: 'walkers.rs',
    line: 497,
    detail: 'The macro handler also uses the helper to parse Rust calls.',
  },
  {
    label: 'Direct caller',
    name: 'walk_calls',
    path: 'walkers.rs',
    line: 1193,
    detail: 'The walker uses the helper for Rust calls. JavaScript takes a separate branch.',
  },
  {
    label: 'Indirect caller',
    name: 'walk_javascript_function',
    path: 'langs/javascript.rs',
    line: 247,
    detail: <>In <code>walk_calls</code>, JavaScript uses <code>javascript_name</code>.</>,
  },
];

function CallPaths() {
  return (
    <svg className={styles.paths} viewBox="0 0 1000 200" fill="none" preserveAspectRatio="none" aria-hidden="true">
      <path d="M270 100 C325 100 308 50 365 50 M270 100 C325 100 308 150 365 150" />
      <path d="M635 150 C692 150 675 100 730 100" strokeDasharray="5 5" />
    </svg>
  );
}

export default function ChangeGraph() {
  const [selected, setSelected] = useState(0);
  const node = nodes[selected];
  const canvas = useRef(null);

  useEffect(() => {
    const light = spotlight(canvas.current, {rest: [0.2, 0.5], radius: 370}, {
      reduced: () => window.matchMedia('(prefers-reduced-motion: reduce)').matches,
      coarse: () => window.matchMedia('(pointer: coarse)').matches,
    });
    return () => light.destroy();
  }, []);

  return (
    <div className={styles.review} role="group" aria-label="Selected results from Astria commit 8e1b8af">
      <div className={styles.toolbar}>
        <code>
          <span className={styles.command}>
            <span aria-hidden="true">$ </span>astria risk <span>--base</span> 69ff55f <span>--head</span>{' '}
          </span>
          <a href={`${repo}/commit/${revision}`} aria-label="View Astria commit 8e1b8af on GitHub">
            <span className={styles.commit}>Commit </span>{revision.slice(0, 7)}
          </a>
        </code>
        <Link to="/docs/getting-started#read-a-review" className={styles.coverage}>
          <svg viewBox="0 0 20 20" width="16" height="16" stroke="currentColor" strokeWidth="1.6" fill="none" aria-hidden="true">
            <circle cx="10" cy="10" r="8" /><path d="M10 5v6m0 2v1.8" />
          </svg>
          Incomplete coverage
        </Link>
      </div>
      <div ref={canvas} className={styles.canvas} data-moment="cursor-spotlight">
        <div className={styles.graph}>
          <CallPaths />
          {nodes.map(({name, label, path, line}, index) => (
            <button
              key={name}
              type="button"
              className={styles.node}
              aria-pressed={selected === index}
              onClick={() => setSelected(index)}>
              <span className={styles.kind}>{label}</span>
              <code>{name}()</code>
              <span className={styles.location}>{path.split('/').pop()}:{line}</span>
            </button>
          ))}
        </div>
      </div>
      <div className={styles.detail} aria-live="polite" aria-atomic="true">
        <span>{node.detail}</span>
        <a href={`${source}/${node.path}#L${node.line}${node.end ? `-L${node.end}` : ''}`}
          target="_blank" rel="noopener noreferrer" aria-label={`View source for ${node.name} on GitHub (opens in a new tab)`}>
          View source
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <path d="M3 13 13 3M4 3h9v9" />
          </svg>
        </a>
      </div>
    </div>
  );
}
