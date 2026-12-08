import React from 'react';

import styles from './styles.module.css';

/* Animated pipeline ribbon: stages connected by lines with traveling pulses.
   Decorative motion only (opacity/transform); pulses are hidden under
   prefers-reduced-motion via the global rule in custom.css. */

const DEFAULT_STAGES = ['detect', 'extract', 'build', 'cluster', 'analyze', 'report'];

export default function PipelineFlow({ stages = DEFAULT_STAGES, note }) {
  return (
    <div className={styles.wrap}>
      <div className={styles.flow} role="img" aria-label={`Pipeline: ${stages.join(' → ')}`}>
        {stages.map((stage, i) => (
          <React.Fragment key={stage}>
            {i > 0 && (
              <span className={styles.connector} aria-hidden="true">
                <span className={styles.pulse} style={{ animationDelay: `${i * 0.4}s` }} />
              </span>
            )}
            <span className={styles.stage}>
              <span className={styles.num}>{String(i + 1).padStart(2, '0')}</span>
              {stage}()
            </span>
          </React.Fragment>
        ))}
      </div>
      {note && <p className={styles.note}>{note}</p>}
    </div>
  );
}
