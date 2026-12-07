//! Distil a SCIP index into the compact shape the call binder reads.
//!
//! The binder needs three things from an index: where each document lives,
//! which global symbol each occurrence names, and on what line. Everything
//! else in the protobuf (documentation, relationships, local variables) is
//! dropped here, so a build holds a few vectors of integers instead of the
//! whole index.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use astria_core::{AstriaError, Result};
use protobuf::Message;
use scip::types::{Index, Occurrence};
use sha2::{Digest, Sha256};

/// `SymbolRole.Definition`: the occurrence declares the symbol.
pub const DEFINITION: i32 = 1;
/// `SymbolRole.Import`: the occurrence is an import, never a call.
pub const IMPORT: i32 = 2;

/// A non-local occurrence: a definition site, or a use a call may match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccurrenceRow {
    /// 1-based line of the occurrence.
    pub line: u32,
    pub roles: i32,
    /// Index into [`ScipIndex::symbol`].
    pub symbol: u32,
    /// 1-based line where the symbol enclosing this occurrence starts, when
    /// the index records it. The binder uses it to attribute a type
    /// reference to the declaration that names it.
    pub enclosing_line: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ScipDocument {
    /// Path as the index spells it, relative to the index root, `/`-separated.
    pub relative_path: String,
    /// Sha256 of the file's bytes when the index was registered; empty when
    /// unknown, which the binder treats as stale.
    pub content_hash: String,
    /// Non-local occurrences, sorted by line.
    pub occurrences: Vec<OccurrenceRow>,
}

#[derive(Debug, Clone)]
pub struct ScipIndex {
    /// Indexer name, for status output.
    pub tool: String,
    /// Indexer version, for status output.
    pub version: String,
    /// Absolute directory the document paths are relative to.
    pub root: PathBuf,
    pub documents: Vec<ScipDocument>,
    symbols: Vec<String>,
    /// Lowercased last descriptor of each symbol: what a call site spells.
    names: Vec<String>,
}

