use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use astria_core::db;
use astria_paths;
use rusqlite::{Connection, OptionalExtension};

#[derive(Debug)]
pub struct PipelineResult {
    pub build_result: astria_build::BuildResult,
    pub cluster_result: astria_cluster::ClusterResult,
    pub analysis: astria_analyze::AnalysisResult,
    pub report: String,
    /// Number of new/changed files processed in this run.
    pub files_processed: usize,
    /// Files whose semantic extraction came from the content-hash cache
    /// instead of an API call.
    pub semantic_cached: usize,
    /// Files the backend's gate dropped before extraction (not failures).
    pub semantic_gated: usize,
    /// Measured LLM spend of this run's semantic passes (extraction,
    /// community naming, deep linking).
    pub llm_usage: astria_semantic::enrichment::TokenUsage,
    /// Thematic community naming stats, when `--label-communities` ran.
    pub community_labels: Option<CommunityLabelStats>,
    /// Deep concept-linking stats, when `--deep` ran.
    pub deep_links: Option<DeepLinkStats>,
}

/// Outcome of the `--label-communities` stage.
#[derive(Debug, Clone, Copy)]
pub struct CommunityLabelStats {
    /// Communities (re)named by the LLM this run.
    pub labeled: usize,
    /// Communities whose LLM label was still valid (membership unchanged).
    pub reused: usize,
    /// Naming calls that failed — those communities keep their hub label.
    pub failed: usize,
}

/// Outcome of the `--deep` stage.
#[derive(Debug, Clone, Copy)]
pub struct DeepLinkStats {
    /// Files whose concept links were (re)computed this run.
    pub files_linked: usize,
    /// INFERRED concept edges written.
    pub links_added: usize,
    /// Files skipped because their cached links were still valid.
    pub files_cached: usize,
}

fn timestamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

mod export;
#[path = "graph_update.rs"]
mod graph_update;
pub(crate) use graph_update::{git_head_commit, tree_is_clean};
mod performance;
mod profile;
mod publish;
pub(crate) use profile::run_pipeline_using_profile_locked;
#[path = "semantic_pass.rs"]
mod semantic_pass;
mod stages;
pub(crate) use export::*;
pub(crate) use publish::*;
pub(crate) use stages::*;

pub fn run_pipeline(root: &Path) -> astria_core::Result<PipelineResult> {
    run_pipeline_with(root, true, false, false, false, None)
}

/// Run the pipeline with explicit dedup control (`--no-dedup`).
///
/// `label_communities` (`--label-communities`) names communities thematically
/// with one LLM call per changed community; `deep` (`--deep`) adds the
/// cached cross-file concept-linking pass. Both require a semantic backend.
/// `cli_version` is the npm package version of the calling driver, stamped
/// into the graph so `astria status` can report which release built it.
pub fn run_pipeline_with(
    root: &Path,
    dedup: bool,
    embed: bool,
    label_communities: bool,
    deep: bool,
    cli_version: Option<&str>,
) -> astria_core::Result<PipelineResult> {
    let root = root.canonicalize()?;
    let guard = astria_core::writer_lock::WriterLock::acquire(&root)?;
    run_pipeline_with_locked(
        &root,
        dedup,
        embed,
        label_communities,
        deep,
        cli_version,
        &guard,
    )
}

// Backend configuration and usage accounting are process-global. Keep their
// entire lifetime serialized, after acquiring the project's writer guard.
static PIPELINE_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) fn lock_pipeline_state() -> std::sync::MutexGuard<'static, ()> {
    PIPELINE_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The caller holds the writer guard across ingestion and publication.
pub fn run_pipeline_with_locked(
    root: &Path,
    dedup: bool,
    embed: bool,
    label_communities: bool,
    deep: bool,
    cli_version: Option<&str>,
    _guard: &astria_core::writer_lock::WriterLock,
) -> astria_core::Result<PipelineResult> {
    let _state = lock_pipeline_state();
    run_pipeline_under_state_lock(
        root,
        dedup,
        embed,
        label_communities,
        deep,
        cli_version,
        _guard,
    )
}

/// Called with the writer lock held, before recording a run or contacting
/// an optional enrichment backend. Includes hook, watch and profile updates.
pub(crate) fn check_writer_rules(db: &Connection) -> astria_core::Result<()> {
    let stored: Option<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'extraction_hash_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(version) = stored {
        astria_detect::freshness::check_rules(&version)?;
    }
    Ok(())
}

fn run_pipeline_under_state_lock(
    root: &Path,
    dedup: bool,
    embed: bool,
    label_communities: bool,
    deep: bool,
    cli_version: Option<&str>,
    _guard: &astria_core::writer_lock::WriterLock,
) -> astria_core::Result<PipelineResult> {
    let root = if root.exists() {
        root.canonicalize().map_err(astria_core::AstriaError::Io)?
    } else {
        return Err(astria_core::AstriaError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("path does not exist: {}", root.display()),
        )));
    };
    // Project language overrides (".astria.toml [languages]") must be in
    // place before discovery and extraction classify a single file.
    apply_language_overrides(&root);
    // Fresh accounting for every run: the budget is read once here
    // (ASTRIA_LLM_BUDGET, total tokens, 0 = unlimited) and the counters
    // start at zero so a run's printed spend is its own.
    astria_semantic::enrichment::reset_usage();
    astria_semantic::enrichment::configure_budget(astria_semantic::enrichment::budget_from_env());
    let astria_dir = astria_paths::astria_dir(&root)?;
    let db_path = astria_paths::db_path(&root)?;
    let db = db::open_db(&db_path)?;
    check_writer_rules(&db)?;

    // Stamp the build so stale graphs (e.g. written by an older globally
    // installed binary from a git hook) are detectable in the report.
    let this_version = env!("CARGO_PKG_VERSION");
    let stored_version: Option<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'pipeline_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    match &stored_version {
        Some(prev) if prev != this_version => {
            eprintln!("[astria] graph was last built by v{prev}, rebuilding with v{this_version}");
        }
        _ => {}
    }
    // The npm CLI version is the one users actually upgrade; warn when the
    // graph came from a different release so staleness is visible here too.
    if let Some(running) = cli_version {
        let stored_cli: Option<String> = db
            .query_row(
                "SELECT value FROM _meta WHERE key = 'astria_version'",
                [],
                |r| r.get(0),
            )
            .ok();
        if let Some(prev) = stored_cli {
            if prev != running {
                eprintln!(
                    "[astria] graph was last built by astria {prev}, this binary is astria {running}"
                );
            }
        }
    }

    let options = PipelineOptions {
        dedup,
        embed,
        label_communities,
        deep,
        cli_version,
    };
    let indexing_profile = profile::IndexingProfile::capture(&options)?;
    indexing_profile.validate_change(&root)?;

    // Record pipeline start (root is now canonicalized)
    let run_id: i64 = db.query_row(
        "INSERT INTO pipeline_runs (started_at, status) VALUES (?1, 'running') RETURNING id",
        rusqlite::params![timestamp()],
        |row| row.get(0),
    )?;

    let mut performance = performance::Performance::new();
    let result = run_pipeline_inner(&root, &db, &astria_dir, &options, &mut performance);
    if let Err(error) = performance.save(&astria_dir, &db, result.is_ok()) {
        eprintln!("warning: failed to write performance report: {error}");
    }

    // Record pipeline completion, including this run's measured LLM spend.
    let usage = astria_semantic::enrichment::usage_snapshot();
    let (status, files_processed, nodes_added, edges_added) = match &result {
        Ok(r) => (
            "completed",
            r.files_processed as i64,
            r.build_result.nodes_added as i64,
            r.build_result.edges_added as i64,
        ),
        Err(_) => ("failed", 0, 0, 0),
    };
    if let Err(e) = db.execute(
        "UPDATE pipeline_runs SET finished_at = ?1, status = ?2, files_processed = ?3, nodes_added = ?4, edges_added = ?5, llm_input_tokens = ?6, llm_output_tokens = ?7, llm_api_calls = ?8 WHERE id = ?9",
        rusqlite::params![
            timestamp(),
            status,
            files_processed,
            nodes_added,
            edges_added,
            usage.input as i64,
            usage.output as i64,
            usage.calls as i64,
            run_id
        ],
    ) {
        eprintln!("warning: failed to record pipeline status: {}", e);
    }

    // Surface the run's spend as `.astria/cost.json` (this run + lifetime
    // totals). Best-effort: a report write must never fail the build.
    if let Err(e) = crate::cost::write_cost_report(&astria_dir, &db, run_id) {
        eprintln!("warning: failed to write cost report: {}", e);
    }

    if result.is_ok() {
        indexing_profile.save(&root)?;
    }
    result
}

