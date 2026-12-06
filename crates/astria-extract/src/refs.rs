// refs: cross-file reference resolution — matches call/import targets
// against all known node ids once every file has been extracted.

use crate::naming::make_target_id;
use crate::schema::Extraction;
use std::collections::{HashMap, HashSet};

/// Resolve names using complete scope suffixes before considering bare names.
/// Every candidate set stays ambiguous unless file metadata selects one definition.
/// These are name-derived bindings, never compiler-proven EXTRACTED calls.
pub fn resolve_cross_file_references(results: &mut [Extraction]) {
    resolve_cross_file_references_with(results, None)
}

/// Project-aware variant: import specifiers the project's own metadata
/// defines (tsconfig `paths` aliases, workspace package entries and their
/// subpaths) resolve to authored source files before generic module
/// matching. Mappings the metadata does not cover are untouched, and
/// ambiguous results stay unresolved — same fail-closed rule as the rest
/// of the resolver.
pub fn resolve_cross_file_references_with(
    results: &mut [Extraction],
    imports: Option<&crate::project::ImportContext>,
) {
    let mut names: HashMap<String, Vec<&crate::schema::ExtractedNode>> = HashMap::new();
    let known_ids: HashSet<_> = results
        .iter()
        .flat_map(|ext| ext.nodes.iter().map(|node| node.id.as_str()))
        .collect();
    let mut modules: HashMap<String, Vec<&Extraction>> = HashMap::new();
    let mut languages = HashMap::new();
    for ext in results.iter() {
        let mut keys = vec![
            module_path(&ext.file_path),
            module_path(&ext.file_path.with_extension("")),
        ];
        if let Some(stem) = ext.file_path.file_stem().and_then(|s| s.to_str()) {
            keys.push(stem.to_string());
        }
        keys.sort();
        keys.dedup();
        for key in keys {
            modules.entry(key).or_default().push(ext);
        }
        for node in &ext.nodes {
            languages.insert(node.id.as_str(), ext.language.as_str());
            // Only code definitions can be callees; prose and identifier-shaped
            // string references are not declarations.
            if !matches!(node.node_type.as_str(), "function" | "class" | "test") {
                continue;
            }
            let mut keys = vec![make_target_id(node.label.trim_end_matches("()"))];
            // The first id segment is a path digest, not a lexical scope.
            let segments: Vec<&str> = node.id.split("::").collect();
            // Assigned dotted declarations carry their semantic scope in the
            // label; their flattened structural-id tail is not a bare alias.
            if !node.label.contains('.') {
                for start in 1..segments.len() {
                    keys.push(make_target_id(&segments[start..].join("::")));
                }
            }
            keys.sort();
            keys.dedup();
            for key in keys {
                names.entry(key).or_default().push(node);
            }
        }
    }
    // Build all rewrites before mutating results so lookup references stay valid.
    let mut rewrites = Vec::new();
    let mut unresolved_named_references = HashSet::new();
    for (file_index, ext) in results.iter().enumerate() {
        let imported_files: Vec<_> = ext
            .edges
            .iter()
            .filter(|edge| edge.relation == "imports")
            .filter_map(|edge| {
                let matches = module_candidates(&edge.target, ext, &modules, imports);
                (matches.len() == 1).then(|| &matches[0].file_path)
            })
            .collect();
        for (edge_index, edge) in ext.edges.iter().enumerate() {
            if edge.relation != "calls"
                && edge.relation != "imports"
                && !(edge.relation == "uses" && edge.target.starts_with("type::"))
            {
                continue;
            }
            if edge.target.starts_with("receiver::") {
                // An assigned JavaScript member (api.run = () => ...) carries
                // its receiver in its declaration label. Resolve only that
                // exact supported declaration, never a class method or a
                // module inferred solely from a receiver variable's spelling.
                if language_family(&ext.language) == "JavaScript" {
                    if let Some(qualified) = edge
                        .target
                        .strip_prefix(&format!("receiver::{}::", edge.source))
                    {
                        let candidates: Vec<_> = names
                            .get(qualified)
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|node| {
                                node.label.contains('.')
                                    && make_target_id(node.label.trim_end_matches("()"))
                                        == qualified
                                    && language_family(languages[node.id.as_str()]) == "JavaScript"
                                    && (node.source_file == ext.file_path
                                        || imported_files.contains(&&node.source_file))
                            })
                            .collect();
                        if let Some(node) = unique_candidate(&candidates) {
                            rewrites.push((file_index, edge_index, node.id.clone()));
                        }
                    }
                }
                continue;
            }
            if let Some(name) = edge.target.strip_prefix("type::") {
                let candidates: Vec<_> = results
                    .iter()
                    .filter(|result| {
                        language_family(&result.language) == language_family(&ext.language)
                    })
                    .flat_map(|result| &result.nodes)
                    .filter(|node| {
                        matches!(node.node_type.as_str(), "type" | "class") && node.label == name
                    })
                    .collect();
                let local: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(|node| node.source_file == ext.file_path)
                    .collect();
                let selected = if local.is_empty() {
                    unique_candidate(&candidates)
                } else {
                    unique_candidate(&local)
                };
                if let Some(node) = selected {
                    rewrites.push((file_index, edge_index, node.id.clone()));
                } else {
                    unresolved_named_references.insert((file_index, edge_index));
                }
                continue;
            }
            // Swift freestanding macros retain their exact spelling. Unknown
            // or ambiguous macros have no proven local declaration and must not
            // become sourceless stubs (standard-library macros are external).
            if let Some(name) = edge.target.strip_prefix("macro::") {
                let candidates: Vec<_> = results
                    .iter()
                    .filter(|result| result.language == "Swift")
                    .flat_map(|result| &result.nodes)
                    .filter(|node| node.node_type == "macro" && node.label == name)
                    .collect();
                let local: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(|node| node.source_file == ext.file_path)
                    .collect();
                let selected = if local.is_empty() {
                    unique_candidate(&candidates)
                } else {
                    unique_candidate(&local)
                };
                if let Some(node) = selected {
                    rewrites.push((file_index, edge_index, node.id.clone()));
                } else {
                    unresolved_named_references.insert((file_index, edge_index));
                }
                continue;
            }
            // Preserve bindings already pointing to a complete structural id.
            if known_ids.contains(edge.target.as_str()) {
                if edge.relation == "calls" && edge.confidence == "INFERRED" {
                    rewrites.push((file_index, edge_index, edge.target.clone()));
                }
                continue;
            }
            let target = make_target_id(edge.target.trim_end_matches("()"));
            let mut candidates = names.get(&target).cloned().unwrap_or_default();
            if let Some((module, tail)) = target.split_once("::") {
                // Scope and module interpretations are equally possible. Union
                // both sets before applying local/import evidence; never let
                // a lexical scope hide a competing file-module definition.
                let files = module_candidates(module, ext, &modules, imports);
                candidates.extend(
                    names
                        .get(tail)
                        .into_iter()
                        .flatten()
                        .filter(|node| files.iter().any(|file| node.source_file == file.file_path))
                        .copied(),
                );
            }
            candidates.sort_by(|a, b| a.id.cmp(&b.id));
            candidates.dedup_by(|a, b| a.id == b.id);
            if edge.relation == "calls" {
                candidates.retain(|node| {
                    language_family(languages[node.id.as_str()]) == language_family(&ext.language)
                        // A bare call can only name a free function or a member
                        // in the caller's lexical scope, never a remote method.
                        && (target.contains("::")
                            || node.id.split("::").count() <= 2
                            || (node.source_file == ext.file_path
                                && node.id.rsplit_once("::").is_some_and(|(scope, _)|
                                    edge.source == scope || edge.source.starts_with(&format!("{scope}::")))))
                });
            }
            if edge.relation == "imports" {
                // Module imports name files, not arbitrary same-name functions.
                candidates.clear();
                let files = module_candidates(&edge.target, ext, &modules, imports);
                if files.len() == 1 {
                    candidates = files[0]
                        .nodes
                        .iter()
                        .filter(|node| node.node_type == "file")
                        .collect();
                }
            }
            let mut local: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|node| node.source_file == ext.file_path)
                .collect();
            if edge.relation == "calls" && !target.contains("::") {
                if let Some(depth) = local.iter().map(|node| node.id.split("::").count()).max() {
                    // Inner lexical declarations shadow outer declarations.
                    local.retain(|node| node.id.split("::").count() == depth);
                }
            }
            let selected = if !local.is_empty() {
                unique_candidate(&local)
            } else if candidates.len() > 1 && target.contains("::") {
                // Module-only import metadata cannot safely bind bare aliases.
                let imported: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(|node| imported_files.contains(&&node.source_file))
                    .collect();
                unique_candidate(&imported)
            } else {
                unique_candidate(&candidates)
            };
            if let Some(node) = selected {
                rewrites.push((file_index, edge_index, node.id.clone()));
            }
        }
    }
    for (file, edge_index, target) in rewrites {
        let edge = &mut results[file].edges[edge_index];
        edge.target = target;
        // The expression is extracted, but its rewritten endpoint is a name
        // binding. Direct structural-id edges were preserved by the guard above.
        edge.confidence = "RESOLVED".to_string();
        edge.confidence_score = Some(0.85);
    }
    for (file_index, result) in results.iter_mut().enumerate() {
        let mut edge_index = 0;
        result.edges.retain(|_| {
            let keep = !unresolved_named_references.contains(&(file_index, edge_index));
            edge_index += 1;
            keep
        });
    }
}

