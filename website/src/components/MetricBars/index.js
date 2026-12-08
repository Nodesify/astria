import React from 'react';

import styles from './styles.module.css';

/* Animated horizontal bar comparison.
 *
 * rows: [{ label, primary, secondary, primaryText?, secondaryText? }]
 * Bars animate their width on first view; values count up in the mono label.
 * Widths and counts land on the final state immediately for
 * prefers-reduced-motion users.
 */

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

function useCountUp(target, inView, duration = 900) {
  const [value, setValue] = React.useState(0);
  React.useEffect(() => {
    if (!inView) return undefined;
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      setValue(target);
      return undefined;
    }
    let raf;
    const start = performance.now();
    const tick = (now) => {
      const t = Math.min((now - start) / duration, 1);
      const eased = 1 - Math.pow(1 - t, 3);
      setValue(target * eased);
      if (t < 1) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [inView, target, duration]);
  return value;
}

function Bar({ value, max, kind, inView, label }) {
  const shown = useCountUp(value, inView);
  const pct = max > 0 ? Math.min((value / max) * 100, 100) : 0;
  return (
    <div className={styles.barRow}>
      <div className={styles.track}>
        <div
          className={kind === 'primary' ? styles.fillPrimary : styles.fillSecondary}
          style={{ width: inView ? `${pct}%` : '0%' }}
        />
      </div>
      <span className={styles.barValue}>
        {label != null ? label : shown.toFixed(value >= 100 ? 0 : 1)}
      </span>
    </div>
  );
}

export default function MetricBars({
  title,
  caption,
  rows = [],
  primaryLabel = 'astria',
  secondaryLabel = 'baseline',
  max,
  unit = '',
  footnote,
}) {
  const ref = React.useRef(null);
  const inView = useInView(ref);
  const computedMax =
    max ?? Math.max(...rows.flatMap((r) => [r.primary ?? 0, r.secondary ?? 0]), 1);

  return (
    <figure ref={ref} className={styles.figure}>
      {title && <figcaption className={styles.title}>{title}</figcaption>}
      {caption && <p className={styles.caption}>{caption}</p>}
      <div className={styles.legend}>
        <span className={styles.legendItem}>
          <span className={styles.swatchPrimary} /> {primaryLabel}
        </span>
        <span className={styles.legendItem}>
          <span className={styles.swatchSecondary} /> {secondaryLabel}
        </span>
      </div>
      <div className={styles.rows}>
        {rows.map((row) => (
          <div key={row.label} className={styles.row}>
            <div className={styles.rowLabel}>{row.label}</div>
            <div className={styles.rowBars}>
              <Bar
                value={row.primary ?? 0}
                max={computedMax}
                kind="primary"
                inView={inView}
                label={row.primaryText ?? (row.primary != null ? `${row.primary}${unit}` : null)}
              />
              <Bar
                value={row.secondary ?? 0}
                max={computedMax}
                kind="secondary"
                inView={inView}
                label={row.secondaryText ?? (row.secondary != null ? `${row.secondary}${unit}` : null)}
              />
            </div>
          </div>
        ))}
      </div>
      {footnote && <p className={styles.footnote}>{footnote}</p>}
    </figure>
  );
}
