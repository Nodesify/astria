// affected: reverse-reachability "blast radius" analysis.
// Answers: "what breaks if I change X?" — walks incoming edges (callers,
// importers, inheritors, users) outward from a seed node.
// Ported from upstream astria v8 affected.py.

use crate::risk::EvidenceStep;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{HashMap, HashSet, VecDeque};

use astria_core::AstriaError;

/// Relations that propagate impact backwards. Structural relations
/// (contains/method) are used only for the member-seed hop, not for
/// blast-radius expansion — a class containing a method is not "affected"
/// by it in the way a caller is.
pub(crate) const IMPACT_RELATIONS: &[&str] = &[
    "calls",
    "references",
    "imports",
    "imports_from",
    "inherits",
    "uses",
    "depends_on",
    "requires",
    "dispatch",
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
    /// The weakest link on the strongest shortest path, from the seed outward.
    pub path_evidence: String,
    pub path: Vec<EvidenceStep>,
    /// File containing the referencing edge — the call site, not the definition.
    pub via_file: String,
    /// Distinct use sites in the caller, in source order.
    pub via_lines: Vec<u32>,
    pub category: &'static str,
    /// The actual referenced node, which may be a member or an intermediate hop.
    pub links: Vec<(String, Option<u32>, String)>,
}

impl AffectedHit {
    /// Pick a witness using only the sites present on this page.
    pub fn select_path<'a>(
        &mut self,
        outgoing: bool,
        parent: impl Fn(&String) -> Option<&'a AffectedHit>,
    ) {
        let (via, line, tier) = self
            .links
            .iter()
            .min_by_key(|(id, _, tier)| {
                let prev = parent(id).map_or(tier.as_str(), |p| &p.path_evidence);
                (evidence_weight(weaker(prev, tier)), evidence_weight(tier))
            })
            .expect("each reached node has an edge");
        self.provenance.clone_from(tier);
        self.path.clear();
        self.path_evidence = tier.clone();
        if let Some(previous) = parent(via) {
            self.path_evidence = weaker(&previous.path_evidence, tier).to_owned();
            self.path.clone_from(&previous.path);
        }
        let (from, to) = if outgoing {
            (via, &self.id)
        } else {
            (&self.id, via)
        };
        self.path.push(EvidenceStep {
            from: from.clone(),
            to: to.clone(),
            relation: self.relation.clone(),
            evidence: tier.clone(),
            file: self.via_file.clone(),
            line: *line,
        });
    }
}

#[derive(Debug, Clone)]
pub struct AffectedResult {
    pub seed: String,
    pub seed_label: String,
    pub seed_file: String,
    pub seed_line: Option<u32>,
    pub seed_defined: bool,
    pub total: usize,
    pub hits: Vec<AffectedHit>,
}

pub struct Seed {
    pub id: String,
    pub label: String,
    pub file: String,
    pub line: Option<u32>,
    stub: bool,
    defined: bool,
    code: bool,
}

impl Seed {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let file: String = row.get(2)?;
        let kind: String = row.get(4)?;
        Ok(Self {
            id: row.get(0)?,
            label: row.get(1)?,
            line: row.get(3)?,
            stub: kind == "stub",
            defined: !file.is_empty() && !matches!(kind.as_str(), "stub" | "reference"),
            code: matches!(kind.as_str(), "code" | "test"),
            file,
        })
    }
}

fn unique(query: &str, mut choices: Vec<Seed>) -> astria_core::Result<Seed> {
    match choices.len() {
        0 => Err(AstriaError::Graph(format!("node not found: '{query}'"))),
        1 => Ok(choices.swap_remove(0)),
        count => {
            let options = choices
                .iter()
                .take(4)
                .map(|node| {
                    let file = &node.file;
                    let line = node.line.map(|n| format!(":{n}")).unwrap_or_default();
                    format!("{} ({file}{line})", node.id)
                })
                .collect::<Vec<_>>();
            let shown = options.len();
            Err(AstriaError::Graph(format!(
                "ambiguous node '{query}' — showing {shown} of {count} candidates. Use an exact node ID: {}",
                options.join(", ")
            )))
        }
    }
}

fn by_id(db: &Connection, id: &str) -> rusqlite::Result<Option<Seed>> {
    db.query_row(
        "SELECT id, label, source_file, source_line, file_type FROM nodes WHERE id = ?1",
        [id],
        Seed::read,
    )
    .optional()
}

fn named(db: &Connection, bare: &str) -> rusqlite::Result<Vec<Seed>> {
    db.prepare_cached(
        "SELECT id, label, source_file, source_line, file_type FROM nodes
         WHERE label COLLATE NOCASE IN (?1, ?1 || '()', '.' || ?1, '.' || ?1 || '()')
         ORDER BY id",
    )?
    .query_map([bare], Seed::read)?
    .collect()
}

