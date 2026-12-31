//! Source-grounded change review. Both revisions are extracted in memory;
//! deleted APIs retain their old consumers without altering the checkout.
mod impact;
mod render;
mod snapshot;

pub use render::render;
pub use snapshot::visit_commit_files;

use astria_core::{AstriaError, Result};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffScope {
    WorkingTree,
    Staged,
    Range { base: String, head: String },
}

impl DiffScope {
    fn name(&self) -> &'static str {
        match self {
            Self::WorkingTree => "working-tree",
            Self::Staged => "staged",
            Self::Range { .. } => "commit-range",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewStatus {
    Complete,
    Partial,
    Unavailable,
    NoChanges,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    pub status: String,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedDeclaration {
    pub id: String,
    pub label: String,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    pub kind: String,
    pub snapshot: String,
    pub change: String,
    pub owners: Vec<String>,
    pub owner_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceStep {
    pub from: String,
    pub to: String,
    pub relation: String,
    pub evidence: String,
    pub file: String,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Relationship {
    Current,
    Previous,
    BeforeOnly,
    TargetRemoved,
    CallerRemoved,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Consumer {
    pub id: String,
    pub label: String,
    pub file: String,
    pub line: Option<u32>,
    pub snapshot: String,
    pub changed_id: String,
    pub depth: u32,
    pub evidence: String,
    pub still_present: bool,
    pub relationship: Relationship,
    pub direct_sites: Vec<EvidenceStep>,
    pub is_test: bool,
    pub owners: Vec<String>,
    pub owner_source: Option<String>,
    pub path: Vec<EvidenceStep>,
}

// Classify at the point of detection. JSON carries each full diagnostic as
// a string, while the human report groups it without parsing error text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct CoverageIssue {
    #[serde(skip)]
    group: &'static str,
    message: String,
}

impl CoverageIssue {
    fn new(group: &'static str, message: String) -> Self {
        Self { group, message }
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTimings {
    pub git_ms: u64,
    pub parse_bind_ms: u64,
    pub traversal_ms: u64,
    pub verification_ms: u64,
    pub render_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReport {
    pub schema_version: u32,
    pub status: ReviewStatus,
    /// Missing coverage has no numeric score: unknown is never zero.
    pub score: Option<u32>,
    pub level: String,
    pub scope: String,
    pub base_commit: String,
    pub requested_base_commit: String,
    pub head_commit: Option<String>,
    pub before_identity: String,
    pub after_identity: String,
    pub changed_files: Vec<ChangedFile>,
    pub declarations: Vec<ChangedDeclaration>,
    pub consumers: Vec<Consumer>,
    pub impacted: usize,
    pub current_consumers: usize,
    pub direct_consumers: usize,
    pub direct_callers: usize,
    pub direct_importers: usize,
    pub before_only_consumers: usize,
    pub removed_target_consumers: usize,
    pub inferred_consumers: usize,
    pub test_consumers: usize,
    pub coverage_complete: bool,
    pub coverage_issues: Vec<CoverageIssue>,
    pub baseline_issues: Vec<CoverageIssue>,
    pub unresolved_before: usize,
    pub unresolved_after: usize,
    pub files_indexed_before: usize,
    pub files_indexed_after: usize,
    pub indexing_ms: u64,
    pub timings: ReviewTimings,
    pub text: String,
}

pub fn review(root: &Path, scope: &DiffScope, full: bool) -> Result<ReviewReport> {
    let started = Instant::now();
    let mut report = analyze(root, scope, full)?;
    let rendering = Instant::now();
    report.text = render(&report);
    report.timings.render_ms = rendering.elapsed().as_millis() as u64;
    report.timings.total_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

fn analyze(root: &Path, scope: &DiffScope, full: bool) -> Result<ReviewReport> {
    let started = Instant::now();
    let provided_root = root.canonicalize()?;
    let root_output = snapshot::git(&provided_root, &["rev-parse", "--show-toplevel"])?;
    let root_text = std::str::from_utf8(&root_output)
        .map_err(|_| astria_core::AstriaError::Graph("repository root is not UTF-8".into()))?;
    let root = Path::new(root_text.trim_end_matches(['\r', '\n'])).canonicalize()?;
    let head_now = snapshot::resolve_commit(&root, "HEAD")?;
    let (requested_base, base, head) = match scope {
        DiffScope::Range { base, head } => {
            let base = snapshot::resolve_commit(&root, base)?;
            let head = snapshot::resolve_commit(&root, head)?;
            let common = snapshot::merge_base(&root, &base, &head)?;
            (base, common, head)
        }
        _ => (head_now.clone(), head_now.clone(), head_now.clone()),
    };
    let changes = snapshot::changes(&root, scope, &base, &head)?;
    if changes.is_empty() {
        // A local diff can change while Git is enumerating untracked paths.
        if !matches!(scope, DiffScope::Range { .. })
            && (!snapshot::changes(&root, scope, &base, &head)?.is_empty()
                || snapshot::resolve_commit(&root, "HEAD")? != head_now)
        {
            return Err(AstriaError::Graph(
                "Changes appeared during review. Retry on a stable snapshot.".into(),
            ));
        }
        return Ok(ReviewReport {
            schema_version: 2,
            status: ReviewStatus::NoChanges,
            score: Some(0),
            level: "low".into(),
            scope: scope.name().into(),
            before_identity: format!("git:{base}"),
            after_identity: format!("git:{head}"),
            base_commit: base,
            requested_base_commit: requested_base,
            head_commit: matches!(scope, DiffScope::Range { .. }).then_some(head),
            changed_files: changes,
            declarations: vec![],
            consumers: vec![],
            impacted: 0,
            current_consumers: 0,
            direct_consumers: 0,
            direct_callers: 0,
            direct_importers: 0,
            before_only_consumers: 0,
            removed_target_consumers: 0,
            inferred_consumers: 0,
            test_consumers: 0,
            coverage_complete: true,
            coverage_issues: vec![],
            baseline_issues: vec![],
            unresolved_before: 0,
            unresolved_after: 0,
            files_indexed_before: 0,
            files_indexed_after: 0,
            indexing_ms: started.elapsed().as_millis() as u64,
            timings: ReviewTimings {
                git_ms: started.elapsed().as_millis() as u64,
                ..Default::default()
            },
            text: String::new(),
        });
    }
    let before_sources = snapshot::load(&root, snapshot::Revision::Commit(&base))?;
    let index;
    let after_revision = match scope {
        DiffScope::Range { .. } => snapshot::Revision::Commit(&head),
        DiffScope::Staged => {
            index = snapshot::index_entries(&root)?;
            snapshot::Revision::Index(&index)
        }
        DiffScope::WorkingTree => snapshot::Revision::WorkingTree,
    };
    let after_sources = snapshot::load(&root, after_revision)?;
    let mut patches = snapshot::hunks(&root, scope, &base, &head, &changes)?;
    let mut timings = ReviewTimings {
        git_ms: started.elapsed().as_millis() as u64,
        ..Default::default()
    };
    let parsing = Instant::now();
    let (mut before, mut after) = impact::build_pair(before_sources, after_sources);
    timings.parse_bind_ms = parsing.elapsed().as_millis() as u64;
    let traversal = Instant::now();
    let old: BTreeSet<_> = std::mem::take(&mut before.issues).into_iter().collect();
    let new: BTreeSet<_> = std::mem::take(&mut after.issues).into_iter().collect();
    let baseline_issues: Vec<_> = old.intersection(&new).cloned().collect();
    let mut issues = Vec::new();
    for (version, gaps) in [
        ("before", old.difference(&new)),
        ("after", new.difference(&old)),
    ] {
        issues.extend(
            gaps.map(|issue| {
                CoverageIssue::new(issue.group, format!("{version}: {}", issue.message))
            }),
        );
    }
    let mut declarations = Vec::new();
    let mut old_seeds = BTreeSet::new();
    let mut new_seeds = BTreeSet::new();
    for change in &changes {
        let (old_hunks, new_hunks) = change
            .old_path
            .as_ref()
            .filter(|_| change.status == "M")
            .and_then(|path| patches.remove(path))
            .unwrap_or_default();
        let no_hunks = old_hunks.is_empty() && new_hunks.is_empty();
        let moved = change.old_path != change.new_path;
        for (graph, path, hunks, seeds, version, other) in [
            (
                &before,
                &change.old_path,
                &old_hunks,
                &mut old_seeds,
                "before",
                &after,
            ),
            (
                &after,
                &change.new_path,
                &new_hunks,
                &mut new_seeds,
                "after",
                &before,
            ),
        ] {
            let Some(path) = path else { continue };
            if !snapshot::is_code(path) {
                issues.push(CoverageIssue::new(
                    "Unsupported changes",
                    format!("{version}: {path}: change has no structural dependency model"),
                ));
                continue;
            }
            let selected = graph.select(path, hunks, moved || change.status == "untracked");
            if selected.is_empty()
                && change.old_path == change.new_path
                && no_hunks
                && change.status != "untracked"
            {
                // Includes mode-only and binary changes: not represented by line
                // hunks and therefore outside the declaration impact model.
                issues.push(CoverageIssue::new(
                    "Unmapped declarations",
                    format!("{version}: {path}: metadata/binary change has no declaration hunks"),
                ));
            }
            if selected.is_empty() && (moved || !hunks.is_empty()) {
                issues.push(CoverageIssue::new(
                    "Unmapped declarations",
                    format!(
                        "{version}: {path}: changed source could not be mapped to declarations"
                    ),
                ));
            }
            for id in selected {
                let action = if change.status.starts_with('R') {
                    "renamed"
                } else if other.nodes.contains_key(&id) {
                    "modified"
                } else if version == "before" {
                    "removed"
                } else {
                    "added"
                };
                declarations.push(graph.declaration(&id, version, action));
                seeds.insert(id);
            }
        }
    }
    // Pure insertions and deletions have hunks on only one side. Inspect
    // the matching declaration on both sides before classifying a lost edge.
    old_seeds.extend(
        new_seeds
            .iter()
            .filter(|id| before.nodes.contains_key(*id))
            .cloned(),
    );
    new_seeds.extend(
        old_seeds
            .iter()
            .filter(|id| after.nodes.contains_key(*id))
            .cloned(),
    );
    issues.extend(before.unresolved_calls(&old_seeds, "before"));
    issues.extend(after.unresolved_calls(&new_seeds, "after"));
    let mut consumers = before.consumers(&old_seeds, "before", &after, full);
    let current = after.consumers(&new_seeds, "after", &after, full);
    let pairs: BTreeSet<_> = current
        .iter()
        .map(|c| (&c.id, &c.changed_id, c.depth == 1))
        .collect();
    for c in &mut consumers {
        if c.relationship == Relationship::BeforeOnly
            && pairs.contains(&(&c.id, &c.changed_id, c.depth == 1))
        {
            c.relationship = Relationship::Previous;
        }
    }
    consumers.extend(current);
    consumers.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.snapshot.cmp(&b.snapshot))
            .then_with(|| a.changed_id.cmp(&b.changed_id))
    });
    declarations.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.snapshot.cmp(&b.snapshot))
    });
    timings.traversal_ms = traversal.elapsed().as_millis() as u64;
    let verification = Instant::now();
    let mut unstable = false;
    // Certify the paths as well as their source contents.
    if !matches!(scope, DiffScope::Range { .. }) {
        // Index entries already identify every immutable blob by its Git
        // object ID. Only a working-tree review needs to read the bytes again.
        let (changed, errors) = if let snapshot::Revision::Index(staged) = after_revision {
            (snapshot::index_entries(&root)? != staged, Vec::new())
        } else {
            let verified = snapshot::load(&root, after_revision)?;
            (verified.identity != after.identity, verified.issues)
        };
        if changed
            || snapshot::changes(&root, scope, &base, &head)? != changes
            || snapshot::resolve_commit(&root, "HEAD")? != head_now
        {
            unstable = true;
            issues.push(CoverageIssue::new(
                "Snapshot changed",
                "Source, index or HEAD changed during review. Rerun on a stable snapshot.".into(),
            ));
        }
        for error in errors {
            let gap = CoverageIssue::new("Unavailable source", error.clone());
            if !new.contains(&gap) {
                unstable = true;
                issues.push(CoverageIssue::new("Snapshot verification", error));
            }
        }
    }
    timings.verification_ms = verification.elapsed().as_millis() as u64;
    issues.sort();
    issues.dedup();
    let unique_count = |predicate: &dyn Fn(&Consumer) -> bool| {
        consumers
            .iter()
            .filter(|c| c.still_present && predicate(c))
            .map(|c| &c.id)
            .collect::<BTreeSet<_>>()
            .len()
    };
    let impacted = unique_count(&|_| true);
    let current = unique_count(&|c| c.relationship == Relationship::Current);
    let direct = unique_count(&|c| c.relationship == Relationship::Current && c.depth == 1);
    let callers = unique_count(&|c| {
        c.relationship == Relationship::Current
            && c.direct_sites.iter().any(|site| site.relation == "calls")
    });
    let importers = unique_count(&|c| {
        c.relationship == Relationship::Current
            && c.direct_sites
                .iter()
                .any(|site| matches!(site.relation.as_str(), "imports" | "imports_from"))
    });
    let before_only = unique_count(&|c| c.relationship == Relationship::BeforeOnly);
    let removed_targets = unique_count(&|c| c.relationship == Relationship::TargetRemoved);
    let inferred =
        unique_count(&|c| c.relationship == Relationship::Current && c.evidence == "INFERRED");
    let tests = unique_count(&|c| c.relationship == Relationship::Current && c.is_test);
    let complete = issues.is_empty() && baseline_issues.is_empty();
    let status = if unstable || declarations.is_empty() {
        ReviewStatus::Unavailable
    } else if complete {
        ReviewStatus::Complete
    } else {
        ReviewStatus::Partial
    };
    let changed_count = declarations
        .iter()
        .map(|d| (&d.file, &d.id))
        .collect::<BTreeSet<_>>()
        .len();
    let score = (status == ReviewStatus::Complete)
        .then(|| (changed_count.saturating_mul(2) + impacted).min(100) as u32);
    Ok(ReviewReport {
        schema_version: 2,
        status,
        score,
        level: score
            .map_or("unknown", |v| {
                if v < 30 {
                    "low"
                } else if v < 60 {
                    "medium"
                } else {
                    "high"
                }
            })
            .into(),
        scope: scope.name().into(),
        base_commit: base,
        requested_base_commit: requested_base,
        head_commit: matches!(scope, DiffScope::Range { .. }).then_some(head),
        before_identity: before.identity,
        after_identity: after.identity,
        changed_files: changes,
        declarations,
        consumers,
        impacted,
        current_consumers: current,
        direct_consumers: direct,
        direct_callers: callers,
        direct_importers: importers,
        before_only_consumers: before_only,
        removed_target_consumers: removed_targets,
        inferred_consumers: inferred,
        test_consumers: tests,
        coverage_complete: status == ReviewStatus::Complete,
        coverage_issues: issues,
        baseline_issues,
        unresolved_before: before.unresolved_edges,
        unresolved_after: after.unresolved_edges,
        files_indexed_before: before.files_indexed,
        files_indexed_after: after.files_indexed,
        indexing_ms: started.elapsed().as_millis() as u64,
        timings,
        text: String::new(),
    })
}
