use std::collections::{HashMap, HashSet};

use petgraph::graph::NodeIndex;
use petgraph::visit::EdgeRef;
use petgraph::Direction;
use rusqlite::Connection;

/// How many near-miss labels to suggest when a query matches nothing.
const SUGGESTION_COUNT: usize = 3;

// Domain modules split out of lib.rs: each owns one cohesive stage of the
// query pipeline. The public API surface below is unchanged.
mod render;
mod result;
mod scoring;
mod source;
pub use source::{expand, View};
mod store;
pub use result::{AmbiguousSeed, QueryEdge, QueryNode, QueryResponse, SeedCandidate};
pub use store::published_manifest;

pub(crate) use render::*;
#[allow(unused_imports)]
pub use render::{budgeted_page, count_response_tokens};
pub(crate) use scoring::*;
pub(crate) use store::*;
#[derive(Debug)]
struct NodeData {
    id: String,
    label: String,
    file_type: String,
    source_file: String,
    source_line: Option<i64>,
    community: Option<i64>,
    docstring: Option<String>,
    signature: Option<String>,
}

#[derive(Debug)]
struct EdgeData {
    relation: String,
    confidence: String,
    confidence_score: Option<f64>,
    source_file: String,
    source_line: Option<i64>,
}

impl EdgeData {
    fn meets_detail(&self, min_strength: f64) -> bool {
        if min_strength >= 0.9 {
            matches!(
                self.confidence.to_ascii_uppercase().as_str(),
                "EXTRACTED" | "DECLARED"
            )
        } else {
            self.strength() >= min_strength
        }
    }

    /// Effective strength of this edge: the stored numeric score when
    /// present, otherwise a rank derived from the confidence label.
    fn strength(&self) -> f64 {
        self.confidence_score
            .unwrap_or_else(|| confidence_rank(&self.confidence))
    }
}

/// Nodes whose strongest touching edge falls below this floor are weakly
/// reached (only via low-confidence SEMANTIC links) and sort after all
/// strongly-reached nodes in query output. Label ranks for structural
/// edges start at 0.7 (INFERRED), so plain graphs never produce weak nodes.
const SEMANTIC_WEAK_FLOOR: f64 = 0.65;

/// Minimum rescaled embedding score for the semantic-only seed reservation:
/// the measured slot floor from `astria_core::calibration` (raw cosine 0.52
/// on the shipped model) — strong enough that the candidate is genuinely
/// about the question, not a distant neighbor.
const SEMANTIC_SEED_FLOOR: f64 =
    astria_core::calibration::SEMANTIC_CALIBRATION.seed_slot_score_floor();

/// Rendered text, node count, edge count, and pagination cursor.
pub type QueryOutput = (String, usize, usize, Option<usize>);

/// Traversal query. `min_strength` is the fidelity tier (0.0 = all facts;
/// 0.9 = EXTRACTED/DECLARED only); `cursor` continues a previously
/// truncated node list. Returns (text, nodes, edges, next_cursor) —
/// `next_cursor` is Some when more ranked nodes remain.
#[allow(clippy::too_many_arguments)]
pub fn query_graph(
    db: &Connection,
    db_path: &str,
    question: &str,
    mode: &str,
    depth: usize,
    budget: i64,
    directed: bool,
    min_strength: f64,
    cursor: usize,
    prefer_files: bool,
) -> astria_core::Result<(String, usize, usize, Option<usize>)> {
    query_graph_with_metadata(
        db,
        db_path,
        question,
        mode,
        depth,
        budget,
        directed,
        min_strength,
        cursor,
        prefer_files,
        &[],
    )
    .map(QueryResponse::into_output)
}