/// Options threaded from the napi bindings into the pipeline driver; kept
/// in one place so the driver never grows a long positional signature.
#[derive(Default)]
struct PipelineOptions<'a> {
    dedup: bool,
    embed: bool,
    label_communities: bool,
    deep: bool,
    cli_version: Option<&'a str>,
}

fn run_pipeline_inner(
    root: &Path,
    db: &Connection,
    astria_dir: &Path,
    options: &PipelineOptions,
    performance: &mut performance::Performance,
) -> astria_core::Result<PipelineResult> {
    if (options.label_communities || options.deep) && !astria_semantic::enrichment_enabled() {
        return Err(astria_core::AstriaError::Graph(
            "--label-communities and --deep require an explicit --backend or ASTRIA_LLM_BACKEND"
                .into(),
        ));
    }
    // A judge layers decisions on top of an engine; without an engine
    // there is nothing to judge.
    if astria_semantic::judge_from_env().is_some() && !astria_semantic::enrichment_enabled() {
        return Err(astria_core::AstriaError::Graph(
            "ASTRIA_LLM_JUDGE requires an explicit --backend or ASTRIA_LLM_BACKEND \
             (the judge wraps an engine; it cannot generate extractions)"
                .into(),
        ));
    }
    let initial_head = graph_update::git_head_commit(root);
    let detected = astria_detect::detect(root, db)?;
    performance.record("discovery");
    // Registered compiler indexes, refreshed first when the project asked
    // for it: a changed set republishes the graph below, bound or unbound.
    let scip_stage = crate::scip::stage(root, astria_dir, db);
    let configuration = semantic_pass::configuration()?;
    let build_configuration = format!("{configuration}:dedup={}", options.dedup);
    let previous_configuration: Option<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'build_configuration'",
            [],
            |row| row.get(0),
        )
        .ok();
    // Files whose external extraction was skipped last run (missing
    // tooling/credentials) are owed a retry: an unchanged tree must still
    // rebuild so installing the dependency is picked up.
    let pending_retry: Vec<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'pending_retry'",
            [],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    let files_processed = detected.new.len() + detected.changed.len();
    // F22: Google Workspace shortcuts (.gdoc/.gsheet/.gslides) never change
    // locally when the cloud document is edited, so content-hash detection
    // alone cannot see remote edits. The build decision probes the remote
    // revision for unchanged shortcuts; a moved revision forces a rebuild,
    // and the gws extractor re-fingerprints (and re-exports) on the cache
    // miss. An unreachable revision (offline, no credentials) leaves the
    // cached extraction standing — remote freshness requires connectivity,
    // and offline runs degrade to local hashes by design.
    let gws_stale = stale_workspace_shortcuts(root, db, &detected.unchanged);
    if gws_stale > 0 {
        eprintln!("[astria] {gws_stale} workspace document(s) changed remotely; refreshing");
    }
    let needs_build = files_processed > 0
        || !detected.removed.is_empty()
        || !pending_retry.is_empty()
        || gws_stale > 0
        || scip_stage.changed
        || previous_configuration.as_deref() != Some(build_configuration.as_str());
    if !needs_build {
        graph_update::refresh_commit(root, db, initial_head.as_deref())?;
    }
    performance.record("configuration_and_remote_freshness");
    // Reuse only a fully completed structural pass with unchanged generation,
    // policy and feedback. Enriched pipelines rerun to retry partial backend work.
    let derived_key = performance::derived_key(db, options)?;
    let structural = !options.embed
        && !options.deep
        && !options.label_communities
        && !astria_semantic::enrichment_enabled();
    let previous_derived: Option<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'completed_derived_key'",
            [],
            |r| r.get(0),
        )
        .ok();
    let current_generation: Option<String> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = 'graph_generation'",
            [],
            |r| r.get(0),
        )
        .ok();
    if !needs_build
        && structural
        && previous_derived.as_deref() == Some(&derived_key)
        && current_generation.as_deref().is_some_and(|generation| {
            astria_detect::freshness::artifacts_match(astria_dir, generation)
        })
    {
        let cluster_result = performance::stored_cluster(db)?;
        let analysis = astria_analyze::analyze(db)?;
        let report = std::fs::read_to_string(astria_dir.join("graph_report.md"))?;
        performance.reused_derived = true;
        performance.record("reuse_derived");
        return Ok(PipelineResult {
            build_result: astria_build::BuildResult {
                nodes_added: 0,
                edges_added: 0,
                duplicates_merged: 0,
            },
            cluster_result,
            analysis,
            report,
            files_processed: 0,
            semantic_cached: 0,
            semantic_gated: 0,
            llm_usage: astria_semantic::enrichment::usage_snapshot(),
            community_labels: None,
            deep_links: None,
        });
    }
    let mut derived_complete = true;
    // Resolve against the complete corpus, including cached raw facts for
    // unchanged callers. AST parsing still runs only on cache misses.
    let (build_result, semantic_stats) = if needs_build {
        let files = graph_update::corpus(root, &detected);
        let mut extractions = astria_extract::extract(&files, root, db)?;
        performance.record("extraction_and_references");
        // A registered compiler index resolves the calls the tree-sitter
        // resolvers leave inferred, before anything downstream reads them.
        let scip_bindings = if scip_stage.active() {
            let bindings = scip_stage.bind(root, &mut extractions);
            performance.record("scip_binding");
            bindings
        } else {
            Default::default()
        };
        let semantic_stats =
            semantic_pass::enrich_with_semantics(&files, &mut extractions, db, &configuration)?;
        performance.record("semantic_extraction");
        // Deferred extractions (unavailable media tooling, missing workspace
        // credentials) publish nothing this run and stay pending: their old
        // facts are preserved and the next run retries them. Only files
        // whose deferral is ACTIONABLE are deferred: a transcribable media
        // file can succeed once whisper is installed, a workspace shortcut
        // once credentials return. The engine also labels files with NO
        // extractor at all (svg/png/unknown binaries) as language "media" —
        // those can never succeed through the media route, so deferring
        // them would flag the graph dirty on every run forever and force a
        // full republish per no-op update.
        let deferred: Vec<std::path::PathBuf> = extractions
            .iter()
            .filter(|e| {
                if !e.nodes.is_empty() || !e.edges.is_empty() {
                    return false;
                }
                let ext = e
                    .file_path
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("");
                e.language == "gws"
                    || (e.language == "media" && astria_core::is_transcribable_extension(ext))
            })
            .map(|e| e.file_path.clone())
            .collect();
        let build_result = graph_update::publish(
            root,
            db,
            &detected,
            &extractions,
            &deferred,
            graph_update::Publication {
                build_configuration: &build_configuration,
                cli_version: options.cli_version,
                initial_head: initial_head.as_deref(),
            },
        )?;
        // After publish: the manifest rows it wrote must exist before their
        // per-file extraction status can land on them.
        record_extraction_status(root, db, &extractions);
        if scip_stage.active() {
            crate::scip::record(db, &scip_stage, &scip_bindings);
        }
        (build_result, semantic_stats)
    } else {
        (
            astria_build::BuildResult {
                nodes_added: 0,
                edges_added: 0,
                duplicates_merged: 0,
            },
            semantic_pass::SemanticPassStats {
                enriched: 0,
                cached: 0,
                gated: 0,
            },
        )
    };
    performance.record("core_publication");

    // Cross-layer linking: docs→packages, packages→entry files, napi FFI
    // imports→Rust functions. Deterministic DB passes (no LLM) that run over
    // the whole graph every pipeline, so incremental updates keep their
    // bridges even when only one side of a link changed. Deterministic from
    // graph content — when nothing upstream changed, the rewrite is
    // content-identical and does not advance the generation.
    match astria_build::crosslayer::link_cross_layer(db) {
        Ok(stats) => {
            let _ = db.execute(
                "INSERT OR REPLACE INTO _meta (key, value) VALUES ('last_crosslayer', ?1)",
                rusqlite::params![format!(
                    "ffi_bindings={} entry_points={} doc_refs={}",
                    stats.ffi_bindings, stats.entry_points, stats.doc_refs
                )],
            );
        }
        Err(e) => {
            derived_complete = false;
            eprintln!("warning: cross-layer linking failed: {e}");
        }
    };
    performance.record("cross_layer");

    // graph_mutated tracks whether THIS run committed a content change; each
    // contributing stage advances the generation immediately (see
    // advance_generation), and the flag decides whether the terminal stamp
    // mints a new generation or reuses the previous one.
    let mut graph_mutated = needs_build;

    // Entity dedup runs after build, before clustering — duplicate nodes
    // poison community detection and god-node rankings.
    let dedup_merged = if options.dedup {
        astria_build::dedup::dedup_nodes(db)?
    } else {
        0
    };
    if dedup_merged > 0 {
        graph_mutated = true;
        advance_generation(db)?;
    }
    if let Err(e) = db.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('last_dedup_merged', ?1)",
        rusqlite::params![dedup_merged.to_string()],
    ) {
        eprintln!("warning: failed to record dedup count: {}", e);
    }
    if let Err(e) = db.execute(
        "INSERT OR REPLACE INTO _meta (key, value) VALUES ('last_semantic_enriched', ?1)",
        rusqlite::params![semantic_stats.enriched.to_string()],
    ) {
        eprintln!("warning: failed to record semantic count: {}", e);
    }
    // Deep concept linking runs BEFORE embeddings and clustering so its
    // cross-file INFERRED edges shape both: concept nodes bridge files the
    // AST never connected.
    let deep_stats = deep_link_stage(db, root, options.deep)?;
    performance.record("deduplication_and_deep_links");
    if deep_stats.as_ref().is_some_and(|s| s.links_added > 0) {
        graph_mutated = true;
        advance_generation(db)?;
    }

    // Semantic similarity pass (local embeddings, no API key): embed new
    // nodes and regenerate similar_to edges BEFORE clustering so they shape
    // communities and analysis. The effective indexing policy controls this
    // stage; disabled embeddings also retract their vectors and relationships.
    let embeddings_before: i64 =
        db.query_row("SELECT COUNT(*) FROM node_embeddings", [], |r| r.get(0))?;
    let similar_before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE relation = 'similar_to'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    embed_stage(db, options.embed)?;
    let similar_after: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE relation = 'similar_to'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let embeddings_after: i64 =
        db.query_row("SELECT COUNT(*) FROM node_embeddings", [], |r| r.get(0))?;
    if similar_after != similar_before || embeddings_after != embeddings_before {
        graph_mutated = true;
        advance_generation(db)?;
    }
    performance.record("embeddings");

    // Feedback loop: promote query pairs that recurred across distinct
    // questions into learned edges. Best-effort — a failure here must not
    // block the build.
    match astria_query::promote_learned_edges(db, 2, 3) {
        Ok(n) if n > 0 => {
            graph_mutated = true;
            advance_generation(db)?;
            let _ = db.execute(
                "INSERT OR REPLACE INTO _meta (key, value) VALUES ('last_learned_edges', ?1)",
                rusqlite::params![n.to_string()],
            );
        }
        Ok(_) => {}
        Err(e) => {
            derived_complete = false;
            eprintln!("warning: learned-edge promotion failed: {e}");
        }
    }
    performance.record("learned_edges");

    // Clustering rewrites memberships every run even when the partition is
    // identical; only an assignment that actually CHANGED is a content
    // mutation (and must advance the generation — a later stage can still
    // fail after these writes commit).
    let memberships_before = community_assignments(db);
    let cluster_result = astria_cluster::cluster(db)?;
    if community_assignments(db) != memberships_before {
        graph_mutated = true;
        advance_generation(db)?;
    }
    performance.record("clustering");

    // Thematic community naming runs after clustering (fresh memberships)
    // and before hyperedges/wiki exports so every downstream surface —
    // report, MCP list_communities, graph.json — sees the good names.
    let label_stats = label_communities_stage(db, options.label_communities)?;
    performance.record("community_labels");
    if let Some(stats) = &label_stats {
        if stats.labeled > 0 || stats.failed > 0 {
            graph_mutated = true;
            advance_generation(db)?;
        }
    }

    // Hyperedges: deterministic N-ary groups (communities, shared references).
    // Best-effort — a failure here must not block the build.
    match astria_build::hyperedges::generate(db) {
        Ok(n) if n > 0 => {
            let _ = db.execute(
                "INSERT OR REPLACE INTO _meta (key, value) VALUES ('last_hyperedges', ?1)",
                rusqlite::params![n.to_string()],
            );
        }
        Ok(_) => {}
        Err(e) => {
            derived_complete = false;
            eprintln!("warning: hyperedge generation failed: {e}");
        }
    }
    performance.record("hyperedges");
    let mut analysis = astria_analyze::analyze(db)?;
    // Optional derived pass: a decision backend (Jev) may re-rank the
    // suggested questions so the report leads with the most useful ones.
    // Runs only when this run actually built the graph (the questions only
    // change with the graph) and is best-effort — a failure keeps the
    // generated order.
    if needs_build {
        if let Ok(backend) = astria_semantic::backend_from_env() {
            let permutation = backend.rank_questions(&analysis.suggested_questions);
            let questions = &analysis.suggested_questions;
            let mut seen = vec![false; questions.len()];
            let valid_permutation = permutation.len() == questions.len()
                && permutation
                    .iter()
                    .all(|&i| i < questions.len() && !std::mem::replace(&mut seen[i], true));
            if valid_permutation {
                analysis.suggested_questions = permutation
                    .into_iter()
                    .map(|i| questions[i].clone())
                    .collect();
            } else {
                eprintln!(
                    "warning: question ranking returned an invalid permutation; keeping the generated order"
                );
            }
        }
    }
    let report = astria_report::generate_report(db, &analysis)?;
    performance.record("analysis_and_report");

    // One publication workflow: terminal generation stamp (fresh only when
    // the run mutated the graph), report footer, and graph.json all carry
    // the same generation, and the sidecar stamp lands with them.
    publish_artifacts(db, astria_dir, &report, graph_mutated)?;
    performance.record("artifacts");
    if structural && derived_complete {
        db.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES ('completed_derived_key', ?1)",
            [performance::derived_key(db, options)?],
        )?;
    }

    Ok(PipelineResult {
        build_result,
        cluster_result,
        analysis,
        report,
        files_processed,
        semantic_cached: semantic_stats.cached,
        semantic_gated: semantic_stats.gated,
        llm_usage: astria_semantic::enrichment::usage_snapshot(),
        community_labels: label_stats,
        deep_links: deep_stats,
    })
}

