//! File lifecycle ownership: collect the full corpus and publish its facts and
//! successful manifest together. Extraction stays incremental through its cache.
use std::path::{Path, PathBuf};

use astria_core::Result;
use astria_detect::DetectResult;
use rusqlite::Connection;

pub(super) fn corpus(root: &Path, detected: &DetectResult) -> Vec<PathBuf> {
    let mut files: Vec<_> = detected
        .new
        .iter()
        .chain(&detected.changed)
        .chain(&detected.unchanged)
        .map(|entry| root.join(&entry.path))
        .collect();
    files.sort();
    files
}

pub(super) struct Publication<'a> {
    pub build_configuration: &'a str,
    pub cli_version: Option<&'a str>,
    pub initial_head: Option<&'a str>,
}

pub(super) fn publish(
    root: &Path,
    db: &Connection,
    detected: &DetectResult,
    extractions: &[astria_extract::Extraction],
    deferred: &[PathBuf],
    publication: Publication<'_>,
) -> Result<astria_build::BuildResult> {
    let tx = db.unchecked_transaction()?;
    let changed_sources: Vec<PathBuf> = detected
        .changed
        .iter()
        .chain(&detected.removed)
        .map(|entry| root.join(&entry.path))
        .collect();
    // Compiler indexes describe an immutable source snapshot. Any changed
    // indexed document expires the complete index overlay, leaving unrelated
    // imports intact and requiring explicit reimport of a fresh index.
    astria_build::external::invalidate_sources(&changed_sources, &tx)?;
    // Deferred files keep their previously published facts: their new
    // extraction did not run (missing tooling/credentials), so publishing
    // an empty replacement would delete valid content until the retry.
    let deferred_keys: std::collections::HashSet<String> = deferred
        .iter()
        .map(|p| astria_paths::normalize(p))
        .collect();
    let mut replacements: Vec<astria_extract::Extraction> = extractions
        .iter()
        .filter(|e| !deferred_keys.contains(&astria_paths::normalize(&e.file_path)))
        .cloned()
        .collect();
    let _ = root;
    for entry in &detected.removed {
        let path = astria_paths::normalize(&root.join(&entry.path));
        tx.execute("DELETE FROM edges WHERE source_file = ?1 AND (context IS NULL OR context NOT LIKE 'external-index:%')", [&path])?;
        replacements.push(astria_extract::Extraction {
            file_path: root.join(&entry.path),
            language: "removed".into(),
            nodes: Vec::new(),
            edges: Vec::new(),
            status: astria_extract::ExtractionStatus::Complete,
            notes: Vec::new(),
        });
        for key in [
            path.clone(),
            format!("semantic:{path}"),
            format!("deep:{path}"),
        ] {
            tx.execute("DELETE FROM extraction_cache WHERE file_path = ?1", [key])?;
        }
        tx.execute("DELETE FROM derived_text WHERE file_path = ?1", [&path])?;
    }
    let result = astria_build::build_in_transaction(&replacements, &tx)?;
    // Deep links depend on the corpus, not just surviving symbol IDs. They
    // are restored from their validated cache only when --deep is requested.
    tx.execute("DELETE FROM edges WHERE context = 'deep'", [])?;
    astria_detect::update_manifest(detected, deferred, &tx)?;
    // Record pending retries so the next run rebuilds even when nothing
    // else changed (F21: installing the dependency must trigger the retry).
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('pending_retry', ?1)",
        [serde_json::to_string(
            &deferred
                .iter()
                .map(|p| astria_paths::normalize(p))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into())],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('build_configuration', ?1)",
        [publication.build_configuration],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('graph_published_at', ?1)",
        [super::timestamp()],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('pipeline_version', ?1)",
        [env!("CARGO_PKG_VERSION")],
    )?;
    // The npm CLI version is the one users upgrade; it is passed in by the
    // driver because only the TS package knows it. Absent means an internal
    // caller (tests, global merge) ran the pipeline without one.
    if let Some(version) = publication.cli_version {
        tx.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES ('astria_version', ?1)",
            [version],
        )?;
    }
    // Which extraction rules produced this graph; a mismatch with the
    // running binary's constant means the graph predates current rules.
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('extraction_hash_version', ?1)",
        [astria_core::EXTRACTION_HASH_VERSION],
    )?;
    // A new graph replaces the previous coverage claim, even when built
    // outside Git or from uncommitted files.
    tx.execute("DELETE FROM _meta WHERE key = 'git_head'", [])?;
    if deferred.is_empty() {
        refresh_commit(root, &tx, publication.initial_head)?;
    }
    // The generation advances INSIDE this transaction: the moment the core
    // graph changes commit, snapshot caches must key on the new state — even
    // if a later pipeline stage (clustering, report, export) fails before
    // the terminal stamp lands.
    tx.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('graph_generation', ?1)",
        [&super::generation_stamp(&tx)],
    )?;
    tx.commit()?;
    Ok(result)
}

pub(crate) fn tree_is_clean(root: &Path) -> Option<bool> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--",
            ".",
            ":(exclude).astria",
        ])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout.is_empty())
}

/// The caller has just compared every discovered file with the manifest or
/// published the new manifest under the writer lock. A subsequent commit
/// of those same bytes can advance provenance without resetting graph age.
pub(super) fn refresh_commit(root: &Path, db: &Connection, initial: Option<&str>) -> Result<()> {
    let Some(head) = initial else {
        return Ok(());
    };
    if crate::meta_value(db, "git_head").as_deref() == Some(head) {
        return Ok(());
    }
    if tree_is_clean(root) == Some(true) && git_head_commit(root).as_deref() == Some(head) {
        db.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES ('git_head', ?1)",
            [head],
        )?;
    }
    Ok(())
}

/// Current HEAD commit of the project repository, when the project is a git
/// work tree and git is available. Best-effort provenance: `None` means
/// "unknown commit" and never fails the publish.
pub(crate) fn git_head_commit(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--verify")
        .arg("HEAD")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let plausible =
        (head.len() == 40 || head.len() == 64) && head.chars().all(|c| c.is_ascii_hexdigit());
    plausible.then_some(head)
}
