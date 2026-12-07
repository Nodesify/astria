//! The binder against indexes the real indexers made of `tests/fixtures/scip`:
//! rust-analyzer for a crate, scip-typescript for a package. The sources are
//! copied to a temporary directory first, so nothing depends on where — or
//! with which line endings — the repository was checked out.
use std::path::{Path, PathBuf};

use astria_core::db::open_db_in_memory;
use astria_extract::{ExtractedEdge, Extraction};
use astria_ingest::scip_bind::{bind, BindStats, BOUND_SCORE};
use astria_ingest::scip_index::{content_hash, ScipIndex};
use astria_ingest::scip_store;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scip")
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

fn sources_of(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            sources_of(&entry.path(), out);
        } else if entry
            .path()
            .extension()
            .is_some_and(|ext| ext == "rs" || ext == "ts")
        {
            out.push(entry.path());
        }
    }
}

/// A copy of fixture `name`, its index parsed against the copy, and what
/// astria extracts from the copy's sources.
fn project(name: &str) -> (tempfile::TempDir, ScipIndex, Vec<Extraction>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    copy_tree(&fixtures().join(name), root);
    let mut sources = Vec::new();
    sources_of(root, &mut sources);
    sources.sort();
    let db = open_db_in_memory().unwrap();
    let extractions = astria_extract::extract(&sources, root, &db).unwrap();
    let index_path = root.join("index.scip");
    let bytes = std::fs::read(&index_path).unwrap();
    let mut index = ScipIndex::parse(&bytes, root, &index_path).unwrap();
    index.seal_from_disk();
    (dir, index, extractions)
}

fn current(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| content_hash(&bytes))
}

fn file<'a>(extractions: &'a [Extraction], name: &str) -> &'a Extraction {
    extractions
        .iter()
        .find(|extraction| extraction.file_path.ends_with(name))
        .unwrap_or_else(|| panic!("no extraction of {name}"))
}

/// The id of the node a file defines on this 1-based line.
fn node(extraction: &Extraction, label: &str, line: u32) -> String {
    extraction
        .nodes
        .iter()
        .find(|node| node.label == label && node.source_line == Some(line))
        .unwrap_or_else(|| panic!("no {label} on line {line}"))
        .id
        .clone()
}

fn callee(edge: &ExtractedEdge) -> &str {
    edge.target
        .rsplit_once("::")
        .map_or(edge.target.as_str(), |(_, last)| last)
}

/// The one call on `line` whose callee is `name`.
fn call<'a>(extraction: &'a Extraction, line: u32, name: &str) -> &'a ExtractedEdge {
    let mut found = extraction.edges.iter().filter(|edge| {
        edge.relation == "calls" && edge.source_line == Some(line) && callee(edge) == name
    });
    let edge = found
        .next()
        .unwrap_or_else(|| panic!("no {name} call on line {line}"));
    assert!(
        found.next().is_none(),
        "more than one {name} call on line {line}"
    );
    edge
}

/// Where an edge the index bound points.
fn bound(edge: &ExtractedEdge) -> (String, f64) {
    assert_eq!(edge.confidence, "RESOLVED");
    (
        edge.target.clone(),
        edge.confidence_score
            .expect("a resolved edge carries a score"),
    )
}

fn calls_on(extraction: &Extraction, line: u32) -> Vec<&ExtractedEdge> {
    extraction
        .edges
        .iter()
        .filter(|edge| edge.relation == "calls" && edge.source_line == Some(line))
        .collect()
}

#[test]
fn rust_analyzer_index_binds_each_area_to_its_own_impl() {
    let (_dir, index, mut extractions) = project("rust");
    assert_eq!(index.tool, "rust-analyzer");
    let shapes = file(&extractions, "shapes.rs");
    let circle_area = node(shapes, "area()", 18);
    let square_area = node(shapes, "area()", 27);
    let trait_area = node(shapes, "area()", 3);
    let trait_name = node(shapes, "name()", 4);
    let describe = node(shapes, "describe()", 36);

    let stats = bind(&index, &mut extractions, &current);
    assert_eq!(
        stats,
        BindStats {
            documents_used: 2,
            stale_documents: 0,
            symbols_mapped: 11,
            calls_bound: 4,
            confirmed: 1,
            conflicts: 0,
            uses_bound: 0,
            definitions_synthesized: 0,
        }
    );

    let lib = file(&extractions, "lib.rs");
    assert_eq!(bound(call(lib, 10, "area")), (circle_area, BOUND_SCORE));
    assert_eq!(bound(call(lib, 11, "area")), (square_area, BOUND_SCORE));
    // Two `area` calls share a line and the index names both: neither is
    // rewritten. The std calls of the chain stay unbound as well.
    let open = calls_on(lib, 13);
    assert_eq!(open.len(), 4);
    assert!(open.iter().all(|edge| edge.confidence == "INFERRED"));
    // A heuristic binding the index confirms keeps its own score.
    let edge = call(lib, 12, "describe");
    assert_eq!(
        (
            edge.target.as_str(),
            edge.confidence.as_str(),
            edge.confidence_score
        ),
        (describe.as_str(), "RESOLVED", Some(0.85))
    );
    // A trait method resolves to its declaration.
    let shapes = file(&extractions, "shapes.rs");
    assert_eq!(bound(call(shapes, 37, "name")), (trait_name, BOUND_SCORE));
    assert_eq!(bound(call(shapes, 37, "area")), (trait_area, BOUND_SCORE));
}

