// affected: reverse-reachability "blast radius" analysis.
// Answers: "what breaks if I change X?" — walks incoming edges (callers,
// importers, inheritors, users) outward from a seed node.
// Ported from upstream astria v8 affected.py.

use rusqlite::Connection;
use std::collections::{HashMap, HashSet, VecDeque};

use astria_core::AstriaError;

/// Relations that propagate impact backwards. Structural relations
/// (contains/method) are used only for the member-seed hop, not for
/// blast-radius expansion — a class containing a method is not "affected"
/// by it in the way a caller is.
const IMPACT_RELATIONS: &[&str] = &[
    "calls",
    "references",
    "imports",
    "imports_from",
    "inherits",
    "uses",
    "depends_on",
    "requires",
];

#[derive(Debug, Clone)]
pub struct AffectedHit {
    pub id: String,
    pub label: String,
    pub depth: u32,
    /// Relation of the edge that reached this node (e.g. the caller's `calls`).
    pub relation: String,
    /// Edge provenance: `EXTRACTED` (present in the source) or `INFERRED`
    /// (reconstructed from name references — direction is not guaranteed).
    pub provenance: String,
    /// File containing the referencing edge — the call site, not the definition.
    pub via_file: String,
}

#[derive(Debug, Clone)]
pub struct AffectedResult {
    pub seed: String,
    pub seed_label: String,
    pub total: usize,
    pub hits: Vec<AffectedHit>,
}

struct NodeInfo {
    label: String,
    source_file: String,
}

