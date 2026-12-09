//! Source-freshness disclosure for tools that do not go through
//! `astria_query::query_graph` (which already computes it per query).
//!
//! A full source walk is too expensive on every tool call, so the result is
//! cached per graph for a short window. The cache never serves a different
//! project: the database path is the key.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use astria_detect::freshness::{inspect, GraphFreshness};
use rusqlite::Connection;

const TTL: Duration = Duration::from_secs(15);

fn cache() -> &'static Mutex<HashMap<String, (Instant, GraphFreshness)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, GraphFreshness)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Freshness for the project owning `db_path`, or `None` for in-memory
/// databases and paths that do not look like `<project>/.astria/db.sqlite`.
pub fn for_db(db: &Connection, db_path: &str) -> Option<GraphFreshness> {
    if db_path == ":memory:" {
        return None;
    }
    let directory = Path::new(db_path).parent()?;
    if directory.file_name().and_then(|name| name.to_str()) != Some(".astria") {
        return None;
    }
    let root = directory.parent()?;
    if !root.is_dir() {
        return None;
    }
    if let Ok(cache) = cache().lock() {
        if let Some((checked, value)) = cache.get(db_path) {
            if checked.elapsed() < TTL {
                return Some(value.clone());
            }
        }
    }
    let value = inspect(db, root, false);
    if let Ok(mut cache) = cache().lock() {
        cache.insert(db_path.to_string(), (Instant::now(), value.clone()));
    }
    Some(value)
}

/// One header line when the working tree differs from the built snapshot.
pub fn warning(freshness: &GraphFreshness) -> Option<String> {
    if freshness.status == "fresh" {
        return None;
    }
    let mut line = format!(
        "# source freshness: {} ({} added, {} modified, {} deleted; extraction outdated={}) — run `astria update .`\n",
        freshness.status,
        freshness.added,
        freshness.modified,
        freshness.deleted,
        freshness.extraction_outdated
    );
    if let Some(error) = &freshness.error {
        line.push_str(&format!("# freshness unavailable: {error}\n"));
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_graph_has_no_warning() {
        let value = GraphFreshness {
            status: "fresh".into(),
            ..Default::default()
        };
        assert!(warning(&value).is_none());
    }

    #[test]
    fn stale_graph_warns_with_counts() {
        let value = GraphFreshness {
            status: "stale".into(),
            added: 2,
            modified: 1,
            deleted: 3,
            extraction_outdated: true,
            ..Default::default()
        };
        let line = warning(&value).expect("stale graph warns");
        assert!(line.contains("stale"));
        assert!(line.contains("2 added"));
        assert!(line.contains("1 modified"));
        assert!(line.contains("3 deleted"));
        assert!(line.contains("extraction outdated=true"));
        assert!(line.contains("astria update"));
    }

    #[test]
    fn in_memory_and_foreign_paths_have_no_freshness() {
        let db = astria_core::open_db_in_memory().unwrap();
        assert!(for_db(&db, ":memory:").is_none());
        assert!(for_db(&db, "/tmp/not-a-graph.sqlite").is_none());
    }
}
