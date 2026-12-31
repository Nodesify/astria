//! Only a full source scan can assert current freshness. Map and impact
//! lookups may report a recent observation instead, explicitly marking the
//! current state unknown. Never carry it across a database publication.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use astria_detect::freshness::{inspect, GraphFreshness};
use rusqlite::Connection;

const TTL: Duration = Duration::from_secs(15);

type Checks = HashMap<String, (Instant, GraphFreshness)>;

fn cache() -> &'static Mutex<Checks> {
    static CACHE: OnceLock<Mutex<Checks>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn remember(db_path: &str, checked: Instant, value: &GraphFreshness) {
    if let Ok(mut checks) = cache().lock() {
        checks.retain(|_, (time, _)| time.elapsed() < TTL);
        if checks.get(db_path).is_some_and(|(time, _)| *time > checked) {
            return;
        }
        if value.graph_generation.is_none() || value.status == "unknown" || value.error.is_some() {
            checks.remove(db_path);
        } else {
            checks.insert(db_path.to_owned(), (checked, value.clone()));
        }
    }
}

pub struct Observation {
    value: GraphFreshness,
    age: Option<Duration>,
}

impl Observation {
    pub fn json(&self) -> serde_json::Value {
        if let Some(age) = self.age {
            return serde_json::json!({
                "status": "unknown", "checkMode": "recent",
                "ageMilliseconds": age.as_millis(),
                "graphGeneration": self.value.graph_generation,
                "lastCheck": self.value
            });
        }
        let mut value = serde_json::json!(self.value);
        value["checkMode"] = "current".into();
        value
    }

    pub fn header(&self) -> String {
        if let Some(age) = self.age {
            let action = if let Some(warning) = &self.value.version_warning {
                warning.as_str()
            } else if self.value.status == "fresh" {
                "Run `astria status` to verify."
            } else {
                "Run `astria status` and, if still stale, `astria update .`."
            };
            return format!(
                "# source freshness: unknown now. The check started {} ms ago reported {}. {action}\n",
                age.as_millis(), self.value.status
            );
        }
        warning(&self.value).unwrap_or_else(|| "# source freshness: fresh (checked now)\n".into())
    }
}

pub fn for_db(db: &Connection, db_path: &str) -> Option<Observation> {
    let path = Path::new(db_path);
    let directory = path.parent()?;
    if !path.ends_with(".astria/db.sqlite") {
        return None;
    }
    let root = directory.parent()?;
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    if !root.is_dir() {
        return None;
    }
    let generation = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'graph_generation'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok();
    if let Ok(checks) = cache().lock() {
        if let Some((checked, value)) = checks.get(db_path) {
            let age = checked.elapsed();
            if age < TTL && value.graph_generation == generation {
                return Some(Observation {
                    value: value.clone(),
                    age: Some(age),
                });
            }
        }
    }
    let checked = Instant::now();
    let value = inspect(db, root, false);
    remember(db_path, checked, &value);
    Some(Observation { value, age: None })
}

/// One header line when the working tree differs from the built snapshot.
pub fn warning(freshness: &GraphFreshness) -> Option<String> {
    if let Some(warning) = &freshness.version_warning {
        return Some(format!(
            "# source freshness: {}. {warning}\n",
            freshness.status
        ));
    }
    if freshness.status == "fresh" {
        return None;
    }
    if freshness.status == "unknown" {
        return Some(format!(
            "# source freshness: unknown ({}). Run `astria status` and verify source.\n",
            freshness
                .error
                .as_deref()
                .unwrap_or("missing graph metadata")
        ));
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
