//! A registered compiler index through the whole pipeline: the graph comes
//! out bound, an unchanged project does not rebuild, an edited file falls
//! back for itself alone, and removing the index republishes without it.
use std::path::{Path, PathBuf};

use astria_ingest::scip_index::ScipIndex;
use rusqlite::Connection;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../astria-ingest/tests/fixtures/scip")
        .join("rust")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A project holding a copy of the fixture, its graph already built.
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(&fixture(), dir.path());
    std::fs::remove_file(dir.path().join("index.scip")).unwrap();
    astria_napi::pipeline::run_pipeline(dir.path()).unwrap();
    dir
}

/// Register the fixture's index for the project, sealed against its files
/// as they are now, and return its id.
fn register(root: &Path) -> String {
    let index_path = fixture().join("index.scip");
    let bytes = std::fs::read(&index_path).unwrap();
    let mut index = ScipIndex::parse(&bytes, root, &index_path).unwrap();
    index.seal_from_disk();
    let (registered, _) = astria_ingest::scip_store::register(
        root,
        &root.join(".astria"),
        &bytes,
        &index,
        "rust-analyzer",
    )
    .unwrap();
    registered.id
}

fn graph(root: &Path) -> Connection {
    Connection::open(root.join(".astria/db.sqlite")).unwrap()
}

/// Calls the index resolved, graph-wide.
fn bound_calls(db: &Connection) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM edges WHERE relation = 'calls' AND confidence = 'RESOLVED' \
         AND confidence_score > 0.89",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn generation(db: &Connection) -> String {
    db.query_row(
        "SELECT value FROM _meta WHERE key = 'graph_generation'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// A `_meta` value, when the graph has one.
fn meta(db: &Connection, key: &str) -> Option<String> {
    db.query_row("SELECT value FROM _meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .ok()
}

/// Whether `render_all` calls the `area` of `Circle`, as opposed to any
/// other `area`. GLOB, not LIKE: `_` is a wildcard to one and `Circle` would
/// match `circle` in the other.
fn calls_circle_area(db: &Connection) -> bool {
    db.query_row(
        "SELECT COUNT(*) FROM edges WHERE relation = 'calls' AND source GLOB '*::render_all' \
         AND target GLOB '*_Circle::area'",
        [],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

#[test]
fn a_registered_index_binds_the_graph_on_the_next_update() {
    let tmp = project();
    let root = tmp.path();
    let before = generation(&graph(root));
    assert_eq!(
        bound_calls(&graph(root)),
        0,
        "without an index nothing is bound"
    );
    assert!(!calls_circle_area(&graph(root)));
    assert_eq!(
        meta(&graph(root), "scip_applied"),
        None,
        "a graph built without indexes records nothing about them"
    );

    let id = register(root);
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let db = graph(root);
    assert_eq!(bound_calls(&db), 4);
    assert!(calls_circle_area(&db));
    assert_eq!(meta(&db, "scip_applied").as_deref(), Some(id.as_str()));
    assert!(
        meta(&db, "last_scip_binding")
            .unwrap()
            .contains("\"calls_bound\":4"),
        "{}",
        meta(&db, "last_scip_binding").unwrap()
    );
    assert_ne!(generation(&db), before, "the graph was republished");

    // Nothing changed: the next update reuses the graph instead of rebinding.
    let bound = generation(&db);
    drop(db);
    let result = astria_napi::pipeline::run_pipeline(root).unwrap();
    assert_eq!(result.build_result.edges_added, 0);
    assert_eq!(generation(&graph(root)), bound);
}

#[test]
fn an_edited_file_falls_back_by_itself_until_indexed_again() {
    let tmp = project();
    let root = tmp.path();
    let first = register(root);
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let bound = generation(&graph(root));

    // A value changes on its own line: the index still names every line, but
    // no longer the content, so the calls in that file are left as the
    // resolvers had them. The other file's calls stay bound.
    let lib = root.join("src/lib.rs");
    let text = std::fs::read_to_string(&lib).unwrap();
    std::fs::write(&lib, text.replace("radius: 2.0", "radius: 3.0")).unwrap();
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let db = graph(root);
    assert_eq!(bound_calls(&db), 2);
    assert!(!calls_circle_area(&db));
    assert_ne!(generation(&db), bound);
    assert_eq!(
        meta(&db, "scip_applied").as_deref(),
        Some(first.as_str()),
        "the same index is still the one on record"
    );
    assert!(meta(&db, "last_scip_binding")
        .unwrap()
        .contains("\"stale_documents\":1"));
    drop(db);

    // Indexing again brings the calls back. The indexer writes the same
    // bytes — the edit changed no symbol — so what makes the index new is
    // the content it was sealed against.
    let second = register(root);
    assert_ne!(second, first);
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let db = graph(root);
    assert_eq!(bound_calls(&db), 4);
    assert!(calls_circle_area(&db));
    assert_eq!(meta(&db, "scip_applied").as_deref(), Some(second.as_str()));
}

#[test]
fn a_removed_index_republishes_the_graph_without_it_once() {
    let tmp = project();
    let root = tmp.path();
    let id = register(root);
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let bound = generation(&graph(root));

    assert!(astria_ingest::scip_store::remove(&root.join(".astria"), &id).unwrap());
    astria_napi::pipeline::run_pipeline(root).unwrap();
    let db = graph(root);
    assert_eq!(bound_calls(&db), 0);
    assert_eq!(meta(&db, "scip_applied").as_deref(), Some(""));
    assert_ne!(generation(&db), bound);

    // Recorded, so it does not publish again on every later update.
    let unbound = generation(&db);
    drop(db);
    astria_napi::pipeline::run_pipeline(root).unwrap();
    assert_eq!(generation(&graph(root)), unbound);
}