/// Query output and build timestamp read from the same SQLite generation.
/// `seeds` names explicit entry points (node id, label, or source path):
/// the traversal starts from them instead of keyword ranking, unresolved
/// seeds are reported in the response, and all-unresolved seeds return an
/// explicit miss rather than silently falling back to keyword seeds.
#[allow(clippy::too_many_arguments)]
pub fn query_graph_with_metadata(
    db: &Connection,
    db_path: &str,
    question: &str,
    mode: &str,
    depth: usize,
    budget: i64,
    directed: bool,
    min_strength: f64,
    cursor: usize,
    prefer_files: bool,
    seeds: &[String],
) -> astria_core::Result<QueryResponse> {
    validate_query(question, mode, depth, budget)?;
    let started = std::time::Instant::now();
    let transaction = read_snapshot(db)?;
    let loaded = load_graph(db, db_path)?;
    let graph_built_at = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'graph_published_at'",
            [],
            |row| row.get::<_, String>(0),
        )
        .ok();
    let generation = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'graph_generation'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok();
    // Only project databases have one local source manifest. Global/merged
    // graphs do not describe the directory two levels above their database.
    let local_database = std::path::Path::new(db_path)
        .file_name()
        .is_some_and(|n| n == "db.sqlite")
        && std::path::Path::new(db_path)
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == ".astria");
    let freshness = loaded
        .root
        .as_deref()
        .filter(|_| local_database)
        .map(|root| {
            astria_detect::freshness::inspect_with_manifest(
                db,
                std::path::Path::new(root),
                false,
                Some(&loaded.manifest),
            )
        });
    let snapshot_estimated_bytes = loaded.estimated_bytes();
    // Only use an already cached model: queries never initiate a download.
    #[cfg(feature = "embed")]
    let semantic = if !semantic_seeds_disabled()
        && astria_embed::has_embeddings(db)
        && astria_embed::model_cached()
    {
        match astria_embed::load_embedder() {
            Ok(mut model) => astria_embed::semantic_scores(db, &mut model, question)
                .unwrap_or_else(|e| {
                    // Silent empty seeds made --embed look like a no-op; a
                    // query-side failure must be visible.
                    eprintln!("warning: embedding seeds unavailable: {e}");
                    Vec::new()
                }),
            Err(e) => {
                eprintln!("warning: embedding model unavailable: {e}");
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    #[cfg(not(feature = "embed"))]
    let semantic: Vec<(String, f64)> = Vec::new();
    if let Some(transaction) = transaction {
        transaction.commit()?;
    }
    query_graph_loaded(
        db,
        loaded,
        question,
        mode,
        depth,
        budget,
        directed,
        min_strength,
        cursor,
        &semantic,
        prefer_files,
        graph_built_at.as_deref(),
        freshness.as_ref(),
        seeds,
    )
    .map(|mut result| {
        result.graph_built_at = graph_built_at;
        result.graph_generation = generation;
        result.freshness = freshness;
        result.rendered_tokens = count_response_tokens(&result.text);
        result.elapsed_milliseconds = started.elapsed().as_millis() as u64;
        result.snapshot_estimated_bytes = snapshot_estimated_bytes;
        result
    })
}

pub fn validate_query(
    question: &str,
    mode: &str,
    depth: usize,
    budget: i64,
) -> astria_core::Result<()> {
    if question.trim().is_empty() || question.len() > 16_384 {
        return Err(astria_core::AstriaError::Graph(
            "question must contain 1..16384 bytes of non-empty text".into(),
        ));
    }
    if !matches!(mode, "bfs" | "dfs") || depth > 32 || !(1..=100_000).contains(&budget) {
        return Err(astria_core::AstriaError::Graph(
            "mode must be bfs/dfs, depth 0..32, and budget 1..100000".into(),
        ));
    }
    Ok(())
}

/// Rescale a raw query→node cosine into the seed-score scale via the
/// measured calibration: the noise floor scores 0, a strong match reaches
/// the cap (just under an exact label match, so token evidence always
/// outranks pure embedding recall), mid-range matches land near the
/// path/docstring layer. The anchors are model-specific — see
/// `astria_core::calibration`.
fn semantic_seed_score(cosine: f64) -> f64 {
    astria_core::calibration::SEMANTIC_CALIBRATION.seed_score(cosine)
}

/// `ASTRIA_EMBED=off|0|false|no` stops queries from auto-merging embedding
/// seeds. Build-side `--embed` still computes vectors; this only turns off
/// consuming them, so structural behavior can be measured or enforced on a
/// graph that carries vectors.
#[cfg_attr(not(feature = "embed"), allow(dead_code))]
fn semantic_seeds_disabled() -> bool {
    semantic_seeds_disabled_value(std::env::var("ASTRIA_EMBED").ok().as_deref())
}

#[cfg_attr(not(feature = "embed"), allow(dead_code))]
fn semantic_seeds_disabled_value(value: Option<&str>) -> bool {
    match value {
        Some(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        ),
        None => false,
    }
}

/// `ASTRIA_QUERY_SEED_FLOOR=off|0|false|no` disables the no-confident-match
/// guard so a traversal always runs, however weak the seed evidence — the
/// historical behavior, kept reachable for measurement and IR-style recall.
fn seed_floor_enabled() -> bool {
    seed_floor_enabled_value(std::env::var("ASTRIA_QUERY_SEED_FLOOR").ok().as_deref())
}

fn seed_floor_enabled_value(value: Option<&str>) -> bool {
    !semantic_seeds_disabled_value(value)
}

/// `query_graph` plus semantic seed candidates: `(node_id, cosine)` pairs
/// from an embedding model. Semantic matches merge with token scoring by
/// taking each node's best score, so a purely semantic match still seeds
/// the traversal — how "auth flow" finds `SessionMiddleware` with zero
/// string overlap — while exact label matches keep outranking it.
#[allow(clippy::too_many_arguments)]
pub fn query_graph_with_semantic(
    db: &Connection,
    db_path: &str,
    question: &str,
    mode: &str,
    depth: usize,
    budget: i64,
    directed: bool,
    min_strength: f64,
    cursor: usize,
    semantic: &[(String, f64)],
    prefer_files: bool,
) -> astria_core::Result<(String, usize, usize, Option<usize>)> {
    validate_query(question, mode, depth, budget)?;
    let loaded = load_graph_snapshot(db, db_path)?;
    query_graph_loaded(
        db,
        loaded,
        question,
        mode,
        depth,
        budget,
        directed,
        min_strength,
        cursor,
        semantic,
        prefer_files,
        None,
        None,
        &[],
    )
    .map(QueryResponse::into_output)
}

#[allow(clippy::too_many_arguments)]
fn query_graph_loaded(
    db: &Connection,
    loaded: std::sync::Arc<LoadedGraph>,
    question: &str,
    mode: &str,
    depth: usize,
    budget: i64,
    directed: bool,
    min_strength: f64,
    cursor: usize,
    semantic: &[(String, f64)],
    prefer_files: bool,
    graph_built_at: Option<&str>,
    freshness: Option<&astria_detect::freshness::GraphFreshness>,
    seeds: &[String],
) -> astria_core::Result<QueryResponse> {
    if loaded.graph.node_count() == 0 {
        let (text, _) = render_page("", &["No nodes in graph.\n".into()], 0, budget)?;
        return Ok(QueryResponse {
            text,
            unresolved_seeds: seeds.iter().map(|s| s.trim().to_string()).collect(),
            ..Default::default()
        });
    }

    // Explicit seeds: when the caller names symbols, the traversal starts
    // from those nodes directly — keyword ranking neither selects nor
    // filters the entry points, and the seed-confidence floor below does
    // not apply (its whole job is suppressing incidental keyword matches).
    // Unresolved seeds are reported; if none resolve, that is an explicit
    // miss, never a silent switch back to keyword seeds.
    let has_explicit_seeds = seeds.iter().any(|s| !s.trim().is_empty());
    let mut unresolved_seeds: Vec<String> = Vec::new();
    let mut ambiguous_seeds = Vec::new();
    let mut explicit_seed_nodes: Vec<NodeIndex> = Vec::new();
    if has_explicit_seeds {
        for seed in seeds {
            let seed = seed.trim();
            if seed.is_empty() {
                continue;
            }
            match resolve_explicit_seed(db, &loaded, seed)? {
                SeedResolution::Unique(idx) => {
                    if !explicit_seed_nodes.contains(&idx) {
                        explicit_seed_nodes.push(idx);
                    }
                }
                SeedResolution::Missing => unresolved_seeds.push(seed.to_string()),
                SeedResolution::Ambiguous(candidates) => ambiguous_seeds.push(AmbiguousSeed {
                    seed: seed.to_string(),
                    candidates,
                }),
            }
        }
        if explicit_seed_nodes.is_empty() {
            let suggestions =
                nearest_labels(&loaded, &unresolved_seeds.join(" "), SUGGESTION_COUNT);
            let mut msg = format!(
                "No uniquely matching nodes for {} supplied seeds. No keyword fallback was applied.",
                seeds.len()
            );
            if !unresolved_seeds.is_empty() {
                msg.push_str(&unresolved_text(&unresolved_seeds, budget));
            }
            if !suggestions.is_empty() {
                msg.push_str(&format!(" Did you mean: {}?", suggestions.join(", ")));
            }
            msg.push_str(&ambiguity_text(&ambiguous_seeds, budget));
            let (text, _) = render_page("", &[format!("{msg}\n")], 0, budget)?;
            return Ok(QueryResponse {
                text,
                unresolved_seeds,
                ambiguous_seeds,
                ..Default::default()
            });
        }
    }

    let ranking = std::time::Instant::now();
    let terms = source::query_terms(question);
    let scored_nodes = score_nodes(&loaded, &terms);
    let mut scored = scored_nodes.ranked;
    // Opt-in hard floor for SEMANTIC edges; 0.0 keeps every edge (the
    // historical behavior). Read per query so agents can retune without
    // a restart.
    let semantic_floor = std::env::var("ASTRIA_QUERY_MIN_SEMANTIC_CONFIDENCE")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);

    // Merge semantic candidates: max(token score, rescaled cosine) per node.
    // Token evidence is snapshotted first so semantic-only candidates (nodes
    // the embeddings surface but no query term touches) stay identifiable —
    // they qualify for the seed reservation below.
    //
    // Description-shaped questions — the ones whose identifying (salient)
    // terms have no lexical evidence anywhere, like "auth flow" against a
    // graph that never uses those words — are where embeddings are the
    // whole point, and there a strong calibrated cosine ranks like a label
    // match instead of capping below every partial token match. When the
    // graph does answer the question's vocabulary, the tie-breaking cap
    // stands: token evidence always outranks pure embedding recall.
    let description_shaped = scored_nodes.max_salient_hits == 0;
    let token_scores: std::collections::HashMap<NodeIndex, f64> = if semantic.is_empty() {
        std::collections::HashMap::new()
    } else {
        scored.iter().map(|(s, i)| (*i, *s)).collect()
    };
    if !semantic.is_empty() {
        let mut by_index: std::collections::HashMap<NodeIndex, f64> =
            scored.iter().map(|(s, i)| (*i, *s)).collect();
        for (node_id, cosine) in semantic {
            if let Some(&idx) = loaded.id_to_idx.get(node_id) {
                let rescaled = if description_shaped {
                    astria_core::calibration::SEMANTIC_CALIBRATION.description_seed_score(*cosine)
                } else {
                    semantic_seed_score(*cosine)
                };
                let entry = by_index.entry(idx).or_insert(0.0);
                *entry = (*entry).max(rescaled);
            }
        }
        scored = by_index.into_iter().map(|(i, s)| (s, i)).collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| loaded.graph[a.1].label.cmp(&loaded.graph[b.1].label))
                .then_with(|| loaded.graph[a.1].id.cmp(&loaded.graph[b.1].id))
        });
    }

    let body_hits = if has_explicit_seeds || scored_nodes.entry_intent {
        HashMap::new()
    } else {
        source::rerank(&loaded, question, &terms, &mut scored, freshness)
    };
    if scored.is_empty() && explicit_seed_nodes.is_empty() {
        let suggestions = nearest_labels(&loaded, question, SUGGESTION_COUNT);
        let msg = if suggestions.is_empty() {
            "No matching nodes found.".to_string()
        } else {
            format!(
                "No matching nodes found. Did you mean: {}?",
                suggestions.join(", ")
            )
        };
        let (text, _) = render_page("", &[format!("{msg}\n")], 0, budget)?;
        return Ok(QueryResponse {
            text,
            ..Default::default()
        });
    }

    // Seed-confidence floor: when no node in the graph matches any of the
    // query's salient (highest-IDF, answer-identifying) terms AND no node
    // matched even half of the effective terms, every hit is an incidental
    // word match — "OAuth handled" seeding handle_message() off the stem
    // "handl", or a payroll question seeding index.module.css on "module" —
    // and a full-budget traversal from it is authoritative noise. Return an
    // explicit miss naming the missing vocabulary instead. The half-of-terms
    // bar is what separates a weak-but-on-topic match (SessionManager on
    // "session handling") from an incidental one (one common word of five):
    // a single ubiquitous term fully covering one label is real evidence,
    // but it does not identify an answer. Entry-intent queries are exempt —
    // their terms match nothing by design and the import DAG answers them.
    // A qualifying semantic-only candidate overrides the floor: conceptual
    // questions with zero vocabulary overlap are exactly what embeddings
    // are for. Docs-majority corpora (transcripts, QA datasets) run on weak
    // lexical matches by design, so the floor applies to code-majority
    // graphs only. ASTRIA_QUERY_SEED_FLOOR=off restores the historical
    // always-traverse behavior.
    let docs_majority = matches!(corpus_mode(&loaded), CorpusMode::DocsMajority);
    // Kept for the corpus-mode disclosure header below (pin vs auto).
    let corpus_pin = corpus_mode_pin();
    let semantic_qualifies = semantic
        .iter()
        .any(|(_, cosine)| semantic_seed_score(*cosine) >= SEMANTIC_SEED_FLOOR);
    if seed_floor_enabled()
        && explicit_seed_nodes.is_empty()
        && body_hits.is_empty()
        && !semantic_qualifies
        && !docs_majority
        && !scored_nodes.entry_intent
        && !scored_nodes.salient_terms.is_empty()
        && scored_nodes.max_salient_hits == 0
        && scored_nodes.max_matched_terms * 2 < scored_nodes.effective_count
    {
        let suggestions = nearest_labels(&loaded, question, SUGGESTION_COUNT);
        let missing = scored_nodes
            .missing_terms
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let mut msg = format!(
            "No confident match: none of the question's key terms ({missing}) appear in the graph's labels, docstrings, or ids, so every candidate is an incidental word match. Try a symbol name, a file path, or vocabulary the code itself uses."
        );
        if !suggestions.is_empty() {
            msg.push_str(&format!(" Did you mean: {}?", suggestions.join(", ")));
        }
        let (text, _) = render_page("", &[format!("{msg}\n")], 0, budget)?;
        return Ok(QueryResponse {
            text,
            ..Default::default()
        });
    }

    // Seed quota: at most 2 of 5 seeds may be documentation-type nodes.
    // Doc headings keyword-match almost as strongly as code, and when they
    // dominate the seed set the traversal starts in prose and never reaches
    // the implementing crate file. Code/pattern/package seeds are unbounded.
    // Explicit seeds skip this machinery altogether: the caller already
    // chose the entry points, so quotas and reservations would only
    // second-guess them.
    let seed_nodes: Vec<NodeIndex> = if !explicit_seed_nodes.is_empty() {
        explicit_seed_nodes
    } else {
        let mut seed_nodes: Vec<NodeIndex> = Vec::new();
        // Reserve one candidate per explicitly named identifier or scope when a
        // full match exists. Weak partial words cannot claim coverage.
        for term in &terms {
            if !is_explicit_identifier(term) || term.len() <= 2 {
                continue;
            }
            if let Some(&(_, idx)) = scored.iter().find(|(_, idx)| {
                let node = &loaded.graph[*idx];
                if node.source_file.is_empty()
                    || matches!(node.file_type.as_str(), "stub" | "reference")
                {
                    return false;
                }
                definition_identifier_match(term, &node.id, &node.label, &node.source_file)
                    || path_discriminator_match(term, &node.source_file)
            }) {
                if !seed_nodes.contains(&idx) {
                    seed_nodes.push(idx);
                }
            }
        }
        let seed_limit = 5.max(seed_nodes.len());
        // Doc-seed quota: on code corpora two prose seeds already outrank
        // silence, and more would crowd code out of the seed set. On
        // docs-majority graphs (transcript corpora, docs sites with no code)
        // the quota would leave the traversal nearly seedless — there is no
        // code to protect, so the quota opens up to the full seed limit.
        let doc_seed_quota = if docs_majority { seed_limit } else { 2 };
        let mut doc_seeds = seed_nodes
            .iter()
            .filter(|&&idx| is_doc_seed_type(&loaded.graph[idx].file_type))
            .count();
        for &(_, idx) in scored.iter() {
            if seed_nodes.len() == seed_limit {
                break;
            }
            if seed_nodes.contains(&idx) {
                continue;
            }
            if loaded.graph[idx].source_file.is_empty()
                || matches!(loaded.graph[idx].file_type.as_str(), "stub" | "reference")
            {
                continue;
            }
            if is_doc_seed_type(&loaded.graph[idx].file_type) {
                if doc_seeds >= doc_seed_quota && !wants_docs(&terms) {
                    continue;
                }
                doc_seeds += 1;
            }
            seed_nodes.push(idx);
        }
        // Semantic-only reservation: embedding recall must be able to start the
        // traversal when the question shares no vocabulary with the answer —
        // its advertised purpose ("conceptual questions with zero string
        // overlap still find their symbols"). Such a node's rescaled cosine
        // (~0-0.67) never outranks token matches (2+), so without this slot
        // --embed is inert exactly where it matters. One slot for the best
        // qualifying node: embedding evidence above the floor, zero token
        // evidence, not a stub.
        if !semantic.is_empty() && seed_limit >= 3 {
            let best = semantic
                .iter()
                .filter_map(|(node_id, cosine)| {
                    let &idx = loaded.id_to_idx.get(node_id)?;
                    if seed_nodes.contains(&idx)
                        || loaded.graph[idx].source_file.is_empty()
                        || matches!(loaded.graph[idx].file_type.as_str(), "stub" | "reference")
                    {
                        return None;
                    }
                    if token_scores.get(&idx).copied().unwrap_or(0.0) > 0.0 {
                        return None;
                    }
                    let score = semantic_seed_score(*cosine);
                    (score >= SEMANTIC_SEED_FLOOR).then_some((score, idx))
                })
                .max_by(|a, b| {
                    a.0.partial_cmp(&b.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.1.cmp(&a.1))
                });
            if let Some((_, idx)) = best {
                seed_nodes.push(idx);
            }
        }
        seed_nodes
    };
    if debug_scores_enabled() {
        let seeds: Vec<String> = seed_nodes
            .iter()
            .map(|&idx| truncate_label(&loaded.graph[idx].id))
            .collect();
        eprintln!("-- seeds ({}): {:?} --", seed_nodes.len(), seeds);
    }
    let (visited, edges_seen, distance) = if mode == "dfs" {
        dfs_subgraph(
            &loaded,
            &seed_nodes,
            depth,
            directed,
            min_strength,
            semantic_floor,
        )
    } else {
        bfs_subgraph(
            &loaded,
            &seed_nodes,
            depth,
            directed,
            min_strength,
            semantic_floor,
        )
    };

    // Weak-tier detection: a visited node whose strongest touching edge is
    // below the floor was reached only through low-confidence SEMANTIC
    // links (structural and inferred edges sit at 0.7+). Such nodes sort
    // after every strongly-reached node, so budget truncation drops
    // speculative links first — the judge's calibrated verdicts shaping
    // what survives the token budget.
    let mut reach_strength: HashMap<NodeIndex, f64> = HashMap::new();
    for &edge_id in &edges_seen {
        if let Some((s, t)) = loaded.graph.edge_endpoints(edge_id) {
            let st = loaded.graph[edge_id].strength();
            for n in [s, t] {
                let entry = reach_strength.entry(n).or_insert(0.0);
                if st > *entry {
                    *entry = st;
                }
            }
        }
    }

    let mut header = format!(
        "{} depth={depth}{} | {} nodes\n",
        mode.to_uppercase(),
        if directed { " directed" } else { "" },
        visited.len()
    );
    if let Some(timestamp) = graph_built_at {
        header.push_str(&format!("# graph built at {timestamp}\n"));
        // Source-freshness disclosure (distinct from the graph AGE above):
        // the manifest is the graph's source snapshot, and editors without
        // hooks let the working tree drift from it — an agent that does not
        // notice answers from the past. Indexing discovery and content hashes
        // detect added files, deletions, and timestamp-preserving edits.
        if let Some(freshness) = freshness {
            if let Some(warning) = &freshness.version_warning {
                header.push_str(&format!(
                    "# source freshness: {}. {warning}\n",
                    freshness.status
                ));
            } else if freshness.status != "fresh" {
                header.push_str(&format!("# source freshness: {} ({} added, {} modified, {} deleted; extraction outdated={}) — run `astria update .`\n", freshness.status, freshness.added, freshness.modified, freshness.deleted, freshness.extraction_outdated));
                if let Some(error) = &freshness.error {
                    header.push_str(&format!("# freshness unavailable: {error}\n"));
                }
            }
        }
    }
    // Corpus-mode disclosure: the ranking rules differ between modes, so a
    // mode other than auto-detected code-majority is stated in the header
    // instead of silently changing the answer's shape.
    if docs_majority || corpus_pin.is_some() {
        let mode_name = if docs_majority {
            "docs-majority"
        } else {
            "code-majority"
        };
        let pin_note = if corpus_pin.is_some() {
            ", pinned via ASTRIA_CORPUS_MODE"
        } else {
            ""
        };
        header.push_str(&format!(
            "# corpus: {mode_name} ({:.0}% prose{pin_note})\n",
            prose_share(&loaded) * 100.0
        ));
    }
    // Unresolved explicit seeds are disclosed in the rendered text too —
    // a JSON-reading agent gets the field, a text consumer must not miss
    // that part of their request was dropped.
    if !unresolved_seeds.is_empty() {
        header.push_str(&unresolved_text(&unresolved_seeds, budget));
    }
    header.push_str(&ambiguity_text(&ambiguous_seeds, budget));
    let relevance: HashMap<NodeIndex, f64> = scored.iter().map(|(s, i)| (*i, *s)).collect();
    // Degree without dispatch edges: interface-dispatch links are possible
    // implementations, not proven calls, and must not win ordering ties.
    let mut structural_degree: HashMap<NodeIndex, usize> = HashMap::new();
    for edge_id in &edges_seen {
        if let Some((s, t)) = loaded.graph.edge_endpoints(*edge_id) {
            if loaded.graph[*edge_id].relation != "dispatch" {
                *structural_degree.entry(s).or_insert(0) += 1;
                *structural_degree.entry(t).or_insert(0) += 1;
            }
        }
    }
    let ranking_milliseconds = ranking.elapsed().as_millis() as u64;
    let rendering = std::time::Instant::now();
    let mut response = subgraph_to_text(
        &loaded,
        &visited,
        &edges_seen,
        &relevance,
        &distance,
        &reach_strength,
        &structural_degree,
        prefer_files,
        budget,
        cursor,
        &header,
    )?;

    response.ranking_milliseconds = ranking_milliseconds;
    response.render_milliseconds = rendering.elapsed().as_millis() as u64;
    for n in &mut response.nodes {
        if let Some(line) = loaded.id_to_idx.get(&n.id).and_then(|i| body_hits.get(i)) {
            n.retrieval_reason = format!("source match L{line}");
            n.match_line = Some(*line);
        }
    }
    log_query(db, question, &response.text);
    record_query_pairs(db, &loaded, &seed_nodes, &visited, question);

    response.node_count = visited.len();
    response.edge_count = edges_seen.len();
    response.unresolved_seeds = unresolved_seeds;
    response.ambiguous_seeds = ambiguous_seeds;
    Ok(response)
}