/// Per-file extraction completeness into the manifest: complete/partial/
/// unsupported/skipped/suspicious-empty plus parser-error notes, keyed the
/// same way `update_manifest` keys rows (root-relative, normalized). A
/// row that is not updated here keeps its previous status — correct for
/// unchanged files, whose extraction was not re-run.
fn record_extraction_status(
    root: &Path,
    db: &Connection,
    extractions: &[astria_extract::Extraction],
) {
    let mut stmt = match db.prepare(
        "UPDATE file_manifest SET extraction_status = ?1, extraction_notes = ?2 WHERE file_path = ?3",
    ) {
        Ok(stmt) => stmt,
        Err(e) => {
            eprintln!("warning: cannot record extraction status: {e}");
            return;
        }
    };
    for extraction in extractions {
        let relative = extraction
            .file_path
            .strip_prefix(root)
            .unwrap_or(&extraction.file_path);
        let key = astria_paths::normalize(relative);
        let notes = serde_json::to_string(&extraction.notes).unwrap_or_else(|_| "[]".into());
        if let Err(e) = stmt.execute(rusqlite::params![extraction.status.as_str(), notes, key,]) {
            eprintln!(
                "warning: failed to record extraction status for {}: {e}",
                extraction.file_path.display()
            );
        }
    }
}

