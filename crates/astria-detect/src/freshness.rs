//! Source freshness uses the same discovery and content hashes as indexing.
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub fn artifacts_match(directory: &Path, generation: &str) -> bool {
    // Validate the document without materializing the nodes and edges.
    #[derive(Deserialize)]
    struct Export {
        _meta: Metadata,
    }
    #[derive(Deserialize)]
    struct Metadata {
        graph_generation: String,
    }
    (|| -> Option<bool> {
        let sidecar = std::fs::read_to_string(directory.join("generation.txt")).ok()?;
        if sidecar.trim() != generation {
            return Some(false);
        }
        let report = std::fs::read_to_string(directory.join("graph_report.md")).ok()?;
        let stamp = report
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("generation: "))?;
        if stamp != generation {
            return Some(false);
        }
        let document = std::fs::read_to_string(directory.join("graph.json")).ok()?;
        let export: Export = serde_json::from_str(&document).ok()?;
        Some(export._meta.graph_generation == generation)
    })()
    .unwrap_or(false)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphFreshness {
    pub status: String,
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
    pub files_checked: usize,
    pub extraction_outdated: bool,
    pub artifacts_checked: bool,
    pub artifacts_consistent: Option<bool>,
    pub graph_generation: Option<String>,
    pub graph_built_at: Option<String>,
    pub stale_external_indexes: Vec<String>,
    pub check_milliseconds: u64,
    pub manifest_milliseconds: u64,
    pub discovery_milliseconds: u64,
    pub read_hash_milliseconds: u64,
    pub artifact_milliseconds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_phase: Option<String>,
    pub error: Option<String>,
}

pub fn inspect(db: &Connection, root: &Path, artifacts: bool) -> GraphFreshness {
    inspect_with_manifest(db, root, artifacts, None)
}

// With a fixed published manifest the paths and hashes of the differences
// describe the source state. Sort them because discovery order can change.
fn check_phase(
    manifest: &super::PublishedManifest,
    detected: &super::DetectResult,
) -> Option<String> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut delta: Vec<_> = detected
        .new
        .iter()
        .chain(&detected.changed)
        .map(|entry| (&entry.path, Some(&entry.content_hash)))
        .chain(detected.removed.iter().map(|entry| (&entry.path, None)))
        .collect();
    delta.sort_unstable();
    let mut hasher = DefaultHasher::new();
    delta.hash(&mut hasher);
    let fingerprint = hasher.finish();
    let mut previous = manifest.previous_delta.lock().ok()?;
    Some(
        match previous.replace(fingerprint) {
            None => "first",
            Some(last) if last == fingerprint => "repeat",
            Some(_) => "afterEdit",
        }
        .into(),
    )
}

/// Only the database side of the comparison can be reused between requests.
/// Callers must supply the manifest owned by this exact SQLite generation.
pub fn inspect_with_manifest(
    db: &Connection,
    root: &Path,
    artifacts: bool,
    manifest: Option<&super::PublishedManifest>,
) -> GraphFreshness {
    let started = std::time::Instant::now();
    let meta = |key: &str| -> Option<String> {
        db.query_row("SELECT value FROM _meta WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .ok()
    };
    let mut result = GraphFreshness {
        status: "unknown".into(),
        graph_generation: meta("graph_generation"),
        graph_built_at: meta("graph_published_at"),
        extraction_outdated: meta("extraction_hash_version").as_deref()
            != Some(astria_core::EXTRACTION_HASH_VERSION),
        stale_external_indexes: meta("external_indexes_stale")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        ..Default::default()
    };
    let uncached = super::PublishedManifest::default();
    let entries = manifest.unwrap_or(&uncached).entries(db);
    result.manifest_milliseconds = started.elapsed().as_millis() as u64;
    match entries.and_then(|entries| super::detect_against(root, entries)) {
        Ok(detected) => {
            result.discovery_milliseconds = detected.discovery_milliseconds;
            result.read_hash_milliseconds = detected.read_hash_milliseconds;
            result.check_phase = manifest.and_then(|m| check_phase(m, &detected));
            result.added = detected.new.len();
            result.modified = detected.changed.len();
            result.deleted = detected.removed.len();
            result.files_checked =
                detected.new.len() + detected.changed.len() + detected.unchanged.len();
            if result.graph_generation.is_some() && result.graph_built_at.is_some() {
                result.status = if result.added + result.modified + result.deleted > 0
                    || result.extraction_outdated
                    || !result.stale_external_indexes.is_empty()
                {
                    "stale"
                } else {
                    "fresh"
                }
                .into();
            }
        }
        Err(error) => result.error = Some(error.to_string()),
    }
    if artifacts {
        let checking = std::time::Instant::now();
        result.artifacts_checked = true;
        let directory = root.join(".astria");
        let consistent = result
            .graph_generation
            .as_deref()
            .is_some_and(|generation| artifacts_match(&directory, generation));
        result.artifact_milliseconds = checking.elapsed().as_millis() as u64;
        result.artifacts_consistent = Some(consistent);
        if !consistent && result.error.is_none() {
            result.status = "incomplete".into();
        }
    }
    result.check_milliseconds = started.elapsed().as_millis() as u64;
    result
}