/// Prefer located code over string references, documentation and stubs.
/// A qualified ID is an explicit choice, even for a reference.
pub fn candidates(db: &Connection, query: &str) -> astria_core::Result<Vec<Seed>> {
    let exact = match by_id(db, query)? {
        Some(node) if node.defined || query.contains("::") => return Ok(vec![node]),
        other => other,
    };
    let bare = query.trim_start_matches('.').trim_end_matches("()");
    let mut candidates = named(db, bare)?;
    let rank = |n: &Seed| {
        (
            !n.defined,
            !n.code,
            n.stub,
            n.label != query,
            n.label.trim_start_matches('.').trim_end_matches("()") != bare,
        )
    };
    if let Some(best) = candidates.iter().map(rank).min() {
        candidates.retain(|n| rank(n) == best);
        return Ok(candidates);
    }
    if let Some(stub) = exact {
        return Ok(vec![stub]);
    }

    let path = query.replace('\\', "/");
    let path = path.trim_start_matches('/');
    let suffix = format!("%/{}", path.replace('%', "\\%").replace('_', "\\_"));
    let mut files = db
        .prepare(
            "SELECT id, label, source_file, source_line, file_type FROM nodes
         WHERE source_file = ?1 OR source_file LIKE ?2 ESCAPE '\\' ORDER BY id",
        )?
        .query_map([path, &suffix], Seed::read)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if files.iter().any(|n| !n.id.contains("::")) {
        files.retain(|n| !n.id.contains("::"));
    }
    Ok(files)
}

fn resolve_seed(db: &Connection, query: &str) -> astria_core::Result<Seed> {
    unique(query, candidates(db, query)?)
}

pub fn resolve_id(db: &Connection, name: &str) -> astria_core::Result<String> {
    Ok(resolve_seed(db, name)?.id)
}

/// A shared stub cannot identify which of several same-named methods was called.
fn unique_stub(db: &Connection, seed: &Seed) -> rusqlite::Result<Option<String>> {
    let Some((_, bare)) = seed.id.rsplit_once("::") else {
        return Ok(None);
    };
    if !by_id(db, bare)?.is_some_and(|n| n.stub) {
        return Ok(None);
    }
    let mut definitions = named(db, bare)?.into_iter().filter(|n| n.defined);
    let only = definitions.next().is_some_and(|n| n.id == seed.id) && definitions.next().is_none();
    Ok(only.then(|| bare.to_owned()))
}

pub(crate) fn weaker<'a>(left: &'a str, right: &'a str) -> &'a str {
    if evidence_weight(left) >= evidence_weight(right) {
        left
    } else {
        right
    }
}

pub(crate) fn evidence_weight(value: &str) -> u8 {
    match value {
        "DECLARED" | "EXTRACTED" => 0,
        "RESOLVED" => 1,
        _ => 2,
    }
}

/// A fixture can call production code without being a runnable test.
pub fn category(kind: &str, path: &str) -> &'static str {
    let lower = path.replace('\\', "/").to_lowercase();
    let parts = || lower.split('/');
    let file = parts().next_back().unwrap_or_default();
    if parts().any(|p| matches!(p, "fixture" | "fixtures" | "__fixtures__" | "testdata")) {
        "Fixtures"
    } else if parts().any(|p| matches!(p, "bench" | "benches" | "benchmark" | "benchmarks"))
        || lower.contains(".bench.")
        || lower.contains(".benchmark.")
    {
        "Benchmarks"
    } else if kind == "test"
        || parts().any(|p| matches!(p, "tests" | "test" | "__tests__" | "spec" | "specs"))
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.ends_with("_test.go")
        || file.starts_with("test_")
        || file.ends_with("_test.py")
    {
        "Tests"
    } else if parts().any(|p| matches!(p, "examples" | "example" | "samples" | "demos")) {
        "Examples"
    } else if kind == "code" && !path.is_empty() {
        "Code"
    } else {
        "Other"
    }
}

/// Traverse only the requested frontier. Both membership and reverse
/// lookups use the existing source/target indexes in the reader's snapshot.
pub fn affected(
    db: &Connection,
    query: &str,
    depth: u32,
    relation_filter: Option<&str>,
) -> astria_core::Result<AffectedResult> {
    trace(db, query, depth, relation_filter, false, false, None)
}

