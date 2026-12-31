//! Review order and grouping are presentation choices. Keep all paths in JSON.
use super::{Consumer, CoverageIssue, ReviewReport, ReviewStatus};
use std::collections::BTreeMap;
use std::fmt::Write;

fn section(c: &Consumer) -> usize {
    if !c.still_present {
        4
    } else if c.is_test {
        3
    } else if c.evidence == "INFERRED" {
        2
    } else if c.depth > 1 {
        1
    } else {
        0
    }
}

fn owners(out: &mut String, names: &[String], source: Option<&str>) {
    if !names.is_empty() {
        let _ = write!(
            out,
            " — owners {} ({})",
            names.join(", "),
            source.unwrap_or_default()
        );
    }
}

fn location(file: &str, line: Option<u32>) -> String {
    match line {
        Some(n) => format!("{file}:{n}"),
        None => format!("{file} (line unknown)"),
    }
}

fn same_evidence(a: &Consumer, b: &Consumer) -> bool {
    a.snapshot != b.snapshot
        && a.file == b.file
        && a.line == b.line
        && a.path == b.path
        && a.owners == b.owners
        && a.owner_source == b.owner_source
}

fn consumers(out: &mut String, report: &ReviewReport) {
    let mut grouped: BTreeMap<&str, Vec<&Consumer>> = BTreeMap::new();
    for c in &report.consumers {
        grouped.entry(&c.id).or_default().push(c);
    }
    // One header per caller. Prefer its current location, then the strongest
    // direct evidence. Group matching seeds so equal paths can share a line.
    let mut groups: Vec<_> = grouped.into_values().collect();
    for group in &mut groups {
        group.sort_by_key(|c| (c.snapshot != "after", section(c), c.depth));
    }
    groups.sort_by_key(|g| {
        let c = g[0];
        (section(c), c.depth, &c.file, c.line, &c.id)
    });
    let titles = [
        "Direct consumers",
        "Indirect consumers",
        "Inferred connections",
        "Related tests",
        "Removed consumers",
    ];
    let mut previous = None;
    for mut group in groups {
        let first = group[0];
        let category = section(first);
        if previous != Some(category) {
            let _ = writeln!(out, "\n## {}\n", titles[category]);
            previous = Some(category);
        }
        let _ = write!(
            out,
            "- {} at {}",
            first.label,
            location(&first.file, first.line)
        );
        if first.snapshot == "before" && first.still_present {
            out.push_str(" (previous location, recheck this caller)");
        }
        owners(out, &first.owners, first.owner_source.as_deref());
        out.push('\n');
        group.sort_by_key(|c| &c.changed_id);
        for paths in group.chunk_by(|a, b| a.changed_id == b.changed_id) {
            let both = matches!(paths, [a, b] if same_evidence(a, b));
            for c in &paths[..if both { 1 } else { paths.len() }] {
                let snapshot = if both { "before + after" } else { &c.snapshot };
                let _ = write!(
                    out,
                    "  - [{snapshot} · {} · depth {}] from {}",
                    c.evidence, c.depth, c.changed_id
                );
                if c.file != first.file || c.line != first.line {
                    let _ = write!(out, " ({})", location(&c.file, c.line));
                }
                if c.owners != first.owners || c.owner_source != first.owner_source {
                    owners(out, &c.owners, c.owner_source.as_deref());
                }
                out.push('\n');
                for step in &c.path {
                    let _ = writeln!(
                        out,
                        "    - {} → {} · {} {} at {}",
                        step.from,
                        step.to,
                        step.relation,
                        step.evidence,
                        location(&step.file, step.line)
                    );
                }
            }
        }
    }
}

fn write_gaps(out: &mut String, heading: &str, gaps: &[CoverageIssue]) {
    if gaps.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n## {heading}");
    for issues in gaps.chunk_by(|a, b| a.group == b.group) {
        let _ = writeln!(out, "\n### {} ({})\n", issues[0].group, issues.len());
        for issue in issues {
            let _ = writeln!(out, "- {}", issue.message);
        }
    }
}

pub fn render(report: &ReviewReport) -> String {
    let coverage = match report.status {
        ReviewStatus::NoChanges => {
            let message = match report.scope.as_str() {
                "staged" => "No staged changes. Stage a file with `git add <path>` or use `astria risk` to review the working tree.",
                "commit-range" => "No changes in this range. Check the base and head revisions.",
                _ => "No working tree changes. Use `astria risk --base <ref>` to review committed work.",
            };
            return format!(
                "# Change review · {} · no-changes\n\n{message}\n",
                report.scope
            );
        }
        ReviewStatus::Complete => "complete for supported source",
        ReviewStatus::Partial => "partial — some paths may be missing, score unknown",
        ReviewStatus::Unavailable => "unavailable — no reliable review, score unknown",
    };
    let mut out = format!(
        "# Change review · {}\n\nCoverage: {coverage}. {} changed files, {} surviving consumers \
         ({} direct, {} inferred, {} tests).\n",
        report.scope,
        report.changed_files.len(),
        report.impacted,
        report.direct_consumers,
        report.inferred_consumers,
        report.test_consumers
    );
    if report.status != ReviewStatus::Unavailable && report.impacted == 0 {
        out.push_str(
            "\nNo surviving references found in this scope. Runtime dependencies may be missing.\n",
        );
    }
    if !report.coverage_complete {
        let _ = writeln!(
            out,
            "\nCoverage gaps: {} specific to this comparison, {} shared by both revisions.",
            report.coverage_issues.len(),
            report.baseline_issues.len()
        );
    }
    consumers(&mut out, report);
    if !report.declarations.is_empty() {
        out.push_str("\n## Changed declarations\n\n");
        for d in &report.declarations {
            let _ = write!(
                out,
                "- {} {} [{}] at {}:{}–{} ({})",
                d.change, d.label, d.snapshot, d.file, d.line, d.end_line, d.kind
            );
            owners(&mut out, &d.owners, d.owner_source.as_deref());
            out.push('\n');
        }
    }
    write_gaps(
        &mut out,
        "Changes with limited coverage",
        &report.coverage_issues,
    );
    write_gaps(&mut out, "Gaps in both revisions", &report.baseline_issues);
    let score = report
        .score
        .map(|s| format!("{s}/100 ({})", report.level))
        .unwrap_or_else(|| "unknown — incomplete coverage".into());
    let _ = write!(
        out,
        "\nBase: {}\nHead: {}\n\n{} / {} files indexed before/after in {} ms. \
         Unresolved relationship targets: {} / {}.\n\n\
         Secondary triage score: {score}. Formula: 2 per changed declaration plus 1 per surviving consumer, capped at 100.\n\n\
         Structural paths may differ from runtime behavior. EXTRACTED and DECLARED indicate source facts. \
         RESOLVED indicates a name binding. INFERRED indicates a heuristic. \
         Each path shows its weakest evidence. Review snapshots stay in memory.\n",
        report.base_commit,
        report.head_commit.as_deref().unwrap_or(&report.after_identity),
        report.files_indexed_before,
        report.files_indexed_after,
        report.indexing_ms,
        report.unresolved_before,
        report.unresolved_after
    );
    out
}
