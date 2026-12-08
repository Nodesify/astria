import React from 'react';

import snapshot from '@site/src/data/quality-snapshot.json';
import styles from './styles.module.css';

/* Animated recall@k chart for the self-corpus quality snapshot.
   Bars grow on first view; values are rendered from the snapshot JSON so the
   chart stays tied to the committed measurement. */

function useInView(ref) {
  const [inView, setInView] = React.useState(false);
  React.useEffect(() => {
    const el = ref.current;
    if (!el) return undefined;
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      setInView(true);
      return undefined;
    }
    const io = new IntersectionObserver(
      ([entry]) => {
        if (entry.isIntersecting) {
          setInView(true);
          io.disconnect();
        }
      },
      { threshold: 0.2 },
    );
    io.observe(el);
    return () => io.disconnect();
  }, []);
  return inView;
}

const KS = [1, 3, 5, 10];

function pct(v) {
  return `${(v * 100).toFixed(1)}%`;
}

function Bar({ value, kind, inView, delay }) {
  const height = inView ? `${value * 100}%` : '0%';
  return (
    <div className={styles.barWrap}>
      <span
        className={kind === 'recall' ? styles.barValue : styles.barValueMuted}
        style={{ bottom: inView ? `calc(${value * 100}% + 4px)` : '4px' }}
      >
        {pct(value)}
      </span>
      <div
        className={kind === 'recall' ? styles.barRecall : styles.barHit}
        style={{ height, transitionDelay: `${delay}ms` }}
      />
    </div>
  );
}

export default function RecallChart() {
  const ref = React.useRef(null);
  const inView = useInView(ref);
  const s = snapshot.summary;

  return (
    <figure ref={ref} className={styles.figure}>
      <figcaption className={styles.title}>
        Self-corpus retrieval quality — schema v3 snapshot
      </figcaption>
      <p className={styles.caption}>
        {snapshot.provenance.corpus_files} files · {s.questions} grounded questions ·
        CLI {snapshot.provenance.cli_version} · {snapshot.tokenizer} · budget{' '}
        {snapshot.query_budget} tokens · generated {snapshot.generated_at.slice(0, 10)}
      </p>

      <div className={styles.chart} role="img" aria-label="Recall@k and hit@k chart">
        <div className={styles.grid}>
          {[100, 75, 50, 25, 0].map((v) => (
            <div key={v} className={styles.gridLine}>
              <span>{v}%</span>
            </div>
          ))}
        </div>
        <div className={styles.groups}>
          {KS.map((k, gi) => (
            <div key={k} className={styles.group}>
              <div className={styles.bars}>
                <Bar value={s[`recall@${k}`]} kind="recall" inView={inView} delay={gi * 90} />
                <Bar value={s[`hit@${k}`]} kind="hit" inView={inView} delay={gi * 90 + 45} />
              </div>
              <div className={styles.groupLabel}>@{k}</div>
            </div>
          ))}
        </div>
      </div>

      <div className={styles.legend}>
        <span className={styles.legendItem}>
          <span className={styles.swatchRecall} /> recall@k (all expected files)
        </span>
        <span className={styles.legendItem}>
          <span className={styles.swatchHit} /> hit@k (first file hit)
        </span>
      </div>

      <div className={styles.stats}>
        <div className={styles.stat}>
          <div className={styles.statValue}>{s.mrr.toFixed(3)}</div>
          <div className={styles.statLabel}>MRR</div>
        </div>
        <div className={styles.stat}>
          <div className={styles.statValue}>{pct(s['recall@5'])}</div>
          <div className={styles.statLabel}>recall@5</div>
        </div>
        <div className={styles.stat}>
          <div className={styles.statValue}>{pct(s['hit@5'])}</div>
          <div className={styles.statLabel}>hit@5</div>
        </div>
        <div className={styles.stat}>
          <div className={styles.statValue}>{s.avg_query_seconds.toFixed(2)} s</div>
          <div className={styles.statLabel}>avg query</div>
        </div>
        <div className={styles.stat}>
          <div className={styles.statValue}>
            {s.answered}/{s.questions}
          </div>
          <div className={styles.statLabel}>answered</div>
        </div>
      </div>
    </figure>
  );
}
