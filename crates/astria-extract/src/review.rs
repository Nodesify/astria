//! Raw per-file facts can be reused when path and bytes match. Each revision
//! binds those facts against its own declarations, imports and manifests.
#[cfg(feature = "lang-go")]
use crate::langs::go_infer;
#[cfg(feature = "lang-python")]
use crate::langs::python_infer;
use crate::langs::{rust_infer, LanguageConfig};
use crate::{types, walkers, Extraction};
use astria_core::{AstriaError, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Clone)]
enum Facts {
    Types(types::TypeIndex),
    Rust(rust_infer::FileScopes),
    #[cfg(feature = "lang-go")]
    Go(go_infer::FileFacts),
    #[cfg(feature = "lang-python")]
    Python(python_infer::FileFacts),
    Other,
}

#[derive(Clone)]
pub struct ParsedFile {
    extraction: Extraction,
    pub spans: Vec<(u32, u32)>,
    pub line_count: u32,
    facts: Facts,
}

impl ParsedFile {
    pub fn path(&self) -> &Path {
        &self.extraction.file_path
    }
}

pub fn parse(path: &Path, cfg: &LanguageConfig, source: &[u8]) -> Result<ParsedFile> {
    if !cfg.compiled_in {
        return Err(AstriaError::Parse {
            file: path.display().to_string(),
            message: format!("{} grammar is unavailable", cfg.name),
        });
    }
    let tree = walkers::parse_source(path, cfg, source)?;
    let root = tree.root_node();
    if root.has_error() {
        return Err(AstriaError::Parse {
            file: path.display().to_string(),
            message: "source contains syntax errors".into(),
        });
    }
    let facts = match cfg.name {
        "TypeScript" | "JavaScript" => {
            let mut index = types::TypeIndex::default();
            index.collect(path.to_path_buf(), source, root);
            Facts::Types(index)
        }
        "Rust" => Facts::Rust(rust_infer::collect(root)),
        #[cfg(feature = "lang-go")]
        "Go" => Facts::Go(go_infer::collect(root, source)),
        #[cfg(feature = "lang-python")]
        "Python" => Facts::Python(python_infer::collect(root, source)),
        _ => Facts::Other,
    };
    Ok(ParsedFile {
        spans: walkers::declaration_spans(cfg, root),
        line_count: root.end_position().row as u32 + 1,
        extraction: walkers::extract_tree(path, cfg, path, source, root),
        facts,
    })
}

pub fn resolve(parsed: Vec<ParsedFile>, files: &BTreeMap<String, Vec<u8>>) -> Vec<Extraction> {
    let mut results = Vec::with_capacity(parsed.len());
    let mut types = types::TypeIndex::default();
    let mut scopes = HashMap::new();
    #[cfg(feature = "lang-go")]
    let mut go = HashMap::new();
    #[cfg(feature = "lang-python")]
    let mut python = HashMap::new();
    for mut file in parsed {
        let path = &file.extraction.file_path;
        match file.facts {
            Facts::Types(index) => types.extend(index),
            Facts::Rust(facts) => {
                scopes.insert(path.clone(), facts);
            }
            #[cfg(feature = "lang-go")]
            Facts::Go(facts) => {
                go.insert(path.clone(), facts);
            }
            #[cfg(feature = "lang-python")]
            Facts::Python(facts) => {
                python.insert(path.clone(), facts);
            }
            Facts::Other => {}
        }
        crate::naming::disambiguate_duplicate_ids(&mut file.extraction);
        results.push(file.extraction);
    }
    let imports = crate::project::snapshot_imports(files);
    crate::refs::resolve_cross_file_references_with(&mut results, Some(&imports));
    let manifests: Vec<_> = files
        .iter()
        .filter(|(path, _)| {
            Path::new(path)
                .file_name()
                .is_some_and(|name| name == "Cargo.toml")
        })
        .map(|(path, bytes)| {
            let name = std::str::from_utf8(bytes)
                .ok()
                .and_then(crate::manifest::crate_name);
            (path.into(), name)
        })
        .collect();
    rust_infer::resolve(&mut results, &manifests, |path| {
        scopes.remove(path).unwrap_or_default()
    });
    types::resolve(&mut results, &types);
    #[cfg(feature = "lang-go")]
    go_infer::resolve(&mut results, Path::new(""), go);
    #[cfg(feature = "lang-python")]
    python_infer::resolve(&mut results, python);
    results
}