/// Plain content hash of a file the index describes. Unlike the manifest
/// hash it carries no extraction-version tag, so an index outlives an
/// astria upgrade as long as the source is unchanged.
pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The key two paths are compared by: one separator, and case-insensitive
/// where the filesystem is.
pub fn path_key(path: &Path) -> String {
    let normalized = astria_paths::normalize(path);
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

fn parse_error(path: &Path, message: impl std::fmt::Display) -> AstriaError {
    AstriaError::Parse {
        file: path.display().to_string(),
        message: message.to_string(),
    }
}

/// The `project_root` an index names, as the indexer wrote it.
pub fn project_root_uri(bytes: &[u8], index_path: &Path) -> Result<String> {
    let index = Index::parse_from_bytes(bytes)
        .map_err(|e| parse_error(index_path, format!("invalid SCIP protobuf: {e}")))?;
    let metadata = index
        .metadata
        .as_ref()
        .ok_or_else(|| parse_error(index_path, "missing SCIP metadata"))?;
    Ok(metadata.project_root.clone())
}

/// The directory an index says its documents are relative to.
pub fn project_root(bytes: &[u8], index_path: &Path) -> Result<PathBuf> {
    let uri = project_root_uri(bytes, index_path)?;
    url::Url::parse(&uri)
        .map_err(|e| parse_error(index_path, format!("invalid SCIP project_root URI: {e}")))?
        .to_file_path()
        .map_err(|_| parse_error(index_path, "SCIP project_root must be an absolute file URI"))
}

/// The name in a symbol's last descriptor.
fn last_name(symbol: &str) -> String {
    scip::symbol::parse_symbol(symbol)
        .map(|parsed| {
            parsed
                .descriptors
                .last()
                .map(|descriptor| descriptor.name.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

fn start_line(occurrence: &Occurrence) -> Option<u32> {
    use scip::types::occurrence::Typed_range;
    let line = match &occurrence.typed_range {
        Some(Typed_range::SingleLineRange(range)) => range.line,
        Some(Typed_range::MultiLineRange(range)) => range.start_line,
        // The enum is non-exhaustive: a range kind this build predates.
        Some(_) => return None,
        None => *occurrence.range.first()?,
    };
    usize::try_from(line).ok().map(|line| line as u32 + 1)
}

/// The 1-based start line of the symbol that encloses an occurrence, when the
/// index records it (SCIP's `enclosing_range`).
fn enclosing_line(occurrence: &Occurrence) -> Option<u32> {
    let line = *occurrence.enclosing_range.first()?;
    usize::try_from(line).ok().map(|line| line as u32 + 1)
}

/// A document path the index can be trusted with: relative, `/`-separated,
/// and free of `..`, so joining it to the index root stays inside it.
fn safe_relative_path(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.contains(['\\', ':'])
        && !relative
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
}

impl ScipIndex {
    /// Distil a protobuf index whose documents live under `root`.
    pub fn parse(bytes: &[u8], root: &Path, index_path: &Path) -> Result<Self> {
        let index = Index::parse_from_bytes(bytes)
            .map_err(|e| parse_error(index_path, format!("invalid SCIP protobuf: {e}")))?;
        Self::from_index(&index, root)
    }

    fn from_index(index: &Index, root: &Path) -> Result<Self> {
        let tool = index
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.tool_info.as_ref());
        let mut distilled = ScipIndex {
            tool: tool.map(|tool| tool.name.clone()).unwrap_or_default(),
            version: tool.map(|tool| tool.version.clone()).unwrap_or_default(),
            root: root.to_path_buf(),
            documents: Vec::with_capacity(index.documents.len()),
            symbols: Vec::new(),
            names: Vec::new(),
        };
        let mut interned: HashMap<&str, u32> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        for document in &index.documents {
            // rust-analyzer on Windows spells the path with backslashes.
            let relative_path = document.relative_path.replace('\\', "/");
            if !safe_relative_path(&relative_path) || !seen.insert(relative_path.clone()) {
                continue;
            }
            let mut occurrences = Vec::new();
            for occurrence in &document.occurrences {
                let Some(line) = start_line(occurrence) else {
                    continue;
                };
                if occurrence.symbol.is_empty() || scip::symbol::is_local_symbol(&occurrence.symbol)
                {
                    continue;
                }
                let symbol = match interned.get(occurrence.symbol.as_str()) {
                    Some(symbol) => *symbol,
                    None => {
                        let symbol = distilled.symbols.len() as u32;
                        distilled
                            .names
                            .push(last_name(&occurrence.symbol).to_lowercase());
                        distilled.symbols.push(occurrence.symbol.clone());
                        interned.insert(occurrence.symbol.as_str(), symbol);
                        symbol
                    }
                };
                occurrences.push(OccurrenceRow {
                    line,
                    roles: occurrence.symbol_roles,
                    symbol,
                    enclosing_line: enclosing_line(occurrence),
                });
            }
            occurrences.sort_by_key(|occurrence| occurrence.line);
            distilled.documents.push(ScipDocument {
                relative_path,
                content_hash: String::new(),
                occurrences,
            });
        }
        Ok(distilled)
    }

    /// Record each document's content hash from the files on disk now.
    pub fn seal_from_disk(&mut self) {
        for document in &mut self.documents {
            document.content_hash = std::fs::read(self.root.join(&document.relative_path))
                .ok()
                .map(|bytes| content_hash(&bytes))
                .unwrap_or_default();
        }
    }

    /// Restore the content hashes recorded when the index was registered,
    /// keyed by relative path.
    pub fn restore_hashes(&mut self, hashes: &HashMap<String, String>) {
        for document in &mut self.documents {
            document.content_hash = hashes
                .get(&document.relative_path)
                .cloned()
                .unwrap_or_default();
        }
    }

    /// Content hashes to persist with the index, keyed by relative path.
    pub fn hashes(&self) -> HashMap<String, String> {
        self.documents
            .iter()
            .map(|document| {
                (
                    document.relative_path.clone(),
                    document.content_hash.clone(),
                )
            })
            .collect()
    }

    pub fn document_path(&self, document: &ScipDocument) -> PathBuf {
        self.root.join(&document.relative_path)
    }

    pub fn symbol(&self, symbol: u32) -> &str {
        &self.symbols[symbol as usize]
    }

    /// The lowercased name a call site spells for a symbol.
    pub fn name(&self, symbol: u32) -> &str {
        &self.names[symbol as usize]
    }

    /// The name in a symbol's last descriptor, in its original case.
    pub fn display_name(&self, symbol: u32) -> String {
        last_name(self.symbol(symbol))
    }

    /// Whether the symbol's last descriptor is a callable (`name().`), as
    /// opposed to a type (`name#`) or a term (`name.`). Only a callable is
    /// worth synthesizing a node for: a call can bind to it.
    pub fn is_callable(&self, symbol: u32) -> bool {
        self.symbol(symbol).ends_with("().")
    }

    pub fn occurrence_count(&self) -> usize {
        self.documents
            .iter()
            .map(|document| document.occurrences.len())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protobuf::MessageField;
    use scip::types::occurrence::Typed_range;
    use scip::types::{Document, SingleLineRange, ToolInfo};

    /// A document with one `(0-based line, column, roles, symbol)` row per
    /// occurrence.
    fn document(path: &str, rows: Vec<(i32, i32, i32, &str)>) -> Document {
        let mut document = Document::new();
        document.language = "rust".into();
        document.relative_path = path.into();
        for (line, start, roles, symbol) in rows {
            let mut occurrence = Occurrence::new();
            occurrence.symbol = symbol.into();
            occurrence.symbol_roles = roles;
            occurrence.typed_range = Some(Typed_range::SingleLineRange(SingleLineRange {
                line,
                start_character: start,
                end_character: start + 3,
                ..Default::default()
            }));
            document.occurrences.push(occurrence);
        }
        document
    }

    /// The index's root URI, which has to name an absolute path on every
    /// platform the test runs on.
    const ROOT_URI: &str = if cfg!(windows) {
        "file:///C:/repo"
    } else {
        "file:///repo"
    };

    fn index_bytes(documents: Vec<Document>) -> Vec<u8> {
        let mut index = Index::new();
        let mut metadata = scip::types::Metadata::new();
        let mut tool = ToolInfo::new();
        tool.name = "rust-analyzer".into();
        tool.version = "1.99.1".into();
        metadata.tool_info = MessageField::some(tool);
        metadata.project_root = ROOT_URI.into();
        index.metadata = MessageField::some(metadata);
        index.documents = documents;
        index.write_to_bytes().unwrap()
    }

    const RUN: &str = "rust-analyzer cargo demo 1.0.0 lib/run().";

    #[test]
    fn distils_globals_and_drops_locals() {
        let bytes = index_bytes(vec![document(
            "src/lib.rs",
            vec![
                (3, 0, 1, RUN),
                (7, 4, 0, RUN),
                (8, 0, 0, "local 12"),
                (9, 0, 0, ""),
            ],
        )]);
        let index = ScipIndex::parse(&bytes, Path::new("/repo"), Path::new("index.scip")).unwrap();
        assert_eq!(index.tool, "rust-analyzer");
        assert_eq!(index.version, "1.99.1");
        assert_eq!(index.documents.len(), 1);
        let document = &index.documents[0];
        // Definition and use of one symbol share an interned entry; a local
        // symbol and an empty one are dropped.
        assert_eq!(document.occurrences.len(), 2);
        assert_eq!(
            (document.occurrences[0].line, document.occurrences[0].roles),
            (4, 1)
        );
        assert_eq!(document.occurrences[1].line, 8);
        assert_eq!(index.name(document.occurrences[0].symbol), "run");
        assert_eq!(index.occurrence_count(), 2);
    }

    #[test]
    fn skips_unsafe_and_repeated_documents() {
        let bytes = index_bytes(vec![
            document("../outside.rs", vec![]),
            document("C:/absolute.rs", vec![]),
            document("/rooted.rs", vec![]),
            document("src/lib.rs", vec![]),
            // rust-analyzer on Windows names the same file this way.
            document("src\\lib.rs", vec![]),
        ]);
        let index = ScipIndex::parse(&bytes, Path::new("/repo"), Path::new("index.scip")).unwrap();
        assert_eq!(index.documents.len(), 1);
        assert_eq!(index.documents[0].relative_path, "src/lib.rs");
    }

    #[test]
    fn takes_the_backslash_paths_rust_analyzer_writes_on_windows() {
        let bytes = index_bytes(vec![document("src\\lib.rs", vec![(3, 0, 1, RUN)])]);
        let index = ScipIndex::parse(&bytes, Path::new("/repo"), Path::new("index.scip")).unwrap();
        assert_eq!(index.documents[0].relative_path, "src/lib.rs");
        assert_eq!(index.documents[0].occurrences.len(), 1);
    }

    #[test]
    fn seal_and_restore_content_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pkg");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "fn run() {}\n").unwrap();
        let bytes = index_bytes(vec![document("src/lib.rs", vec![])]);
        let mut index = ScipIndex::parse(&bytes, &root, Path::new("index.scip")).unwrap();
        assert!(index.documents[0].content_hash.is_empty());
        index.seal_from_disk();
        let expected = content_hash(b"fn run() {}\n");
        assert_eq!(index.documents[0].content_hash, expected);
        let stored = index.hashes();
        index.restore_hashes(&HashMap::new());
        assert!(
            index.documents[0].content_hash.is_empty(),
            "an unrecorded hash is unknown, not fresh"
        );
        index.restore_hashes(&stored);
        assert_eq!(index.documents[0].content_hash, expected);
    }

    #[test]
    fn reads_the_project_root() {
        let bytes = index_bytes(vec![document("src/lib.rs", vec![])]);
        let root = project_root(&bytes, Path::new("index.scip")).unwrap();
        let expected = if cfg!(windows) { "C:/repo" } else { "/repo" };
        assert_eq!(path_key(&root), path_key(Path::new(expected)));
        let broken = b"not an index".to_vec();
        assert!(project_root(&broken, Path::new("index.scip")).is_err());
    }
}

/// Builders for hand-made indexes in the binder tests.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use protobuf::MessageField;
    use scip::types::occurrence::Typed_range;
    use scip::types::{Document, SingleLineRange, ToolInfo};

    /// One occurrence: 1-based line, roles, full symbol.
    pub(crate) type Row = (u32, i32, String);

    /// A definition of `symbol` on a 1-based line.
    pub(crate) fn definition(line: u32, symbol: &str) -> Row {
        (line, DEFINITION, symbol.to_string())
    }

    /// A use of `symbol` on a 1-based line.
    pub(crate) fn reference(line: u32, symbol: &str) -> Row {
        (line, 0, symbol.to_string())
    }

    /// A rust-analyzer-style symbol of the demo crate.
    pub(crate) fn rust(symbol: &str) -> String {
        format!("rust-analyzer cargo demo 1.0.0 {symbol}")
    }

    /// A scip-typescript-style symbol of the demo package.
    pub(crate) fn typescript(symbol: &str) -> String {
        format!("scip-typescript npm demo 1.0.0 {symbol}")
    }

    /// The protobuf bytes of an index that `tool` made for the directory
    /// `project_root` names, over `documents` — `(relative path, rows)` pairs.
    pub(crate) fn serialized(
        project_root: &str,
        tool: &str,
        documents: Vec<(&str, Vec<Row>)>,
    ) -> Vec<u8> {
        let mut index_documents = Vec::new();
        for (path, rows) in documents {
            let mut document = Document::new();
            document.relative_path = path.into();
            for (line, roles, symbol) in rows {
                let mut occurrence = Occurrence::new();
                occurrence.symbol = symbol;
                occurrence.symbol_roles = roles;
                occurrence.typed_range = Some(Typed_range::SingleLineRange(SingleLineRange {
                    line: line as i32 - 1,
                    start_character: 4,
                    end_character: 8,
                    ..Default::default()
                }));
                // The declaration this occurrence sits in starts on its line.
                occurrence.enclosing_range = vec![line as i32 - 1, 0, line as i32 - 1, 1];
                document.occurrences.push(occurrence);
            }
            index_documents.push(document);
        }
        let mut index = Index::new();
        let mut metadata = scip::types::Metadata::new();
        let mut tool_info = ToolInfo::new();
        tool_info.name = tool.into();
        tool_info.version = "1".into();
        metadata.tool_info = MessageField::some(tool_info);
        metadata.project_root = project_root.into();
        index.metadata = MessageField::some(metadata);
        index.documents = index_documents;
        index.write_to_bytes().unwrap()
    }

    /// An index of `documents` — `(relative path, rows)` pairs — sealed
    /// against the files under `root`.
    pub(crate) fn built_index(root: &Path, documents: Vec<(&str, Vec<Row>)>) -> ScipIndex {
        let bytes = serialized("file:///unused", "test-indexer", documents);
        let mut distilled =
            ScipIndex::parse(&bytes, root, Path::new("index.scip")).expect("a valid index");
        distilled.seal_from_disk();
        distilled
    }
}
