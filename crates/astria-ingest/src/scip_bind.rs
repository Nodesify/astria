//! Bind call edges to the definitions a SCIP index names.
//!
//! The tree-sitter walkers record every call with the callee's spelling and
//! the line the call expression starts on, and the in-repo resolvers bind
//! what imports and qualified paths prove. A receiver method call stays
//! INFERRED — nothing in the syntax says which `impl` a `searcher.search()`
//! reaches — while a compiler index knows.
//!
//! For each call edge in a document the index still describes, the binder
//! looks for a same-named occurrence on the call's line and, because a
//! chained call is stamped where the chain starts, on the two lines below
//! it. When every such occurrence resolves to one definition that is an
//! astria node, the edge is rewritten to it. Anything ambiguous or unknown
//! keeps the heuristic result; a definition in a file that changed since
//! indexing is left out of the map altogether.
//!
//! A definition the AST has no node for — an item a macro generated, or a
//! helper the extractor keeps out of the graph — is synthesized from the
//! index when a call binds to it: the node is created once, in the
//! definition's file, with a `contains` edge, and its id starts with
//! `macrogen_`. Nothing is synthesized speculatively: a definition no call
//! reaches adds no node.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::scip_index::{
    content_hash, path_key, OccurrenceRow, ScipDocument, ScipIndex, DEFINITION, IMPORT,
};
use astria_extract::{ExtractedEdge, ExtractedNode, Extraction};

/// How far below a call's line the callee may sit.
const LINE_WINDOW: u32 = 2;
/// How far a definition's name may sit from its node's line: attributes and
/// doc comments are above the item, the index occurrence is on the name.
const DEFINITION_LINE_TOLERANCE: u32 = 3;
/// Node kinds a definition can bind to.
const BINDABLE: &[&str] = &["function", "method", "class", "test"];

/// Confidence of an edge the index resolved. The in-repo resolvers stamp
/// 0.85, so the two stay distinguishable.
pub const BOUND_SCORE: f64 = 0.9;

/// What one binding pass changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BindStats {
    /// Index documents whose file the graph extracted and that did not
    /// change since indexing.
    pub documents_used: usize,
    /// Documents whose file changed or vanished since indexing. Their edges
    /// keep the heuristic result until the index is regenerated.
    pub stale_documents: usize,
    /// Global definitions mapped to an astria node.
    pub symbols_mapped: usize,
    /// INFERRED calls rewritten to the definition the index names.
    pub calls_bound: usize,
    /// Heuristic bindings the index confirms.
    pub confirmed: usize,
    /// Heuristic bindings the index disagrees with. The index wins.
    pub conflicts: usize,
    /// Type references (`uses` on a `type::` name) rewritten to the type's
    /// definition.
    #[serde(default)]
    pub uses_bound: usize,
    /// Callables the AST has no node for (macro-generated items, extraction
    /// gaps) whose node was synthesized because a call bound to it.
    #[serde(default)]
    pub definitions_synthesized: usize,
}

/// Which edges the index may rewrite: unbound calls and heuristic bindings,
/// plus type references. The extractor records a type named in a signature,
/// field or generic argument as a `uses` edge; the in-repo resolver may have
/// bound it to a unique same-named type already, or left it unresolved.
fn eligible(edge: &ExtractedEdge) -> bool {
    let relation = edge.relation == "calls" || edge.relation == "uses";
    relation
        && (edge.confidence == "INFERRED"
            || (edge.confidence == "RESOLVED" && edge.confidence_score != Some(BOUND_SCORE)))
}

/// Whether an occurrence is a use a call could be: neither a definition nor
/// an import.
fn is_use(occurrence: &OccurrenceRow) -> bool {
    occurrence.roles & (DEFINITION | IMPORT) == 0
}

/// The name a call site spells: the last `::` segment of the target id.
fn callee(edge: &ExtractedEdge) -> &str {
    edge.target
        .rsplit_once("::")
        .map_or(edge.target.as_str(), |(_, last)| last)
}

/// The name a node defines, without its parameter list or owner path.
fn definition_name(label: &str) -> &str {
    let head = label.split(['(', '<']).next().unwrap_or(label).trim();
    head.rsplit(['.', ':', '#']).next().unwrap_or(head)
}

