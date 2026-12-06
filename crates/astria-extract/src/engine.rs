// engine: extraction orchestrator. Routes each file to the right extractor
// (AST walkers for code, plain-text extractors for docs, manifest ingestion),
// consults the extraction cache, and finally resolves cross-file references.
//
// The per-concern implementations live in sibling modules:
// - `naming`   — stable node/target id construction
// - `cache`    — extraction_cache table access and content hashing
// - `walkers`  — tree-sitter structural + call-graph extraction
// - `docs`     — markdown / plain-text / RST extraction
// - `refs`     — cross-file call/import target resolution

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::cache::{check_cache, file_hash, save_cache};
use crate::docs::{
    extract_html, extract_markdown, extract_markdown_from_string, extract_rst, extract_text_file,
};
use crate::langs;
use crate::schema::{Extraction, ExtractionStatus};
use crate::walkers::extract_single;
use astria_audio::TranscribeError;
use astria_core::AstriaError;
use astria_gws::GwsError;

/// Store the document layer's converted text for a binary format (PDF,
/// office, workspace export, media transcript), keyed by content hash: the
/// semantic pass enriches exactly this text instead of re-reading the raw
/// bytes.
fn save_derived_text(db: &Connection, file_path: &Path, hash: &str, text: &str) {
    let text = astria_core::security::redact_secrets(text);
    let key = astria_paths::normalize(file_path);
    if let Err(e) = db.execute(
        "INSERT OR REPLACE INTO derived_text (file_path, content_hash, text) VALUES (?1, ?2, ?3)",
        rusqlite::params![key, hash, text],
    ) {
        eprintln!(
            "warning: failed to store derived text for {}: {e}",
            file_path.display()
        );
    }
}

pub fn extract(
    files: &[PathBuf],
    root: &Path,
    db: &Connection,
) -> Result<Vec<Extraction>, AstriaError> {
    let mut results = extract_inner(files, root, db)?;
    for extraction in &mut results {
        crate::cache::sanitize_retained_text(extraction);
    }
    Ok(results)
}