fn language_family(language: &str) -> &str {
    match language {
        "JavaScript" | "TypeScript" | "Vue" | "Svelte" | "Astro" => "JavaScript",
        other => other,
    }
}

/// Lexical path normalization only; no filesystem lookup or alias guessing.
fn module_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "." => {}
            ".." if parts
                .last()
                .is_some_and(|last| *last != ".." && !last.is_empty()) =>
            {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

fn module_candidates<'a>(
    module: &str,
    caller: &Extraction,
    modules: &HashMap<String, Vec<&'a Extraction>>,
    imports: Option<&crate::project::ImportContext>,
) -> Vec<&'a Extraction> {
    // Project metadata first: a declared alias or workspace entry beats
    // path-shape guessing, and its miss means the specifier is unknown to
    // the project (fall through unchanged).
    if let Some(key) = imports.and_then(|ctx| ctx.module_key(module)) {
        let key = module_path(std::path::Path::new(&key));
        let mut mapped = modules.get(&key).cloned().unwrap_or_default();
        // Files are indexed with and without their extension.
        if mapped.is_empty() {
            if let Some((stem, _)) = key.rsplit_once('.') {
                mapped = modules.get(stem).cloned().unwrap_or_default();
            }
        }
        if !mapped.is_empty() {
            return mapped;
        }
    }
    let key = if module.contains(['/', '\\']) {
        let path = std::path::Path::new(module);
        if path.is_absolute() {
            module_path(path)
        } else {
            module_path(
                &caller
                    .file_path
                    .parent()
                    .unwrap_or(std::path::Path::new(""))
                    .join(path),
            )
        }
    } else {
        module.to_string()
    };
    let mut mapped = modules.get(&key).cloned().unwrap_or_default();
    if mapped.is_empty() {
        mapped = typescript_sources(&key, modules, caller);
    }
    mapped
}