/// The node a definition occurrence names: the nearest same-named function,
/// class or test within the line tolerance. `None` when two are equally
/// near — the index names one definition, so the graph has to as well.
fn definition_node(extraction: &Extraction, name: &str, line: u32) -> Option<String> {
    let mut best: Option<(u32, &str)> = None;
    let mut tied = false;
    for node in &extraction.nodes {
        if !BINDABLE.contains(&node.node_type.as_str()) {
            continue;
        }
        let Some(node_line) = node.source_line else {
            continue;
        };
        let distance = node_line.abs_diff(line);
        if distance > DEFINITION_LINE_TOLERANCE
            || !definition_name(&node.label).eq_ignore_ascii_case(name)
        {
            continue;
        }
        match best {
            Some((best_distance, _)) if distance > best_distance => {}
            Some((best_distance, id)) if distance == best_distance => {
                if id != node.id.as_str() {
                    tied = true;
                }
            }
            _ => {
                best = Some((distance, node.id.as_str()));
                tied = false;
            }
        }
    }
    if tied {
        None
    } else {
        best.map(|(_, id)| id.to_string())
    }
}

/// The declaration that starts where the index says an occurrence's enclosing
/// symbol starts: the nearest function, class or test within the tolerance.
/// `None` when two are equally near or none is — attribution would be a guess.
fn node_near(extraction: &Extraction, line: u32) -> Option<String> {
    let mut best: Option<(u32, &str)> = None;
    let mut tied = false;
    for node in &extraction.nodes {
        if !BINDABLE.contains(&node.node_type.as_str()) {
            continue;
        }
        let Some(node_line) = node.source_line else {
            continue;
        };
        let distance = node_line.abs_diff(line);
        if distance > DEFINITION_LINE_TOLERANCE {
            continue;
        }
        match best {
            Some((best_distance, _)) if distance > best_distance => {}
            Some((best_distance, id)) if distance == best_distance => {
                if id != node.id.as_str() {
                    tied = true;
                }
            }
            _ => {
                best = Some((distance, node.id.as_str()));
                tied = false;
            }
        }
    }
    if tied {
        None
    } else {
        best.map(|(_, id)| id.to_string())
    }
}

/// Create the node for a callable the AST never saw — an item a macro
/// generated — so a resolved call has a definition to point at. The id sits
/// in a `macrogen_` namespace no AST rule produces, and a `contains` edge
/// anchors the node in its file.
fn synthesize_definition(
    index: &ScipIndex,
    symbol: u32,
    relative_path: &str,
    line: u32,
    extraction: &mut Extraction,
) -> Option<String> {
    let name = index.display_name(symbol);
    if name.is_empty() {
        return None;
    }
    let file_node = extraction
        .nodes
        .iter()
        .find(|node| node.node_type == "file")
        .map(|node| node.id.clone())?;
    // The index's relative path, not the absolute one: the id survives a move.
    let digest = &content_hash(relative_path.as_bytes())[..12];
    let base = format!("macrogen_{digest}::{name}");
    let mut id = base.clone();
    let mut suffix = 2;
    while extraction.nodes.iter().any(|node| node.id == id) {
        id = format!("{base}__{suffix}");
        suffix += 1;
    }
    extraction.nodes.push(ExtractedNode {
        id: id.clone(),
        label: format!("{name}()"),
        source_file: extraction.file_path.clone(),
        source_line: Some(line),
        docstring: None,
        node_type: "function".into(),
        signature: None,
    });
    extraction.edges.push(ExtractedEdge {
        source: file_node,
        target: id.clone(),
        relation: "contains".into(),
        confidence: "EXTRACTED".into(),
        confidence_score: Some(1.0),
        source_file: extraction.file_path.clone(),
        source_line: Some(line),
    });
    Some(id)
}

/// The first same-named use at or below a call's line. Occurrences are
/// sorted by line, so the first match is on the nearest line. A type
/// reference is stamped on its own line, so `window` is 0 for one.
fn nearest_use(
    index: &ScipIndex,
    document: &ScipDocument,
    line: u32,
    name: &str,
    window: u32,
) -> Option<(usize, u32)> {
    let start = document
        .occurrences
        .partition_point(|occurrence| occurrence.line < line);
    document.occurrences[start..]
        .iter()
        .enumerate()
        .take_while(|(_, occurrence)| occurrence.line <= line + window)
        .find(|(_, occurrence)| is_use(occurrence) && index.name(occurrence.symbol) == name)
        .map(|(offset, occurrence)| (start + offset, occurrence.line))
}