/// Load `[languages]` extension overrides from the project's `.astria.toml`
/// and install them process-wide: a repo whose `.inc` files are PHP sources
/// (or whose `.tpl` templates are TypeScript) can say so once and
/// discovery, parser selection, watch, and extraction-cache identity all
/// follow. Invalid entries warn and are skipped; a missing file means no
/// overrides. Remapping an extension re-extracts exactly its files — the
/// extraction cache key embeds the language name.
pub fn apply_language_overrides(root: &Path) {
    let path = root.join(".astria.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let parsed: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(e) => {
            eprintln!("warning: {} failed to parse: {e}", path.display());
            return;
        }
    };
    let Some(section) = parsed.get("languages") else {
        return;
    };
    let Some(table) = section.as_table() else {
        eprintln!(
            "warning: {}: [languages] must be a table of \".ext\" = \"Language\" entries",
            path.display()
        );
        return;
    };
    let entries: Vec<(String, String)> = table
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
        .collect();
    let (map, warnings) = astria_core::languages::parse_extension_overrides(&entries);
    for warning in warnings {
        eprintln!("warning: {}: {warning}", path.display());
    }
    if map.is_empty() {
        astria_core::languages::clear_extension_overrides();
    } else {
        eprintln!(
            "[astria] language overrides: {}",
            map.iter()
                .map(|(ext, id)| format!(".{ext} → {}", id.registration().name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        astria_core::languages::set_extension_overrides(map);
    }
}

/// Open an existing graph database. Unlike `db::open_db`, this never creates
/// anything — a missing graph is a hard error so read-only commands (stats,
/// query, explain, export, ...) fail loudly instead of silently materializing
/// an empty `.astria/` directory wherever they were pointed.
pub fn load_graph_db(root: &Path) -> astria_core::Result<Connection> {
    let p = root.join(".astria").join("db.sqlite");
    if !p.exists() {
        return Err(astria_core::AstriaError::Graph(format!(
            "No graph found at {} — run `astria setup` (or `astria run <path>`) first",
            p.display()
        )));
    }
    // Read-only commands must classify files with the same overrides the
    // build used (risk snapshots, freshness) — cheap, and a no-op without
    // a config file.
    apply_language_overrides(root);
    db::open_db(&p)
}

/// Planning and diagnostics must never run schema migrations or create a graph.
pub fn inspect_graph_db(root: &Path) -> rusqlite::Result<Connection> {
    apply_language_overrides(root);
    Connection::open_with_flags(
        root.join(".astria").join("db.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
}

/// Open a graph database from either a repo root (`<root>/.astria/db.sqlite`)
/// or a direct path to a `.sqlite` file — lets `query`/`explain`/`path` run
/// against the cross-repo global store via `--graph <path>`. Returns the
/// connection and the db file's parent directory (the `.astria` dir, when
/// known) for stamp/feedback writing.
pub fn load_graph_db_flexible(path: &Path) -> astria_core::Result<(Connection, Option<PathBuf>)> {
    if path.is_file() {
        return Ok((db::open_db(path)?, path.parent().map(|p| p.to_path_buf())));
    }
    let repo_db = path.join(".astria").join("db.sqlite");
    if repo_db.exists() {
        apply_language_overrides(path);
        return Ok((
            db::open_db(&repo_db)?,
            Some(repo_db.parent().unwrap().to_path_buf()),
        ));
    }
    Err(astria_core::AstriaError::Graph(format!(
        "No graph found at {} — pass a repo root or a graph .sqlite file",
        path.display()
    )))
}

/// After a successful query/explain/path: append the env-gated JSONL query
/// log and refresh the orientation stamp that `hook-guard read --strict`
/// uses to suppress blocking. Both are best-effort and fail silent.
pub fn record_query_feedback(
    astria_dir: Option<&Path>,
    kind: &str,
    question: &str,
    nodes: usize,
    duration_ms: u128,
) {
    // Orientation stamp (fresh on every query → hook strict TTL).
    if let Some(dir) = astria_dir {
        let cache = dir.join("cache");
        if cache.is_dir() || std::fs::create_dir_all(&cache).is_ok() {
            let stamp = format!(
                "{}\t{}\t{}\t{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                kind,
                nodes,
                duration_ms
            );
            let _ = std::fs::write(cache.join("last_query_stamp"), stamp);
        }
    }

    // JSONL query log (off by default, matching upstream #1797).
    if astria_core::env_var("QUERY_LOG_DISABLE").as_deref() == Some("1") {
        return;
    }
    let path = match astria_core::env_var("QUERY_LOG") {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => {
            if astria_core::env_var("QUERY_LOG_ENABLE").as_deref() != Some("1") {
                return;
            }
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_else(|_| ".".to_string());
            std::path::PathBuf::from(home)
                .join(".cache")
                .join("astria-queries.log")
        }
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!(
        "{{\"ts\":{},\"kind\":{:?},\"question\":{:?},\"nodes\":{},\"duration_ms\":{}}}\n",
        ts, kind, question, nodes, duration_ms
    );
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Project-level query defaults from `.astria.toml`'s `[query]` section:
/// `budget` (1..=100_000 tokens) and `depth` (0..=32 hops) — the same clamps
/// the MCP schema enforces. Explicit CLI flags always win over these values;
/// a malformed file, section, or entry leaves that default unset (the caller
/// falls back to the built-in) and reports why through `warning`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct QueryDefaults {
    pub budget: Option<u32>,
    pub depth: Option<u32>,
    pub warning: Option<String>,
}

/// The inclusive upper bounds a `[query]` entry must satisfy, kept identical
/// to the MCP tool schema so a config accepted here is accepted there too.
const QUERY_BUDGET_MAX: u32 = 100_000;
const QUERY_DEPTH_MAX: u32 = 32;

/// Read `[query]` defaults from `<root>/.astria.toml`. A missing file or a
/// missing `[query]` section is not an error: both mean "use the built-in
/// defaults" with no warning.
pub fn read_query_defaults(root: &Path) -> QueryDefaults {
    let path = root.join(".astria.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return QueryDefaults::default();
    };
    let parsed: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(e) => {
            return QueryDefaults {
                warning: Some(format!("{} failed to parse: {e}", path.display())),
                ..QueryDefaults::default()
            };
        }
    };
    let Some(section) = parsed.get("query") else {
        return QueryDefaults::default();
    };
    let Some(table) = section.as_table() else {
        return QueryDefaults {
            warning: Some(format!(
                "{}: [query] must be a table of budget/depth entries",
                path.display()
            )),
            ..QueryDefaults::default()
        };
    };
    let mut defaults = QueryDefaults::default();
    let mut problems: Vec<String> = Vec::new();
    // depth 0 is a legal value even though budget's floor is 1; both share
    // an inclusive upper bound so one entry helper covers them.
    let mut entry = |value: &toml::Value, name: &str, max: u32| -> Option<u32> {
        match value.as_integer() {
            Some(n) if (1..=max as i64).contains(&n) => Some(n as u32),
            Some(0) if name == "depth" => Some(0),
            Some(n) => {
                problems.push(format!("[query] {name} = {n} is outside the allowed range"));
                None
            }
            None => {
                problems.push(format!(
                    "[query] {name} must be an integer, found {}",
                    value.type_str()
                ));
                None
            }
        }
    };
    if let Some(value) = table.get("budget") {
        defaults.budget = entry(value, "budget", QUERY_BUDGET_MAX);
    }
    if let Some(value) = table.get("depth") {
        defaults.depth = entry(value, "depth", QUERY_DEPTH_MAX);
    }
    if !problems.is_empty() {
        defaults.warning = Some(format!(
            "{}: {} (using built-in defaults for those settings)",
            path.display(),
            problems.join("; ")
        ));
    }
    defaults
}

#[cfg(test)]
mod tests {
    use super::*;
    use astria_semantic::SemanticBackend;
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // The stages take `fn()` factories, so the stub reads its canned
    // replies from statics. Each `complete()` call pops the next reply;
    // an empty queue fails the call like a real backend outage would.
    static REPLIES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    // One static stub shared by every test: serialize the tests that
    // consume replies or assert on the shared counters.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct StubBackend;

    impl SemanticBackend for StubBackend {
        fn extract_semantic(
            &self,
            _content: &str,
            _file_type: &str,
        ) -> astria_core::Result<astria_semantic::SemanticExtraction> {
            Ok(astria_semantic::SemanticExtraction::empty())
        }

        fn complete(&self, _system: &str, _user: &str) -> astria_core::Result<String> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            let mut queue = REPLIES.lock().unwrap();
            match queue.is_empty() {
                true => Err(astria_core::AstriaError::Graph(
                    "stub reply queue empty".into(),
                )),
                false => Ok(queue.remove(0)),
            }
        }
    }

    fn stub_factory() -> astria_core::Result<Box<dyn SemanticBackend>> {
        Ok(Box::new(StubBackend))
    }

    fn push_replies(replies: &[&str]) {
        REPLIES
            .lock()
            .unwrap()
            .extend(replies.iter().map(|s| s.to_string()));
    }

    fn calls() -> usize {
        CALLS.load(Ordering::SeqCst)
    }

    fn reset_stubs() {
        REPLIES.lock().unwrap().clear();
        CALLS.store(0, Ordering::SeqCst);
        astria_semantic::enrichment::reset_usage();
        astria_semantic::enrichment::configure_budget(0);
    }

    fn seed_community_graph(db: &Connection) {
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file, degree_centrality) VALUES
                ('a', 'parse_config_file', 'code', 'cfg.py', 3.0),
                ('b', 'read_config', 'code', 'cfg.py', 2.0),
                ('c', 'load_settings', 'code', 'cfg.py', 2.0),
                ('d', 'settings_cache', 'code', 'cfg.py', 1.0);
             INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('a', 'b', 'calls', 'EXTRACTED', 'cfg.py'),
                ('b', 'c', 'calls', 'EXTRACTED', 'cfg.py'),
                ('c', 'd', 'calls', 'EXTRACTED', 'cfg.py');",
        )
        .unwrap();
        astria_cluster::cluster(db).unwrap();
    }

    #[test]
    fn extraction_status_recorded_into_manifest() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("ok.rs");
        let bad = dir.path().join("broken.rs");
        std::fs::write(
            &good,
            b"fn a() {}
",
        )
        .unwrap();
        std::fs::write(
            &bad,
            b"fn b() {
",
        )
        .unwrap();
        let db = astria_core::db::open_db_in_memory().unwrap();
        for file in [&good, &bad] {
            db.execute(
                "INSERT INTO file_manifest (file_path, content_hash, file_type, language, last_seen_at, size_bytes)
                 VALUES (?1, 'h', 'Code', 'Rust', '0', 1)",
                rusqlite::params![astria_paths::normalize(
                    file.strip_prefix(dir.path()).unwrap_or(file)
                )],
            )
            .unwrap();
        }
        let extractions =
            astria_extract::extract(&[good.clone(), bad.clone()], dir.path(), &db).unwrap();
        record_extraction_status(dir.path(), &db, &extractions);
        let (status, notes): (String, Option<String>) = db
            .query_row(
                "SELECT extraction_status, extraction_notes FROM file_manifest WHERE file_path = ?1",
                rusqlite::params![astria_paths::normalize(
                    good.strip_prefix(dir.path()).unwrap_or(&good)
                )],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "complete");
        assert!(notes.is_none() || notes.as_deref() == Some("[]"));
        let (status, _): (String, Option<String>) = db
            .query_row(
                "SELECT extraction_status, extraction_notes FROM file_manifest WHERE file_path = ?1",
                rusqlite::params![astria_paths::normalize(
                    bad.strip_prefix(dir.path()).unwrap_or(&bad)
                )],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "partial", "broken syntax must surface as partial");
    }

    #[test]
    fn astria_toml_language_overrides_remap_extraction() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // .inc is Pascal/Delphi by default; this project says it is PHP.
        // Extraction must classify the file as PHP and carry that language
        // into the stored node set.
        std::fs::write(
            dir.path().join(".astria.toml"),
            "[languages]
\".inc\" = \"PHP\"
",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("header.inc"),
            "<?php
function theme_header() {
  render_brand();
}
",
        )
        .unwrap();

        apply_language_overrides(dir.path());
        assert_eq!(
            astria_core::languages::for_extension(".inc").map(|l| l.name),
            Some("PHP")
        );
        let db = astria_core::db::open_db_in_memory().unwrap();
        let extracted =
            astria_extract::extract(&[dir.path().join("header.inc")], dir.path(), &db).unwrap();
        assert_eq!(extracted[0].language, "PHP");
        assert!(
            extracted[0]
                .nodes
                .iter()
                .any(|n| n.label.contains("theme_header")),
            "PHP function should be extracted: {:?}",
            extracted[0].nodes
        );
        astria_core::languages::clear_extension_overrides();
        assert_eq!(
            astria_core::languages::for_extension(".inc").map(|l| l.name),
            Some("Pascal/Delphi")
        );
    }

    #[test]
    fn labeling_replaces_hub_label_and_caches_on_membership() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let db = astria_core::db::open_db_in_memory().unwrap();
        seed_community_graph(&db);
        push_replies(&[
            r#"{"label": "Configuration Loading", "summary": "Reads and caches settings."}"#,
        ]);

        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.labeled, 1, "the one community got named");
        let (label, summary, source): (String, Option<String>, String) = db
            .query_row(
                "SELECT label, summary, label_source FROM communities LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(label, "Configuration Loading");
        assert_eq!(summary.as_deref(), Some("Reads and caches settings."));
        assert_eq!(source, "llm");

        // Second run, unchanged membership: served from member_hash, no call.
        let calls_before = calls();
        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.reused, 1);
        assert_eq!(stats.labeled, 0);
        assert_eq!(calls(), calls_before, "cache hit must not spend a call");
        reset_stubs();
    }

    #[test]
    fn labeling_skips_tiny_communities() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let db = astria_core::db::open_db_in_memory().unwrap();
        // Two nodes, one edge: a valid but 2-node community.
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES
                ('x', 'small_one', 'code', 's.py'), ('y', 'small_two', 'code', 's.py');
             INSERT INTO edges (source, target, relation, confidence, source_file) VALUES
                ('x', 'y', 'calls', 'EXTRACTED', 's.py');",
        )
        .unwrap();
        astria_cluster::cluster(&db).unwrap();
        push_replies(&[r#"{"label": "Tiny", "summary": "should never be asked"}"#]);

        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.labeled, 0, "2-node communities keep source labels");
        assert_eq!(calls(), 0);
        reset_stubs();
    }

    #[test]
    fn labeling_failure_keeps_source_label() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let db = astria_core::db::open_db_in_memory().unwrap();
        seed_community_graph(&db);
        // Empty reply queue -> complete() errors for the community.
        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.failed, 1);
        let (label, source): (String, String) = db
            .query_row(
                "SELECT label, label_source FROM communities LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            source, "source",
            "failed naming must not leave provenance 'llm'"
        );
        assert!(!label.is_empty(), "source module label survives");
        reset_stubs();
    }

    #[test]
    fn labeling_respects_per_run_call_cap() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let db = astria_core::db::open_db_in_memory().unwrap();
        // Four disconnected chains -> at least four communities.
        for chain in 0..4 {
            let base = chain * 4;
            let mut sql = String::new();
            for i in 0..4 {
                sql.push_str(&format!(
                    "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('c{base}_{i}', 'config_loader_{base}_{i}', 'code', 'f.py');\n"
                ));
            }
            for i in 0..3 {
                let next = i + 1;
                sql.push_str(&format!(
                    "INSERT INTO edges (source, target, relation, confidence, source_file) VALUES ('c{base}_{i}', 'c{base}_{next}', 'calls', 'EXTRACTED', 'f.py');\n"
                ));
            }
            db.execute_batch(&sql).unwrap();
        }
        astria_cluster::cluster(&db).unwrap();
        let replies: Vec<String> = (0..16)
            .map(|_| r#"{"label": "Group", "summary": "s"}"#.to_string())
            .collect();
        *REPLIES.lock().unwrap() = replies;
        std::env::set_var("ASTRIA_LLM_COMMUNITY_MAX", "2");
        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        std::env::remove_var("ASTRIA_LLM_COMMUNITY_MAX");
        assert_eq!(stats.labeled, 2, "cap stops the run after 2 calls");
        assert_eq!(calls(), 2);
        reset_stubs();
    }

    #[test]
    fn budget_stops_labeling_before_any_call() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        astria_semantic::enrichment::configure_budget(1);
        astria_semantic::enrichment::record_usage(&serde_json::json!(
            {"usage": {"prompt_tokens": 5, "completion_tokens": 5}}
        ));
        let db = astria_core::db::open_db_in_memory().unwrap();
        seed_community_graph(&db);
        let stats = label_communities_stage_with(&db, true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.labeled, 0);
        assert_eq!(calls(), 0, "exhausted budget must spend nothing");
        reset_stubs();
    }

    fn seed_deep_graph(db: &Connection, root: &Path) -> PathBuf {
        let file = root.join("auth.rs");
        std::fs::write(&file, "pub fn login() {}\n").unwrap();
        let path_str = astria_paths::normalize(&file);
        let mut hasher = Sha256::new();
        hasher.update(b"pub fn login() {}\n");
        let hash = format!("{:x}", hasher.finalize());
        db.execute_batch(&format!(
            "INSERT INTO nodes (id, label, file_type, source_file, degree_centrality) VALUES
                ('auth_login', 'login()', 'code', '{path_str}', 2.0),
                ('auth_verify', 'verify_token()', 'code', '{path_str}', 1.0),
                ('concept_auth', 'Authentication', 'concept', 'concepts', 5.0),
                ('concept_jwt', 'JWT tokens', 'concept', 'concepts', 3.0);
             INSERT INTO file_manifest (file_path, content_hash, file_type, last_seen_at, size_bytes)
                VALUES ('{path_str}', '{hash}', 'code', '0', 17);"
        ))
        .unwrap();
        file
    }

    #[test]
    fn unextractable_binaries_do_not_keep_the_graph_dirty() {
        // Files with no extractor at all (svg/png/unknown binaries) get an
        // empty language="media" extraction from the engine. They must NOT
        // be counted as deferred media waiting on tooling: nothing can make
        // them succeed through the media route, so deferring them would
        // republish the entire graph on every no-op update forever.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("logo.svg"), b"<svg/>").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "pub fn entry() {}\n").unwrap();

        let first = run_pipeline_with(dir.path(), true, false, false, false, None).unwrap();
        assert!(first.build_result.nodes_added > 0, "first run builds");

        let second = run_pipeline_with(dir.path(), true, false, false, false, None).unwrap();
        assert_eq!(
            second.build_result.nodes_added, 0,
            "no-op update must skip the rebuild: pending_retry must not hold \
             unextractable binaries"
        );
    }

    #[test]
    fn deep_linking_writes_inferred_edges_then_caches() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let dir = tempfile::tempdir().unwrap();
        let db = astria_core::db::open_db_in_memory().unwrap();
        seed_deep_graph(&db, dir.path());
        push_replies(&[r#"{"links": [
            {"symbol": "login()", "concept": "concept_auth", "relation": "implements"},
            {"symbol": "verify_token()", "concept": "concept_jwt", "relation": "uses"},
            {"symbol": "ghost()", "concept": "concept_auth", "relation": "uses"},
            {"symbol": "login()", "concept": "concept_missing", "relation": "uses"}
        ]}"#]);

        let stats = deep_link_stage_with(&db, dir.path(), true, stub_factory)
            .unwrap()
            .unwrap();
        // ghost() is not a node label in the file; concept_missing is not a
        // concept id — both dropped, two real links written.
        assert_eq!(stats.files_linked, 1);
        assert_eq!(stats.links_added, 2);
        let (rel, conf, ctx): (String, String, Option<String>) = db
            .query_row(
                "SELECT relation, confidence, context FROM edges WHERE source = 'auth_login'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((rel.as_str(), conf.as_str()), ("implements", "INFERRED"));
        assert_eq!(ctx.as_deref(), Some("deep"));

        // Re-run on the unchanged file: cache hit, edges untouched, no calls.
        let calls_before = calls();
        let stats = deep_link_stage_with(&db, dir.path(), true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.files_cached, 1);
        assert_eq!(calls(), calls_before);
        let edges: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM edges WHERE context = 'deep'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 2);
        reset_stubs();
    }

    #[test]
    fn deep_linking_replaces_stale_links_on_hash_change() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let dir = tempfile::tempdir().unwrap();
        let db = astria_core::db::open_db_in_memory().unwrap();
        let file = seed_deep_graph(&db, dir.path());
        push_replies(&[r#"{"links": [
            {"symbol": "login()", "concept": "concept_auth", "relation": "uses"}
        ]}"#]);
        let stats = deep_link_stage_with(&db, dir.path(), true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.links_added, 1);

        // File content changes -> new hash -> fresh (re)link, old edges gone.
        std::fs::write(&file, "pub fn login() {}\npub fn logout() {}\n").unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let hash = format!("{:x}", hasher.finalize());
        let path_str = astria_paths::normalize(&file);
        db.execute(
            "UPDATE file_manifest SET content_hash = ?1 WHERE file_path = ?2",
            rusqlite::params![hash, path_str],
        )
        .unwrap();
        db.execute(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('auth_logout', 'logout()', 'code', ?1)",
            rusqlite::params![path_str],
        )
        .unwrap();
        push_replies(&[r#"{"links": [
            {"symbol": "logout()", "concept": "concept_auth", "relation": "uses"}
        ]}"#]);
        let stats = deep_link_stage_with(&db, dir.path(), true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.files_linked, 1);
        let (count, labels): (i64, String) = db
            .query_row(
                "SELECT COUNT(*), COALESCE(GROUP_CONCAT(source), '') FROM edges WHERE context = 'deep'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(count, 1, "stale links replaced, not accumulated");
        assert_eq!(labels, "auth_logout");
        reset_stubs();
    }

    #[test]
    fn deep_linking_without_concepts_reports_and_skips() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_stubs();
        let dir = tempfile::tempdir().unwrap();
        let db = astria_core::db::open_db_in_memory().unwrap();
        // Only code nodes: nothing to link against.
        let file = dir.path().join("solo.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let path_str = astria_paths::normalize(&file);
        db.execute_batch(&format!(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('solo_main', 'main()', 'code', '{path_str}');
             INSERT INTO file_manifest (file_path, content_hash, file_type, last_seen_at, size_bytes)
                VALUES ('{path_str}', 'h', 'code', '0', 13);"
        ))
        .unwrap();
        let stats = deep_link_stage_with(&db, dir.path(), true, stub_factory)
            .unwrap()
            .unwrap();
        assert_eq!(stats.files_linked, 0);
        assert_eq!(calls(), 0);
        reset_stubs();
    }

    #[test]
    fn stages_refuse_to_run_without_a_backend() {
        let _guard = TEST_LOCK.lock().unwrap();
        // A factory that always fails -> loud error, not a silent no-op.
        fn broken_factory() -> astria_core::Result<Box<dyn SemanticBackend>> {
            Err(astria_core::AstriaError::Graph("no key".into()))
        }
        let db = astria_core::db::open_db_in_memory().unwrap();
        assert!(label_communities_stage_with(&db, true, broken_factory).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(deep_link_stage_with(&db, dir.path(), true, broken_factory).is_err());
        // Not requested -> no error, no work.
        assert!(label_communities_stage_with(&db, false, broken_factory)
            .unwrap()
            .is_none());
        assert!(deep_link_stage_with(&db, dir.path(), false, broken_factory)
            .unwrap()
            .is_none());
    }

    #[test]
    fn advance_generation_replaces_any_previous_stamp() {
        // The failure-path contract: a mid-run stage that committed a content
        // change must leave a generation NO cache can mistake for the
        // previous publication's.
        let db = astria_core::db::open_db_in_memory().unwrap();
        db.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES ('graph_generation', 'stale')",
            [],
        )
        .unwrap();
        advance_generation(&db).unwrap();
        let stamp: String = db
            .query_row(
                "SELECT value FROM _meta WHERE key = 'graph_generation'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(stamp, "stale");
        assert!(!stamp.is_empty());
    }

    #[test]
    fn terminal_stamp_reuses_generation_on_unchanged_runs() {
        let dir = tempfile::tempdir().unwrap();
        let db = astria_core::db::open_db_in_memory().unwrap();
        db.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES ('graph_generation', 'keep:me')",
            [],
        )
        .unwrap();
        // Unchanged run: the publication identity stays stable so caches and
        // artifacts keep describing the same generation.
        assert_eq!(stamp_generation(&db, dir.path(), false).unwrap(), "keep:me");
        // Mutated run (or a legacy DB with no stamp): mint a fresh one.
        let minted = stamp_generation(&db, dir.path(), true).unwrap();
        assert_ne!(minted, "keep:me");
        assert!(dir.path().join("generation.txt").exists());
    }

    #[test]
    fn community_assignments_reflect_membership_writes() {
        let db = astria_core::db::open_db_in_memory().unwrap();
        db.execute_batch(
            "INSERT INTO nodes (id, label, file_type, source_file) VALUES ('a', 'A', 'code', 'f.py')",
        )
        .unwrap();
        let before = community_assignments(&db);
        assert_eq!(before.get("a"), Some(&None));
        db.execute("UPDATE nodes SET community = 3 WHERE id = 'a'", [])
            .unwrap();
        let after = community_assignments(&db);
        assert_ne!(before, after, "membership writes must be detectable");
        assert_eq!(after.get("a"), Some(&Some(3)));
    }

    #[test]
    fn query_defaults_missing_file_or_section_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        // No .astria.toml at all.
        assert_eq!(read_query_defaults(dir.path()), QueryDefaults::default());
        // A file with other sections but no [query].
        std::fs::write(
            dir.path().join(".astria.toml"),
            "[languages]
",
        )
        .unwrap();
        assert_eq!(read_query_defaults(dir.path()), QueryDefaults::default());
    }

    #[test]
    fn query_defaults_reads_budget_and_depth() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".astria.toml"),
            "[query]