#[test]
fn scip_typescript_index_binds_calls_the_heuristic_leaves_open() {
    let (_dir, index, mut extractions) = project("typescript");
    assert_eq!(index.tool, "scip-typescript");
    let shapes = file(&extractions, "shapes.ts");
    let trait_area = node(shapes, "area()", 3);
    let trait_name = node(shapes, "name()", 4);
    let circle_area = node(shapes, "area()", 10);
    let square_area = node(shapes, "area()", 22);
    let describe = node(shapes, "describe()", 32);

    let stats = bind(&index, &mut extractions, &current);
    assert_eq!(
        stats,
        BindStats {
            documents_used: 2,
            stale_documents: 0,
            symbols_mapped: 11,
            calls_bound: 2,
            confirmed: 3,
            conflicts: 0,
            uses_bound: 0,
            definitions_synthesized: 0,
        }
    );

    let index_ts = file(&extractions, "index.ts");
    assert_eq!(call(index_ts, 8, "area").target, circle_area);
    assert_eq!(call(index_ts, 9, "area").target, square_area);
    assert_eq!(call(index_ts, 10, "describe").target, describe);
    let shapes = file(&extractions, "shapes.ts");
    assert_eq!(bound(call(shapes, 33, "name")), (trait_name, BOUND_SCORE));
    assert_eq!(bound(call(shapes, 33, "area")), (trait_area, BOUND_SCORE));
}

#[test]
fn a_changed_file_is_left_alone_until_it_is_indexed_again() {
    let (dir, index, mut extractions) = project("rust");
    let path = dir.path().join("src/shapes.rs");
    let before = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("// edited\n{before}")).unwrap();

    // The definitions moved, as far as the graph knows: nothing in them binds.
    let stats = bind(&index, &mut extractions, &current);
    assert_eq!(
        stats,
        BindStats {
            documents_used: 1,
            stale_documents: 1,
            symbols_mapped: 1,
            ..Default::default()
        }
    );
    let lib = file(&extractions, "lib.rs");
    assert_eq!(call(lib, 10, "area").confidence, "INFERRED");
    assert_eq!(call(lib, 12, "describe").confidence_score, Some(0.85));

    // The indexer runs again over the edited file and every call binds.
    let mut index = index;
    index.seal_from_disk();
    let stats = bind(&index, &mut extractions, &current);
    assert_eq!(
        stats,
        BindStats {
            documents_used: 2,
            stale_documents: 0,
            symbols_mapped: 11,
            calls_bound: 4,
            confirmed: 1,
            conflicts: 0,
            uses_bound: 0,
            definitions_synthesized: 0,
        }
    );
}

#[test]
fn binding_twice_binds_nothing_more() {
    let (_dir, index, mut extractions) = project("rust");
    bind(&index, &mut extractions, &current);
    let again = bind(&index, &mut extractions, &current);
    // The heuristic bindings the index confirms stay at 0.85, so they are
    // confirmed again; what the index bound itself is left alone.
    assert_eq!(
        again,
        BindStats {
            documents_used: 2,
            symbols_mapped: 11,
            confirmed: 1,
            ..Default::default()
        }
    );
}

#[test]
fn a_registered_index_binds_the_same_after_a_reload() {
    let (dir, index, mut extractions) = project("rust");
    let root = dir.path();
    let astria_dir = root.join(".astria");
    std::fs::create_dir_all(&astria_dir).unwrap();
    let bytes = std::fs::read(root.join("index.scip")).unwrap();
    let (registered, replaced) =
        scip_store::register(root, &astria_dir, &bytes, &index, "rust-analyzer").unwrap();
    assert_eq!(replaced, None);
    assert_eq!(registered.meta.root, "");

    let listed = scip_store::list(&astria_dir).unwrap();
    assert_eq!(scip_store::applied_key(&listed), registered.id);
    assert_eq!(listed[0].stale_documents(root), 0);
    let reloaded = listed[0].load(root).unwrap();
    assert_eq!(reloaded.occurrence_count(), index.occurrence_count());
    let mut direct = extractions.clone();
    assert_eq!(
        bind(&reloaded, &mut extractions, &current),
        bind(&index, &mut direct, &current)
    );
}