/// A compiled JavaScript extension and the authored TypeScript files
/// TypeScript substitutes for it under moduleResolution `node16`/`nodenext`
/// (`./util.js` is `util.ts`), limited to the extensions extraction reads.
const TYPESCRIPT_SOURCES_FOR: &[(&str, &[&str])] = &[
    (".js", &[".ts", ".tsx", ".d.ts"]),
    (".jsx", &[".tsx", ".d.ts"]),
];

/// The authored TypeScript files a module key ending in a compiled JavaScript
/// extension names. Every sibling in the corpus is returned: callers require
/// a unique module, so two candidates stay unresolved.
fn typescript_sources<'a>(
    key: &str,
    modules: &HashMap<String, Vec<&'a Extraction>>,
    caller: &Extraction,
) -> Vec<&'a Extraction> {
    if language_family(&caller.language) != "JavaScript" {
        return Vec::new();
    }
    let Some((stem, sources)) = TYPESCRIPT_SOURCES_FOR
        .iter()
        .find_map(|(compiled, sources)| Some((key.strip_suffix(compiled)?, *sources)))
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for source in sources {
        found.extend(
            modules
                .get(&format!("{stem}{source}"))
                .into_iter()
                .flatten()
                .copied(),
        );
    }
    found
}

fn unique_candidate<'a>(
    nodes: &[&'a crate::schema::ExtractedNode],
) -> Option<&'a crate::schema::ExtractedNode> {
    (nodes.len() == 1).then(|| nodes[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{ExtractedEdge, ExtractedNode, ExtractionStatus};
    use std::path::PathBuf;

    fn ext(nodes: Vec<ExtractedNode>, edges: Vec<ExtractedEdge>) -> Extraction {
        Extraction {
            file_path: PathBuf::from("f.py"),
            language: "Python".into(),
            nodes,
            edges,
            status: ExtractionStatus::Complete,
            notes: Vec::new(),
        }
    }

    fn node(id: &str, label: &str) -> ExtractedNode {
        ExtractedNode {
            id: id.into(),
            label: label.into(),
            source_file: PathBuf::from("f.py"),
            source_line: None,
            docstring: None,
            signature: None,
            node_type: "function".into(),
        }
    }

    fn edge(source: &str, target: &str, relation: &str, confidence: &str) -> ExtractedEdge {
        ExtractedEdge {
            source: source.into(),
            target: target.into(),
            relation: relation.into(),
            confidence: confidence.into(),
            confidence_score: Some(0.7),
            source_file: PathBuf::from("f.py"),
            source_line: None,
        }
    }

    #[test]
    fn project_alias_imports_bind_to_authored_source() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("tsconfig.json"),
            r#"{"compilerOptions": {"baseUrl": ".", "paths": {"@/*": ["src/*"]}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("app")).unwrap();
        let util = dir.path().join("src/util.ts");
        std::fs::write(
            &util,
            "export function format() {}
",
        )
        .unwrap();
        let app = dir.path().join("app/main.ts");
        std::fs::write(
            &app,
            "import { format } from '@/util';
format();
",
        )
        .unwrap();

        let ctx = crate::project::load_import_context(dir.path());
        let mut results = crate::extract(
            &[util.clone(), app.clone()],
            dir.path(),
            &astria_core::db::open_db_in_memory().unwrap(),
        )
        .unwrap();
        resolve_cross_file_references_with(&mut results, Some(&ctx));

        let main = results.iter().find(|e| e.file_path == app).unwrap();
        // The '@/util' import binds to the authored src/util.ts file node.
        let import_targets: Vec<&crate::schema::ExtractedEdge> = main
            .edges
            .iter()
            .filter(|e| e.relation == "imports")
            .collect();
        assert!(
            import_targets
                .iter()
                .any(|e| e.target.contains("util") && e.confidence == "RESOLVED"),
            "alias import must resolve to the authored file: {:?}",
            import_targets.iter().map(|e| &e.target).collect::<Vec<_>>()
        );
    }

    /// A temporary TypeScript project holding `files` as (relative path, text).
    fn ts_project(
        files: &[(impl AsRef<std::path::Path>, &str)],
    ) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = files
            .iter()
            .map(|(relative, text)| {
                let path = dir.path().join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
                path
            })
            .collect();
        (dir, paths)
    }

    /// Extract `files` under `root` and resolve references with no project
    /// metadata, as a plain source tree would be.
    fn resolved(files: &[PathBuf], root: &std::path::Path) -> Vec<Extraction> {
        let mut results =
            crate::extract(files, root, &astria_core::db::open_db_in_memory().unwrap()).unwrap();
        resolve_cross_file_references(&mut results);
        results
    }

    /// The file-level node of an extraction.
    fn file_node_of(result: &Extraction) -> &ExtractedNode {
        result
            .nodes
            .iter()
            .find(|node| node.node_type == "file")
            .unwrap()
    }

    /// The single `imports` edge extracted for `file`.
    fn import_edge_of<'a>(results: &'a [Extraction], file: &std::path::Path) -> &'a ExtractedEdge {
        let mut imports = results
            .iter()
            .find(|e| e.file_path == file)
            .unwrap()
            .edges
            .iter()
            .filter(|e| e.relation == "imports");
        let only = imports.next().unwrap();
        assert!(imports.next().is_none(), "expected exactly one import");
        only
    }

    #[test]
    fn nodenext_specifier_binds_to_its_typescript_source() {
        // Under moduleResolution node16/nodenext a TypeScript file imports
        // the extension its output will have: './util.js' names util.ts.
        for (specifier, source) in [
            ("../util.js", "util.ts"),
            ("../types.js", "types.d.ts"),
            ("../widget.jsx", "widget.tsx"),
        ] {
            let (dir, paths) = ts_project(&[
                (
                    &PathBuf::from(format!("src/{source}")),
                    "export const value = 1;\n",
                ),
                (
                    &PathBuf::from("src/app/main.ts"),
                    &format!("import {{ value }} from '{specifier}';\nvalue;\n"),
                ),
            ]);
            let results = resolved(&paths, dir.path());
            let authored = results
                .iter()
                .find(|e| e.file_path == paths[0])
                .unwrap_or_else(|| panic!("{specifier}: {source} was not extracted"));
            let file_node = authored
                .nodes
                .iter()
                .find(|node| node.node_type == "file")
                .unwrap_or_else(|| {
                    panic!(
                        "{specifier}: {source} has no file node: {:?}",
                        authored.nodes
                    )
                });
            let import = import_edge_of(&results, &paths[1]);
            assert_eq!(
                (import.target.as_str(), import.confidence.as_str()),
                (file_node.id.as_str(), "RESOLVED"),
                "{specifier} must bind to {source}"
            );
        }
    }

    #[test]
    fn nodenext_specifier_with_two_candidate_sources_stays_unresolved() {
        // util.ts and util.tsx both answer for './util.js'. Only TypeScript's
        // own preference order could pick between them, so the import stays
        // what the extractor saw instead of binding to a guess.
        let (dir, paths) = ts_project(&[
            ("src/util.ts", "export const value = 1;\n"),
            ("src/util.tsx", "export const value = 1;\n"),
            ("src/app/main.ts", "import { value } from '../util.js';\n"),
        ]);
        let results = resolved(&paths, dir.path());
        let import = import_edge_of(&results, &paths[2]);
        assert_eq!(
            (import.target.as_str(), import.confidence.as_str()),
            ("../util.js", "EXTRACTED")
        );
    }

    #[test]
    fn compiled_file_present_wins_over_substitution() {
        // A real util.js is what './util.js' names, authored sibling or not.
        let (dir, paths) = ts_project(&[
            ("src/util.ts", "export const value = 1;\n"),
            ("src/util.js", "export const value = 1;\n"),
            ("src/app/main.ts", "import { value } from '../util.js';\n"),
        ]);
        let results = resolved(&paths, dir.path());
        let compiled = file_node_of(results.iter().find(|e| e.file_path == paths[1]).unwrap());
        let import = import_edge_of(&results, &paths[2]);
        assert_eq!(import.target, compiled.id);
    }

    #[test]
    fn bare_call_resolves_to_definition() {
        let mut results = vec![
            ext(vec![node("src_x::run", "run()")], vec![]),
            ext(vec![], vec![edge("caller", "run", "calls", "INFERRED")]),
        ];
        resolve_cross_file_references(&mut results);
        assert_eq!(results[1].edges[0].target, "src_x::run");
        // A source-extracted call bound to exactly one definition is its
        // own tier: stronger than co-occurrence, below compiler-proven.
        assert_eq!(results[1].edges[0].confidence, "RESOLVED");
        assert_eq!(results[1].edges[0].confidence_score, Some(0.85));
    }

    #[test]
    fn resolved_binding_survives_re_resolution() {
        // Idempotence: an already-RESOLVED edge must not be re-labeled when
        // resolution runs again (update flows re-resolve cached edges).
        let mut results = vec![
            ext(vec![node("src_x::run", "run()")], vec![]),
            ext(vec![], vec![edge("caller", "run", "calls", "RESOLVED")]),
        ];
        resolve_cross_file_references(&mut results);
        assert_eq!(results[1].edges[0].target, "src_x::run");
        assert_eq!(results[1].edges[0].confidence, "RESOLVED");
    }

    #[test]
    fn unresolved_targets_stay_inferred() {
        let mut results = vec![ext(
            vec![node("src_x::run", "run()")],
            vec![edge("caller", "nonexistent", "calls", "INFERRED")],
        )];
        resolve_cross_file_references(&mut results);
        assert_eq!(results[0].edges[0].target, "nonexistent");
        assert_eq!(results[0].edges[0].confidence, "INFERRED");
    }

    #[test]
    fn ambiguous_bare_names_stay_unresolved() {
        // Two definitions share the bare name "get" — a bare "get" call
        // must NOT collapse onto one of them (that mints a fake god node).
        let mut results = vec![
            ext(
                vec![node("src_a::get", "get()"), node("src_b::get", "get()")],
                vec![],
            ),
            ext(vec![], vec![edge("caller", "get", "calls", "INFERRED")]),
        ];
        resolve_cross_file_references(&mut results);
        assert_eq!(results[1].edges[0].target, "get");
        assert_eq!(results[1].edges[0].confidence, "INFERRED");
    }

    #[test]
    fn unique_bare_name_resolves_despite_other_labels() {
        let mut results = vec![
            ext(vec![node("src_a::load", "load()")], vec![]),
            ext(vec![], vec![edge("caller", "load", "calls", "INFERRED")]),
        ];
        resolve_cross_file_references(&mut results);
        assert_eq!(results[1].edges[0].target, "src_a::load");
    }
}