/// Resolve a user-supplied query to a node id.
/// Order: exact id → exact label → bare name (label without `()`/leading `.`)
/// → unique case-insensitive label → unique source-file suffix match.
/// A stub never wins over a real definition sharing the name: stubs are
/// speculative (unresolved edge targets, markdown identifiers), and one
/// shadowing a code symbol makes `affected` report a false empty radius.
fn resolve_seed(db: &Connection, query: &str) -> astria_core::Result<String> {
    let bare = query
        .trim_start_matches('.')
        .trim_end_matches("()")
        .to_lowercase();

    let exact: Option<String> = db
        .query_row(
            "SELECT id FROM nodes WHERE id = ?1",
            rusqlite::params![query],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = exact {
        let is_stub: bool = db
            .query_row(
                "SELECT file_type = 'stub' FROM nodes WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !is_stub {
            return Ok(id);
        }
        if let Some(better) = prefer_non_stub(db, &bare) {
            return Ok(better);
        }
        return Ok(id);
    }

    let exact_label: Option<String> = db
        .query_row(
            "SELECT id FROM nodes WHERE label = ?1 LIMIT 2",
            rusqlite::params![query],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = exact_label {
        return Ok(id);
    }

    // Method labels look like ".foo()" — accept the bare name too. Prefer
    // non-stub matches (ORDER BY puts stubs last); falls back to a stub when
    // it is the only owner of the name.
    let bare_hit: Option<String> = prefer_non_stub(db, &bare);
    if let Some(id) = bare_hit {
        return Ok(id);
    }

    let lower = query.to_lowercase();
    let mut stmt = db.prepare("SELECT id, source_file FROM nodes WHERE lower(label) = ?1")?;
    let candidates: Vec<(String, String)> = stmt
        .query_map(rusqlite::params![lower], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    match candidates.len() {
        1 => return Ok(candidates[0].0.clone()),
        n if n > 1 => {
            return Err(AstriaError::Graph(format!(
                "ambiguous node '{query}' — {n} nodes share that label; use one of: {}",
                describe_candidates(&candidates)
            )))
        }
        _ => {}
    }

    // Source-file suffix: "src/lib.rs" or "lib.rs" should find the file node.
    // `_` matches any one character in LIKE; in a path it is itself, or
    // `astria_core/src/lib.rs` also named `astria-core/src/lib.rs`.
    let forward = query.replace('\\', "/");
    let escaped = forward
        .trim_start_matches('/')
        .replace('%', "\\%")
        .replace('_', "\\_");
    let suffix = format!("%{escaped}");
    let mut stmt =
        db.prepare("SELECT id, source_file FROM nodes WHERE source_file LIKE ?1 ESCAPE '\\'")?;
    let candidates: Vec<(String, String)> = stmt
        .query_map(rusqlite::params![suffix], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    // A path names a file, not "every node in it": a real file holds its own
    // node beside all of its symbols. File nodes have single-segment ids,
    // definitions are `file::symbol`.
    let ids = candidates.iter();
    let mut files = ids.filter(|(id, _)| !id.contains("::"));
    match (candidates.as_slice(), files.next(), files.next()) {
        ([only], ..) => Ok(only.0.clone()),
        (_, Some(file), None) => Ok(file.0.clone()),
        ([], ..) => Err(AstriaError::Graph(format!("node not found: '{query}'"))),
        _ => Err(AstriaError::Graph(format!(
            "ambiguous path '{query}' — {} nodes match; use one of: {}",
            candidates.len(),
            describe_candidates(&candidates)
        ))),
    }
}

/// Among all nodes sharing a bare name, pick a real definition over a stub.
fn prefer_non_stub(db: &Connection, bare: &str) -> Option<String> {
    astria_core::db::prefer_non_stub_id(db, bare)
}

/// Render ambiguous matches as actionable `id (file)` options so an agent
/// can retry with an exact id instead of exploring.
fn describe_candidates(candidates: &[(String, String)]) -> String {
    candidates
        .iter()
        .take(5)
        .map(|(id, file)| {
            if file.is_empty() {
                id.clone()
            } else {
                format!("{id} ({file})")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compute the blast radius of `query`: everything that references it,
/// directly or transitively, up to `depth` hops. `relation_filter`
/// restricts traversal to a single relation (e.g. "calls").
pub fn affected(
    db: &Connection,
    query: &str,
    depth: u32,
    relation_filter: Option<&str>,
) -> astria_core::Result<AffectedResult> {
    let seed = resolve_seed(db, query)?;

    let mut nodes: HashMap<String, NodeInfo> = HashMap::new();
    {
        let mut stmt = db.prepare("SELECT id, label, source_file FROM nodes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                NodeInfo {
                    label: r.get::<_, String>(1)?,
                    source_file: r.get::<_, String>(2)?,
                },
            ))
        })?;
        for (id, info) in rows.flatten() {
            nodes.insert(id, info);
        }
    }

    let allowed: HashSet<&str> = match relation_filter {
        Some(f) => {
            let set: HashSet<&str> = IMPACT_RELATIONS.iter().copied().collect();
            if !set.contains(f) {
                return Err(AstriaError::Graph(format!(
                    "unsupported relation '{f}' — allowed: {}",
                    IMPACT_RELATIONS.join(", ")
                )));
            }
            [f].into_iter().collect()
        }
        None => IMPACT_RELATIONS.iter().copied().collect(),
    };

    // Reverse adjacency: target → [(source, relation, provenance, edge
    // source_file)]. Built once so the BFS is O(V + E) instead of rescanning
    // every edge per frontier node.
    let mut incoming: HashMap<String, Vec<(String, String, String, String)>> = HashMap::new();
    // Membership edges (parent --contains/method--> member), for the seed
    // expansion below.
    let mut members_of: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt =
            db.prepare("SELECT source, target, relation, confidence, source_file FROM edges")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for (src, tgt, rel, prov, via) in rows.flatten() {
            if rel == "contains" || rel == "method" {
                members_of.entry(src.clone()).or_default().push(tgt.clone());
            }
            incoming.entry(tgt).or_default().push((src, rel, prov, via));
        }
    }

    let seed_label = nodes
        .get(&seed)
        .map(|n| n.label.clone())
        .unwrap_or_else(|| seed.clone());

    // Seed set: the node itself, every member nested under it, and its
    // bare-name alias — call edges land on bare stub ids ("load_graph_db"),
    // while definitions have qualified ids ("src_pipeline::load_graph_db").
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(seed.clone());
    let mut frontier: VecDeque<(String, u32)> = VecDeque::new();
    frontier.push_back((seed.clone(), 0));

    if let Some(bare) = seed.rsplit("::").next() {
        if bare != seed && nodes.contains_key(bare) {
            visited.insert(bare.to_string());
            frontier.push_back((bare.to_string(), 0));
        }
    }

    // Members are seeded transitively: a file holds a class, the class
    // holds its methods, and callers bind to the method — so a class's
    // members are found from a file seed too, not just the file's own.
    let mut member_queue: VecDeque<String> = VecDeque::new();
    member_queue.push_back(seed.clone());
    while let Some(parent) = member_queue.pop_front() {
        for member in members_of.get(&parent).into_iter().flatten() {
            if visited.insert(member.clone()) {
                member_queue.push_back(member.clone());
                frontier.push_back((member.clone(), 0));
            }
        }
    }

    let mut hits: Vec<AffectedHit> = Vec::new();
    while let Some((current, d)) = frontier.pop_front() {
        if d >= depth {
            continue;
        }
        let empty = Vec::new();
        for (src, rel, prov, via) in incoming.get(&current).unwrap_or(&empty) {
            if !allowed.contains(rel.as_str()) || !visited.insert(src.clone()) {
                continue;
            }
            let label = nodes
                .get(src)
                .map(|n| n.label.clone())
                .unwrap_or_else(|| src.clone());
            let via_file = if via.is_empty() {
                nodes
                    .get(src)
                    .map(|n| n.source_file.clone())
                    .unwrap_or_default()
            } else {
                via.clone()
            };
            hits.push(AffectedHit {
                id: src.clone(),
                label,
                depth: d + 1,
                relation: rel.clone(),
                provenance: prov.clone(),
                via_file,
            });
            frontier.push_back((src.clone(), d + 1));
        }
    }

    hits.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.label.cmp(&b.label)));

    Ok(AffectedResult {
        seed,
        seed_label,
        total: hits.len(),
        hits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use astria_core::db::open_db_in_memory;

    fn seed_graph(db: &Connection) {
        db.execute_batch(
            "
            INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('svc', 'Service', 'code', 'src/svc.rs'),
              ('svc_run', '.run()', 'code', 'src/svc.rs'),
              ('handler', 'Handler', 'code', 'src/handler.rs'),
              ('route', 'build_route', 'code', 'src/route.rs'),
              ('main', 'main', 'code', 'src/main.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('svc', 'svc_run', 'contains', 'EXTRACTED', 'src/svc.rs'),
              ('handler', 'svc_run', 'calls', 'EXTRACTED', 'src/handler.rs'),
              ('route', 'handler', 'calls', 'EXTRACTED', 'src/route.rs'),
              ('main', 'route', 'calls', 'EXTRACTED', 'src/main.rs'),
              ('main', 'svc', 'imports', 'EXTRACTED', 'src/main.rs');
        ",
        )
        .unwrap();
    }

    #[test]
    fn stub_does_not_shadow_code_symbol() {
        // Reproduces the validate_url incident: a stub from an unrelated
        // markdown file owns the bare name, and the code symbol's callers
        // were invisible because the seed landed on the stub.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "
            INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('validate_url', 'validate_url', 'stub', 'worked/wiki.md'),
              ('src_lib::validate_url', 'validate_url()', 'code', 'src/ingest.rs'),
              ('src_lib::ingest_url', 'ingest_url()', 'code', 'src/ingest.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('src_lib::ingest_url', 'src_lib::validate_url', 'calls', 'EXTRACTED', 'src/ingest.rs');
            ",
        )
        .unwrap();

        let result = affected(&db, "validate_url", 2, None).unwrap();
        assert_eq!(result.seed, "src_lib::validate_url");
        assert!(result
            .hits
            .iter()
            .any(|h| h.id == "src_lib::ingest_url" && h.relation == "calls"));
    }

    #[test]
    fn stub_only_name_still_resolves() {
        // When a stub is the only owner of a name, it must still seed —
        // the preference must not turn real stubs into "not found".
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
             ('starts_with', 'starts_with', 'stub', 'src/a.rs');",
        )
        .unwrap();
        let result = affected(&db, "starts_with", 1, None).unwrap();
        assert_eq!(result.seed, "starts_with");
    }

    #[test]
    fn finds_direct_callers_via_member_seed_hop() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);
        // Seeding the class finds the caller of its method (depth 1)
        let result = affected(&db, "Service", 2, None).unwrap();
        assert_eq!(result.seed, "svc");
        let d1: Vec<&AffectedHit> = result.hits.iter().filter(|h| h.depth == 1).collect();
        assert!(d1
            .iter()
            .any(|h| h.id == "handler" && h.relation == "calls"));
    }

    #[test]
    fn file_seed_reaches_callers_of_nested_members() {
        // A file contains a class, the class contains a method: the caller
        // binding to that method sits two membership hops from the file
        // seed, so a one-hop expansion never reached it.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "
            INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('svc_rs', 'svc.rs', 'file', 'src/svc.rs'),
              ('svc_rs::Service', 'Service', 'class', 'src/svc.rs'),
              ('svc_rs::Service::run', 'run()', 'function', 'src/svc.rs'),
              ('caller', 'handle', 'function', 'src/handler.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('svc_rs', 'svc_rs::Service', 'contains', 'EXTRACTED', 'src/svc.rs'),
              ('svc_rs::Service', 'svc_rs::Service::run', 'method', 'EXTRACTED', 'src/svc.rs'),
              ('caller', 'svc_rs::Service::run', 'calls', 'EXTRACTED', 'src/handler.rs');
            ",
        )
        .unwrap();

        let result = affected(&db, "svc_rs", 1, None).unwrap();
        assert!(
            result.hits.iter().any(|h| h.id == "caller" && h.depth == 1),
            "a caller of a nested member was missed: {:?}",
            result.hits
        );
    }

    #[test]
    fn transitive_callers_respect_depth() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);

        let shallow = affected(&db, "svc_run", 1, None).unwrap();
        assert!(shallow.hits.iter().any(|h| h.id == "handler"));
        assert!(!shallow.hits.iter().any(|h| h.id == "main"));

        let deep = affected(&db, "svc_run", 2, None).unwrap();
        assert!(deep.hits.iter().any(|h| h.id == "handler" && h.depth == 1));
        assert!(deep.hits.iter().any(|h| h.id == "route" && h.depth == 2));
        assert!(!deep.hits.iter().any(|h| h.id == "main")); // 3 hops away

        let deeper = affected(&db, "svc_run", 3, None).unwrap();
        assert!(deeper.hits.iter().any(|h| h.id == "main" && h.depth == 3));
    }

    #[test]
    fn relation_filter_excludes_importers() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);
        let result = affected(&db, "svc", 2, Some("calls")).unwrap();
        // main only imports svc — filtered out
        assert!(!result
            .hits
            .iter()
            .any(|h| h.id == "main" && h.relation == "imports"));
        assert!(result.hits.iter().all(|h| h.relation == "calls"));
    }

    #[test]
    fn seed_resolution_by_bare_name_and_path() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);

        let by_bare = affected(&db, "run", 1, None).unwrap();
        assert_eq!(by_bare.seed, "svc_run");

        let by_path = affected(&db, "src/route.rs", 1, None).unwrap();
        assert_eq!(by_path.seed, "route");
    }

    #[test]
    fn path_seed_names_the_file_among_its_symbols() {
        // A real file holds its own node beside every symbol in it, so a
        // path query always matched several nodes and was rejected as
        // ambiguous: `affected <file>` only ever worked on an empty file.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "
            INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('src_util_ts', 'util.ts', 'code', 'src/util.ts'),
              ('src_util_ts::helper', 'helper()', 'code', 'src/util.ts'),
              ('src_app_ts', 'app.ts', 'code', 'src/app.ts'),
              ('astria_core_src_lib_rs', 'lib.rs', 'code', 'astria_core/src/lib.rs'),
              ('astria_dash_src_lib_rs', 'lib.rs', 'code', 'astria-core/src/lib.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('src_app_ts', 'src_util_ts', 'imports', 'EXTRACTED', 'src/app.ts');
            ",
        )
        .unwrap();
        let by_path = affected(&db, "src/util.ts", 1, None).unwrap();
        assert_eq!(by_path.seed, "src_util_ts");
        assert!(by_path
            .hits
            .iter()
            .any(|h| h.id == "src_app_ts" && h.relation == "imports"));
        // `_` matches any one character in LIKE; in a path it is itself, or
        // `astria_core` also named `astria-core`.
        let underscored = affected(&db, "astria_core/src/lib.rs", 1, None).unwrap();
        assert_eq!(underscored.seed, "astria_core_src_lib_rs");
    }

    #[test]
    fn unknown_node_errors() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);
        let err = affected(&db, "DoesNotExist", 1, None).unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn bare_alias_stub_is_seeded() {
        // Definitions have qualified ids; call edges land on bare stubs —
        // the blast radius of a definition must include the stub's callers.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "
            INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('src_x::run', 'run()', 'code', 'x.rs'),
              ('run', 'run', 'stub', ''),
              ('caller', 'caller()', 'code', 'y.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('caller', 'run', 'calls', 'EXTRACTED', 'y.rs');
        ",
        )
        .unwrap();
        let result = affected(&db, "src_x::run", 1, None).unwrap();
        assert!(result.hits.iter().any(|h| h.id == "caller"));
    }

    #[test]
    fn via_file_reports_call_site() {
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);
        let result = affected(&db, "svc_run", 1, None).unwrap();
        let handler = result.hits.iter().find(|h| h.id == "handler").unwrap();
        assert_eq!(handler.via_file, "src/handler.rs");
    }

    #[test]
    fn hit_provenance_marks_inferred_edges() {
        // INFERRED call edges are reconstructed from name references and
        // their direction is not guaranteed; a blast radius built across
        // one must say so instead of presenting it as source fact.
        let db = open_db_in_memory().unwrap();
        seed_graph(&db);
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
              ('spec', 'spec()', 'code', 'tests/spec.rs');
             INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
              ('spec', 'route', 'calls', 'INFERRED', 'tests/spec.rs');",
        )
        .unwrap();
        let result = affected(&db, "route", 1, None).unwrap();
        let route = result.hits.iter().find(|h| h.id == "main").unwrap();
        assert_eq!(route.provenance, "EXTRACTED");
        let spec = result.hits.iter().find(|h| h.id == "spec").unwrap();
        assert_eq!(spec.provenance, "INFERRED");
    }
}