budget = 3500
depth = 4
",
        )
        .unwrap();
        let defaults = read_query_defaults(dir.path());
        assert_eq!(defaults.budget, Some(3500));
        assert_eq!(defaults.depth, Some(4));
        assert_eq!(defaults.warning, None);
    }

    #[test]
    fn query_defaults_depth_zero_is_legal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".astria.toml"),
            "[query]
depth = 0
",
        )
        .unwrap();
        let defaults = read_query_defaults(dir.path());
        assert_eq!(defaults.depth, Some(0));
        assert_eq!(defaults.warning, None);
    }

    #[test]
    fn query_defaults_malformed_entries_warn_and_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".astria.toml"),
            "[query]
budget = \"lots\"
depth = 99
",
        )
        .unwrap();
        let defaults = read_query_defaults(dir.path());
        assert_eq!(defaults.budget, None);
        assert_eq!(defaults.depth, None);
        let warning = defaults.warning.expect("malformed entries must warn");
        assert!(warning.contains("budget must be an integer"), "{warning}");
        assert!(warning.contains("depth = 99"), "{warning}");
    }

    #[test]
    fn query_defaults_non_table_section_warns() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".astria.toml"),
            "query = 3
",
        )
        .unwrap();
        let defaults = read_query_defaults(dir.path());
        assert_eq!(defaults.budget, None);
        assert!(defaults
            .warning
            .as_deref()
            .unwrap_or_default()
            .contains("[query] must be a table"));
    }
}