/// Rewrite the call edges of `extractions` to the definitions `index`
/// names. `current_hash` gives the content hash of a file as it is now; a
/// document is only used when that still equals its recorded hash.
pub fn bind(
    index: &ScipIndex,
    extractions: &mut [Extraction],
    current_hash: &dyn Fn(&Path) -> Option<String>,
) -> BindStats {
    let mut stats = BindStats::default();
    let extraction_of: HashMap<String, usize> = extractions
        .iter()
        .enumerate()
        .map(|(position, extraction)| (path_key(&extraction.file_path), position))
        .collect();

    // Which documents the graph still describes: extracted, and unchanged
    // since indexing.
    let mut document_of: HashMap<String, usize> = HashMap::new();
    let mut fresh: Vec<bool> = Vec::with_capacity(index.documents.len());
    let mut extracted: Vec<Option<usize>> = Vec::with_capacity(index.documents.len());
    for (position, document) in index.documents.iter().enumerate() {
        let path = index.document_path(document);
        let extraction = extraction_of.get(&path_key(&path)).copied();
        let known = extraction.is_some() || !document.content_hash.is_empty();
        let unchanged = !document.content_hash.is_empty()
            && current_hash(&path).as_deref() == Some(document.content_hash.as_str());
        document_of.insert(path_key(&path), position);
        extracted.push(extraction);
        fresh.push(extraction.is_some() && unchanged);
        match (known, unchanged) {
            (true, true) => stats.documents_used += 1,
            (true, false) => stats.stale_documents += 1,
            _ => {}
        }
    }

    // Definition sites in fresh documents only: a definition in a file that
    // changed since indexing may have moved or vanished.
    let mut definitions: HashMap<u32, Vec<(usize, u32)>> = HashMap::new();
    for (position, document) in index.documents.iter().enumerate() {
        if !fresh[position] {
            continue;
        }
        for occurrence in &document.occurrences {
            if occurrence.roles & DEFINITION != 0 {
                definitions
                    .entry(occurrence.symbol)
                    .or_default()
                    .push((position, occurrence.line));
            }
        }
    }
    let mut target_of: HashMap<u32, String> = HashMap::new();
    // Definitions the AST never saw, by symbol: where the index says they
    // are. A node is created only if a call actually binds to one.
    let mut unmapped: HashMap<u32, (usize, u32)> = HashMap::new();
    for (symbol, places) in definitions {
        let [(document, line)] = places[..] else {
            continue;
        };
        let extraction = &extractions[extracted[document].expect("a fresh document is extracted")];
        if let Some(node) = definition_node(extraction, index.name(symbol), line) {
            target_of.insert(symbol, node);
        } else if index.is_callable(symbol) {
            unmapped.insert(symbol, (document, line));
        }
    }
    stats.symbols_mapped = target_of.len();

    // Every edge the index may rewrite: which edge, in which document, and
    // the interned callee name.
    let mut edges: Vec<(usize, usize, usize, u32)> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut name_ids: HashMap<String, u32> = HashMap::new();
    // Edges that share a document, line and callee name — `.map(f).map(g)`
    // in one chain — cannot be told apart by name alone.
    let mut indistinguishable: HashMap<(usize, u32, u32), usize> = HashMap::new();
    for (position, extraction) in extractions.iter().enumerate() {
        for (edge_position, edge) in extraction.edges.iter().enumerate() {
            if !eligible(edge) {
                continue;
            }
            let Some(line) = edge.source_line else {
                continue;
            };
            let Some(document) = document_of.get(&path_key(&edge.source_file)) else {
                continue;
            };
            if !fresh[*document] {
                continue;
            }
            let name = callee(edge).to_lowercase();
            let name_id = match name_ids.get(&name) {
                Some(name_id) => *name_id,
                None => {
                    let name_id = names.len() as u32;
                    names.push(name.clone());
                    name_ids.insert(name, name_id);
                    name_id
                }
            };
            *indistinguishable
                .entry((*document, line, name_id))
                .or_default() += 1;
            edges.push((position, edge_position, *document, name_id));
        }
    }

    for (position, edge_position, document_index, name_id) in edges {
        let document = &index.documents[document_index];
        let name = names[name_id as usize].as_str();
        let line = extractions[position].edges[edge_position]
            .source_line
            .expect("an eligible edge has a line");
        // A call may name its callee on the next line of a chain; a type
        // reference sits on its own line.
        let window = if extractions[position].edges[edge_position].relation == "calls" {
            LINE_WINDOW
        } else {
            0
        };
        let Some((offset, use_line)) = nearest_use(index, document, line, name, window) else {
            continue;
        };
        let mut targets: HashSet<String> = HashSet::new();
        let mut uses = 0;
        let mut mapped = 0;
        for occurrence in &document.occurrences[offset..] {
            if occurrence.line != use_line {
                break;
            }
            if !is_use(occurrence) || index.name(occurrence.symbol) != name {
                continue;
            }
            uses += 1;
            let known = target_of.get(&occurrence.symbol).cloned();
            let target = match known {
                Some(target) => Some(target),
                None => {
                    unmapped.get(&occurrence.symbol).copied().and_then(
                        |(place_document, place_line)| {
                            let extraction_index =
                                extracted[place_document].expect("a fresh document is extracted");
                            let created = synthesize_definition(
                                index,
                                occurrence.symbol,
                                &index.documents[place_document].relative_path,
                                place_line,
                                &mut extractions[extraction_index],
                            );
                            if let Some(id) = &created {
                                // One node per symbol: a second use on this
                                // line, or on a later one, reuses it.
                                target_of.insert(occurrence.symbol, id.clone());
                                stats.definitions_synthesized += 1;
                            }
                            created
                        },
                    )
                }
            };
            if let Some(target) = target {
                mapped += 1;
                targets.insert(target);
            }
        }
        // Every use of the name on that line has to be one known definition.
        // A second use the index does not map — a call into another crate —
        // may be the one an edge names.
        if mapped != uses || targets.len() != 1 {
            continue;
        }
        // There are more edges stamped on this line than the index names
        // uses: at least one edge's callee is a use the index does not
        // describe, and binding all of them would guess.
        if indistinguishable[&(document_index, line, name_id)] > uses {
            continue;
        }
        let target = targets.into_iter().next().expect("one target").to_string();
        let edge = &mut extractions[position].edges[edge_position];
        if edge.confidence == "INFERRED" {
            edge.target = target;
            edge.confidence = "RESOLVED".into();
            edge.confidence_score = Some(BOUND_SCORE);
            if edge.relation == "calls" {
                stats.calls_bound += 1;
            } else {
                stats.uses_bound += 1;
            }
        } else if edge.target == target {
            stats.confirmed += 1;
        } else {
            edge.target = target;
            edge.confidence_score = Some(BOUND_SCORE);
            stats.conflicts += 1;
        }
    }

    // Type references the extractor dropped — no unique same-named type to
    // resolve them to — are still in the index. Attribute each to the
    // declaration the index says encloses it, unless a call or an existing
    // `uses` edge already represents the same reference.
    for (document_index, document) in index.documents.iter().enumerate() {
        if !fresh[document_index] {
            continue;
        }
        let Some(extraction_index) = extracted[document_index] else {
            continue;
        };
        let extraction = &mut extractions[extraction_index];
        for occurrence in &document.occurrences {
            if !is_use(occurrence) {
                continue;
            }
            let Some(target) = target_of.get(&occurrence.symbol).cloned() else {
                continue;
            };
            let line = occurrence.line;
            let name = index.name(occurrence.symbol);
            // The callee of a call is not a type reference: its `calls` edge
            // already names the definition.
            let called = extraction.edges.iter().any(|edge| {
                edge.relation == "calls"
                    && edge
                        .source_line
                        .is_some_and(|at| at <= line && at.saturating_add(LINE_WINDOW) >= line)
                    && callee(edge).eq_ignore_ascii_case(name)
            });
            if called {
                continue;
            }
            // An import path is not a reference from the body.
            if extraction
                .edges
                .iter()
                .any(|edge| edge.relation == "imports" && edge.source_line == Some(line))
            {
                continue;
            }
            // Already represented, including by a heuristic binding that
            // named the same target.
            if extraction.edges.iter().any(|edge| {
                edge.relation == "uses" && edge.source_line == Some(line) && edge.target == target
            }) {
                continue;
            }
            let Some(enclosing) = occurrence
                .enclosing_line
                .and_then(|at| node_near(extraction, at))
            else {
                continue;
            };
            if enclosing == target {
                continue;
            }
            extraction.edges.push(ExtractedEdge {
                source: enclosing,
                target,
                relation: "uses".into(),
                confidence: "RESOLVED".into(),
                confidence_score: Some(BOUND_SCORE),
                source_file: extraction.file_path.clone(),
                source_line: Some(line),
            });
            stats.uses_bound += 1;
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip_index::test_support::{built_index, definition, reference, rust, typescript};
    use astria_core::db::open_db_in_memory;

    /// Extract the files of a temporary project: `(path, text)` pairs.
    fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, Vec<Extraction>) {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            paths.push(path);
        }
        let db = open_db_in_memory().unwrap();
        let extractions = astria_extract::extract(&paths, dir.path(), &db).unwrap();
        (dir, extractions)
    }

    /// The id of the node with this label defined on this line.
    fn node_at(extraction: &Extraction, label: &str, line: u32) -> String {
        extraction
            .nodes
            .iter()
            .find(|node| {
                node.label == label
                    && node.source_line == Some(line)
                    && BINDABLE.contains(&node.node_type.as_str())
            })
            .unwrap_or_else(|| panic!("no {label} on line {line}"))
            .id
            .clone()
    }

    /// The `calls` edges leaving `source` from one line: target, confidence,
    /// score.
    fn calls_from(
        extraction: &Extraction,
        source: &str,
        line: u32,
    ) -> Vec<(String, String, Option<f64>)> {
        extraction
            .edges
            .iter()
            .filter(|edge| {
                edge.relation == "calls" && edge.source == source && edge.source_line == Some(line)
            })
            .map(|edge| {
                (
                    edge.target.clone(),
                    edge.confidence.clone(),
                    edge.confidence_score,
                )
            })
            .collect()
    }

    /// The content hash of each file on disk, as the pipeline supplies it.
    fn disk_hashes() -> impl Fn(&Path) -> Option<String> {
        |path: &Path| {
            std::fs::read(path)
                .ok()
                .map(|bytes| crate::scip_index::content_hash(&bytes))
        }
    }

    /// The same, with one file reported as changed since indexing.
    fn changed(path: &'static str) -> impl Fn(&Path) -> Option<String> {
        move |file: &Path| {
            disk_hashes()(file).map(|hash| {
                if file.ends_with(path) {
                    "edited".to_string()
                } else {
                    hash
                }
            })
        }
    }

    const SHAPES: &str = "pub struct Shape;\n\nimpl Shape {\n    pub fn area(&self) -> u32 {\n        1\n    }\n}\n\npub struct Canvas;\n\nimpl Canvas {\n    pub fn area(&self) -> u32 {\n        2\n    }\n}\n";

    fn shapes_document() -> Vec<crate::scip_index::test_support::Row> {
        vec![
            definition(4, &rust("shapes/Shape#area().")),
            definition(12, &rust("shapes/Canvas#area().")),
        ]
    }

    #[test]
    fn binds_each_method_call_to_its_own_impl() {
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod a;\nmod b;\nmod shapes;\n\nfn total() -> u32 {\n    let shape = unknown_shape();\n    let canvas = unknown_canvas();\n    let first = shape.area();\n    let second = canvas.area();\n    first + second + build()\n}\n",
            ),
            ("src/shapes.rs", SHAPES),
            ("src/a.rs", "pub fn build() -> u32 {\n    1\n}\n"),
            ("src/b.rs", "pub fn build() -> u32 {\n    2\n}\n"),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![
                        reference(8, &rust("shapes/Shape#area().")),
                        reference(9, &rust("shapes/Canvas#area().")),
                        reference(10, &rust("a/build().")),
                    ],
                ),
                ("src/shapes.rs", shapes_document()),
                ("src/a.rs", vec![definition(1, &rust("a/build()."))]),
                ("src/b.rs", vec![definition(1, &rust("b/build()."))]),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(
            (
                stats.documents_used,
                stats.stale_documents,
                stats.symbols_mapped,
                stats.conflicts
            ),
            (4, 0, 4, 0),
            "{stats:?}"
        );
        let lib = &extractions[0];
        let total = node_at(lib, "total()", 5);
        let shape_area = node_at(&extractions[1], "area()", 4);
        let canvas_area = node_at(&extractions[1], "area()", 12);
        let (a_build, b_build) = (
            node_at(&extractions[2], "build()", 1),
            node_at(&extractions[3], "build()", 1),
        );
        let bound_to = |line: u32, target: &str| {
            calls_from(lib, &total, line)
                .iter()
                .any(|(edge_target, confidence, score)| {
                    edge_target == target && confidence == "RESOLVED" && *score == Some(BOUND_SCORE)
                })
        };

        // Same-named methods reach their own impl.
        assert!(bound_to(8, &shape_area));
        assert!(bound_to(9, &canvas_area));
        // Two definitions share the name `build`: the in-repo resolver
        // cannot pick one, the index does.
        assert!(bound_to(10, &a_build));
        let last = calls_from(lib, &total, 10);
        assert!(
            !last.iter().any(|(target, _, _)| target == &b_build),
            "{last:?}"
        );
        assert_eq!(stats.calls_bound, 3, "{stats:?}");
    }

    #[test]
    fn finds_a_chained_callee_below_the_stamped_line() {
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod shapes;\n\nfn total() -> u32 {\n    let shape = unknown_shape();\n    shape\n        .area()\n        .saturating_add(1)\n}\n",
            ),
            ("src/shapes.rs", SHAPES),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![
                        // Both calls are stamped on line 5, where the chain starts.
                        reference(6, &rust("shapes/Shape#area().")),
                        reference(7, &rust("core/impl#[u32]saturating_add().")),
                    ],
                ),
                ("src/shapes.rs", shapes_document()),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(stats.calls_bound, 1, "{stats:?}");
        let lib = &extractions[0];
        let total = node_at(lib, "total()", 3);
        let shape_area = node_at(&extractions[1], "area()", 4);
        let chain = calls_from(lib, &total, 5);
        assert!(
            chain
                .iter()
                .any(|(target, _, score)| target == &shape_area && *score == Some(BOUND_SCORE)),
            "{chain:?}"
        );
        // A call into another crate has no definition here to bind to.
        assert!(
            chain
                .iter()
                .filter(|(target, _, _)| target.ends_with("saturating_add"))
                .all(|(_, confidence, _)| confidence == "INFERRED"),
            "{chain:?}"
        );
    }

    #[test]
    fn leaves_same_named_calls_on_one_line_alone_when_they_differ() {
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod shapes;\n\nfn pick() -> u32 {\n    let shape = unknown_shape();\n    let canvas = unknown_canvas();\n    shape.area() + canvas.area()\n}\n\nfn twice() -> u32 {\n    let shape = unknown_shape();\n    shape.area() + shape.area()\n}\n",
            ),
            ("src/shapes.rs", SHAPES),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![
                        reference(6, &rust("shapes/Shape#area().")),
                        reference(6, &rust("shapes/Canvas#area().")),
                        reference(11, &rust("shapes/Shape#area().")),
                        reference(11, &rust("shapes/Shape#area().")),
                    ],
                ),
                ("src/shapes.rs", shapes_document()),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        let lib = &extractions[0];
        let differing = calls_from(lib, &node_at(lib, "pick()", 3), 6);
        assert_eq!(differing.len(), 2, "{differing:?}");
        assert!(
            differing.iter().all(|(target, confidence, _)| target.ends_with("area") && confidence == "INFERRED"),
            "{differing:?}"
        );
        // Two calls that share a name and a definition both bind to it.
        let agreeing = calls_from(lib, &node_at(lib, "twice()", 9), 11);
        let shape_area = node_at(&extractions[1], "area()", 4);
        assert!(!agreeing.is_empty());
        assert!(
            agreeing
                .iter()
                .all(|(target, confidence, score)| target == &shape_area
                    && confidence == "RESOLVED"
                    && *score == Some(BOUND_SCORE)),
            "{agreeing:?}"
        );
        assert_eq!(stats.calls_bound, agreeing.len(), "{stats:?}");
    }

    #[test]
    fn skips_a_stale_document_and_the_definitions_of_one() {
        let files: &[(&str, &str)] = &[
            (
                "src/lib.rs",
                "mod shapes;\n\nfn total() -> u32 {\n    let shape = unknown_shape();\n    shape.area()\n}\n",
            ),
            ("src/shapes.rs", SHAPES),
        ];
        let index = |root: &Path| {
            built_index(
                root,
                vec![
                    (
                        "src/lib.rs",
                        vec![reference(5, &rust("shapes/Shape#area()."))],
                    ),
                    ("src/shapes.rs", shapes_document()),
                ],
            )
        };

        // The caller changed after indexing: its edges keep the heuristic result.
        let (dir, mut extractions) = project(files);
        let stats = bind(&index(dir.path()), &mut extractions, &changed("lib.rs"));
        assert_eq!((stats.documents_used, stats.stale_documents), (1, 1));
        assert_eq!(
            stats.symbols_mapped, 2,
            "the definition file is still fresh"
        );
        assert_eq!(stats.calls_bound, 0);
        let lib = &extractions[0];
        assert!(calls_from(lib, &node_at(lib, "total()", 3), 5)
            .iter()
            .all(|(_, confidence, _)| confidence == "INFERRED"));

        // The definition changed after indexing: its symbol leaves the map.
        let (dir, mut extractions) = project(files);
        let stats = bind(&index(dir.path()), &mut extractions, &changed("shapes.rs"));
        assert_eq!((stats.documents_used, stats.stale_documents), (1, 1));
        assert_eq!((stats.symbols_mapped, stats.calls_bound), (0, 0));
    }

    #[test]
    fn the_index_wins_over_a_wrong_heuristic_binding() {
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod config;
mod other;

fn load() -> u32 {
    let value = make();
    let size = other::size();
    value + size
}

fn make() -> u32 {
    0
}
",
            ),
            (
                "src/config.rs",
                "pub struct Config;
impl Config {
    pub fn make() -> u32 {
        1
    }
}
",
            ),
            (
                "src/other.rs",
                "pub struct Other;
impl Other {
    pub fn size() -> u32 {
        2
    }
}
",
            ),
        ]);
        let wrong = node_at(&extractions[1], "make()", 3);
        let size = node_at(&extractions[2], "size()", 3);
        let lib = &mut extractions[0];
        let load = node_at(lib, "load()", 4);
        let right = node_at(lib, "make()", 10);
        // What an in-repo resolver leaves behind: one edge bound to the
        // wrong `make`, one bound right.
        for (line, name, target) in [(5, "make", &wrong), (6, "size", &size)] {
            let edge = lib
                .edges
                .iter_mut()
                .find(|edge| {
                    edge.relation == "calls"
                        && edge.source == load
                        && edge.source_line == Some(line)
                        && callee(edge) == name
                })
                .unwrap_or_else(|| panic!("no call to {name} on line {line}"));
            edge.target = target.clone();
            edge.confidence = "RESOLVED".into();
            edge.confidence_score = Some(0.85);
        }
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![
                        reference(5, &rust("lib/make().")),
                        reference(6, &rust("other/Other#size().")),
                        definition(10, &rust("lib/make().")),
                    ],
                ),
                (
                    "src/config.rs",
                    vec![definition(3, &rust("config/Config#make()."))],
                ),
                (
                    "src/other.rs",
                    vec![definition(3, &rust("other/Other#size()."))],
                ),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(stats.conflicts, 1, "{stats:?}");
        assert_eq!(
            stats.confirmed, 1,
            "the heuristic edge the index agrees with: {stats:?}"
        );
        let lib = &extractions[0];
        // The edge from line 5 now names the `make` the index names.
        let value = calls_from(lib, &load, 5);
        assert_eq!(value.len(), 1, "{value:?}");
        assert_eq!(
            (value[0].0.as_str(), value[0].2),
            (right.as_str(), Some(BOUND_SCORE))
        );
        // An agreeing heuristic edge keeps its own score.
        let size_edges = calls_from(lib, &load, 6);
        assert_eq!(size_edges.len(), 1, "{size_edges:?}");
        assert_eq!(
            (size_edges[0].0.as_str(), size_edges[0].2),
            (size.as_str(), Some(0.85))
        );
    }

    #[test]
    fn binding_twice_changes_nothing_more() {
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod shapes;\n\nfn total() -> u32 {\n    let shape = unknown_shape();\n    shape.area()\n}\n",
            ),
            ("src/shapes.rs", SHAPES),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![reference(5, &rust("shapes/Shape#area()."))],
                ),
                ("src/shapes.rs", shapes_document()),
            ],
        );
        let first = bind(&index, &mut extractions, &disk_hashes());
        let snapshot: Vec<_> = extractions[0]
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.target.clone(),
                    edge.confidence.clone(),
                    edge.confidence_score,
                )
            })
            .collect();
        let second = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(first.calls_bound, 1);
        assert_eq!(
            second,
            BindStats {
                documents_used: 2,
                symbols_mapped: 2,
                ..BindStats::default()
            }
        );
        let after: Vec<_> = extractions[0]
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.target.clone(),
                    edge.confidence.clone(),
                    edge.confidence_score,
                )
            })
            .collect();
        assert_eq!(snapshot, after);
    }

    #[test]
    fn typescript_method_call_and_imported_call_reach_their_definitions() {
        let (dir, mut extractions) = project(&[
            (
                "src/app.ts",
                "import { Widget, render } from './widget';\n\nexport function main(widget: Widget): string {\n    const label = widget.render();\n    return render(label);\n}\n",
            ),
            (
                "src/widget.ts",
                "export class Widget {\n    render(): string {\n        return 'widget';\n    }\n}\n\nexport function render(label: string): string {\n    return label;\n}\n",
            ),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/app.ts",
                    vec![
                        reference(4, &typescript("src/`widget.ts`/Widget#render().")),
                        reference(5, &typescript("src/`widget.ts`/render().")),
                    ],
                ),
                (
                    "src/widget.ts",
                    vec![
                        definition(1, &typescript("src/`widget.ts`/Widget#")),
                        definition(2, &typescript("src/`widget.ts`/Widget#render().")),
                        definition(7, &typescript("src/`widget.ts`/render().")),
                    ],
                ),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(
            stats.symbols_mapped, 3,
            "class, method, function: {stats:?}"
        );
        assert_eq!((stats.conflicts, stats.calls_bound), (0, 2), "{stats:?}");
        let app = &extractions[0];
        let widget = &extractions[1];
        let main = node_at(app, "main()", 3);
        let method = node_at(widget, "render()", 2);
        let function = node_at(widget, "render()", 7);
        // A method named like the module's own function: each call reaches
        // the one it names.
        let label = calls_from(app, &main, 4);
        assert!(
            label
                .iter()
                .any(|(target, _, score)| target == &method && *score == Some(BOUND_SCORE)),
            "{label:?}"
        );
        let returned = calls_from(app, &main, 5);
        assert!(
            returned
                .iter()
                .any(|(target, _, score)| target == &function && *score == Some(BOUND_SCORE)),
            "{returned:?}"
        );
    }

    #[test]
    fn a_macro_generated_definition_gets_a_node_when_a_call_binds_to_it() {
        // The call site is in the AST, the definition is not: the compiler
        // generated it from a macro body. The index names it, so the call has
        // a definition to bind to — the node is synthesized once.
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod generated;\n\nfn run() -> u32 {\n    let widget = make_widget();\n    widget.measure()\n}\n",
            ),
            (
                "src/generated.rs",
                "macro_rules! impl_widget {\n    () => {\n        impl Widget {\n            pub fn measure(&self) -> u32 { 1 }\n        }\n    };\n}\n\npub struct Widget;\nimpl_widget!();\n",
            ),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                (
                    "src/lib.rs",
                    vec![reference(5, &rust("generated/Widget#measure()."))],
                ),
                (
                    "src/generated.rs",
                    vec![definition(4, &rust("generated/Widget#measure()."))],
                ),
            ],
        );
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(stats.definitions_synthesized, 1, "{stats:?}");
        assert_eq!(stats.calls_bound, 1, "{stats:?}");
        assert_eq!(
            stats.symbols_mapped, 0,
            "the AST had no node to map: {stats:?}"
        );

        let lib = &extractions[0];
        let run = node_at(lib, "run()", 3);
        let measure = calls_from(lib, &run, 5);
        assert_eq!(measure.len(), 1, "{measure:?}");
        let (target, confidence, score) = &measure[0];
        assert!(target.starts_with("macrogen_"), "{target}");
        assert_eq!(
            (confidence.as_str(), *score),
            ("RESOLVED", Some(BOUND_SCORE))
        );

        // The node lives in the definition's file, anchored by `contains`.
        let generated = &extractions[1];
        let node = generated
            .nodes
            .iter()
            .find(|node| &node.id == target)
            .unwrap_or_else(|| panic!("no synthesized node {target}"));
        assert_eq!(
            (node.label.as_str(), node.node_type.as_str()),
            ("measure()", "function")
        );
        assert_eq!(node.source_line, Some(4));
        assert!(generated.edges.iter().any(|edge| {
            edge.relation == "contains" && &edge.target == target && edge.confidence == "EXTRACTED"
        }));

        // A second pass finds the node it made and adds nothing.
        let snapshot = generated.nodes.len();
        let again = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(again.definitions_synthesized, 0, "{again:?}");
        assert_eq!(extractions[1].nodes.len(), snapshot);
    }

    #[test]
    fn a_type_reference_binds_to_the_type_its_index_names() {
        // A signature names a type; the extractor records that as a `uses`
        // edge. Two files define `Shape`, so the name alone cannot pick one;
        // the edge is left as the extractor wrote it and the index says which
        // type the reference is.
        let (dir, mut extractions) = project(&[
            (
                "src/lib.rs",
                "mod a;\nmod b;\n\nfn area(shape: &Shape) -> u32 {\n    0\n}\n",
            ),
            ("src/a.rs", "pub struct Shape;\n"),
            ("src/b.rs", "pub struct Shape;\n"),
        ]);
        let index = built_index(
            dir.path(),
            vec![
                ("src/lib.rs", vec![reference(4, &rust("a/Shape#"))]),
                ("src/a.rs", vec![definition(1, &rust("a/Shape#"))]),
            ],
        );
        let area = node_at(&extractions[0], "area()", 4);
        let stats = bind(&index, &mut extractions, &disk_hashes());
        assert_eq!(stats.uses_bound, 1, "{stats:?}");
        assert_eq!(stats.calls_bound, 0, "{stats:?}");
        let lib = &extractions[0];
        let shape = node_at(&extractions[1], "Shape", 1);
        let uses: Vec<_> = lib
            .edges
            .iter()
            .filter(|edge| edge.relation == "uses" && edge.source == area)
            .collect();
        assert!(
            uses.iter().any(|edge| edge.target == shape
                && edge.confidence == "RESOLVED"
                && edge.confidence_score == Some(BOUND_SCORE)),
            "{uses:?}"
        );
    }
}