/// Use the same exact seed resolution and per-site evidence in both directions.
pub fn trace(
    db: &Connection,
    query: &str,
    depth: u32,
    relation_filter: Option<&str>,
    outgoing: bool,
    high: bool,
    root: Option<&str>,
) -> astria_core::Result<AffectedResult> {
    if let Some(filter) = relation_filter {
        if !IMPACT_RELATIONS.contains(&filter) {
            return Err(AstriaError::Graph(format!(
                "unsupported relation '{filter}' — allowed: {}",
                IMPACT_RELATIONS.join(", ")
            )));
        }
    }
    let seed = resolve_seed(db, query)?;
    let mut visited = HashSet::from([seed.id.clone()]);
    let mut frontier = VecDeque::from([(seed.id.clone(), 0)]);
    let mut stub_alias = None;
    if depth > 0 && !outgoing {
        let mut members = db.prepare_cached(
            "SELECT target FROM edges WHERE source = ?1 AND relation IN ('contains','method')",
        )?;
        let mut parents = VecDeque::from([seed.id.clone()]);
        while let Some(parent) = parents.pop_front() {
            for row in members.query_map([parent], |r| r.get::<_, String>(0))? {
                let member = row?;
                if visited.insert(member.clone()) {
                    parents.push_back(member.clone());
                    frontier.push_back((member, 0));
                }
            }
        }
        stub_alias = unique_stub(db, &seed)?;
        if let Some(stub) = stub_alias.clone() {
            visited.insert(stub.clone());
            frontier.push_back((stub, 0));
        }
    }

    let (from, to) = if outgoing {
        ("source", "target")
    } else {
        ("target", "source")
    };
    let mut incoming = db.prepare_cached(&format!(
        "SELECT n.id, n.label, e.relation, e.confidence,
                COALESCE(NULLIF(e.source_file, ''), src.source_file), e.source_line, n.file_type, n.source_file
         FROM edges e JOIN nodes n ON n.id=e.{to} JOIN nodes src ON src.id=e.source
         WHERE e.{from} = ?1 AND (?2 IS NULL OR e.relation = ?2)
           AND (?3 = 0 OR e.confidence IN ('EXTRACTED', 'DECLARED')) ORDER BY e.id"
    ))?;
    let mut hits = Vec::<AffectedHit>::new();
    let mut positions = HashMap::<String, usize>::new();
    while let Some((current, d)) = frontier.pop_front() {
        if d >= depth {
            continue;
        }
        let mut rows = incoming.query(rusqlite::params![current, relation_filter, high])?;
        while let Some(row) = rows.next()? {
            let relation: String = row.get(2)?;
            if !IMPACT_RELATIONS.contains(&relation.as_str()) {
                continue;
            }
            let id: String = row.get(0)?;
            let via_file: String = row.get(4)?;
            let line: Option<u32> = row.get(5)?;
            let mut provenance: String = row.get(3)?;
            if stub_alias.as_ref() == Some(&current) {
                if high {
                    continue;
                }
                provenance = "INFERRED".into();
            }
            // A caller enters the BFS once. Keep repeated references to the
            // same target or its members without expanding extra paths.
            if let Some(&index) = positions.get(&id) {
                let hit = &mut hits[index];
                if hit.depth == d + 1 && hit.via_file == via_file {
                    if relation == hit.relation {
                        hit.via_lines.extend(line);
                        hit.links.push((current.clone(), line, provenance));
                    } else if relation == "calls" {
                        hit.links = vec![(current.clone(), line, provenance)];
                        hit.relation = relation;
                        hit.via_lines = line.into_iter().collect();
                    }
                }
                continue;
            }
            if !visited.insert(id.clone()) {
                continue;
            }
            if d + 1 < depth {
                frontier.push_back((id.clone(), d + 1));
            }
            positions.insert(id.clone(), hits.len());
            let origin: String = row.get(7)?;
            let source = if origin.is_empty() {
                &via_file
            } else {
                &origin
            };
            let relative = root.map(|base| astria_paths::relative_display(source, base));
            hits.push(AffectedHit {
                id,
                category: category(
                    &row.get::<_, String>(6)?,
                    relative.as_deref().unwrap_or(source),
                ),
                links: vec![(current.clone(), line, provenance.clone())],
                label: row.get(1)?,
                depth: d + 1,
                relation,
                provenance,
                path_evidence: String::new(),
                path: Vec::new(),
                via_file,
                via_lines: line.into_iter().collect(),
            });
        }
    }
    // BFS visits all parents before a child. Keep distinct call sites, and
    // choose a single reproducible shortest explanation for each hit.
    for i in 0..hits.len() {
        let (prior, tail) = hits.split_at_mut(i);
        let hit = &mut tail[0];
        hit.via_lines.sort_unstable();
        hit.via_lines.dedup();
        hit.links.sort_unstable();
        hit.links.dedup();
        let parent = |id: &String| positions.get(id).and_then(|&p| prior.get(p));
        hit.select_path(outgoing, parent);
    }
    hits.sort_by(|a, b| (a.depth, &a.label, &a.id).cmp(&(b.depth, &b.label, &b.id)));
    Ok(AffectedResult {
        seed: seed.id,
        seed_label: seed.label,
        seed_file: seed.file,
        seed_line: seed.line,
        seed_defined: seed.defined,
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
