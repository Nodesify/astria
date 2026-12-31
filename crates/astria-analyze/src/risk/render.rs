//! The terminal report is a shortlist. JSON retains each revision's full evidence.
use super::{Consumer, CoverageIssue, EvidenceStep, Relationship, ReviewReport, ReviewStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

const LIMIT: usize = 5;

fn gaps(out: &mut String, title: &str, issues: &[CoverageIssue]) {
    if issues.is_empty() {
        return;
    }
    let mut groups = BTreeMap::new();
    for issue in issues {
        *groups.entry(issue.group).or_insert(0usize) += 1;
    }
    let summary = groups
        .into_iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(out, "{title} ({}): {summary}", issues.len());
}

fn priority(c: &Consumer, site: &EvidenceStep, kind: &str) -> u8 {
    if c.relationship == Relationship::TargetRemoved {
        return 0;
    }
    if site.evidence == "INFERRED" {
        return 5;
    }
    match (kind, site.relation.as_str()) {
        ("class" | "type", "inherits" | "uses" | "dispatch") | (_, "calls") => 1,
        (_, "imports" | "imports_from") => 4,
        _ => 2,
    }
}

fn shortlist(out: &mut String, report: &ReviewReport) {
    let declarations: BTreeMap<_, _> = report.declarations.iter().map(|d| (&d.id, d)).collect();
    let mut sites = Vec::new();
    let mut tests = Vec::new();
    for c in &report.consumers {
        if !matches!(
            c.relationship,
            Relationship::Current | Relationship::TargetRemoved
        ) {
            continue;
        }
        if c.is_test && c.relationship == Relationship::Current {
            tests.push(c);
            continue;
        }
        let Some(decl) = declarations.get(&c.changed_id) else {
            continue;
        };
        for site in &c.direct_sites {
            // A type can reach its consumers through a member. Display the
            // actual callee when the call does not point at the type itself.
            let target = if site.to == decl.id {
                decl.label.as_str()
            } else {
                site.to.as_str()
            };
            sites.push((priority(c, site, &decl.kind), c, site, target));
        }
    }
    sites.sort_unstable_by_key(|(rank, c, site, label)| {
        (
            *rank,
            site.line.is_none(),
            &site.file,
            site.line,
            &c.id,
            *label,
            &site.relation,
        )
    });
    // Imports are useful entry points for a module edit, but a broad file
    // import should not displace a resolved call to a changed symbol.
    let has_specific = sites.iter().any(|(rank, ..)| (1..4).contains(rank));
    let has_current = sites
        .iter()
        .any(|(_, c, ..)| c.relationship == Relationship::Current);
    let mut shown_previous = false;
    let mut shown = BTreeSet::new();
    for (rank, c, site, label) in sites {
        if has_specific && rank == 4 {
            continue;
        }
        let previous = c.relationship == Relationship::TargetRemoved;
        // Leave room for actionable current locations when several targets disappeared.
        if previous && has_current && shown_previous {
            continue;
        }
        shown_previous |= previous;
        if !shown.insert((previous, &site.file, site.line, &c.id, &site.to)) {
            continue;
        }
        if shown.len() == 1 {
            out.push_str("\nReview first\n");
        }
        let line = site.line.map(|n| format!(":{n}")).unwrap_or_default();
        let warning = if previous {
            " [old location, target missing in new snapshot]"
        } else {
            ""
        };
        let _ = write!(
            out,
            "- {}{line}  {} {} {label} [{}]{warning}",
            site.file, c.label, site.relation, site.evidence
        );
        if !c.owners.is_empty() {
            let _ = write!(out, "  owners {}", c.owners.join(", "));
        }
        out.push('\n');
        if shown.len() == LIMIT {
            break;
        }
    }
    if let Some(test) = tests.into_iter().min_by_key(|c| {
        (
            c.line.is_none(),
            c.depth,
            c.evidence == "INFERRED",
            &c.file,
            c.line,
            &c.id,
        )
    }) {
        let site = test.direct_sites.first();
        let file = site.map_or(&test.file, |s| &s.file);
        let line = site
            .and_then(|s| s.line)
            .or(test.line)
            .map(|n| format!(":{n}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "\nRelated tests ({}): {file}{line}  {} [depth {}, {}]",
            report.test_consumers, test.label, test.depth, test.evidence
        );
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
        "# Change review · {}\nCoverage: {coverage}. Files changed: {}.\n",
        report.scope,
        report.changed_files.len()
    );
    let mut seen = BTreeSet::new();
    let changed = report
        .declarations
        .iter()
        .filter(|d| d.kind != "file" && d.kind != "test" && seen.insert(&d.id))
        .take(3)
        .map(|d| d.label.as_str())
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        let _ = writeln!(out, "Changed symbols (up to 3): {}", changed.join(", "));
    }
    let _ = writeln!(out,
        "Current consumers: {} · direct: {} · callers: {} · importers: {} · inferred: {} · test-related: {}",
        report.current_consumers, report.direct_consumers, report.direct_callers,
        report.direct_importers, report.inferred_consumers, report.test_consumers);
    if report.removed_target_consumers > 0 {
        let _ = writeln!(
            out,
            "Recheck {} surviving consumers of targets missing in the new snapshot.",
            report.removed_target_consumers
        );
    }
    if report.before_only_consumers > 0 {
        let _ = writeln!(
            out,
            "{} consumers have links seen only in the previous snapshot. Recheck those links.",
            report.before_only_consumers
        );
    }
    if report.status == ReviewStatus::Unavailable {
        out.push_str(
            "Verify the snapshot and resolve the coverage gaps before relying on this review.\n",
        );
    } else if report.impacted == 0 {
        out.push_str(
            "No surviving references found in this scope. Runtime dependencies may be missing.\n",
        );
    }
    if !report.coverage_complete {
        gaps(&mut out, "This comparison", &report.coverage_issues);
        gaps(&mut out, "Both revisions", &report.baseline_issues);
    }
    if report.status != ReviewStatus::Unavailable {
        shortlist(&mut out, report);
    }
    if let Some(gap) = report
        .coverage_issues
        .iter()
        .find(|g| g.group == "Snapshot changed")
        .or_else(|| {
            report
                .coverage_issues
                .iter()
                .find(|g| g.group == "Unresolved calls")
        })
        .or_else(|| report.coverage_issues.first())
    {
        let _ = writeln!(out, "\nCheck: {}", gap.message);
    }
    if let Some(score) = report.score {
        let _ = writeln!(
            out,
            "\nSecondary triage score: {score}/100 ({}).",
            report.level
        );
    }
    let _ = writeln!(out, "\nUse `--json` for all declarations, consumers, paths and gaps. Static analysis may miss runtime dependencies.");
    out
}