enum SeedResolution {
    Unique(NodeIndex),
    Missing,
    Ambiguous(Vec<SeedCandidate>),
}

/// Exact IDs are decisive; labels, bare names, and source suffixes must
/// identify exactly one node. Ambiguous candidates are disclosed, never ranked.
fn resolve_explicit_seed(
    db: &Connection,
    loaded: &LoadedGraph,
    seed: &str,
) -> astria_core::Result<SeedResolution> {
    if let Some(&idx) = loaded.id_to_idx.get(seed) {
        return Ok(SeedResolution::Unique(idx));
    }
    let nodes = &loaded.graph;
    let mut matches: Vec<_> = nodes
        .node_indices()
        .filter(|&i| nodes[i].label == seed)
        .collect();
    if matches.is_empty() {
        let bare = bare_symbol_name(seed);
        matches = nodes
            .node_indices()
            .filter(|&i| bare_symbol_name(&nodes[i].label) == bare)
            .collect();
    }
    if matches.is_empty() {
        let normalized = seed.replace('\\', "/");
        let suffix = normalized.trim_start_matches('/');
        matches = nodes
            .node_indices()
            .filter(|&i| {
                let path = nodes[i].source_file.replace('\\', "/");
                !suffix.is_empty() && (path == suffix || path.ends_with(&format!("/{suffix}")))
            })
            .collect();
    }
    matches.sort_by(|&a, &b| nodes[a].id.cmp(&nodes[b].id));
    Ok(match matches.len() {
        0 => SeedResolution::Missing,
        1 => SeedResolution::Unique(matches[0]),
        _ => {
            let mut candidates = Vec::new();
            for idx in matches {
                let node = &nodes[idx];
                let repo =
                    db.query_row("SELECT repo FROM nodes WHERE id = ?1", [&node.id], |r| {
                        r.get(0)
                    })?;
                candidates.push(SeedCandidate {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    source_file: loaded.display_path(&node.source_file),
                    source_line: node.source_line,
                    repo,
                });
            }
            SeedResolution::Ambiguous(candidates)
        }
    })
}

/// Keep diagnostics small enough that ambiguity cannot crowd the query page
/// out of its budget. Every candidate remains in the structured response.
/// Keep ordinary miss diagnostics useful without allowing long seed lists to
/// exhaust the response budget. Complete names remain in unresolved_seeds.
fn unresolved_text(seeds: &[String], budget: i64) -> String {
    let limit = usize::try_from(budget)
        .unwrap_or(0)
        .saturating_div(8)
        .min(256);
    let mut text = String::from(" Unresolved seeds:");
    let mut shown = 0;
    for seed in seeds {
        let preview: String = seed.chars().take(80).collect();
        let next = format!("{text} {preview:?};");
        if count_response_tokens(&next) + 16 > limit {
            break;
        }
        text = next;
        shown += 1;
    }
    if shown < seeds.len() {
        text.push_str(&format!(
            " {} additional in structured unresolvedSeeds.",
            seeds.len() - shown
        ));
    }
    text
}

fn ambiguity_text(seeds: &[AmbiguousSeed], budget: i64) -> String {
    if seeds.is_empty() {
        return String::new();
    }
    let total: usize = seeds.iter().map(|s| s.candidates.len()).sum();
    let summary = format!(
        "\n# {} ambiguous seeds, {} candidates; supply an exact node id. Full candidates: --json / structured ambiguousSeeds.\n",
        seeds.len(), total
    );
    let limit = (budget.max(0) as usize / 4).min(512);
    let mut text = summary.clone();
    let mut shown = 0;
    'candidates: for item in seeds {
        for candidate in &item.candidates {
            let line = format!(
                "# seed={:?} candidate id={} label={:?} src={}:{} repo={}\n",
                item.seed,
                candidate.id,
                candidate.label,
                candidate.source_file,
                candidate
                    .source_line
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into()),
                candidate.repo.as_deref().unwrap_or("local")
            );
            let next = format!("{text}{line}");
            // Reserve space for the omission count as well as the summary.
            if count_response_tokens(&next) + 16 > limit {
                break 'candidates;
            }
            text = next;
            shown += 1;
        }
    }
    if shown < total {
        text.push_str(&format!(
            "# {} additional candidates in structured ambiguousSeeds.\n",
            total - shown
        ));
    }
    text
}

/// Strip the `.foo()` decoration used by method labels down to the bare
/// lowercase name, matching the stub-preference lookup's normalization.
fn bare_symbol_name(seed: &str) -> String {
    seed.trim_start_matches('.')
        .trim_end_matches("()")
        .to_lowercase()
}

mod callflow;
mod explain;
mod learned;
mod paths;
mod repo_map;

pub use callflow::callflow_mermaid;
pub use explain::{explain_filtered, explain_with_neighbors, EdgeInfoResult, ExplainResult};
pub use learned::normalize_question;
pub use learned::promote_learned_edges;
pub(crate) use learned::*;
pub use paths::find_shortest_path;
pub use repo_map::{repo_map, repo_map_with_header};

#[cfg(test)]
mod tests {
    use super::*;
    use astria_core::db::open_db_in_memory;

    #[test]
    fn doc_seeds_do_not_displace_code() {
        // Eight document nodes keyword-match the question; the seed quota
        // keeps the code symbol present without hiding visited records.
        let db = open_db_in_memory().unwrap();
        let mut inserts = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('sym', 'validation()', 'code', 'src/v.rs')",
        );
        for i in 0..8 {
            inserts.push_str(&format!(
                ", ('d{i}', 'validation notes {i}', 'document', 'docs/n{i}.md')"
            ));
        }
        inserts.push(';');
        inserts.push_str(
            "INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('sym', 'd0', 'references', 'EXTRACTED', 'src/v.rs');",
        );
        db.execute_batch(&inserts).unwrap();

        let (text, _, _, _) = query_graph(
            &db,
            "cap-test",
            "validation",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let doc_lines = text
            .lines()
            .filter(|l| l.starts_with("NODE ") && l.contains("docs/"))
            .count();
        assert!(
            doc_lines <= 2,
            "doc seed quota exceeded: {doc_lines} doc nodes shown"
        );
        assert!(
            text.contains("validation()"),
            "code symbol must remain present"
        );
    }

    #[test]
    fn image_seeds_do_not_displace_code() {
        // Image nodes carry captions, and caption terms match a question as
        // readily as a document's: the doc-seed quota counts them too.
        let db = open_db_in_memory().unwrap();
        let mut inserts = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('sym', 'validation()', 'code', 'src/v.rs')",
        );
        for i in 0..8 {
            inserts.push_str(&format!(
                ", ('img{i}', 'validation diagram {i}', 'image', 'assets/d{i}.png')"
            ));
        }
        inserts.push(';');
        db.execute_batch(&inserts).unwrap();

        let (text, _, _, _) = query_graph(
            &db,
            "image-cap-test",
            "validation",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let image_lines = text
            .lines()
            .filter(|l| l.starts_with("NODE ") && l.contains("assets/"))
            .count();
        assert!(
            image_lines <= 2,
            "image seed quota exceeded: {image_lines} image nodes shown"
        );
        assert!(
            text.contains("validation()"),
            "code symbol must remain present"
        );
    }