fn extract_inner(
    files: &[PathBuf],
    root: &Path,
    db: &Connection,
) -> Result<Vec<Extraction>, AstriaError> {
    let mut results = Vec::new();
    // Distinct transcription-unavailable causes already reported this run:
    // one actionable notice per cause, not one per media file.
    let mut transcription_notices: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    for file_path in files {
        let extension = file_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let ext = extension.as_str();

        // Node-id prefixes must come from the path relative to the scanned
        // root, never from the caller's CWD-joined path: identical content
        // at different roots (relocated checkouts, clones) must produce
        // identical ids or merge/diff mismatch every node.
        let naming = file_path.strip_prefix(root).unwrap_or(file_path);

        let hash = file_hash(file_path)?;

        // Manifests: deterministic package/dependency ingestion, no AST
        if crate::manifest::is_manifest(file_path) {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let extraction = crate::manifest::extract_manifest(file_path, root);
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // Markdown: plain-text extraction (no tree-sitter)
        if ext == "md" || ext == "mdx" || ext == "qmd" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let extraction = extract_markdown(file_path, naming)?;
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // PDF: extract text via astria-pdf, then parse as markdown
        if ext == "pdf" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let md_text = astria_pdf::extract_to_markdown(file_path)?;
            let extraction = extract_markdown_from_string(file_path, "pdf", &md_text, naming);
            save_derived_text(db, file_path, &hash, &md_text);
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // Office docs (.docx/.xlsx): extract via astria-office, then parse
        // as markdown - the same shape as the PDF route above. Deterministic,
        // so results are cached.
        if ext == "docx" || ext == "xlsx" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let md_text = astria_office::extract_to_markdown(file_path)?;
            let extraction = extract_markdown_from_string(file_path, "office", &md_text, naming);
            save_derived_text(db, file_path, &hash, &md_text);
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // Google Workspace shortcuts (.gdoc/.gsheet/.gslides): resolve
        // the Drive link, export via the Drive API, parse as markdown.
        // Missing credentials or a failed export degrade to a notice and
        // an UNcached empty extraction (same shape as the whisper route).
        if matches!(ext, "gdoc" | "gsheet" | "gslides") {
            // The local shortcut bytes never change when the cloud document
            // is edited; the cache fingerprint therefore includes the
            // remote revision when one is reachable (online refresh).
            // Offline it falls back to the local hash: the cached
            // extraction stands until credentials return.
            let hash = match astria_gws::remote_revision(file_path) {
                Some(rev) => format!("{hash}:gws-rev:{rev}"),
                None => hash,
            };
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            match astria_gws::export_to_markdown(file_path) {
                Ok(md_text) => {
                    save_derived_text(db, file_path, &hash, &md_text);
                    let extraction =
                        extract_markdown_from_string(file_path, "gws", &md_text, naming);
                    save_cache(db, file_path, &hash, &extraction);
                    results.push(extraction);
                }
                Err(GwsError::Unavailable(notice)) => {
                    if transcription_notices.insert(notice.clone()) {
                        eprintln!("[astria] google workspace skipped: {notice}");
                    }
                    results.push(Extraction::status_only(
                        file_path.clone(),
                        "gws",
                        ExtractionStatus::Skipped,
                        &notice,
                    ));
                }
                Err(GwsError::Failed(message)) => {
                    eprintln!(
                        "warning: google workspace export failed for {}: {message}",
                        file_path.display()
                    );
                    results.push(Extraction::status_only(
                        file_path.clone(),
                        "gws",
                        ExtractionStatus::Skipped,
                        &format!("failed: {message}"),
                    ));
                }
            }
            continue;
        }

        // Video/audio: transcribe via external whisper-cli (ffmpeg demuxes
        // video), then parse the transcript as markdown - the same shape as
        // the PDF route above. Missing tooling or model, or a failed run,
        // skips the file with a notice and an empty, UNcached extraction so
        // installing the tooling is picked up on the next run even though
        // the file content is unchanged.
        if astria_core::is_transcribable_extension(ext) {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            match astria_audio::transcribe_to_markdown(file_path, root) {
                Ok(md_text) => {
                    save_derived_text(db, file_path, &hash, &md_text);
                    let extraction =
                        extract_markdown_from_string(file_path, "transcript", &md_text, naming);
                    save_cache(db, file_path, &hash, &extraction);
                    results.push(extraction);
                }
                Err(TranscribeError::Unavailable(notice)) => {
                    if transcription_notices.insert(notice.clone()) {
                        eprintln!("[astria] media transcription skipped: {notice}");
                    }
                    results.push(Extraction::status_only(
                        file_path.clone(),
                        "media",
                        ExtractionStatus::Skipped,
                        &notice,
                    ));
                }
                Err(TranscribeError::Failed(message)) => {
                    eprintln!(
                        "warning: transcription failed for {}: {message}",
                        file_path.display()
                    );
                    results.push(Extraction::status_only(
                        file_path.clone(),
                        "media",
                        ExtractionStatus::Skipped,
                        &format!("failed: {message}"),
                    ));
                }
            }
            continue;
        }

        // HTML: strip tags/scripts/styles, then paragraph-based extraction
        if ext == "html" || ext == "htm" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let extraction = extract_html(file_path, naming)?;
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // Plain text: paragraph-based extraction (YAML/YML included - config
        // and docs-as-config files are read as text chunks)
        if ext == "txt" || ext == "yaml" || ext == "yml" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let language = if ext == "yaml" || ext == "yml" {
                "yaml"
            } else {
                "text"
            };
            let extraction = extract_text_file(file_path, language, naming)?;
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // reStructuredText: heading-based extraction
        if ext == "rst" {
            if let Some(cached) = check_cache(db, file_path, &hash) {
                results.push(cached);
                continue;
            }
            let extraction = extract_rst(file_path, naming)?;
            save_cache(db, file_path, &hash, &extraction);
            results.push(extraction);
            continue;
        }

        // Component files carry their logic in embedded TS/JS blocks;
        // extract those with the JavaScript/TypeScript grammars. A project
        // extension override reroutes the suffix to a real parser instead.
        if astria_core::languages::extension_override(ext).is_none()
            && matches!(ext, "vue" | "svelte" | "astro")
        {
            results.push(crate::langs::embedded::extract_component(
                file_path, naming,
            )?);
            continue;
        }

        // VB.NET and Pascal have no tree-sitter grammar crate; use the
        // regex-fallback extractors (same approach as upstream graphify).
        // Extensions remapped by a project override go to the mapped
        // parser below instead of these defaults.
        let overridden = astria_core::languages::extension_override(ext).is_some();
        if !overridden && ext == "vb" {
            results.push(crate::langs::vb_net::extract_regex(file_path, naming)?);
            continue;
        }
        if !overridden && matches!(ext, "pas" | "dpr" | "dpk" | "inc") {
            results.push(crate::langs::pascal::extract_regex(file_path, naming)?);
            continue;
        }
        let cfg = match langs::get_language_for_path(file_path) {
            Some(c) => c,
            None => {
                // Media can receive semantic facts, but has no structural
                // extractor. An empty extraction also removes obsolete facts
                // when semantic enrichment is explicitly disabled.
                results.push(Extraction::status_only(
                    file_path.clone(),
                    "media",
                    ExtractionStatus::Unsupported,
                    "no extractor for this file type",
                ));
                continue;
            }
        };

        // AST extractions depend on the grammar build: the cache key mixes
        // the parser fingerprint, so a grammar upgrade re-extracts only the
        // affected language's files — never the whole corpus, never other
        // languages.
        let ast_hash = crate::cache::file_hash_tagged(
            file_path,
            &crate::cache::grammar_fingerprint(cfg.name),
        )?;

        // Check cache
        if let Some(cached) = check_cache(db, file_path, &ast_hash) {
            results.push(cached);
            continue;
        }

        // Extract
        let extraction = extract_single(file_path, cfg, naming)?;

        // Save to cache
        save_cache(db, file_path, &ast_hash, &extraction);

        results.push(extraction);
    }

    // Same-file case-distinct declarations that normalize to the same id
    // get deterministic disambiguators before anything downstream sees
    // them (idempotent for cached results from before this pass existed).
    for result in &mut results {
        crate::naming::disambiguate_duplicate_ids(result);
    }

    // Cross-file resolution: try to match call/import targets to known node
    // IDs, with the project's declared import mappings (tsconfig paths,
    // workspace entries) in scope. Resolution runs over the full corpus on
    // every build — including unchanged files served from the extraction
    // cache — so a config change refreshes every affected binding even
    // though no importing file changed.
    let imports = crate::project::load_import_context(root);
    crate::refs::resolve_cross_file_references_with(
        &mut results,
        (!imports.is_empty()).then_some(&imports),
    );
    // Rust: qualified paths the generic resolver left open — `crate::`,
    // `self::`, `super::`, crate names — read off the module layout.
    crate::langs::rust_infer::run(&mut results);

    // Type-aware resolution (TypeScript family): receiver calls resolve
    // through declared types — constructor parameter properties, typed
    // fields, locals, and `new` initializers — with inherited members
    // followed through `extends`. Name/type-derived evidence, same RESOLVED
    // tier as bare-name bindings; ambiguous receivers stay unresolved.
    // Unresolved receivers with a known TYPE keep that evidence in a
    // `receiver::type::<Type>::<member>` target for cross-repository
    // matching. Interfaces dispatch to implementers as possible targets.
    let type_index = crate::types::build_type_index(&results);
    let typed = crate::types::resolve_typed_receivers(&results, &type_index);
    for (file, edge_index, target) in typed.rewrites {
        let edge = &mut results[file].edges[edge_index];
        edge.target = target;
        edge.confidence = "RESOLVED".to_string();
        edge.confidence_score = Some(0.85);
    }
    for (file, edge_index, target) in typed.typed_unresolved {
        results[file].edges[edge_index].target = target;
    }
    crate::types::add_dispatch_edges(&mut results, &type_index);
    // Heritage edges (`inherits`) for the TS family: an explicit
    // extends/implements clause linking to the resolved base node.
    crate::types::add_heritage_edges(&mut results, &type_index);

    // Go: interface nodes + implicit-implementer dispatch edges, and
    // member calls on declared-receiver locals. Python: module-level
    // singletons. Both re-parse the corpus like the TS passes above.
    crate::langs::go_infer::run(&mut results, root);
    crate::langs::python_infer::run(&mut results);

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ExtractedEdge;
    use astria_core::db::open_db_in_memory;
    use std::fs;

    #[test]
    fn media_without_transcriber_is_empty_and_uncached() {
        // Whatever the failure mode (no whisper-cli on PATH, or the fake
        // content failing to decode on machines that have it), a media file
        // that cannot be transcribed must produce an empty `media` extraction
        // and must not poison the extraction cache: installing whisper-cli
        // later has to be picked up on the next run even though the file
        // content is unchanged.
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("talk.mp3");
        fs::write(&media, b"definitely not real audio").unwrap();

        let db = open_db_in_memory().unwrap();
        let results = extract(&[media], dir.path(), &db).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].language, "media");
        assert!(results[0].nodes.is_empty());
        let cached: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM extraction_cache WHERE file_path LIKE '%talk.mp3'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cached, 0, "failed transcription must not be cached");
    }

    #[test]
    fn video_extension_routes_to_media_branch() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("clip.mp4");
        fs::write(&media, b"not a real video").unwrap();

        let db = open_db_in_memory().unwrap();
        let results = extract(&[media], dir.path(), &db).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].language, "media");
    }

    #[test]
    fn extract_python_file() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("main.py");
        fs::write(
            &py,
            "\nclass Greeter:\n    \"\"\"Says hello\"\"\"\n    def greet(self, name):\n        print(name)\n\ndef helper():\n    pass\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[py], dir.path(), &db).unwrap();
        assert_eq!(results.len(), 1);
        let ext = &results[0];
        assert_eq!(ext.language, "Python");
        assert!(
            ext.nodes.iter().any(|n| n.label == "Greeter"),
            "missing class"
        );
        assert!(
            ext.nodes.iter().any(|n| n.label == "greet()"),
            "missing method"
        );
        assert!(
            ext.nodes.iter().any(|n| n.label == "helper()"),
            "missing function"
        );
        assert!(ext.edges.iter().any(|e| e.relation == "contains"));
        // print() is a Python builtin — must not produce a call edge
        assert!(
            !ext.edges
                .iter()
                .any(|e| e.relation == "calls" && e.target == "print"),
            "builtin call should be filtered"
        );
    }

    #[test]
    fn node_ids_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("My-Module.PY");
        fs::write(&py, "class Greeter:\n    def greet(self):\n        pass\n").unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[py], dir.path(), &db).unwrap();
        let ids: Vec<&String> = results[0].nodes.iter().map(|n| &n.id).collect();
        assert!(
            ids.iter().any(|id| id.ends_with("::Greeter")),
            "class id keeps its case (structural identity is case-sensitive): {ids:?}"
        );
        assert!(
            ids.iter().any(|id| id.contains("My_Module_PY_")),
            "file stem keeps case; punctuation collapses: {ids:?}"
        );
        assert!(
            ids.iter().any(|id| id.ends_with("::greet")),
            "method id should drop parens: {ids:?}"
        );
    }

    #[test]
    fn extract_rust_file() {
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("main.rs");
        fs::write(
            &rs,
            "\nstruct Config {\n    name: String,\n}\n\nfn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];
        assert_eq!(ext.language, "Rust");
        assert!(
            ext.nodes.iter().any(|n| n.label == "Config"),
            "missing struct"
        );
        assert!(
            ext.nodes.iter().any(|n| n.label == "main()"),
            "missing fn main"
        );
    }

    #[test]
    fn extract_javascript_file() {
        let dir = tempfile::tempdir().unwrap();
        let js = dir.path().join("app.js");
        fs::write(
            &js,
            "\nclass App {\n    start() {\n        console.log(\"hello\");\n    }\n}\nfunction helper() {\n    return 42;\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[js], dir.path(), &db).unwrap();
        let ext = &results[0];
        assert_eq!(ext.language, "JavaScript");
        assert!(ext.nodes.iter().any(|n| n.label == "App"));
        assert!(ext.nodes.iter().any(|n| n.label == "helper()"));
    }

    #[test]
    fn extract_rust_pub_consts_and_documented_ones() {
        // Value questions ("which embedding model", "what threshold") are
        // answered by a const's initializer: pub and documented constants
        // become nodes whose signature carries the value; private
        // undocumented ones stay out.
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("config.rs");
        fs::write(
            &rs,
            "\n/// The embedding model used for nodes and queries.\n/// Downloads are gated on the cache.\npub const MODEL: &str = \"jina-code\";\n\nconst HIDDEN: u32 = 1;\n\n/// Documented but private.\nconst LIMIT: usize = 10;\n\nstatic mut COUNTER: u64 = 0;\n\npub static NAME: &str = \"astria\";\n\npub fn size() -> usize {\n    LIMIT\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];
        assert_eq!(ext.language, "Rust");

        let model = ext
            .nodes
            .iter()
            .find(|n| n.label == "MODEL")
            .expect("pub const must be extracted");
        assert_eq!(model.node_type, "constant");
        assert_eq!(
            model.signature.as_deref(),
            Some("pub const MODEL: &str = \"jina-code\";"),
            "the initializer is the answer content: {:?}",
            model.signature
        );
        assert_eq!(
            model.docstring.as_deref(),
            Some(
                "The embedding model used for nodes and queries. Downloads are gated on the cache."
            ),
            "/// block above the item is the docstring"
        );
        assert!(
            model.id.ends_with("::MODEL"),
            "id scopes under the file (case preserved): {}",
            model.id
        );
        assert!(
            ext.edges
                .iter()
                .any(|e| e.relation == "contains" && e.target == model.id),
            "const is contained by its file"
        );

        // documented-private and pub-static both qualify
        assert!(ext.nodes.iter().any(|n| n.label == "LIMIT"));
        assert!(ext
            .nodes
            .iter()
            .any(|n| n.label == "NAME" && n.node_type == "constant"));

        // private undocumented const/static stay out
        assert!(!ext.nodes.iter().any(|n| n.label == "HIDDEN"));
        assert!(!ext.nodes.iter().any(|n| n.label == "COUNTER"));
    }

    #[test]
    fn const_initializer_calls_attribute_to_the_const() {
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("sizes.rs");
        fs::write(&rs, "pub const SIZE: usize = helper();\n").unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];
        let size = ext.nodes.iter().find(|n| n.label == "SIZE").unwrap();
        assert!(
            ext.edges
                .iter()
                .any(|e| e.relation == "calls" && e.source == size.id),
            "a call in the initializer belongs to the const node"
        );
    }

    #[test]
    fn rust_doc_comments_become_docstrings() {
        // Rust documents items with `///` above them, not strings in the
        // body — without this pass the doc evidence the ranking and
        // embedding layers rely on simply does not exist for Rust code.
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("service.rs");
        fs::write(
            &rs,
            "\n//! Request handling for the ingest pipeline.\n//! Entry point for workers.\n\n/// Validates an incoming request against the size limit.\n/// Returns the rejected bytes on failure.\npub fn validate_request(raw: &[u8]) -> bool {\n    true\n}\n\n/// Shared configuration for all handlers.\nstruct Config {\n    limit: usize,\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];

        let file_node = ext.nodes.iter().find(|n| n.label == "service.rs").unwrap();
        assert_eq!(
            file_node.docstring.as_deref(),
            Some("Request handling for the ingest pipeline. Entry point for workers."),
            "//! module doc describes the file node"
        );

        let f = ext
            .nodes
            .iter()
            .find(|n| n.label == "validate_request()")
            .unwrap();
        assert_eq!(
            f.docstring.as_deref(),
            Some(
                "Validates an incoming request against the size limit. Returns the rejected bytes on failure."
            ),
            "/// block above the function is its docstring"
        );

        let c = ext.nodes.iter().find(|n| n.label == "Config").unwrap();
        assert_eq!(
            c.docstring.as_deref(),
            Some("Shared configuration for all handlers."),
            "/// block above the struct is its docstring"
        );
    }

    #[test]
    fn rust_impl_methods_scope_under_impl_type() {
        // Two impl blocks defining the same method name must not collide on
        // one file-level id — each scopes under its impl type.
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("lib.rs");
        fs::write(
            &rs,
            "\nstruct A;\n\nimpl A {\n    pub fn from_env() -> Self { A }\n}\n\nstruct B;\n\nimpl B {\n    pub fn from_env() -> Self { B }\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];
        let ids: Vec<&str> = ext.nodes.iter().map(|n| n.id.as_str()).collect();
        let from_env: Vec<&&str> = ids.iter().filter(|id| id.ends_with("::from_env")).collect();
        assert_eq!(
            from_env.len(),
            2,
            "both from_env methods extracted: {ids:?}"
        );
        assert!(
            ids.iter().all(|id| count_char(id, ':') >= 0),
            "ids well formed"
        );
        let unique = from_env.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(
            unique.len(),
            2,
            "impl method ids must be unique: {from_env:?}"
        );
    }

    fn count_char(s: &str, c: char) -> i32 {
        s.chars().filter(|x| *x == c).count() as i32
    }

    #[test]
    fn cfg_gated_duplicate_definitions_dedup() {
        // #[cfg(feature)] twins textually duplicate a definition; only one
        // exists per build, so extraction keeps the first occurrence.
        let dir = tempfile::tempdir().unwrap();
        let rs = dir.path().join("stage.rs");
        fs::write(
            &rs,
            "\n#[cfg(feature = \"embed\")]\nfn embed_stage() -> u8 { 1 }\n\n#[cfg(not(feature = \"embed\"))]\nfn embed_stage() -> u8 { 0 }\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[rs], dir.path(), &db).unwrap();
        let ext = &results[0];
        let count = ext
            .nodes
            .iter()
            .filter(|n| n.id.ends_with("::embed_stage"))
            .count();
        assert_eq!(count, 1, "cfg twins must not duplicate the node id");
    }

    #[test]
    fn markdown_repeated_headings_get_unique_ids() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("spec.md");
        fs::write(&md, "# Spec\n\n## Changes\n\none\n\n## Changes\n\ntwo\n").unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[md], dir.path(), &db).unwrap();
        let ext = &results[0];
        let section_ids: Vec<&str> = ext
            .nodes
            .iter()
            .filter(|n| n.node_type == "section")
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(
            section_ids.len(),
            3,
            "all sections extracted: {section_ids:?}"
        );
        let unique: std::collections::HashSet<_> = section_ids.iter().collect();
        assert_eq!(
            unique.len(),
            3,
            "repeated headings must get unique ids: {section_ids:?}"
        );
    }

    #[test]
    fn identifier_shaped_strings_become_reference_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("svc.py");
        fs::write(
            &py,
            "\nimport os\n\ndef run():\n    url = os.getenv(\"PLANE_URL\")\n    status = \"needs_human\"\n    branch = \"harness/hr-101-fix-redis-leak\"\n    msg = \"retry\"\n    print(url, status, branch, msg)\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[py], dir.path(), &db).unwrap();
        let ext = &results[0];

        // Env-var style, snake_case keys, and slash/kebab chains are indexed.
        // Ids normalize separators to underscores, so distinct spellings of
        // the same key (kebab/snake/slash) merge into one reference node.
        for (literal, id_suffix) in [
            ("PLANE_URL", "plane_url"),
            ("needs_human", "needs_human"),
            (
                "harness/hr-101-fix-redis-leak",
                "harness_hr_101_fix_redis_leak",
            ),
        ] {
            let node = ext
                .nodes
                .iter()
                .find(|n| n.label == literal)
                .unwrap_or_else(|| panic!("missing reference node for {literal:?}"));
            assert_eq!(node.node_type, "reference");
            assert_eq!(node.id, format!("str::{id_suffix}"));
            assert!(node.source_line.is_some(), "ref node must carry a line");
            let edge = ext
                .edges
                .iter()
                .find(|e| e.relation == "references" && e.target == node.id)
                .unwrap_or_else(|| panic!("missing references edge for {literal:?}"));
            assert_eq!(edge.source_line, node.source_line);
        }

        // Plain single words ("retry") and prose strings are NOT indexed.
        assert!(
            !ext.nodes.iter().any(|n| n.label == "retry"),
            "plain word must not become a reference node"
        );
    }

    #[test]
    fn qualified_rust_calls_resolve_across_files() {
        let dir = tempfile::tempdir().unwrap();
        let def = dir.path().join("pipeline.rs");
        fs::write(&def, "pub fn load_graph_db() -> u32 {\n    1\n}\n").unwrap();
        let caller = dir.path().join("lib.rs");
        fs::write(
            &caller,
            "fn wrapper() {\n    let n = pipeline::load_graph_db();\n    let _ = n;\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[def.clone(), caller.clone()], dir.path(), &db).unwrap();
        let calls: Vec<&ExtractedEdge> = results
            .iter()
            .find(|r| r.file_path == caller)
            .unwrap()
            .edges
            .iter()
            .filter(|e| e.relation == "calls")
            .collect();
        // The raw target `pipeline::load_graph_db` ends with the same
        // `::load_graph_db` as the definition id: only the whole id proves
        // the edge was bound.
        assert_eq!(calls.len(), 1, "one call in the caller");
        assert_eq!(
            calls[0].target,
            rust_definition(&results, &def, "load_graph_db")
        );
        assert_eq!(calls[0].confidence, "RESOLVED");
    }

    /// A two-crate Rust workspace. `astria-core` re-exports its modules the
    /// four ways real code does; `astria-app` exercises paths from inside a
    /// nested module.
    ///
    /// ```text
    /// crates/core/src/lib.rs            pub mod {aliasing, db, langs, other, types}
    /// crates/core/src/db.rs             open_db, open_db_in_memory
    /// crates/core/src/langs/mod.rs      pub mod config; pub use config::missing_language;
    /// crates/core/src/langs/config.rs   env_var, missing_language, Config::load
    /// crates/core/src/types.rs          Options::default, shared
    /// crates/core/src/other.rs          shared
    /// crates/core/src/aliasing.rs       work  (re-exported as `run`)
    /// crates/app/src/lib.rs             mod util; pub mod inner;
    /// crates/app/src/util.rs            helper, util_only
    /// crates/app/src/inner/mod.rs       pub mod deep; from_mod
    /// crates/app/src/inner/deep.rs      leaf
    /// ```
    fn rust_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |relative: &str, text: &str| {
            let path = dir.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        };
        write(
            "crates/core/Cargo.toml",
            "[package]\nname = \"astria-core\"\n",
        );
        write(
            "crates/core/src/lib.rs",
            concat!(
                "pub mod aliasing;\npub mod db;\npub mod langs;\npub mod names;\npub mod other;\npub mod types;\n",
                "pub use db::{open_db, open_db_in_memory};\n",
                "pub use langs::config::{env_var, Config};\n",
                "pub use names::names;\n",
                "pub use types::*;\npub use other::*;\n",
                "pub use aliasing::work as run;\n",
            ),
        );
        write(
            "crates/core/src/db.rs",
            "pub fn open_db() {}\npub fn open_db_in_memory() {}\n",
        );
        write(
            "crates/core/src/langs/mod.rs",
            "pub mod config;\npub use config::missing_language;\n",
        );
        write(
            "crates/core/src/langs/config.rs",
            concat!(
                "pub fn env_var() {}\npub fn missing_language() {}\n",
                "pub struct Config;\nimpl Config {\n    pub fn load() {}\n}\n",
            ),
        );
        write(
            "crates/core/src/types.rs",
            "pub struct Options;\nimpl Options {\n    pub fn default() {}\n}\npub fn shared() {}\n",
        );
        write("crates/core/src/other.rs", "pub fn shared() {}\n");
        write("crates/core/src/aliasing.rs", "pub fn work() {}\n");
        write("crates/core/src/names.rs", "pub fn names() {}\n");
        write(
            "crates/app/Cargo.toml",
            "[package]\nname = \"astria-app\"\n",
        );
        write("crates/app/src/lib.rs", "mod util;\npub mod inner;\n");
        write(
            "crates/app/src/util.rs",
            "pub fn helper() {}\npub fn util_only() {}\n",
        );
        write(
            "crates/app/src/inner/mod.rs",
            "pub mod deep;\npub fn from_mod() {}\n",
        );
        write("crates/app/src/inner/deep.rs", "pub fn leaf() {}\n");
        dir
    }

    fn rust_files(dir: &std::path::Path) -> Vec<PathBuf> {
        fn visit(dir: &std::path::Path, files: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, files);
                } else {
                    files.push(path);
                }
            }
        }
        let mut files = Vec::new();
        visit(dir, &mut files);
        files.sort();
        files
    }

    /// Append `imports` and a function holding `statements`, one per line, to
    /// a workspace file. Returns the file and the first statement's line, so
    /// each statement's edge is found by where it was written.
    fn rust_statements(
        dir: &std::path::Path,
        relative: &str,
        imports: &[&str],
        statements: &[&str],
    ) -> (PathBuf, usize) {
        let mut text = fs::read_to_string(dir.join(relative)).unwrap();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let first = text.lines().count() + imports.len() + 2;
        for statement in imports {
            text.push_str(statement);
            text.push('\n');
        }
        text.push_str("pub fn under_test() {\n");
        for statement in statements {
            text.push_str("    ");
            text.push_str(statement);
            text.push('\n');
        }
        text.push_str("}\n");
        let path = dir.join(relative);
        fs::write(&path, text).unwrap();
        (path, first)
    }

    /// The id of the definition whose id ends in `qualified` (`helper`,
    /// `Config::load`): a method is scoped as `<file>_Config::load`. A file
    /// id can hold the same text (`…_names_rs_…`), so a `::` boundary wins.
    fn rust_definition(results: &[Extraction], file: &Path, qualified: &str) -> String {
        let nodes = &results.iter().find(|e| e.file_path == file).unwrap().nodes;
        nodes
            .iter()
            .find(|node| node.id.ends_with(&format!("::{qualified}")))
            .or_else(|| {
                nodes.iter().find(|node| {
                    node.id
                        .rsplit_once(qualified)
                        .is_some_and(|(head, _)| head.ends_with("::") || head.ends_with('_'))
                })
            })
            .unwrap_or_else(|| {
                panic!(
                    "no definition {qualified}; nodes: {:?}",
                    nodes
                        .iter()
                        .map(|node| (
                            node.id.as_str(),
                            node.label.as_str(),
                            node.node_type.as_str()
                        ))
                        .collect::<Vec<_>>()
                )
            })
            .id
            .clone()
    }

    /// The id of `file`'s file-level node.
    fn rust_file_node(results: &[Extraction], file: &Path) -> String {
        results
            .iter()
            .find(|e| e.file_path == file)
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.node_type == "file")
            .unwrap()
            .id
            .clone()
    }

    fn rust_edge_at<'a>(
        results: &'a [Extraction],
        file: &Path,
        relation: &str,
        line: usize,
    ) -> &'a ExtractedEdge {
        results
            .iter()
            .find(|e| e.file_path == file)
            .unwrap()
            .edges
            .iter()
            .find(|e| e.relation == relation && e.source_line == Some(line as u32))
            .unwrap_or_else(|| panic!("no {relation} edge at line {line}"))
    }

    /// Extract the whole workspace and return the results.
    fn rust_extract(dir: &std::path::Path) -> Vec<Extraction> {
        extract(&rust_files(dir), dir, &open_db_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn rust_module_paths_bind_calls_to_their_definition() {
        let dir = rust_workspace();
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &["use crate::util;"],
            &[
                "crate::util::helper()",
                "self::leaf()",
                "super::from_mod()",
                "super::super::util::helper()",
                "astria_core::db::open_db()",
                "astria_core::langs::config::missing_language()",
                // A type's method, spelled through its module.
                "astria_core::langs::config::Config::load()",
                // A module brought into scope by `use` is named bare.
                "util::helper()",
            ],
        );
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let expected = [
            rust_definition(&results, &path("crates/app/src/util.rs"), "helper"),
            rust_definition(&results, &deep, "leaf"),
            rust_definition(&results, &path("crates/app/src/inner/mod.rs"), "from_mod"),
            rust_definition(&results, &path("crates/app/src/util.rs"), "helper"),
            rust_definition(&results, &path("crates/core/src/db.rs"), "open_db"),
            rust_definition(
                &results,
                &path("crates/core/src/langs/config.rs"),
                "missing_language",
            ),
            rust_definition(
                &results,
                &path("crates/core/src/langs/config.rs"),
                "Config::load",
            ),
            rust_definition(&results, &path("crates/app/src/util.rs"), "helper"),
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let edge = rust_edge_at(&results, &deep, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (expected.as_str(), "RESOLVED"),
                "statement {}",
                offset + 1
            );
        }
    }

    #[test]
    fn rust_turbofish_calls_bind_to_the_called_function() {
        // `from_str::<Meta>(text)` parses as a generic_function: the type
        // argument is not part of the callee's name. Before this, the last
        // path segment was the type argument, so the call bound to `Meta`.
        let dir = rust_workspace();
        let (file, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &[
                "serde_json::from_str::<u32>(\"\")",
                "serde_json::from_str::<crate::util::Helper>(\"\")",
                "serde_json::from_str(\"\")",
            ],
        );
        let results = rust_extract(dir.path());
        for offset in 0..3 {
            let edges: Vec<&ExtractedEdge> = results
                .iter()
                .find(|e| e.file_path == file)
                .unwrap()
                .edges
                .iter()
                .filter(|e| e.relation == "calls" && e.source_line == Some((first + offset) as u32))
                .collect();
            assert!(
                edges.iter().any(|e| e.target == "serde_json::from_str"),
                "statement {} should call from_str: {:?}",
                offset + 1,
                edges.iter().map(|e| e.target.as_str()).collect::<Vec<_>>()
            );
            // The turbofish must not leave a call to the type argument
            // behind; the only other edge on the line is the receiver-scoped
            // `unwrap()` on the result.
            assert!(
                edges.iter().all(|e| {
                    e.target == "serde_json::from_str" || e.target.starts_with("receiver::")
                }),
                "statement {} gained a non-receiver target: {:?}",
                offset + 1,
                edges.iter().map(|e| e.target.as_str()).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn rust_reexports_lead_calls_to_the_defining_file() {
        let dir = rust_workspace();
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &[
                "astria_core::open_db()",
                "astria_core::env_var()",
                "astria_core::Config::load()",
                "astria_core::Options::default()",
                "astria_core::run()",
            ],
        );
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let expected = [
            rust_definition(&results, &path("crates/core/src/db.rs"), "open_db"),
            rust_definition(
                &results,
                &path("crates/core/src/langs/config.rs"),
                "env_var",
            ),
            rust_definition(
                &results,
                &path("crates/core/src/langs/config.rs"),
                "Config::load",
            ),
            rust_definition(
                &results,
                &path("crates/core/src/types.rs"),
                "Options::default",
            ),
            rust_definition(&results, &path("crates/core/src/aliasing.rs"), "work"),
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let edge = rust_edge_at(&results, &deep, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (expected.as_str(), "RESOLVED"),
                "statement {}",
                offset + 1
            );
        }
    }

    #[test]
    fn rust_super_from_a_mod_file_reaches_the_crate_root() {
        let dir = rust_workspace();
        let (module, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/mod.rs",
            &[],
            &["super::util::helper()"],
        );
        let results = rust_extract(dir.path());
        let edge = rust_edge_at(&results, &module, "calls", first);
        assert_eq!(
            edge.target,
            rust_definition(
                &results,
                &dir.path().join("crates/app/src/util.rs"),
                "helper"
            )
        );
    }

    #[test]
    fn rust_crate_paths_from_a_top_level_module_file_reach_the_crate_root() {
        // A file directly under `src/` is a module of the crate, not a crate
        // of its own: `crate::` and `super::` both start at `src/lib.rs`.
        let dir = rust_workspace();
        let (util, first) = rust_statements(
            dir.path(),
            "crates/app/src/util.rs",
            &[],
            &[
                "crate::util::helper()",
                "crate::inner::from_mod()",
                "crate::util::util_only()",
                "super::inner::from_mod()",
            ],
        );
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let expected = [
            rust_definition(&results, &util, "helper"),
            rust_definition(&results, &path("crates/app/src/inner/mod.rs"), "from_mod"),
            rust_definition(&results, &util, "util_only"),
            rust_definition(&results, &path("crates/app/src/inner/mod.rs"), "from_mod"),
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let edge = rust_edge_at(&results, &util, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (expected.as_str(), "RESOLVED"),
                "statement {}",
                offset + 1
            );
        }
    }

    #[test]
    fn rust_reexport_named_like_its_module_wins_in_call_position() {
        // `mod repo_map; pub use repo_map::repo_map;` — a module and the
        // function re-exported beside it share a name. A call spells the
        // function; the module only shares the name.
        let dir = rust_workspace();
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &["astria_core::names()"],
        );
        let results = rust_extract(dir.path());
        let edge = rust_edge_at(&results, &deep, "calls", first);
        assert_eq!(
            edge.target,
            rust_definition(
                &results,
                &dir.path().join("crates/core/src/names.rs"),
                "names"
            )
        );
        assert_eq!(edge.confidence, "RESOLVED");
    }

    #[test]
    fn rust_imports_bind_to_workspace_files_and_keep_external_crates_collapsed() {
        let dir = rust_workspace();
        const IMPORTS: [&str; 7] = [
            "use crate::util;",
            "use astria_core::db::open_db;",
            "use astria_core::env_var;",
            "use astria_core::{db, langs};",
            "use std::collections::HashMap;",
            "use std::{io, fs};",
            // A crate nothing in the corpus knows: the path lands nowhere, so
            // it must not fall back to the importing file itself.
            "use serde::de::DeserializeOwned;",
        ];
        let (deep, first) =
            rust_statements(dir.path(), "crates/app/src/inner/deep.rs", &IMPORTS, &[]);
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let node = |relative: &str| rust_file_node(&results, &path(relative));
        let imports: Vec<(String, Option<u32>, String)> = results
            .iter()
            .find(|e| e.file_path == deep)
            .unwrap()
            .edges
            .iter()
            .filter(|e| e.relation == "imports")
            .map(|e| (e.target.clone(), e.source_line, e.confidence.clone()))
            .collect();
        // The imports sit on the `IMPORTS` lines above the function body.
        let line = |index: usize| Some((first - IMPORTS.len() - 1 + index) as u32);
        let expected: Vec<(String, Option<u32>, String)> = vec![
            (
                node("crates/app/src/util.rs"),
                line(0),
                "RESOLVED".to_string(),
            ),
            (
                node("crates/core/src/db.rs"),
                line(1),
                "RESOLVED".to_string(),
            ),
            (
                node("crates/core/src/langs/config.rs"),
                line(2),
                "RESOLVED".to_string(),
            ),
            (
                node("crates/core/src/db.rs"),
                line(3),
                "RESOLVED".to_string(),
            ),
            (
                node("crates/core/src/langs/mod.rs"),
                line(3),
                "RESOLVED".to_string(),
            ),
            // An external crate keeps the shape it always had: one edge per
            // `use` statement, to the crate name.
            ("std".to_string(), line(4), "EXTRACTED".to_string()),
            ("std".to_string(), line(5), "EXTRACTED".to_string()),
            ("serde".to_string(), line(6), "EXTRACTED".to_string()),
        ];
        assert_eq!(imports, expected);
    }

    #[test]
    fn rust_integration_test_files_are_their_own_crate() {
        // Every file directly under `tests/` is a separate crate: `crate::`
        // there means that file, not the package's `src/lib.rs`.
        let dir = rust_workspace();
        let helpers = dir.path().join("crates/app/tests/integration/helpers.rs");
        fs::create_dir_all(helpers.parent().unwrap()).unwrap();
        fs::write(&helpers, "pub fn support() {}\n").unwrap();
        let integration = dir.path().join("crates/app/tests/integration.rs");
        fs::write(&integration, "mod helpers;\n").unwrap();
        let (integration, first) = rust_statements(
            dir.path(),
            "crates/app/tests/integration.rs",
            &[],
            &["crate::helpers::support()"],
        );
        let results = rust_extract(dir.path());
        let edge = rust_edge_at(&results, &integration, "calls", first);
        assert_eq!(edge.target, rust_definition(&results, &helpers, "support"));
        assert_eq!(edge.confidence, "RESOLVED");
    }

    #[test]
    fn rust_crate_name_paths_from_an_integration_test_reach_the_library() {
        let dir = rust_workspace();
        // A module file beside a directory of its submodules, as astria-napi
        // lays out `pipeline.rs` + `pipeline/`.
        fs::create_dir_all(dir.path().join("crates/core/src/db")).unwrap();
        fs::write(
            dir.path().join("crates/core/src/db/extra.rs"),
            "pub fn extra() {}\n",
        )
        .unwrap();
        let db = dir.path().join("crates/core/src/db.rs");
        let mut text = fs::read_to_string(&db).unwrap();
        text.push_str("pub mod extra;\n");
        fs::write(&db, text).unwrap();
        // A same-named function elsewhere: the bare name alone is ambiguous,
        // the path through the crate is not.
        let util = dir.path().join("crates/app/src/util.rs");
        let mut text = fs::read_to_string(&util).unwrap();
        text.push_str("pub fn open_db() {}\n");
        fs::write(&util, text).unwrap();
        let library = dir.path().join("crates/app/tests/library.rs");
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::write(&library, "\n").unwrap();
        let (test, first) = rust_statements(
            dir.path(),
            "crates/app/tests/library.rs",
            &[],
            &[
                "astria_core::db::open_db()",
                "astria_core::db::extra::extra()",
            ],
        );
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let expected = [
            rust_definition(&results, &path("crates/core/src/db.rs"), "open_db"),
            rust_definition(&results, &path("crates/core/src/db/extra.rs"), "extra"),
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let edge = rust_edge_at(&results, &test, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (expected.as_str(), "RESOLVED"),
                "statement {}",
                offset + 1
            );
        }
    }

    /// A module laid out like `astria-napi`'s pipeline: a function named like
    /// one in the crate root, a glob re-export at module level, and a
    /// `mod tests` that imports the module's own scope.
    ///
    /// ```text
    /// crates/core/src/lib.rs                  pub mod pipeline; pub fn run_pipeline
    /// crates/core/src/pipeline.rs       1     use std::collections::HashMap;
    ///                                   2     use astria_core::db;
    ///                                   3-5   run_pipeline, run_pipeline_with, load_graph_db
    ///                                   6-7   mod export_mod; pub use export_mod::*;
    ///                                   9-16  mod tests { use super::*; … super::run_pipeline(); db::open_db(); }
    /// crates/core/src/pipeline/export_mod.rs  thing
    /// ```
    ///
    /// Returns the module file and the first statement's line in the
    /// integration test that calls into it.
    fn rust_pipeline_module(dir: &std::path::Path) -> (PathBuf, usize) {
        let core = dir.join("crates/core/src");
        let mut lib = fs::read_to_string(core.join("lib.rs")).unwrap();
        lib.push_str("pub mod pipeline;\npub fn run_pipeline() {}\n");
        fs::write(core.join("lib.rs"), lib).unwrap();
        fs::write(
            core.join("pipeline.rs"),
            concat!(
                "use std::collections::HashMap;\n",
                "use astria_core::db;\n",
                "pub fn run_pipeline() {}\n",
                "pub fn run_pipeline_with() {}\n",
                "pub fn load_graph_db() {}\n",
                "mod export_mod;\n",
                "pub use export_mod::*;\n",
                "#[cfg(test)]\n",
                "mod tests {\n",
                "    use super::*;\n",
                "    #[test]\n",
                "    fn runs() {\n",
                "        super::run_pipeline();\n",
                "        db::open_db();\n",
                "    }\n",
                "}\n",
            ),
        )
        .unwrap();
        fs::create_dir_all(core.join("pipeline")).unwrap();
        fs::write(core.join("pipeline/export_mod.rs"), "pub fn thing() {}\n").unwrap();
        let library = dir.join("crates/app/tests/library.rs");
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::write(&library, "\n").unwrap();
        rust_statements(
            dir,
            "crates/app/tests/library.rs",
            &[],
            &[
                "astria_core::pipeline::run_pipeline()",
                "astria_core::pipeline::run_pipeline_with()",
                "astria_core::pipeline::load_graph_db()",
                "astria_core::pipeline::thing()",
            ],
        )
    }

    #[test]
    fn rust_use_inside_an_inline_module_is_not_a_reexport() {
        // `mod tests { use super::*; }` imports into the test module; it does
        // not re-export the crate root from `pipeline`. Read as a re-export,
        // it answered `pipeline::run_pipeline` with the crate root's
        // same-named function too, and the call bound to nothing.
        let dir = rust_workspace();
        let (test, first) = rust_pipeline_module(dir.path());
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let expected = [
            rust_definition(
                &results,
                &path("crates/core/src/pipeline.rs"),
                "run_pipeline",
            ),
            rust_definition(
                &results,
                &path("crates/core/src/pipeline.rs"),
                "run_pipeline_with",
            ),
            rust_definition(
                &results,
                &path("crates/core/src/pipeline.rs"),
                "load_graph_db",
            ),
            // The module-level glob is still a re-export.
            rust_definition(
                &results,
                &path("crates/core/src/pipeline/export_mod.rs"),
                "thing",
            ),
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let edge = rust_edge_at(&results, &test, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (expected.as_str(), "RESOLVED"),
                "statement {}",
                offset + 1
            );
        }
    }

    #[test]
    fn rust_super_inside_an_inline_module_stays_in_its_file() {
        // Inside `mod tests`, `super` is the file's own module — not the one
        // above the file. The module and the crate root both define
        // `run_pipeline`, so the two readings name different functions.
        let dir = rust_workspace();
        rust_pipeline_module(dir.path());
        // The crate root's function stays reachable under its own path.
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &["astria_core::run_pipeline()"],
        );
        let results = rust_extract(dir.path());
        let path = |relative: &str| dir.path().join(relative);
        let pipeline = path("crates/core/src/pipeline.rs");
        let edge = rust_edge_at(&results, &pipeline, "calls", 13);
        assert_eq!(
            edge.target,
            rust_definition(&results, &pipeline, "run_pipeline")
        );
        assert_eq!(edge.confidence, "RESOLVED");
        // A name the test module reaches through the file's own `use`.
        let edge = rust_edge_at(&results, &pipeline, "calls", 14);
        assert_eq!(
            edge.target,
            rust_definition(&results, &path("crates/core/src/db.rs"), "open_db")
        );
        assert_eq!(edge.confidence, "RESOLVED");
        let edge = rust_edge_at(&results, &deep, "calls", first);
        assert_eq!(
            edge.target,
            rust_definition(&results, &path("crates/core/src/lib.rs"), "run_pipeline")
        );
        assert_eq!(edge.confidence, "RESOLVED");
    }

    #[test]
    fn rust_reexports_are_followed_as_far_as_their_visibility_reaches() {
        // `pub(crate) use` is a re-export to the rest of its crate — the
        // common way a crate's `lib.rs` shares its helpers. A plain `use` is
        // not: it names the item inside its own module only, so a path from
        // another crate through it reaches nothing.
        let dir = rust_workspace();
        let core = dir.path().join("crates/core/src");
        fs::write(core.join("http.rs"), "pub(crate) fn post_json() {}\n").unwrap();
        fs::write(core.join("hidden.rs"), "pub fn secret() {}\n").unwrap();
        let mut lib = fs::read_to_string(core.join("lib.rs")).unwrap();
        lib.push_str(
            "mod http;\npub(crate) use http::post_json;\nmod hidden;\nuse hidden::secret;\n",
        );
        fs::write(core.join("lib.rs"), lib).unwrap();
        let (db, first) = rust_statements(
            dir.path(),
            "crates/core/src/db.rs",
            &[],
            &["crate::post_json()", "crate::secret()"],
        );
        let (deep, second) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &["astria_core::secret()"],
        );
        let results = rust_extract(dir.path());
        // Another module of the same crate reaches the `pub(crate)` re-export,
        // and — being inside the crate — the private `use` as well.
        for (offset, file, name) in [
            (0, "crates/core/src/http.rs", "post_json"),
            (1, "crates/core/src/hidden.rs", "secret"),
        ] {
            let edge = rust_edge_at(&results, &db, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (
                    rust_definition(&results, &dir.path().join(file), name).as_str(),
                    "RESOLVED"
                ),
                "statement {}",
                offset + 1
            );
        }
        let edge = rust_edge_at(&results, &deep, "calls", second);
        assert_eq!(
            (edge.target.as_str(), edge.confidence.as_str()),
            ("astria_core::secret", "INFERRED")
        );
    }

    #[test]
    fn rust_paths_stay_unresolved_when_nothing_unique_answers() {
        let dir = rust_workspace();
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &[
                "crate::missing::thing()",
                // `shared` is re-exported from two globbed modules.
                "astria_core::shared()",
                "std::fs::read_to_string()",
            ],
        );
        let results = rust_extract(dir.path());
        for (offset, target) in [
            "crate::missing::thing",
            "astria_core::shared",
            "std::fs::read_to_string",
        ]
        .into_iter()
        .enumerate()
        {
            let edge = rust_edge_at(&results, &deep, "calls", first + offset);
            assert_eq!(
                (edge.target.as_str(), edge.confidence.as_str()),
                (target, "INFERRED"),
                "statement {}",
                offset + 1
            );
        }
    }

    #[test]
    fn rust_crate_name_shared_by_two_crates_binds_nothing() {
        let dir = rust_workspace();
        let dup = dir.path().join("crates/dup");
        fs::create_dir_all(dup.join("src")).unwrap();
        fs::write(
            dup.join("Cargo.toml"),
            "[package]\nname = \"astria-core\"\n",
        )
        .unwrap();
        fs::write(dup.join("src/lib.rs"), "pub fn open_db() {}\n").unwrap();
        let (deep, first) = rust_statements(
            dir.path(),
            "crates/app/src/inner/deep.rs",
            &[],
            &["astria_core::db::open_db()", "crate::util::helper()"],
        );
        let results = rust_extract(dir.path());
        let by_name = rust_edge_at(&results, &deep, "calls", first);
        assert_eq!(
            (by_name.target.as_str(), by_name.confidence.as_str()),
            ("astria_core::db::open_db", "INFERRED")
        );
        // Paths inside the caller's own crate are unaffected.
        let by_crate = rust_edge_at(&results, &deep, "calls", first + 1);
        assert_eq!(
            by_crate.target,
            rust_definition(
                &results,
                &dir.path().join("crates/app/src/util.rs"),
                "helper"
            )
        );
    }

    #[test]
    fn crate_qualified_rust_calls_resolve() {
        // `crate::module::f()` — the other idiomatic qualified form.
        let dir = tempfile::tempdir().unwrap();
        let def = dir.path().join("helpers.rs");
        fs::write(&def, "pub fn helper() -> u32 {\n    1\n}\n").unwrap();
        let caller = dir.path().join("main.rs");
        fs::write(
            &caller,
            "mod helpers;\nfn run() {\n    let _ = crate::helpers::helper();\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[def.clone(), caller.clone()], dir.path(), &db).unwrap();
        let calls: Vec<&ExtractedEdge> = results
            .iter()
            .find(|r| r.file_path == caller)
            .unwrap()
            .edges
            .iter()
            .filter(|e| e.relation == "calls")
            .collect();
        assert_eq!(calls.len(), 1, "one call in the caller");
        assert_eq!(calls[0].target, rust_definition(&results, &def, "helper"));
        assert_eq!(calls[0].confidence, "RESOLVED");
    }

    #[test]
    fn rust_imports_of_unindexed_modules_collapse_to_their_crate() {
        // Nothing here says where `db` lives, and `std` is not in the corpus:
        // both imports stay what they were before paths were followed — one
        // edge per `use` statement, named after the crate. `pub use` used to
        // be read as a path of its own and produced a stub named `pub use crate`.
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib.rs");
        fs::write(
            &lib,
            concat!(
                "use std::collections::HashMap;\n",
                "pub use crate::db::{open_db, open_db_in_memory as open_mem};\n",
            ),
        )
        .unwrap();
        let results = extract(
            std::slice::from_ref(&lib),
            dir.path(),
            &open_db_in_memory().unwrap(),
        )
        .unwrap();
        let imports: Vec<(&str, Option<u32>, &str)> = results[0]
            .edges
            .iter()
            .filter(|e| e.relation == "imports")
            .map(|e| (e.target.as_str(), e.source_line, e.confidence.as_str()))
            .collect();
        assert_eq!(
            imports,
            [
                ("std", Some(1), "EXTRACTED"),
                ("crate", Some(2), "EXTRACTED"),
            ]
        );
    }

    #[test]
    fn rust_expression_macro_calls_are_extracted() {
        // The grammar keeps macro token trees as raw tokens, so calls
        // written inside `println!`/`vec!` need the expression-macro
        // recovery pass. macro_rules! bodies stay untouched.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("m.rs");
        fs::write(
            &file,
            concat!(
                "fn main() {\n",
                "    println!(\"{}\", helper());\n",
                "    let v = vec![helper()];\n",
                "    let _ = (v);\n",
                "}\n",
                "fn helper() -> u32 { 1 }\n",
            ),
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(std::slice::from_ref(&file), dir.path(), &db).unwrap();
        let calls: Vec<&ExtractedEdge> = results
            .iter()
            .flat_map(|r| r.edges.iter())
            .filter(|e| e.relation == "calls" && e.target.ends_with("::helper"))
            .collect();
        assert_eq!(
            calls.len(),
            2,
            "one edge per macro call site, got: {:?}",
            calls
                .iter()
                .map(|e| (e.source.as_str(), e.target.as_str()))
                .collect::<Vec<_>>()
        );
        // A non-expression macro's contents are never re-parsed.
        let dsl = dir.path().join("d.rs");
        fs::write(
            &dsl,
            "macro_rules! route { ($f:expr) => { $f } }\nfn main() {\n    route!(helper());\n}\nfn helper() -> u32 { 1 }\n",
        )
        .unwrap();
        let results = extract(std::slice::from_ref(&dsl), dir.path(), &db).unwrap();
        assert!(
            !results
                .iter()
                .flat_map(|r| r.edges.iter())
                .any(|e| e.relation == "calls" && e.target.ends_with("::helper")),
            "macro_rules! bodies must stay untouched"
        );
    }

    #[test]
    fn ts_reexports_are_imports_of_their_source() {
        // A barrel re-exports what another module defines: `export { x }
        // from './x.js'` is a dependency on that file, the same as an
        // import, and used to produce no edge at all.
        let dir = tempfile::tempdir().unwrap();
        let util = dir.path().join("util.ts");
        fs::write(
            &util,
            "export function load(): number {\n    return 1;\n}\n",
        )
        .unwrap();
        let barrel = dir.path().join("index.ts");
        fs::write(
            &barrel,
            concat!(
                "export { load } from './util.js';\n",
                "export * as util from './util.js';\n",
                "export function own(): number {\n    return 2;\n}\n",
            ),
        )
        .unwrap();
        let results = extract(
            &[util.clone(), barrel.clone()],
            dir.path(),
            &open_db_in_memory().unwrap(),
        )
        .unwrap();
        let util_node = &results
            .iter()
            .find(|r| r.file_path == util)
            .unwrap()
            .nodes
            .iter()
            .find(|n| n.node_type == "file")
            .unwrap()
            .id;
        let barrel = results.iter().find(|r| r.file_path == barrel).unwrap();
        let imports: Vec<(&str, Option<u32>, &str)> = barrel
            .edges
            .iter()
            .filter(|e| e.relation == "imports")
            .map(|e| (e.target.as_str(), e.source_line, e.confidence.as_str()))
            .collect();
        assert_eq!(
            imports,
            [
                (util_node.as_str(), Some(1), "RESOLVED"),
                (util_node.as_str(), Some(2), "RESOLVED"),
            ]
        );
        // What the barrel declares itself is still a definition.
        assert!(barrel.nodes.iter().any(|n| n.label == "own()"));
    }

    #[test]
    fn js_binding_names_containing_from_do_not_hide_the_module() {
        // `from` is the keyword only as a whole word before a string: the
        // first substring used to win, and `fromEvent` turned the module of
        // this import into `Event, fromPairs } from`. A side-effect import
        // (`import 'reflect-metadata'`) used to produce no edge at all.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("app.js");
        fs::write(
            &file,
            concat!(
                "import { fromEvent, fromPairs } from 'rxjs';\n",
                "import { fromPairs as pairs } from 'lodash';\n",
                "import 'reflect-metadata';\n",
            ),
        )
        .unwrap();
        let results = extract(
            std::slice::from_ref(&file),
            dir.path(),
            &open_db_in_memory().unwrap(),
        )
        .unwrap();
        let imports: Vec<&str> = results[0]
            .edges
            .iter()
            .filter(|e| e.relation == "imports")
            .map(|e| e.target.as_str())
            .collect();
        assert_eq!(imports, ["rxjs", "lodash", "reflect-metadata"]);
    }

    #[test]
    fn js_extends_through_require_links_inheritance() {
        // `class D extends Base` where Base arrives via a CommonJS require
        // binding: the heritage clause names the type, so the inheritance
        // edge resolves to the required file's class node.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.js");
        fs::write(&base, "class Base {}\nmodule.exports = { Base };\n").unwrap();
        let derived = dir.path().join("derived.js");
        fs::write(
            &derived,
            "const { Base } = require('./base');\nclass D extends Base {}\nmodule.exports = { D };\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[base, derived], dir.path(), &db).unwrap();
        let all_edges: Vec<&ExtractedEdge> = results.iter().flat_map(|r| r.edges.iter()).collect();
        let inherits: Vec<&ExtractedEdge> = all_edges
            .iter()
            .filter(|e| e.relation == "inherits")
            .copied()
            .collect();
        assert_eq!(
            inherits.len(),
            1,
            "exactly one D -> Base inheritance edge, got: {:?}",
            all_edges
                .iter()
                .map(|e| (e.relation.as_str(), e.target.as_str()))
                .collect::<Vec<_>>()
        );
        assert!(inherits[0].target.ends_with("::Base"), "{:?}", inherits[0]);
        assert!(inherits[0].source.ends_with("::D"), "{:?}", inherits[0]);
    }

    #[test]
    fn go_interfaces_dispatch_and_declared_receivers_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let iface = dir.path().join("iface.go");
        fs::write(
            &iface,
            "package store\n\ntype Store interface {\n\tGet(key string) string\n}\n",
        )
        .unwrap();
        let mem = dir.path().join("mem.go");
        fs::write(
            &mem,
            "package store\n\ntype MemStore struct{}\n\nfunc (m MemStore) Get(key string) string { return key }\n",
        )
        .unwrap();
        let user = dir.path().join("use.go");
        fs::write(
            &user,
            "package store\n\nfunc fetch() string {\n\tvar s MemStore\n\treturn s.Get(\"k\")\n}\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let files = [iface, mem, user];
        let results = extract(&files, dir.path(), &db).unwrap();

        // The interface itself became a class-kind node with its method.
        let has_iface = results
            .iter()
            .flat_map(|r| r.nodes.iter())
            .any(|n| n.label == "Store" && n.node_type == "class");
        assert!(has_iface, "interface node missing");
        let iface_method = results
            .iter()
            .flat_map(|r| r.nodes.iter())
            .find(|n| n.label == "Get" && n.id.contains("Store"));
        assert!(iface_method.is_some(), "interface method node missing");

        // Implicit implementation dispatches interface method -> MemStore.Get.
        let dispatch: Vec<&ExtractedEdge> = results
            .iter()
            .flat_map(|r| r.edges.iter())
            .filter(|e| e.relation == "dispatch" && e.source.contains("Store::Get"))
            .collect();
        assert_eq!(
            dispatch.len(),
            1,
            "one dispatch edge from the interface method, got: {:?}",
            results
                .iter()
                .flat_map(|r| r.edges.iter())
                .map(|e| (e.relation.as_str(), e.source.as_str(), e.target.as_str()))
                .collect::<Vec<_>>()
        );
        assert!(dispatch[0].target.ends_with("::Get"), "{:?}", dispatch[0]);

        // The declared receiver `var s MemStore` resolved s.Get to the
        // method node (RESOLVED, no receiver:: prefix left).
        let resolved: Vec<&ExtractedEdge> = results
            .iter()
            .flat_map(|r| r.edges.iter())
            .filter(|e| e.relation == "calls" && e.source.contains("fetch"))
            .collect();
        assert!(
            resolved
                .iter()
                .any(|e| e.target.ends_with("::Get") && e.confidence == "RESOLVED"),
            "s.Get() should resolve to MemStore's method, got: {:?}",
            resolved
                .iter()
                .map(|e| (e.target.as_str(), e.confidence.as_str()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn python_singleton_member_calls_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let svc = dir.path().join("svc.py");
        fs::write(
            &svc,
            "class Service:\n    def ping(self):\n        return 1\n",
        )
        .unwrap();
        let app = dir.path().join("app.py");
        fs::write(
            &app,
            "from svc import Service\ng = Service()\ndef run():\n    return g.ping()\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[svc, app], dir.path(), &db).unwrap();
        let calls: Vec<&ExtractedEdge> = results
            .iter()
            .flat_map(|r| r.edges.iter())
            .filter(|e| e.relation == "calls" && e.source.ends_with("::run"))
            .collect();
        assert_eq!(calls.len(), 1, "one call out of run(): {:?}", calls);
        assert!(
            calls[0].target.ends_with("::ping") && calls[0].target.contains("Service"),
            "g.ping() should resolve to Service.ping, got {}",
            calls[0].target
        );
        assert_eq!(calls[0].confidence, "RESOLVED");
    }

    #[test]
    fn python_singleton_guards_stay_unresolved() {
        // Rebinding and shadowed parameters both leave the receiver edge
        // in its unresolved receiver:: form.
        let dir = tempfile::tempdir().unwrap();
        let svc = dir.path().join("svc.py");
        fs::write(
            &svc,
            "class Service:\n    def ping(self):\n        return 1\n",
        )
        .unwrap();
        let rebound = dir.path().join("rebound.py");
        fs::write(
            &rebound,
            "from svc import Service\ng = Service()\ng = Service()\ndef run():\n    return g.ping()\n",
        )
        .unwrap();
        let shadowed = dir.path().join("shadowed.py");
        fs::write(
            &shadowed,
            "from svc import Service\ng = Service()\ndef run(g):\n    return g.ping()\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[svc, rebound, shadowed], dir.path(), &db).unwrap();
        for source_suffix in ["rebound", "shadowed"] {
            let calls: Vec<&ExtractedEdge> = results
                .iter()
                .flat_map(|r| r.edges.iter())
                .filter(|e| {
                    e.relation == "calls"
                        && e.source.contains(source_suffix)
                        && e.source.ends_with("::run")
                })
                .collect();
            assert_eq!(calls.len(), 1, "{source_suffix}: one call edge");
            assert!(
                calls[0].target.starts_with("receiver::"),
                "{source_suffix}: guarded singleton must stay unresolved, got {}",
                calls[0].target
            );
        }
    }

    #[test]
    fn extraction_uses_cache() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("main.py");
        fs::write(&py, "def hello(): pass\n").unwrap();
        let db = open_db_in_memory().unwrap();
        let r1 = extract(std::slice::from_ref(&py), dir.path(), &db).unwrap();
        let r2 = extract(&[py], dir.path(), &db).unwrap();
        assert_eq!(r1[0].nodes.len(), r2[0].nodes.len());
    }

    #[test]
    fn extract_new_config_languages() {
        // Terraform/HCL, PowerShell, SystemVerilog, Metal — validate the
        // node-kind mappings against real parses; a language that yields
        // zero nodes means its config's kind names drifted from the grammar.
        let cases: &[(&str, &str)] = &[
            (
                "infra.tf",
                "resource \"aws_s3_bucket\" \"b\" {
  bucket = \"demo\"
}

variable \"region\" {
  default = \"us-east-1\"
}

module \"network\" {
  source = \"./net\"
}",
            ),
            (
                "tasks.ps1",
                "function Deploy-Stack {
  Write-Output \"deploying\"
}

class Stack {
  [string]$Name
}

Deploy-Stack",
            ),
            (
                "counter.sv",
                "import mypkg::*;
module counter(input clk, output reg [7:0] count);
  function automatic [7:0] next(input [7:0] v);
    next = v + 1;
  endfunction
endmodule",
            ),
            (
                "render.metal",
                "#include <metal_stdlib>
vertex float4 render_vertex(uint vid [[vertex_id]]) {
  return float4(1.0);
}
kernel void tintkernel() {}
",
            ),
        ];
        for (name, content) in cases {
            let dir = tempfile::tempdir().unwrap();
            let f = dir.path().join(name);
            fs::write(&f, content).unwrap();
            let db = open_db_in_memory().unwrap();
            let results = extract(std::slice::from_ref(&f), dir.path(), &db).unwrap();
            assert!(
                !results.is_empty() && !results[0].nodes.is_empty(),
                "{name}: extraction produced no nodes"
            );
            // Label-level assertions: the extraction must identify the actual
            // declared symbols, not just emit a bare file node.
            let labels: Vec<String> = results[0].nodes.iter().map(|n| n.label.clone()).collect();
            match *name {
                "infra.tf" => assert!(
                    labels.iter().any(|l| l.contains("aws_s3_bucket"))
                        && labels.iter().any(|l| l.contains("network")),
                    "terraform resources missing from labels: {labels:?}"
                ),
                "tasks.ps1" => assert!(
                    labels.iter().any(|l| l.contains("Deploy-Stack")),
                    "powershell function missing from labels: {labels:?}"
                ),
                "counter.sv" => assert!(
                    labels.iter().any(|l| l.contains("counter")),
                    "systemverilog module missing from labels: {labels:?}"
                ),
                "render.metal" => assert!(
                    labels.iter().any(|l| l.contains("render_vertex")),
                    "metal vertex function missing from labels: {labels:?}"
                ),
                _ => {}
            }
        }
    }

    #[test]
    fn ids_stable_across_relocated_roots() {
        // The id prefix must come from the root-relative path, not the
        // CWD-joined one: identical content under differently-named roots
        // must produce identical node ids or merge/diff mismatch everything.
        let mk = |name: &str| {
            let dir = tempfile::tempdir().unwrap();
            // The scanned root is the differently-named project dir itself,
            // as when `astria run <root>` points at a relocated checkout.
            let root = dir.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            let py = root.join("sample.py");
            std::fs::write(
                &py,
                "def hello(): pass
",
            )
            .unwrap();
            (dir, root, py)
        };
        let (_dir_a, root_a, py_a) = mk("proj_one");
        let (_dir_b, root_b, py_b) = mk("proj_two");
        let db = open_db_in_memory().unwrap();
        let ra = extract(&[py_a], &root_a, &db).unwrap();
        let rb = extract(&[py_b], &root_b, &db).unwrap();
        let ids_a: Vec<&str> = ra[0].nodes.iter().map(|n| n.id.as_str()).collect();
        let ids_b: Vec<&str> = rb[0].nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids_a, ids_b, "ids churned across relocated roots");
        assert!(
            !ids_a.iter().any(|i| i.contains("proj_one")),
            "root name leaked into ids"
        );
    }

    #[test]
    fn extract_markdown_file() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("guide.md");
        fs::write(
            &md,
            "# Getting Started\n\nIntro text.\n\n## Installation\n\nSee [setup guide](setup.md) for details.\n\n### Step 1\n\nDo the thing.\n\n## Usage\n\nHow to use it.\n",
        ).unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[md], dir.path(), &db).unwrap();
        let ext = &results[0];
        assert_eq!(ext.language, "markdown");

        // Document node + 4 section headings (Getting Started, Installation, Step 1, Usage)
        assert!(
            ext.nodes.len() >= 5,
            "expected >= 5 nodes, got {}",
            ext.nodes.len()
        );
        assert!(
            ext.nodes.iter().any(|n| n.node_type == "document"),
            "missing document node"
        );
        assert!(
            ext.nodes.iter().any(|n| n.label == "Getting Started"),
            "missing h1"
        );
        assert!(
            ext.nodes.iter().any(|n| n.label == "Installation"),
            "missing h2"
        );
        assert!(ext.nodes.iter().any(|n| n.label == "Step 1"), "missing h3");
        assert!(ext.nodes.iter().any(|n| n.label == "Usage"), "missing h2");

        // contains edges (doc → headings, parent → child)
        let contains: Vec<_> = ext
            .edges
            .iter()
            .filter(|e| e.relation == "contains")
            .collect();
        assert!(
            contains.len() >= 4,
            "expected >= 4 contains edges, got {}",
            contains.len()
        );

        // references edge to setup.md
        assert!(
            ext.edges
                .iter()
                .any(|e| e.relation == "references" && e.target.contains("setup")),
            "missing references edge to setup.md"
        );
    }

    #[test]
    fn extract_rationale_comments() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("main.py");
        fs::write(
            &py,
            "\ndef process(data):\n    # WHY: We need to normalize because upstream sends raw bytes\n    result = normalize(data)\n    # HACK: Temporary workaround for API bug\n    return result\n\nclass Handler:\n    # NOTE: This is not thread-safe\n    def handle(self):\n        pass\n",
        ).unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[py], dir.path(), &db).unwrap();
        let ext = &results[0];

        let rationale_nodes: Vec<_> = ext
            .nodes
            .iter()
            .filter(|n| n.node_type == "rationale")
            .collect();
        assert!(
            rationale_nodes.len() >= 3,
            "expected >= 3 rationale nodes, got {}",
            rationale_nodes.len()
        );

        assert!(
            rationale_nodes.iter().any(|n| n.label.contains("WHY")),
            "missing WHY rationale"
        );
        assert!(
            rationale_nodes.iter().any(|n| n.label.contains("HACK")),
            "missing HACK rationale"
        );
        assert!(
            rationale_nodes.iter().any(|n| n.label.contains("NOTE")),
            "missing NOTE rationale"
        );

        let rationale_edges: Vec<_> = ext
            .edges
            .iter()
            .filter(|e| e.relation == "rationale_for")
            .collect();
        assert!(
            rationale_edges.len() >= 3,
            "expected >= 3 rationale_for edges, got {}",
            rationale_edges.len()
        );
    }

    #[test]
    fn signatures_are_captured() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("svc.py");
        fs::write(
            &py,
            "
class Greeter:
    \"\"\"Says hello\"\"\"
    def greet(self, name):
        print(name)
",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[py], dir.path(), &db).unwrap();
        let greet = results[0]
            .nodes
            .iter()
            .find(|n| n.label == "greet()")
            .expect("greet node");
        let sig = greet.signature.as_deref().expect("signature captured");
        assert!(sig.contains("def greet"), "got: {sig}");
        assert!(
            !sig.contains("print"),
            "signature must exclude the body, got: {sig}"
        );
        let class = results[0]
            .nodes
            .iter()
            .find(|n| n.label == "Greeter")
            .expect("class node");
        assert!(class.signature.is_some());
    }

    #[test]
    fn extract_qmd_file_as_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("doc.qmd");
        fs::write(
            &file,
            "---\ntitle: T\n---\n\n# Heading\n\nBody text here.\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[file], dir.path(), &db).unwrap();
        assert_eq!(results.len(), 1);
        let ext = &results[0];
        let joined: String = ext
            .nodes
            .iter()
            .map(|n| format!("{}|{}|{:?}", n.label, n.node_type, n.docstring))
            .collect();
        assert!(
            joined.contains("Heading") || joined.contains("Body"),
            "content: {joined}"
        );
    }

    #[test]
    fn extract_html_strips_tags_and_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("page.html");
        fs::write(
            &file,
            "<html><head><style>p { color: red }</style></head>\n<body>\n<script>evil()</script>\n<h1>Hello</h1>\n<p>World body text.</p>\n</body></html>\n",
        )
        .unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[file], dir.path(), &db).unwrap();
        assert_eq!(results.len(), 1);
        let ext = &results[0];
        assert_eq!(ext.language, "html");
        let joined = format!(
            "{}{}",
            ext.nodes
                .iter()
                .map(|n| n.label.as_str())
                .collect::<Vec<_>>()
                .join("|"),
            ext.nodes
                .iter()
                .map(|n| n.docstring.as_deref().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("|")
        );
        assert!(joined.contains("Hello"), "html text: {joined}");
        assert!(joined.contains("World body text."), "html text: {joined}");
        assert!(!joined.contains("evil"), "script must be dropped: {joined}");
        assert!(
            !joined.contains("color: red"),
            "style must be dropped: {joined}"
        );
    }

    #[test]
    fn extract_yaml_as_text_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("conf.yaml");
        fs::write(&file, "service:\n  port: 8080\n  name: astria\n").unwrap();
        let db = open_db_in_memory().unwrap();
        let results = extract(&[file], dir.path(), &db).unwrap();
        assert_eq!(results.len(), 1);
        let ext = &results[0];
        assert_eq!(ext.language, "yaml");
        let joined = format!(
            "{}{}",
            ext.nodes
                .iter()
                .map(|n| n.label.as_str())
                .collect::<Vec<_>>()
                .join("|"),
            ext.nodes
                .iter()
                .map(|n| n.docstring.as_deref().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("|")
        );
        assert!(joined.contains("8080"), "yaml content: {joined}");
    }
}