    fn seed_graph_with_pair(db: &rusqlite::Connection) {
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('svc::save', 'save()', 'code', 'src/save.rs'),
                ('ui::render', 'render()', 'code', 'src/render.rs');
             INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('svc::save', 'ui::render', 'calls', 'EXTRACTED', 'src/save.rs');",
        )
        .unwrap();
    }

    #[test]
    fn explicit_seed_anchors_traversal_without_keyword_match() {
        // The question shares zero vocabulary with the seeded symbol —
        // keyword ranking must not be able to find it, explicit seeds must.
        let db = open_db_in_memory().unwrap();
        seed_graph_with_pair(&db);
        let response = query_graph_with_metadata(
            &db,
            "seed-test",
            "completely unrelated words",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
            &["svc::save".to_string()],
        )
        .unwrap();
        assert!(response.node_count >= 1, "seeded traversal found nothing");
        assert!(response.text.contains("save()"));
        assert!(response.unresolved_seeds.is_empty());
    }

    #[test]
    fn unresolved_seeds_return_miss_without_keyword_fallback() {
        // A question that keyword-matches real nodes must NOT silently
        // fall back to them when every supplied seed fails to resolve.
        let db = open_db_in_memory().unwrap();
        seed_graph_with_pair(&db);
        let response = query_graph_with_metadata(
            &db,
            "seed-test",
            "save render",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
            &["does_not_exist".to_string()],
        )
        .unwrap();
        assert_eq!(response.node_count, 0);
        assert_eq!(response.unresolved_seeds, vec!["does_not_exist"]);
        assert!(response.text.contains("does_not_exist"));
        assert!(
            !response.text.contains("NODE "),
            "keyword fallback must not run: {}",
            response.text
        );
    }

    #[test]
    fn partially_resolved_seeds_traverse_and_report_the_rest() {
        let db = open_db_in_memory().unwrap();
        seed_graph_with_pair(&db);
        let response = query_graph_with_metadata(
            &db,
            "seed-test",
            "unrelated question",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
            &["svc::save".to_string(), "missing_symbol".to_string()],
        )
        .unwrap();
        assert!(response.node_count >= 1);
        assert!(response.text.contains("save()"));
        assert_eq!(response.unresolved_seeds, vec!["missing_symbol"]);
        assert!(response
            .text
            .contains("Unresolved seeds: \"missing_symbol\""));
    }

    #[test]
    fn explicit_seed_resolves_by_label_and_file_suffix() {
        let db = open_db_in_memory().unwrap();
        seed_graph_with_pair(&db);
        for seed in ["render()", "src/save.rs", "save.rs"] {
            let response = query_graph_with_metadata(
                &db,
                "seed-test",
                "unrelated",
                "bfs",
                1,
                4000,
                false,
                0.0,
                0,
                false,
                &[seed.to_string()],
            )
            .unwrap();
            assert!(
                response.node_count >= 1,
                "seed {seed} failed to anchor a traversal"
            );
            assert!(response.unresolved_seeds.is_empty(), "seed {seed}");
        }
    }

    #[test]
    fn camel_case_symbol_queries_match_their_definition() {
        // An agent pasting a symbol name straight from source ("SensorRecord",
        // "how does SensorRecord work") must reach that symbol exactly like
        // the spaced phrasing does. The single camelCase term carries no
        // spaces, so the graph must compare it via normalized identifier or
        // its split subtokens — a verbatim substring test returns nothing.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, source_line) VALUES
                ('rec', 'SensorRecord', 'code', 'src/sensor.py', 3),
                ('fn', 'normalize_records()', 'code', 'src/sensor.py', 10),
                ('filler', 'unrelated()', 'code', 'src/other.py', 1);
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('fn', 'rec', 'references', 'EXTRACTED', 'src/sensor.py');",
        )
        .unwrap();

        for question in ["SensorRecord", "how does SensorRecord work"] {
            let (text, node_count, _, _) = query_graph(
                &db,
                "camel-case-test",
                question,
                "bfs",
                2,
                4000,
                false,
                0.0,
                0,
                false,
            )
            .unwrap();
            assert!(
                node_count > 0 && text.contains("SensorRecord"),
                "query {question:?} returned {node_count} nodes; expected the SensorRecord definition"
            );
        }
    }

    #[test]
    fn prefer_files_ranks_file_node_over_equal_symbol() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('anchor', 'unrelated()', 'code', 'src/anchor.rs'),
                ('fnode', 'ingest.rs', 'code', 'src/ingest.rs'),
                ('sym', 'helper()', 'code', 'src/other.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('anchor', 'fnode', 'imports', 'EXTRACTED', 'src/anchor.rs'),
                ('anchor', 'sym', 'imports', 'EXTRACTED', 'src/anchor.rs');",
        )
        .unwrap();

        // the anchor node matches the question; both discovered nodes tie at
        // zero relevance, so the file preference decides which surfaces first
        // ("unrelated" label + "anchor" id give the seed majority evidence —
        // the no-confident-match floor only refuses questions whose terms
        // the graph cannot see at all)
        let (text_files, _, _, _) = query_graph(
            &db,
            "pf-files",
            "unrelated anchor reference",
            "bfs",
            1,
            4000,
            false,
            0.0,
            0,
            true,
        )
        .unwrap();
        let first_files = text_files
            .lines()
            .filter_map(|l| l.strip_prefix("NODE "))
            .find(|l| l.contains("ingest.rs") || l.contains("helper()"))
            .unwrap();
        assert!(
            first_files.contains("ingest.rs"),
            "file node must rank first with prefer_files: {first_files}"
        );

        // without the preference the symbol wins the deterministic tiebreak
        let (plain, _, _, _) = query_graph(
            &db,
            "pf-plain",
            "unrelated anchor reference",
            "bfs",
            1,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let first_plain = plain
            .lines()
            .filter_map(|l| l.strip_prefix("NODE "))
            .find(|l| l.contains("ingest.rs") || l.contains("helper()"))
            .unwrap();
        assert!(
            first_plain.contains("helper()"),
            "plain ordering changed: {first_plain}"
        );
    }

    #[test]
    fn callflow_mermaid_renders_calls_subgraph() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('a', 'call_tool()', 'code', 'mcp/lib.rs'),
                ('b', 'graph_stats_tool_works()', 'code', 'mcp/lib.rs'),
                ('c', 'unrelated()', 'code', 'other/x.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('a', 'b', 'calls', 'EXTRACTED', 'mcp/lib.rs'),
                ('c', 'a', 'imports', 'EXTRACTED', 'other/x.rs');",
        )
        .unwrap();

        let out = callflow_mermaid(&db, "cf-test", "call_tool()", 2, "out").unwrap();
        assert!(out.contains("flowchart LR"));
        assert!(out.contains("call_tool()"));
        assert!(out.contains("graph_stats_tool_works()"));
        assert!(out.contains("-->"));
        // calls-only: an `imports` edge to an unrelated node must not render
        assert!(!out.contains("unrelated()"));

        // direction "in" renders callers, and the stub-shadowing rule holds
        let db2 = open_db_in_memory().unwrap();
        db2.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('validate_url', 'validate_url', 'stub', 'wiki.md'),
                ('src_lib::validate_url', 'validate_url()', 'code', 'ing.rs'),
                ('ing', 'ingest_url()', 'code', 'ing.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('ing', 'src_lib::validate_url', 'calls', 'EXTRACTED', 'ing.rs');",
        )
        .unwrap();
        let out2 = callflow_mermaid(&db2, "cf-in", "validate_url", 2, "in").unwrap();
        assert!(out2.contains("ingest_url()"), "caller must render: {out2}");
        assert!(
            !out2.contains("wiki.md"),
            "stub must not shadow the definition: {out2}"
        );
    }

    #[test]
    fn doc_seed_quota_lets_code_enter_the_traversal() {
        // Eight documents keyword-match the question; without the seed quota
        // all five seeds were documents, traversal never left prose, and the
        // implementing code file was unreachable.
        let db = open_db_in_memory().unwrap();
        let mut inserts = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('sym', 'validation()', 'code', 'src/v.rs')",
        );
        for i in 0..8 {
            inserts.push_str(&format!(
                ", ('d{i}', 'validation notes {i}', 'document', 'docs/n{i}.md')"
            ));
        }
        inserts.push(';');
        db.execute_batch(&inserts).unwrap();

        let response = query_graph_with_metadata(
            &db,
            "seed-quota-test",
            "validation",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
            &[],
        )
        .unwrap();
        // This fixture has no edges, so every returned node is a seed.
        assert!(
            response.nodes.iter().any(|node| node.id == "sym"),
            "code symbol must be seeded despite doc competition"
        );
        let doc_seeds = response
            .nodes
            .iter()
            .filter(|node| node.file_type == "document")
            .count();
        assert!(doc_seeds <= 2, "doc seeds exceeded the quota: {doc_seeds}");
    }

    #[test]
    fn doc_only_graph_seeds_up_to_the_limit() {
        // On a transcript-style graph (no code at all) the two-seed prose
        // quota would leave the other seed slots empty; the quota opens up
        // when the graph is effectively doc-only.
        let db = open_db_in_memory().unwrap();
        let mut inserts = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('d0', 'sunrise session', 'document', 't/s0.md', 'Melanie painted a sunrise at the lake')",
        );
        for i in 1..6 {
            inserts.push_str(&format!(
                ", ('d{i}', 'session {i}', 'document', 't/s{i}.md', 'another sunrise story {i}')"
            ));
        }
        inserts.push(';');
        db.execute_batch(&inserts).unwrap();

        let response = query_graph_with_metadata(
            &db,
            "doc-only-quota",
            "sunrise",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
            &[],
        )
        .unwrap();
        let doc_seeds = response
            .nodes
            .iter()
            .filter(|node| node.file_type == "document")
            .count();
        assert!(
            doc_seeds >= 4,
            "doc-only graph seeded only {doc_seeds} nodes, quota did not open up"
        );
    }
    #[test]
    fn chunk_bodies_cite_their_span() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, source_line, docstring) VALUES
                ('c0', 'sunrise turn', 'chunk', 't/s01.md', 14, 'Melanie painted a sunrise
and the morning felt bright
across the whole valley
with friends around
at the lake house');",
        )
        .unwrap();
        let (text, _, _, _) = query_graph(
            &db,
            "chunk-span",
            "sunrise",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        assert!(
            text.contains("span: L14-L18"),
            "chunk record must cite its covered lines: {text}"
        );
    }

    #[test]
    fn code_majority_graph_ranks_chunks_under_code() {
        // The chunk's body matches the question, but on a code corpus it must
        // not displace the exact code symbol from the top of the answer.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('sym', 'validation()', 'code', 'src/v.rs', NULL),
                ('callers', 'run_checks()', 'code', 'src/w.rs', NULL),
                ('c0', 'notes turn', 'chunk', 'docs/n.md', 'validation notes about prose'),
                ('c1', 'other turn', 'chunk', 'docs/m.md', 'unrelated text'),
                ('doc0', 'validation notes', 'document', 'docs/a.md', NULL);",
        )
        .unwrap();
        let (text, _, _, _) = query_graph(
            &db,
            "chunk-prior",
            "validation",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let first_node = text.lines().find(|l| l.starts_with("NODE ")).unwrap();
        assert!(
            first_node.contains("validation()"),
            "code symbol must outrank chunked prose on a code corpus: {first_node}"
        );
        assert!(
            text.contains("notes turn"),
            "the chunk must still surface, just ranked under code"
        );
    }

    #[test]
    fn label_lucky_chunk_does_not_outrank_body_evidence() {
        // The chunk whose body text actually answers all four terms (the
        // evidence, like the session where an event happened) must rank
        // above a later chunk whose truncated first line happens to repeat
        // the question's phrasing but whose body is unrelated.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('e0', 'trip recap', 'chunk', 't/s0.md', 'Melanie painted a sunrise at the lake with friends around'),
                ('d0', 'Melanie painted a sunrise at the lake', 'chunk', 't/s1.md', 'we talked about our trip and what happened on the beach');",
        )
        .unwrap();
        let (text, _, _, _) = query_graph(
            &db,
            "chunk-label-luck",
            "Melanie painted a sunrise at the lake",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let first_node = text.lines().find(|l| l.starts_with("NODE ")).unwrap();
        assert!(
            first_node.contains("t/s0.md"),
            "body evidence must outrank label luck: {first_node}"
        );
    }

    #[test]
    fn embed_optout_env_values() {
        assert!(!semantic_seeds_disabled_value(None));
        assert!(!semantic_seeds_disabled_value(Some("on")));
        assert!(!semantic_seeds_disabled_value(Some("1")));
        assert!(!semantic_seeds_disabled_value(Some("")));
        assert!(!semantic_seeds_disabled_value(Some("auto")));
        assert!(semantic_seeds_disabled_value(Some("off")));
        assert!(semantic_seeds_disabled_value(Some("OFF")));
        assert!(semantic_seeds_disabled_value(Some(" false ")));
        assert!(semantic_seeds_disabled_value(Some("no")));
        assert!(semantic_seeds_disabled_value(Some("0")));
    }

    #[test]
    fn stopwords_neutralized_and_code_ranks_over_document() {
        // "where does validation happen": question words must score nothing,
        // and on equal term evidence ("validation") the code symbol outranks
        // a prose document node.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('doc', 'validation notes', 'document', 'docs/notes.md'),
                ('sym', 'validation()', 'code', 'src/ingest.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('sym', 'doc', 'references', 'EXTRACTED', 'src/ingest.rs');",
        )
        .unwrap();

        let loaded = load_graph_snapshot(&db, "scorer-prior-test").unwrap();
        let scored = score_nodes(&loaded, &["validation".to_string()]).ranked;
        assert!(scored.len() >= 2);
        // equal term evidence (both labels contain "validation") — the code
        // symbol must outrank the prose node
        assert_eq!(loaded.graph[scored[0].1].file_type, "code");

        // question words alone match nothing
        let empty = score_nodes(&loaded, &["where".to_string(), "does".to_string()]);
        assert!(empty.ranked.is_empty());
    }

    #[test]
    fn trailing_question_cue_is_not_the_salient_term() {
        // "what does the diagnose health report show": "show" asks what the
        // answer is; it does not name it. Where that word is rare it is the
        // question's salient term, and a viewer function that merely starts
        // with it outranked the diagnose implementation (#156). The subject
        // words are each common here, as they are in a real repository, so
        // the cue is the one rare word.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('d', 'diagnose()', 'code', 'src/diagnose.rs'),
                ('v', 'showInfoForNode()', 'code', 'src/viewer.ts'),
                ('c', 'diagnoseCommand()', 'code', 'src/cli.ts'),
                ('g', 'diagnoseGraph()', 'code', 'src/napi.rs'),
                ('h', 'health()', 'code', 'src/health.rs'),
                ('h2', 'healthGrade()', 'code', 'src/health.rs'),
                ('r', 'writeReport()', 'code', 'src/report.rs'),
                ('r2', 'riskReport()', 'code', 'src/report.rs');
             INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('d', 'h', 'calls', 'EXTRACTED', 'src/diagnose.rs');",
        )
        .unwrap();
        let loaded = load_graph_snapshot(&db, "question-cue-test").unwrap();
        let question = "what does the diagnose health report show";
        let terms: Vec<String> = question.split_whitespace().map(String::from).collect();
        let labels: Vec<&str> = score_nodes(&loaded, &terms)
            .ranked
            .iter()
            .map(|(_, idx)| loaded.graph[*idx].label.as_str())
            .collect();
        let diagnose = labels
            .iter()
            .position(|label| *label == "diagnose()")
            .unwrap();
        let viewer = labels
            .iter()
            .position(|label| *label == "showInfoForNode()");
        assert!(
            viewer.is_none_or(|at| at > diagnose),
            "a node matching only the question's cue outranks its subject: {labels:?}"
        );
        // The word still names a symbol when nothing makes it a question cue.
        let explicit = score_nodes(&loaded, &["showInfoForNode".to_string()]).ranked;
        assert_eq!(loaded.graph[explicit[0].1].label, "showInfoForNode()");
        // Outside a behavior question the word is kept, and the viewer node
        // is reached through it.
        let other = score_nodes(
            &loaded,
            &[
                "document".to_string(),
                "show".to_string(),
                "report".to_string(),
            ],
        )
        .ranked;
        assert!(other
            .iter()
            .any(|(_, idx)| loaded.graph[*idx].label == "showInfoForNode()"));
    }

    #[test]
    fn ubiquitous_terms_downweighted_so_rare_targets_seed() {
        // "scip index ingestion": "index" matches every index.* file in the
        // repo while "scip" names exactly one — the rare term must win the
        // seed race, not lose it to alphabetical tie-breaking among the
        // generic matches.
        let db = open_db_in_memory().unwrap();
        let mut inserts = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('scip', 'scip.rs', 'code', 'crates/astria-ingest/src/scip.rs')",
        );
        for (id, label, path) in [
            ("i1", "index.js", "website/src/pages/index.js"),
            ("i2", "index.ts", "packages/cli/src/index.ts"),
            ("i3", "index.module.css", "web/src/index.module.css"),
            ("i4", "index.tsx", "app/src/index.tsx"),
            ("i5", "index.php", "legacy/public/index.php"),
        ] {
            inserts.push_str(&format!(", ('{id}', '{label}', 'code', '{path}')"));
        }
        inserts.push(';');
        db.execute_batch(&inserts).unwrap();

        let loaded = load_graph_snapshot(&db, "idf-test").unwrap();
        let scored = score_nodes(
            &loaded,
            &[
                "scip".to_string(),
                "index".to_string(),
                "ingestion".to_string(),
            ],
        )
        .ranked;
        assert!(!scored.is_empty());
        assert_eq!(
            loaded.graph[scored[0].1].label, "scip.rs",
            "the rare-term target must outrank ubiquitous 'index' matches"
        );
    }

    #[test]
    fn entry_point_intent_boosts_import_root_file() {
        // "what is the CLI entry point": no file is named "entry", so lexical
        // scoring ties everything on a path token ("cli"); the import DAG
        // knows the answer — a file importing many commands and imported by
        // none is the program's front door.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('entry', 'index.ts', 'code', 'packages/cli/src/index.ts'),
                ('noise', 'cli.test.ts', 'code', 'packages/cli/src/__tests__/cli.test.ts'),
                ('doc', 'CLI reference', 'reference', 'website/docs/cli.md'),
                ('cmd1', 'run.ts', 'code', 'packages/cli/src/commands/run.ts'),
                ('cmd2', 'query.ts', 'code', 'packages/cli/src/commands/query.ts'),
                ('cmd3', 'map.ts', 'code', 'packages/cli/src/commands/map.ts'),
                ('cmd4', 'export.ts', 'code', 'packages/cli/src/commands/export.ts');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('entry', 'cmd1', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd2', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd3', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd4', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts');",
        )
        .unwrap();

        let loaded = load_graph_snapshot(&db, "entry-intent-test").unwrap();
        let scored = score_nodes(
            &loaded,
            &[
                "what".to_string(),
                "is".to_string(),
                "the".to_string(),
                "CLI".to_string(),
                "entry".to_string(),
                "point".to_string(),
            ],
        )
        .ranked;
        assert!(!scored.is_empty());
        let top: Vec<&str> = scored
            .iter()
            .take(3)
            .map(|(_, idx)| loaded.graph[*idx].id.as_str())
            .collect();
        assert!(
            top.contains(&"entry"),
            "the import root must seed on entry-point intent; top3 = {top:?}"
        );
    }

    #[test]
    fn entry_intent_requires_an_intact_phrase() {
        // "domain files" contains the substring "main file"; the intent must
        // not fire on it. A false intent boosts the import root above every
        // lexical match the question earned.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('entry', 'index.ts', 'code', 'packages/cli/src/index.ts'),
                ('noise', 'cli.test.ts', 'code', 'packages/cli/src/__tests__/cli.test.ts'),
                ('cmd1', 'run.ts', 'code', 'packages/cli/src/commands/run.ts'),
                ('cmd2', 'query.ts', 'code', 'packages/cli/src/commands/query.ts'),
                ('cmd3', 'map.ts', 'code', 'packages/cli/src/commands/map.ts'),
                ('cmd4', 'export.ts', 'code', 'packages/cli/src/commands/export.ts');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('entry', 'cmd1', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd2', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd3', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts'),
                ('entry', 'cmd4', 'imports', 'EXTRACTED', 'packages/cli/src/index.ts');",
        )
        .unwrap();

        let loaded = load_graph_snapshot(&db, "entry-substring-test").unwrap();
        let scored = score_nodes(
            &loaded,
            &["how", "does", "query", "handle", "domain", "files"]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        )
        .ranked;
        // "query" genuinely matches cmd2 — the ranked list is non-empty...
        assert!(
            scored
                .iter()
                .any(|(_, idx)| loaded.graph[*idx].id == "cmd2"),
            "the lexically matching command must be ranked: {:?}",
            scored
                .iter()
                .take(3)
                .map(|(_, i)| loaded.graph[*i].id.clone())
                .collect::<Vec<_>>()
        );
        // ...but the import root must not be boosted into it by a substring.
        assert!(
            scored
                .iter()
                .all(|(_, idx)| loaded.graph[*idx].id != "entry"),
            "'main file' as a substring of 'domain files' must not fire entry intent: {:?}",
            scored
                .iter()
                .take(3)
                .map(|(_, i)| loaded.graph[*i].id.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn bootstrap_word_alone_does_not_fire_entry_intent() {
        // "bootstrap" names a CSS framework in plenty of repos; as a bare
        // word it must not re-rank import roots above the lexically
        // matching nodes. (It was removed from the phrase list for exactly
        // this failure mode.)
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('entry', 'index.ts', 'code', 'src/index.ts'),
                ('boot', 'bootstrap.scss', 'code', 'web/static/bootstrap.scss'),
                ('cmd1', 'run.ts', 'code', 'src/commands/run.ts'),
                ('cmd2', 'query.ts', 'code', 'src/commands/query.ts'),
                ('cmd3', 'map.ts', 'code', 'src/commands/map.ts');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('entry', 'cmd1', 'imports', 'EXTRACTED', 'src/index.ts'),
                ('entry', 'cmd2', 'imports', 'EXTRACTED', 'src/index.ts'),
                ('entry', 'cmd3', 'imports', 'EXTRACTED', 'src/index.ts');",
        )
        .unwrap();

        let loaded = load_graph_snapshot(&db, "entry-bootstrap-test").unwrap();
        let scored = score_nodes(
            &loaded,
            &["how", "does", "the", "app", "load", "bootstrap", "styles"]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        )
        .ranked;
        assert!(
            !scored.is_empty(),
            "the stylesheet node matches 'bootstrap' lexically"
        );
        assert_eq!(
            loaded.graph[scored[0].1].id,
            "boot",
            "the lexically matching stylesheet must outrank everything: {:?}",
            scored
                .iter()
                .take(3)
                .map(|(_, i)| loaded.graph[*i].id.clone())
                .collect::<Vec<_>>()
        );
        assert!(
            scored
                .iter()
                .all(|(_, idx)| loaded.graph[*idx].id != "entry"),
            "bare 'bootstrap' must not fire entry intent"
        );
    }

    #[test]
    fn corpus_mode_auto_detects_and_pins() {
        use CorpusMode::{CodeMajority, DocsMajority};
        // auto-detection at the designed threshold
        assert_eq!(corpus_mode_from(0.94, None), CodeMajority);
        assert_eq!(corpus_mode_from(0.95, None), DocsMajority);
        assert_eq!(corpus_mode_from(1.00, None), DocsMajority);
        // the pin overrides the share in both directions
        assert_eq!(corpus_mode_from(1.00, Some(CodeMajority)), CodeMajority);
        assert_eq!(corpus_mode_from(0.10, Some(DocsMajority)), DocsMajority);
        // recognized pin values, case- and padding-insensitive
        assert_eq!(corpus_mode_pin_value("docs"), Some(DocsMajority));
        assert_eq!(corpus_mode_pin_value(" CODE "), Some(CodeMajority));
        assert_eq!(corpus_mode_pin_value("bogus"), None);
    }

    #[test]
    fn semantic_seeds_match_without_string_overlap() {
        // "auth flow" shares no tokens with "SessionMiddleware" — token
        // scoring finds nothing; a semantic candidate must seed the traversal.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('m', 'SessionMiddleware', 'code', 'src/session.rs'),
                ('v', 'validateSession()', 'code', 'src/session.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('m', 'v', 'defines', 'EXTRACTED', 'src/session.rs');",
        )
        .unwrap();

        // token-only: no match (unique db_path — the graph cache is keyed
        // by db_path, and ":memory:" would collide across tests)
        let (text, nodes, _, _) = query_graph(
            &db,
            "mem-semantic-test",
            "auth flow",
            "bfs",
            2,
            500,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        assert!(
            text.contains("No matching nodes"),
            "token-only should miss: {text}"
        );
        assert_eq!(nodes, 0);

        // with a semantic candidate the traversal runs
        let semantic = vec![("m".to_string(), 0.9), ("v".to_string(), 0.7)];
        let (text, nodes, _, _) = query_graph_with_semantic(
            &db,
            "mem-semantic-test",
            "auth flow",
            "bfs",
            2,
            500,
            false,
            0.0,
            0,
            &semantic,
            false,
        )
        .unwrap();
        assert!(
            text.contains("SessionMiddleware"),
            "semantic seed should drive traversal: {text}"
        );
        assert!(nodes > 0);
    }

    #[test]
    fn semantic_score_rescales_below_exact_label_match() {
        // a perfect cosine (1.0) caps at the calibration cap — under an exact label hit
        let c = &astria_core::calibration::SEMANTIC_CALIBRATION;
        assert!(semantic_seed_score(1.0) < 1.0);
        assert!((semantic_seed_score(1.0) - c.seed_score_cap).abs() < 1e-9);
        // at or below the measured noise floor it contributes nothing
        assert_eq!(semantic_seed_score(c.noise_floor), 0.0);
        assert_eq!(semantic_seed_score(c.noise_floor - 0.15), 0.0);
        // between the anchors it is positive and monotone
        assert!(semantic_seed_score((c.noise_floor + c.strong_match) / 2.0) > 0.0);
        assert!(semantic_seed_score(c.noise_floor + 0.05) < semantic_seed_score(c.strong_match));
    }

    #[test]
    fn queries_record_pairs_and_promotion_gates_on_distinct_questions() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('auth', 'AuthService', 'code', 'src/auth.rs'),
                ('sess', 'SessionManager', 'code', 'src/sess.rs'),
                ('tok', 'TokenValidator', 'code', 'src/tok.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('auth', 'sess', 'calls', 'EXTRACTED', 'src/auth.rs'),
                ('sess', 'tok', 'calls', 'EXTRACTED', 'src/sess.rs');",
        )
        .unwrap();

        // two distinct questions whose traversals connect the same pair
        // (both must token-match: unmatched questions return early)
        for question in ["session handling", "session validation"] {
            query_graph(
                &db,
                "mem-pairs-test",
                question,
                "bfs",
                2,
                500,
                false,
                0.0,
                0,
                false,
            )
            .unwrap();
        }

        let recorded: i64 = db
            .query_row("SELECT COUNT(*) FROM query_pairs", [], |r| r.get(0))
            .unwrap();
        assert!(recorded > 0, "queries should record seed/discovery pairs");

        // threshold not met yet: 2 distinct questions but each hit once
        let promoted = promote_learned_edges(&db, 2, 3).unwrap();
        assert_eq!(promoted, 0, "needs min_hits across distinct questions");

        // one more repeat pushes hits over the bar
        query_graph(
            &db,
            "mem-pairs-test",
            "session validation",
            "bfs",
            2,
            500,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        let promoted = promote_learned_edges(&db, 2, 3).unwrap();
        assert!(
            promoted > 0,
            "recurring pairs across questions should promote"
        );

        let (relation, confidence, score, source): (String, String, f64, String) = db
            .query_row(
                "SELECT relation, confidence, confidence_score, source_file
                 FROM edges WHERE relation = 'learned' LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(relation, "learned");
        assert_eq!(confidence, "INFERRED");
        assert_eq!(source, "query_history");
        assert!(score > 0.0 && score <= 1.0);

        // promotion is idempotent — regenerate without duplicating
        let again = promote_learned_edges(&db, 2, 3).unwrap();
        assert_eq!(again, promoted);
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM edges WHERE relation = 'learned'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count as usize, promoted);
    }

    #[test]
    fn promotion_skips_pairs_whose_nodes_were_deleted() {
        // query_pairs rows can outlive their nodes (files removed later) —
        // promotion must drop them, not die on the edges foreign key.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('a', 'Alpha', 'code', 'a.rs'),
                ('b', 'Beta', 'code', 'b.rs');
            INSERT INTO query_pairs (source, target, question, hits, first_seen, last_seen) VALUES
                ('a', 'b', 'q1', 2, '1', '1'),
                ('a', 'b', 'q2', 2, '1', '1'),
                ('a', 'ghost', 'q1', 5, '1', '1'),
                ('ghost', 'b', 'q2', 5, '1', '1');",
        )
        .unwrap();

        let promoted = promote_learned_edges(&db, 2, 3).unwrap();
        assert_eq!(promoted, 1, "only the (a,b) pair qualifies and inserts");
        let stale: i64 = db
            .query_row("SELECT COUNT(*) FROM query_pairs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stale, 2, "orphaned pairs are cleaned up");
    }

    fn seed(db: &Connection) -> String {
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('a', 'Alpha', 'code', 'src/alpha.rs'),
                ('b', 'BetaService', 'code', 'src/beta.rs'),
                ('c', 'Gamma', 'code', 'src/gamma.rs'),
                ('d', 'Delta', 'code', 'src/delta.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('a', 'b', 'calls', 'EXTRACTED', 1.0, 'src/alpha.rs'),
                ('b', 'c', 'calls', 'SEMANTIC', NULL, 'src/beta.rs'),
                ('c', 'd', 'imports', 'INFERRED', 0.7, 'src/gamma.rs');",
        )
        .unwrap();
        "test".to_string()
    }

    fn loaded(db: &Connection, key: &str) -> std::sync::Arc<LoadedGraph> {
        load_graph_snapshot(db, key).unwrap()
    }

    #[test]
    fn tokenize_splits_case_and_separators() {
        assert_eq!(
            tokenize("parseExtractionText"),
            vec!["parse", "extraction", "text"]
        );
        assert_eq!(
            tokenize("parse_extraction_text"),
            vec!["parse", "extraction", "text"]
        );
        assert_eq!(
            tokenize("Parse-Extraction.Text"),
            vec!["parse", "extraction", "text"]
        );
    }

    #[test]
    fn tokenize_segments_cjk_queries_with_jieba() {
        // Without segmentation the whole run is one token that matches
        // nothing; jieba splits it into the words the graph's labels use.
        let tokens = tokenize("用户登录处理");
        assert!(tokens.contains(&"用户".to_string()), "got {tokens:?}");
        assert!(tokens.contains(&"登录".to_string()), "got {tokens:?}");
        assert!(
            !tokens.contains(&"用户登录处理".to_string()),
            "the unsegmented run must not survive, got {tokens:?}"
        );
    }

    #[test]
    fn tokenize_mixed_cjk_and_latin() {
        let tokens = tokenize("parse用户输入");
        assert_eq!(tokens.first().map(|s| s.as_str()), Some("parse"));
        assert!(tokens.contains(&"用户".to_string()), "got {tokens:?}");
        assert!(tokens.contains(&"输入".to_string()), "got {tokens:?}");
    }

    #[test]
    fn tokenize_cjk_is_not_applied_to_latin_words() {
        // English text must tokenize exactly as before — the jieba pass only
        // touches tokens that actually contain CJK characters.
        assert_eq!(tokenize("authenticate user"), vec!["authenticate", "user"]);
    }

    #[test]
    fn camel_query_finds_snake_label() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('n', 'parse_extraction_text', 'code', 'src/p.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES ('n', 'n', 'calls', 'EXTRACTED', 'src/p.rs');",
        )
        .unwrap();
        let g = loaded(&db, "camel");
        let scored = score_nodes(&g, &["parseExtractionText".to_string()]);
        assert_eq!(
            scored.ranked.len(),
            1,
            "camelCase query should match snake_case label"
        );
    }

    #[test]
    fn salient_rare_terms_beat_many_common_matches() {
        // RepoQA dilution shape: one node matches the query's rare terms,
        // a doc-body node weakly matches many common ones. The unnormalized
        // sum used to bury the rare-matcher; salient coverage restores it.
        let db = open_db_in_memory().unwrap();
        let mut diluter_body = String::new();
        for i in 0..20 {
            diluter_body.push_str(&format!(
                "Line {} of the general output input list data. ",
                i % 5 + 1
            ));
        }
        db.execute_batch(&format!(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('target', 'merge_string_group', 'code', 'src/t.rs', 'Merges zanzibar adjacent fragment groups.'),
                ('diluter', 'notes', 'document', 'docs/notes.md', '{diluter_body}'),
                ('f1', 'alpha_one', 'code', 'src/a.rs', NULL),
                ('f2', 'beta_two', 'code', 'src/b.rs', NULL),
                ('f3', 'gamma_three', 'code', 'src/g.rs', NULL),
                ('f4', 'delta_four', 'code', 'src/d.rs', NULL);"
        ))
        .unwrap();
        let g = loaded(&db, "salient");
        // zanzibar/fragment/adjacent appear only in the target's docstring;
        // line/output/input/list/data saturate the diluter's body.
        let terms: Vec<String> = "zanzibar adjacent fragment general output input list data"
            .split_whitespace()
            .map(String::from)
            .collect();
        let scored = score_nodes(&g, &terms);
        assert!(!scored.ranked.is_empty());
        assert_eq!(
            scored.ranked[0].1, g.id_to_idx["target"],
            "rare-term matcher must outrank the common-term diluter; got {:?}",
            g.graph[scored.ranked[0].1].label
        );
    }

    #[test]
    fn semantic_only_candidate_reserves_a_seed_slot() {
        // Zero string overlap: the question matches only the filler nodes;
        // the target carries embedding evidence (cosine 0.9) that no query
        // term touches. The reservation must start the traversal there.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('filler_1', 'delta_one', 'code', 'src/1.rs', NULL),
                ('filler_2', 'gamma_two', 'code', 'src/2.rs', NULL),
                ('filler_3', 'four_three', 'code', 'src/3.rs', NULL),
                ('filler_4', 'delta_five', 'code', 'src/4.rs', NULL),
                ('filler_5', 'gamma_six', 'code', 'src/5.rs', NULL),
                ('filler_6', 'four_seven', 'code', 'src/6.rs', NULL),
                ('target', 'maybe_install_helper', 'code', 'src/h.rs', 'uses an alternative technology for speed');",
        )
        .unwrap();
        let g = loaded(&db, "semseed");
        let (text, _, _, _) = query_graph_loaded(
            &db,
            g,
            "delta gamma four",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[("target".to_string(), 0.9)],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert!(
            text.contains("maybe_install_helper"),
            "semantic-only candidate must be seeded and traversed; output:\n{text}"
        );
    }

    #[test]
    fn semantic_only_reservation_requires_meaningful_similarity() {
        // Below the floor (cosine 0.5 rescales to 0), a distant node must
        // NOT displace token-matched seeds or claim the reserved slot.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('filler_1', 'delta_one', 'code', 'src/1.rs', NULL),
                ('filler_2', 'gamma_two', 'code', 'src/2.rs', NULL),
                ('filler_3', 'four_three', 'code', 'src/3.rs', NULL),
                ('filler_4', 'delta_five', 'code', 'src/4.rs', NULL),
                ('filler_5', 'gamma_six', 'code', 'src/5.rs', NULL),
                ('filler_6', 'four_seven', 'code', 'src/6.rs', NULL),
                ('target', 'maybe_install_helper', 'code', 'src/h.rs', 'uses an alternative technology for speed');",
        )
        .unwrap();
        let g = loaded(&db, "semseed-floor");
        let (text, _, _, _) = query_graph_loaded(
            &db,
            g,
            "delta gamma four",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[("target".to_string(), 0.5)],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert!(
            !text.contains("maybe_install_helper"),
            "below-floor semantic candidate must stay out; output:\n{text}"
        );
    }

    #[test]
    fn semantic_floor_blocks_only_weak_semantic_edges() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        let g = loaded(&db, &key);
        let start = g.id_to_idx["a"];
        // seed(): a -EXTRACTED-> b -SEMANTIC(no score)-> c -INFERRED-> d
        let (visited_open, _, _) = bfs_subgraph(&g, &[start], 3, true, 0.0, 0.0);
        assert_eq!(visited_open.len(), 4, "floor off: every edge is crossed");
        let (visited_floored, _, _) = bfs_subgraph(&g, &[start], 3, true, 0.0, 0.8);
        assert_eq!(
            visited_floored.len(),
            2,
            "floor 0.8: the unscored SEMANTIC edge (label rank 0.6) is blocked, EXTRACTED is not"
        );
    }

    #[test]
    fn weakly_reached_nodes_sort_behind_strongly_reached() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('w', 'Widget', 'code', 'src/w.rs'),
                ('s', 'Sprocket', 'code', 'src/s.rs');",
        )
        .unwrap();
        let g = loaded(&db, "weaksort");
        let w = g.id_to_idx["w"];
        let s = g.id_to_idx["s"];
        let mut visited = HashSet::new();
        visited.insert(w);
        visited.insert(s);
        let relevance = [(w, 1.0), (s, 1.0)].into_iter().collect();
        let distance = [(w, 1u32), (s, 1u32)].into_iter().collect();
        // w's best touching edge is a below-floor SEMANTIC link; s sits on
        // structural evidence. Equal relevance and distance: w must yield.
        let reach: HashMap<NodeIndex, f64> = [(w, 0.5), (s, 0.9)].into_iter().collect();
        let response = subgraph_to_text(
            &g,
            &visited,
            &[],
            &relevance,
            &distance,
            &reach,
            &HashMap::new(),
            false,
            10_000,
            0,
            "",
        )
        .unwrap();
        let text = response.text;
        let s_pos = text.find("Sprocket").unwrap();
        let w_pos = text.find("Widget").unwrap();
        assert!(
            s_pos < w_pos,
            "weakly-reached node must sort last:
{text}"
        );
    }

    #[test]
    fn below_semantic_floor_unit() {
        let edge = |conf: &str, score: Option<f64>| EdgeData {
            relation: "relates_to".into(),
            confidence: conf.into(),
            confidence_score: score,
            source_file: String::new(),
            source_line: None,
        };
        assert!(below_semantic_floor(&edge("SEMANTIC", Some(0.5)), 0.65));
        assert!(!below_semantic_floor(&edge("SEMANTIC", Some(0.9)), 0.65));
        assert!(
            below_semantic_floor(&edge("SEMANTIC", None), 0.65),
            "unscored falls back to label rank 0.6, below the floor"
        );
        assert!(
            !below_semantic_floor(&edge("INFERRED", Some(0.4)), 0.65),
            "structural edges are never floored"
        );
        assert!(
            !below_semantic_floor(&edge("SEMANTIC", Some(0.1)), 0.0),
            "0.0 disables the floor"
        );
    }

    #[test]
    fn directed_bfs_follows_edge_direction_only() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        let g = loaded(&db, &key);

        let a = g.id_to_idx["a"];
        // b imports d? No — c imports d, so from 'a', directed BFS cannot
        // reach 'd' backwards through a->b<-? a->b->c->d is forward: use
        // 'd' as seed and confirm directed traversal does NOT walk
        // imports backwards to 'c'.
        let d = g.id_to_idx["d"];
        let (visited_fwd, _, _) = bfs_subgraph(&g, &[d], 2, true, 0.0, 0.0);
        assert!(!visited_fwd.contains(&g.id_to_idx["c"]));

        let (visited_und, _, _) = bfs_subgraph(&g, &[d], 2, false, 0.0, 0.0);
        assert!(visited_und.contains(&g.id_to_idx["c"]));

        let _ = a;
    }

    #[test]
    fn directed_path_respects_direction() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        // a -> b -> c -> d: directed path a..d exists; d..a does not
        let (found, hops, _) = find_shortest_path(&db, &key, "Alpha", "Delta", true, 0.0).unwrap();
        assert!(found);
        assert_eq!(hops, 3);

        let (found_rev, _, _) = find_shortest_path(&db, &key, "Delta", "Alpha", true, 0.0).unwrap();
        assert!(!found_rev);

        let (found_und, hops_und, _) =
            find_shortest_path(&db, &key, "Delta", "Alpha", false, 0.0).unwrap();
        assert!(found_und);
        assert_eq!(hops_und, 3);
    }

    #[test]
    fn path_refuses_an_endpoint_whose_words_match_nothing() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        // Neither word exists in the graph: a route to whatever ranked first
        // would be built from nothing but loosely-overlapping tokens.
        let (found, hops, message) =
            find_shortest_path(&db, &key, "quuxblorf navigator", "Alpha", false, 0.0).unwrap();
        assert!(!found);
        assert_eq!(hops, 0);
        assert!(
            message.starts_with("No matching node for 'quuxblorf navigator'."),
            "{message}"
        );
    }

    #[test]
    fn path_reports_weakest_hop_as_overall_confidence() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        // a --EXTRACTED--> b --SEMANTIC--> c --INFERRED 0.7--> d:
        // the SEMANTIC hop is weakest (label rank 0.6), so the summary must
        // name it — not the stronger hops around it.
        let (_, _, text) = find_shortest_path(&db, &key, "Alpha", "Delta", false, 0.0).unwrap();
        assert!(
            text.contains(
                "Path confidence: [SEMANTIC] — weakest hop is BetaService --calls--> Gamma"
            ),
            "summary missing or wrong: {text}"
        );
        // The weakest hop is marked in the hop list.
        assert!(text.contains("--calls [SEMANTIC] *-->"), "{text}");
        // A unique route is not called a tie.
        assert!(!text.contains("equal-length"), "{text}");
    }

    #[test]
    fn path_tie_breaks_to_the_weakest_route_and_notes_the_tie() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('s', 'Start', 'code', 't.rs'),
                ('a', 'StrongMid', 'code', 't.rs'),
                ('b', 'WeakMid', 'code', 't.rs'),
                ('e', 'End', 'code', 't.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('s', 'a', 'calls', 'EXTRACTED', 1.0, 't.rs'),
                ('a', 'e', 'calls', 'EXTRACTED', 1.0, 't.rs'),
                ('s', 'b', 'calls', 'INFERRED', 0.55, 't.rs'),
                ('b', 'e', 'calls', 'INFERRED', 0.55, 't.rs');",
        )
        .unwrap();
        let key = format!(":memory:tie_{}", std::process::id());
        let (found, hops, text) = find_shortest_path(&db, &key, "Start", "End", true, 0.0).unwrap();
        assert!(found);
        assert_eq!(hops, 2);
        // The conservative route runs through WeakMid even though StrongMid
        // was inserted (and would be found) first.
        assert!(
            text.contains("WeakMid"),
            "conservative route missing: {text}"
        );
        assert!(
            !text.contains("StrongMid"),
            "stronger route won the tie: {text}"
        );
        assert!(
            text.contains("most conservative of 2 equal-length routes"),
            "{text}"
        );
    }

    #[test]
    fn path_lists_parallel_edge_evidence_as_also_seen() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('x', 'One', 'code', 'p.rs'),
                ('y', 'Two', 'code', 'p.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('x', 'y', 'calls', 'EXTRACTED', NULL, 'p.rs'),
                ('x', 'y', 'imports', 'INFERRED', 0.6, 'p.rs');",
        )
        .unwrap();
        let key = format!(":memory:parallel_{}", std::process::id());
        let (found, hops, text) = find_shortest_path(&db, &key, "One", "Two", true, 0.0).unwrap();
        assert!(found);
        assert_eq!(hops, 1);
        // The strongest evidence represents the hop; the weaker parallel
        // copy is preserved as also-seen, not dropped. A single hop is also
        // the weakest hop, so it carries the marker.
        assert!(text.contains("--calls [EXTRACTED] *-->"), "{text}");
        assert!(
            text.contains("also seen: One --imports [INFERRED 0.60]--> Two"),
            "{text}"
        );
    }

    #[test]
    fn parallel_edges_do_not_double_count_routes() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('x', 'One', 'code', 'p.rs'),
                ('y', 'Two', 'code', 'p.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('x', 'y', 'calls', 'EXTRACTED', NULL, 'p.rs'),
                ('x', 'y', 'imports', 'EXTRACTED', NULL, 'p.rs');",
        )
        .unwrap();
        let key = format!(":memory:parallelct_{}", std::process::id());
        let (_, _, text) = find_shortest_path(&db, &key, "One", "Two", true, 0.0).unwrap();
        // Two parallel edges are one route with two evidences, not two routes.
        assert!(!text.contains("equal-length"), "{text}");
    }

    #[test]
    fn explain_sorts_by_numeric_strength_not_alphabet() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        let result = explain_with_neighbors(&db, &key, "b").unwrap().unwrap();
        assert_eq!(result.neighbors.len(), 2);
        // b -> c is SEMANTIC (fallback 0.6), a -> b is EXTRACTED 1.0.
        // Alphabetical ("EXTRACTED" < "SEMANTIC") would put SEMANTIC first.
        assert_eq!(result.neighbors[0].neighbor_id, "a");
        assert!(result.neighbors[0].strength > result.neighbors[1].strength);
    }

    #[test]
    fn scoring_is_deterministic_on_ties() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('x', 'handler', 'code', 'src/x.rs'),
                ('y', 'handler', 'code', 'src/y.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('x', 'y', 'calls', 'EXTRACTED', 'src/x.rs');",
        )
        .unwrap();
        let g = loaded(&db, "ties");
        let s1 = score_nodes(&g, &["handler".to_string()]).ranked;
        let s2 = score_nodes(&g, &["handler".to_string()]).ranked;
        let ids = |s: &[(f64, NodeIndex)]| -> Vec<String> {
            s.iter().map(|(_, i)| g.graph[*i].id.clone()).collect()
        };
        assert_eq!(ids(&s1), ids(&s2));
    }

    #[test]
    fn confidence_rank_orders_labels() {
        assert!(confidence_rank("DECLARED") > confidence_rank("EXTRACTED"));
        assert!(confidence_rank("EXTRACTED") > confidence_rank("INFERRED"));
        assert!(confidence_rank("INFERRED") > confidence_rank("SEMANTIC"));
    }

    #[test]
    fn no_match_suggests_nearest_labels() {
        let db = open_db_in_memory().unwrap();
        let key = seed(&db);
        // A typo can be rescued by fuzzy retrieval or nearest-label guidance.
        let (text, _, _, _) =
            query_graph(&db, &key, "Alpga", "bfs", 2, 2000, false, 0.0, 0, false).unwrap();
        assert!(
            text.contains("Alpha"),
            "typo should retain matching guidance, got: {text}"
        );

        // Gibberish with no near match: clean no-match, no suggestions.
        let (text2, nodes2, _, _) = query_graph(
            &db,
            &key,
            "zzzqqq xxxvvv",
            "bfs",
            2,
            2000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        assert_eq!(nodes2, 0);
        assert!(text2.starts_with("No matching nodes found."));

        // A label in the narrow similarity band (matched by neither exact
        // nor the fuzzy-rescue threshold) surfaces via did-you-mean.
        let g = load_graph_snapshot(&db, &key).unwrap();
        let sugg = nearest_labels(&g, "Ahpah", 3);
        assert!(
            sugg.iter().any(|s| s.contains("Alpha")),
            "nearest_labels should surface Alpha, got: {sugg:?}"
        );
    }

    #[test]
    fn seed_floor_env_values() {
        assert!(seed_floor_enabled_value(None));
        assert!(seed_floor_enabled_value(Some("on")));
        assert!(seed_floor_enabled_value(Some("1")));
        assert!(seed_floor_enabled_value(Some("")));
        assert!(!seed_floor_enabled_value(Some("off")));
        assert!(!seed_floor_enabled_value(Some("OFF")));
        assert!(!seed_floor_enabled_value(Some(" false ")));
        assert!(!seed_floor_enabled_value(Some("no")));
        assert!(!seed_floor_enabled_value(Some("0")));
    }

    #[test]
    fn incidental_word_matches_refuse_to_seed_traversal() {
        // The measured failure: "Where is OAuth authentication handled?"
        // against a graph with no auth code. The only evidence is a fuzzy
        // hit of "handled" on handle_message() — an incidental word match,
        // not an answer. The traversal must return an explicit miss instead
        // of a full budget of authoritative-looking noise.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('h', 'handle_message()', 'code', 'src/msg.rs'),
                ('s', 'sanitize_inputs()', 'code', 'src/io.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('h', 's', 'calls', 'EXTRACTED', 'src/msg.rs');",
        )
        .unwrap();
        let g = loaded(&db, "floor-refuse");
        let (text, nodes, _, _) = query_graph_loaded(
            &db,
            g,
            "Where is OAuth authentication handled?",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert_eq!(nodes, 0, "an incidental match must not seed a traversal");
        assert!(
            text.contains("No confident match"),
            "the miss must be explicit, got: {text}"
        );
        assert!(
            text.contains("authentication"),
            "the miss should name the key terms it could not find, got: {text}"
        );
    }

    #[test]
    fn semantic_candidate_overrides_seed_floor() {
        // Same incidental-only question, but embedding evidence (cosine
        // 0.9) points at a node no query term touches. Zero-overlap
        // conceptual queries are exactly what embeddings are for — the
        // floor must yield to a qualifying semantic candidate.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('h', 'handle_message()', 'code', 'src/msg.rs', NULL),
                ('s', 'sanitize_inputs()', 'code', 'src/io.rs', NULL);
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('h', 's', 'calls', 'EXTRACTED', 'src/msg.rs');",
        )
        .unwrap();
        let g = loaded(&db, "floor-semantic");
        let (text, nodes, _, _) = query_graph_loaded(
            &db,
            g,
            "Where is OAuth authentication handled?",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[("s".to_string(), 0.9)],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert!(nodes > 0, "a semantic candidate must still traverse");
        assert!(
            text.contains("sanitize_inputs"),
            "the semantic candidate's neighborhood should be returned, got: {text}"
        );
    }

    #[test]
    fn single_common_word_does_not_rescue_an_absent_topic() {
        // The payroll probe: "How does the payroll module calculate
        // overtime pay?" against a graph with no payroll code. "module"
        // fully covers some labels — real evidence, but one common word of
        // five effective terms does not identify an answer, and the
        // identifying terms (payroll, overtime) match nothing. The floor
        // must refuse instead of traversing from index.module.css.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('css', 'index.module.css', 'code', 'web/src/index.module.css'),
                ('imp', 'extract_import_module()', 'code', 'src/walkers.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('imp', 'css', 'references', 'EXTRACTED', 'src/walkers.rs');",
        )
        .unwrap();
        let g = loaded(&db, "floor-payroll");
        let (text, nodes, _, _) = query_graph_loaded(
            &db,
            g,
            "How does the payroll module calculate overtime pay?",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert_eq!(nodes, 0, "a lone common-word match must not seed");
        assert!(
            text.contains("No confident match"),
            "the miss must be explicit, got: {text}"
        );
    }

    #[test]
    fn description_shaped_queries_rank_semantic_evidence_first() {
        // "What handles the graviton phase" style: the question's
        // identifying terms exist nowhere in the graph, the only lexical
        // hits are one common word, and the embedding model points at the
        // real answer with a strong calibrated cosine. There the semantic
        // evidence must OUTRANK the partial token matches (lead the
        // response), instead of capping below them and waiting for the
        // reservation slot.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('l1', 'list_one', 'code', 'src/1.rs'),
                ('l2', 'list_two', 'code', 'src/2.rs'),
                ('l3', 'list_three', 'code', 'src/3.rs'),
                ('l4', 'list_four', 'code', 'src/4.rs'),
                ('l5', 'list_five', 'code', 'src/5.rs'),
                ('target', 'maybe_install_helper', 'code', 'src/h.rs');",
        )
        .unwrap();
        let g = loaded(&db, "adaptive-semantic");
        let (text, _, _, _) = query_graph_loaded(
            &db,
            g,
            "zanzibar graviton list",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[("target".to_string(), 0.9)],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        let first_node = text
            .lines()
            .find(|l| l.starts_with("NODE "))
            .expect("the semantic answer's neighborhood should be returned");
        assert!(
            first_node.contains("maybe_install_helper"),
            "with zero salient evidence a strong cosine must lead, got: {first_node}"
        );
    }

    #[test]
    fn salient_evidence_traverses_despite_weak_scores() {
        // A weak but on-topic match must NOT be refused: the question's key
        // term has real evidence in the graph, so the traversal runs even
        // though the scores are small. The floor only fires on zero salient
        // evidence, not on low absolute scores.
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('h', 'handle_message()', 'code', 'src/msg.rs', 'Handles the OAuth token exchange flow.');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('h', 'h', 'calls', 'EXTRACTED', 'src/msg.rs');",
        )
        .unwrap();
        let g = loaded(&db, "floor-salient");
        let (text, nodes, _, _) = query_graph_loaded(
            &db,
            g,
            "Where is OAuth authentication handled?",
            "bfs",
            2,
            4000,
            false,
            0.0,
            0,
            &[],
            false,
            None,
            None,
            &[],
        )
        .unwrap()
        .into_output();
        assert!(nodes > 0, "salient evidence must allow the traversal");
        assert!(
            text.contains("handle_message"),
            "the on-topic node should be returned, got: {text}"
        );
    }

    #[test]
    fn structured_nodes_keep_ids_and_relative_paths() {
        let db = open_db_in_memory().unwrap();
        // Seed with an absolute source path under a fake root; the DB path
        // determines the root.
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('a', 'Alpha', 'code', 'C:/repo/src/alpha.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('a', 'a', 'calls', 'EXTRACTED', 1.0, 'C:/repo/src/alpha.rs');",
        )
        .unwrap();
        let response = query_graph_with_metadata(
            &db,
            "C:/repo/.astria/db.sqlite",
            "Alpha",
            "bfs",
            2,
            2000,
            false,
            0.0,
            0,
            false,
            &[],
        )
        .unwrap();
        assert_eq!(response.nodes[0].id, "a");
        assert_eq!(response.nodes[0].source_file, "src/alpha.rs");
        assert!(response.text.contains("[src=src/alpha.rs]"));
        assert!(
            !response.text.contains("C:/repo/src"),
            "absolute path must not leak"
        );
    }

    #[test]
    fn tiny_budget_rejects_incomplete_records() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('a', 'Alpha', 'code', 'f.rs', 'docstring-a'),
                ('b', 'Beta', 'code', 'f.rs', 'docstring-b'),
                ('c', 'Gamma', 'code', 'f.rs', 'docstring-c'),
                ('d', 'Delta', 'code', 'f.rs', 'docstring-d');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('a', 'b', 'calls', 'EXTRACTED', 'f.rs'),
                ('a', 'c', 'calls', 'EXTRACTED', 'f.rs'),
                ('a', 'd', 'calls', 'EXTRACTED', 'f.rs');",
        )
        .unwrap();
        let result = query_graph(
            &db,
            ":memory:edgebudget",
            "Alpha",
            "bfs",
            2,
            1,
            false,
            0.0,
            0,
            false,
        );
        assert!(result.is_err(), "one token cannot hold a complete response");
    }

    #[test]
    fn plural_terms_match_singular_labels() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('x', 'community_handler', 'code', 'src/x.rs');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('x', 'x', 'calls', 'EXTRACTED', 'src/x.rs');",
        )
        .unwrap();
        let (text, nodes, _, _) = query_graph(
            &db,
            ":memory:plural",
            "communities",
            "bfs",
            1,
            2000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        assert!(
            nodes > 0 && text.contains("community_handler"),
            "got: {text}"
        );
    }

    #[test]
    fn docstring_matches_contribute_to_seeds() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, docstring) VALUES
                ('d', 'Helper', 'code', 'src/d.rs', 'Handles authentication tokens for the API');
            INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('d', 'd', 'calls', 'EXTRACTED', 'src/d.rs');",
        )
        .unwrap();
        let (_, nodes, _, _) = query_graph(
            &db,
            ":memory:docseed",
            "authentication",
            "bfs",
            1,
            2000,
            false,
            0.0,
            0,
            false,
        )
        .unwrap();
        assert!(nodes > 0, "docstring content should seed the node");
    }

    #[test]
    fn cursor_pages_through_truncated_nodes() {
        let db = open_db_in_memory().unwrap();
        let mut sql = String::from("INSERT INTO nodes (id, label, file_type, source_file) VALUES ");
        for i in 0..30 {
            if i > 0 {
                sql.push(',');
            }
            sql.push_str(&format!("('n{i:02}', 'Node{i:02}', 'code', 'f.rs')"));
        }
        sql.push(';');
        // Make all fixture nodes reachable, with explicit confidence scores,
        // so pagination measures a traversal larger than the five seeds.
        for i in 1..30 {
            sql.push_str(&format!("INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES ('n00','n{i:02}','calls','EXTRACTED',1.0,'f.rs');"));
        }
        db.execute_batch(&sql).unwrap();
        let key = ":memory:cursor";

        let (text1, _, _, next1) =
            query_graph(&db, key, "Node", "bfs", 1, 120, false, 0.0, 0, false).unwrap();
        assert!(next1.is_some(), "records cannot fit in 120 tokens: {text1}");
        assert!(text1.contains("cursor"));

        let (text2, _, _, _) = query_graph(
            &db,
            key,
            "Node",
            "bfs",
            1,
            120,
            false,
            0.0,
            next1.unwrap(),
            false,
        )
        .unwrap();
        // The second page must start past the first page's records.
        assert_ne!(
            text1.lines().nth(2),
            text2.lines().nth(2),
            "cursor should advance the record window"
        );
    }

    #[test]
    fn detail_high_drops_inferred_edges() {
        let db = open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('a', 'Alpha', 'code', 'f.rs'),
                ('b', 'Beta', 'code', 'f.rs'),
                ('c', 'Gamma', 'code', 'f.rs');
            INSERT INTO edges (source, target, relation, confidence, confidence_score, source_file) VALUES
                ('a', 'b', 'calls', 'EXTRACTED', 1.0, 'f.rs'),
                ('b', 'c', 'calls', 'INFERRED', 0.7, 'f.rs');",
        )
        .unwrap();
        let key = ":memory:detail";
        let (all, _, _, _) =
            query_graph(&db, key, "Beta", "bfs", 1, 4000, false, 0.0, 0, false).unwrap();
        assert!(all.contains("Gamma"), "default tier keeps inferred edges");

        let (high, _, _, _) =
            query_graph(&db, key, "Beta", "bfs", 1, 4000, false, 0.9, 0, false).unwrap();
        assert!(
            !high.contains("NODE Gamma"),
            "high tier must not traverse inferred edges, got: {high}"
        );
    }

    #[test]
    fn repo_map_is_ranked_deterministic_and_budgeted() {
        let db = open_db_in_memory().unwrap();
        let mut sql = String::from(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('h', 'Hub', 'code', 'src/hub.rs'),
                ('h1', 'Hub1', 'code', 'src/hub.rs'),
                ('h2', 'Hub2', 'code', 'src/hub.rs'),
                ('o', 'Orphan', 'code', 'src/orphan.rs'),
                ('p', 'Peer', 'code', 'src/peer.rs');",
        );
        // hub.rs heavily connected to peer.rs; orphan.rs isolated
        let sources = ["h", "h1", "h2", "h", "h1"];
        for src in sources {
            sql.push_str(&format!(
                "; INSERT INTO edges (source, target, relation, confidence, source_file) VALUES ('{src}', 'p', 'calls', 'EXTRACTED', 'src/hub.rs')"
            ));
        }
        db.execute_batch(&sql).unwrap();
        let key = ":memory:map";

        let (map1, shown1) = repo_map(&db, key, 4000, 0.0).unwrap();
        let (map2, _) = repo_map(&db, key, 4000, 0.0).unwrap();
        assert_eq!(map1, map2, "map must be deterministic");
        assert!(map1.contains("src/hub.rs"));
        assert!(map1.contains("Orphan"), "isolated files still appear");
        assert_eq!(shown1, 3);

        assert!(repo_map(&db, key, 1, 0.0).is_err());
        let (budget, small, small_shown) = (2..count_response_tokens(&map1))
            .find_map(|budget| {
                repo_map(&db, key, budget as i64, 0.0)
                    .ok()
                    .map(|(map, shown)| (budget, map, shown))
            })
            .expect("a complete first record fits below the full map budget");
        assert!(small_shown < shown1, "tiny budget shows fewer files");
        assert!(count_response_tokens(&small) <= budget);
        assert!(small.contains("truncated"), "truncation is declared");
        assert!(small.contains("Hub"), "the top-ranked file always fits");
    }
}

#[cfg(test)]
mod scope_match {
    use super::*;
    #[test]
    fn qualified_names_match_id_scope_tokens_and_tails() {
        // qualified name -> explicit class scope + method tail
        assert!(qualified_scope_match(
            "BaseCommand.get_usage",
            "src_click_core::BaseCommand::get_usage",
            "get_usage()"
        ));
        // same-name symbol from the wrong class must not match
        assert!(!qualified_scope_match(
            "BaseCommand.get_usage",
            "src_click_core::Command::get_usage",
            "get_usage()"
        ));
        // bare class name matches its scope token
        assert!(qualified_scope_match(
            "BaseCommand",
            "src_click_core::BaseCommand::invoke",
            "invoke()"
        ));
        // prose must never match
        assert!(!qualified_scope_match(
            "how the usage works",
            "src_click_core::BaseCommand::get_usage",
            "get_usage()"
        ));
    }
}
