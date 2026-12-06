//! Registered compiler indexes: `.astria/scip/<id>.scip` with an `<id>.json`
//! sidecar.
//!
//! An index is stored by content hash, so registering the same bytes twice
//! changes nothing and a build can tell from one `_meta` value whether the
//! set of indexes changed since the last one. The sidecar holds what the
//! binder needs between runs: the indexer, the directory its documents are
//! relative to, and the content hash of every document at registration.
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::scip_index::{content_hash, path_key, ScipIndex};
use astria_core::{AstriaError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Sidecar format version, for a reader that meets a newer one.
const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentMeta {
    /// Path relative to the index root, as the index spells it.
    pub path: String,
    /// Content hash of the file when the index was registered.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexMeta {
    pub schema: u32,
    /// Indexer name.
    pub tool: String,
    /// Indexer version.
    pub version: String,
    /// The indexer family: what `astria scip` runs again to refresh this
    /// index, and what a new index of the same directory replaces.
    pub family: String,
    /// Directory the documents are relative to. Relative to the project
    /// root while inside it — the project then keeps its indexes through a
    /// clone or a move — and absolute otherwise.
    pub root: String,
    /// Unix time of registration.
    pub indexed_at: u64,
    pub occurrences: usize,
    pub documents: Vec<DocumentMeta>,
}

#[derive(Debug, Clone)]
pub struct RegisteredIndex {
    /// Content hash of the index, the stem of both files.
    pub id: String,
    pub scip_path: PathBuf,
    pub meta_path: PathBuf,
    pub meta: IndexMeta,
}

/// Where the indexes of a project live.
pub fn directory(astria_dir: &Path) -> PathBuf {
    astria_dir.join("scip")
}

/// What an index's id is taken from: its bytes, its root, and the content
/// hash of each document as registered. Every field is length-prefixed, so
/// no two inputs run together.
fn index_id(bytes: &[u8], index: &ScipIndex) -> String {
    fn field(hash: &mut Sha256, value: &[u8]) {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value);
    }
    let mut hash = Sha256::new();
    field(&mut hash, bytes);
    field(&mut hash, path_key(&index.root).as_bytes());
    for document in &index.documents {
        field(&mut hash, document.relative_path.as_bytes());
        field(&mut hash, document.content_hash.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// What `_meta.scip_applied` holds: the indexes the published graph was
/// bound with. A different value at the next build forces a republication.
pub fn applied_key(indexes: &[RegisteredIndex]) -> String {
    let mut ids: Vec<&str> = indexes.iter().map(|index| index.id.as_str()).collect();
    ids.sort_unstable();
    ids.join(",")
}

/// The index root as stored: relative to the project while inside it, the
/// project root itself as an empty path.
fn stored_root(project_root: &Path, index_root: &Path) -> String {
    let Ok(project_root) = std::path::absolute(project_root) else {
        return astria_paths::normalize(index_root);
    };
    let mut project = project_root.components();
    let mut index = index_root.components();
    let mut below = Vec::new();
    loop {
        match (project.next(), index.next()) {
            (Some(expected), Some(actual)) if same_component(expected, actual) => {}
            (None, remaining) => {
                if let Some(component) = remaining {
                    below.push(component.as_os_str());
                }
                for component in index {
                    below.push(component.as_os_str());
                }
                break;
            }
            _ => return astria_paths::normalize(index_root),
        }
    }
    astria_paths::normalize(Path::new(&below.iter().collect::<PathBuf>()))
}

/// Whether two path components name the same thing: case-insensitively
/// where the filesystem is.
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    if left != right {
        // `Prefix` already compares drive letters case-insensitively.
        if !cfg!(windows) {
            return false;
        }
        return left
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy());
    }
    true
}

impl RegisteredIndex {
    /// The directory this index's documents are relative to.
    pub fn root(&self, project_root: &Path) -> PathBuf {
        let stored = Path::new(&self.meta.root);
        if stored.is_absolute() {
            stored.to_path_buf()
        } else {
            project_root.join(stored)
        }
    }

    /// The index as the binder reads it, with the content hashes recorded
    /// at registration.
    pub fn load(&self, project_root: &Path) -> Result<ScipIndex> {
        let bytes = std::fs::read(&self.scip_path).map_err(|e| AstriaError::Parse {
            file: self.scip_path.display().to_string(),
            message: format!("read failed: {e}"),
        })?;
        let mut index = ScipIndex::parse(&bytes, &self.root(project_root), &self.scip_path)?;
        let hashes: HashMap<String, String> = self
            .meta
            .documents
            .iter()
            .map(|document| (document.path.clone(), document.hash.clone()))
            .collect();
        index.restore_hashes(&hashes);
        Ok(index)
    }

    /// Documents whose file no longer hashes to what it did when the index
    /// was registered, deleted ones included.
    pub fn stale_documents(&self, project_root: &Path) -> usize {
        let root = self.root(project_root);
        self.meta
            .documents
            .iter()
            .filter(|document| {
                std::fs::read(root.join(&document.path))
                    .ok()
                    .map(|bytes| content_hash(&bytes))
                    .is_none_or(|hash| hash != document.hash)
            })
            .count()
    }
}

/// The registered indexes, by id. A sidecar without its index, or written
/// by a newer astria, is not an index this build can use.
pub fn list(astria_dir: &Path) -> Result<Vec<RegisteredIndex>> {
    let directory = directory(astria_dir);
    let mut indexes = Vec::new();
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(indexes),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(stem) = file_name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        let meta_path = entry.path();
        let Ok(text) = std::fs::read_to_string(&meta_path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<IndexMeta>(&text) else {
            continue;
        };
        let scip_path = directory.join(format!("{stem}.scip"));
        if meta.schema > SCHEMA || !scip_path.is_file() {
            continue;
        }
        indexes.push(RegisteredIndex {
            id: stem.to_string(),
            scip_path,
            meta_path,
            meta,
        });
    }
    indexes.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(indexes)
}

/// Store an index for `project_root`. An index of the same family over the
/// same directory replaces the one registered before it; that one's id is
/// returned when there was one.
pub fn register(
    project_root: &Path,
    astria_dir: &Path,
    bytes: &[u8],
    index: &ScipIndex,
    family: &str,
) -> Result<(RegisteredIndex, Option<String>)> {
    if index.documents.is_empty() {
        return Err(AstriaError::Graph(
            "the index has no documents — check the indexer's include settings".into(),
        ));
    }
    if !index.root.is_absolute() {
        return Err(AstriaError::Graph(format!(
            "the index root {} is not absolute",
            index.root.display()
        )));
    }
    let directory = directory(astria_dir);
    std::fs::create_dir_all(&directory)?;
    let meta = IndexMeta {
        schema: SCHEMA,
        tool: index.tool.clone(),
        version: index.version.clone(),
        family: family.to_string(),
        root: stored_root(project_root, &index.root),
        indexed_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default(),
        occurrences: index.occurrence_count(),
        documents: index
            .documents
            .iter()
            .map(|document| DocumentMeta {
                path: document.relative_path.clone(),
                hash: document.content_hash.clone(),
            })
            .collect(),
    };
    // The id covers everything the binder reads — the bytes, the root and
    // the content of each document at registration — so two registrations
    // differ exactly when their bindings can. An index made again after a
    // comment-only edit has the same bytes and new hashes, and a graph
    // bound without it must still be republished.
    let id: String = index_id(bytes, index).chars().take(16).collect();
    let mut replaced = None;
    for previous in list(astria_dir)? {
        let same_scope = previous.meta.family == meta.family && previous.meta.root == meta.root;
        if same_scope && previous.id != id {
            remove(astria_dir, &previous.id)?;
            replaced = Some(previous.id);
        }
    }
    let scip_path = directory.join(format!("{id}.scip"));
    let meta_path = directory.join(format!("{id}.json"));
    std::fs::write(&scip_path, bytes)?;
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta)?)?;
    Ok((
        RegisteredIndex {
            id,
            scip_path,
            meta_path,
            meta,
        },
        replaced,
    ))
}

/// Forget an index. Returns whether there was one.
pub fn remove(astria_dir: &Path, id: &str) -> Result<bool> {
    // The id names files: anything but a hex stem would be a path.
    if id.is_empty() || !id.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(AstriaError::Graph(format!("not an index id: {id}")));
    }
    let directory = directory(astria_dir);
    let mut removed = false;
    for extension in ["scip", "json"] {
        let path = directory.join(format!("{id}.{extension}"));
        match std::fs::remove_file(&path) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip_index::test_support::{definition, reference, rust, serialized};

    /// A project with one source file, and its `.astria`.
    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        write_source(&root.join("src"), "fn run() {}\n");
        let astria_dir = root.join(".astria");
        std::fs::create_dir_all(&astria_dir).unwrap();
        (dir, root, astria_dir)
    }

    fn write_source(source: &Path, text: &str) {
        std::fs::create_dir_all(source).unwrap();
        std::fs::write(source.join("lib.rs"), text).unwrap();
    }

    /// The bytes of an index over `root` whose `src/lib.rs` defines `run`
    /// and uses `symbol`, and the same index distilled and sealed.
    fn index_for(root: &Path, symbol: &str) -> (Vec<u8>, ScipIndex) {
        let bytes = serialized(
            "file:///unused",
            "test-indexer",
            vec![(
                "src/lib.rs",
                vec![
                    definition(1, &rust("lib/run().")),
                    reference(2, &rust(symbol)),
                ],
            )],
        );
        let mut index = ScipIndex::parse(&bytes, root, Path::new("index.scip")).unwrap();
        index.seal_from_disk();
        (bytes, index)
    }

    fn ids(indexes: &[RegisteredIndex]) -> Vec<&str> {
        indexes.iter().map(|index| index.id.as_str()).collect()
    }

    #[test]
    fn an_index_round_trips_with_its_document_hashes() {
        let (_dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (registered, replaced) =
            register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        assert_eq!(replaced, None);
        assert_eq!(
            registered.meta.root, "",
            "the project root itself is stored relatively"
        );
        assert_eq!(registered.id.len(), 16);
        assert_eq!(registered.meta.documents.len(), 1);

        let listed = list(&astria_dir).unwrap();
        assert_eq!(ids(&listed), vec![registered.id.as_str()]);
        assert_eq!(applied_key(&listed), registered.id);
        let loaded = listed[0].load(&root).unwrap();
        assert_eq!(loaded.tool, "test-indexer");
        assert_eq!(loaded.occurrence_count(), 2);
        assert_eq!(
            loaded.documents[0].content_hash,
            index.documents[0].content_hash
        );
        assert_eq!(
            loaded.name(loaded.documents[0].occurrences[1].symbol),
            index.name(index.documents[0].occurrences[1].symbol)
        );
        assert_eq!(listed[0].stale_documents(&root), 0);
    }

    #[test]
    fn the_same_bytes_register_once_and_a_new_index_replaces_the_old_one() {
        let (dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (first, replaced) =
            register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        assert_eq!(replaced, None);
        let (again, replaced) =
            register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        assert_eq!(
            (
                replaced,
                again.id.as_str(),
                list(&astria_dir).unwrap().len()
            ),
            (None, first.id.as_str(), 1)
        );

        // The source changes: the index is stale until the indexer runs again.
        write_source(&root.join("src"), "fn run() { println!(\"x\"); }\n");
        let registered = &list(&astria_dir).unwrap()[0];
        assert_eq!(registered.stale_documents(&root), 1);

        let (next_bytes, next) = index_for(&root, "lib/other().");
        let (second, replaced) =
            register(&root, &astria_dir, &next_bytes, &next, "test-indexer").unwrap();
        assert_eq!(replaced.as_deref(), Some(first.id.as_str()));
        assert_ne!(second.id, first.id);
        let listed = list(&astria_dir).unwrap();
        assert_eq!(ids(&listed), vec![second.id.as_str()]);
        assert_eq!(listed[0].stale_documents(&root), 0);
        let store = directory(&astria_dir);
        assert!(!dir
            .path()
            .join(&store)
            .join(format!("{}.scip", first.id))
            .exists());
        assert!(!dir
            .path()
            .join(&store)
            .join(format!("{}.json", first.id))
            .exists());
    }

    #[test]
    fn an_index_of_another_family_or_directory_stays() {
        let (_dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (rust_index, replaced) =
            register(&root, &astria_dir, &bytes, &index, "rust-analyzer").unwrap();
        assert_eq!(replaced, None);
        let (other_bytes, other) = index_for(&root, "lib/other().");
        let (typescript, replaced) =
            register(&root, &astria_dir, &other_bytes, &other, "scip-typescript").unwrap();
        assert_eq!(
            replaced, None,
            "another toolchain over the same directory is another index"
        );

        let nested = root.join("packages/cli");
        let (nested_bytes, nested_index) = index_for(&nested, "lib/third().");
        let (nested, replaced) = register(
            &root,
            &astria_dir,
            &nested_bytes,
            &nested_index,
            "rust-analyzer",
        )
        .unwrap();
        assert_eq!(
            replaced, None,
            "the same toolchain over another directory is another index"
        );
        assert_eq!(nested.meta.root, "packages/cli");

        let listed = list(&astria_dir).unwrap();
        let mut expected = [
            rust_index.id.as_str(),
            typescript.id.as_str(),
            nested.id.as_str(),
        ];
        expected.sort_unstable();
        assert_eq!(applied_key(&listed), expected.join(","));
        let stored = listed
            .iter()
            .find(|index| index.meta.root == "packages/cli")
            .unwrap();
        assert_eq!(stored.root(&root), root.join("packages/cli"));
        assert_eq!(stored.load(&root).unwrap().root, root.join("packages/cli"));
    }

    #[test]
    fn the_same_index_under_another_directory_is_another_index() {
        let (_dir, root, astria_dir) = project();
        let nested = root.join("packages/cli");
        write_source(&nested.join("src"), "fn run() {}\n");
        let (bytes, index) = index_for(&root, "lib/run().");
        let (nested_bytes, nested_index) = index_for(&nested, "lib/run().");
        assert_eq!(
            bytes, nested_bytes,
            "an index does not name its root in every field"
        );
        let (first, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        let (second, replaced) = register(
            &root,
            &astria_dir,
            &nested_bytes,
            &nested_index,
            "test-indexer",
        )
        .unwrap();
        assert_eq!(replaced, None);
        assert_ne!(first.id, second.id);
        assert_eq!(list(&astria_dir).unwrap().len(), 2);
    }

    #[test]
    fn an_index_made_again_after_a_comment_edit_is_a_new_index() {
        let (_dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (first, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();

        // A comment changes a source file; the indexer writes the same index.
        write_source(&root.join("src"), "// a note\nfn run() {}\n");
        let (again_bytes, again) = index_for(&root, "lib/run().");
        assert_eq!(again_bytes, bytes);
        assert_eq!(
            list(&astria_dir).unwrap()[0].stale_documents(&root),
            1,
            "the registered index no longer describes the file"
        );

        let (second, replaced) =
            register(&root, &astria_dir, &again_bytes, &again, "test-indexer").unwrap();
        assert_ne!(
            second.id, first.id,
            "the document hashes are part of the id"
        );
        assert_eq!(replaced.as_deref(), Some(first.id.as_str()));
        let listed = list(&astria_dir).unwrap();
        assert_eq!(ids(&listed), vec![second.id.as_str()]);
        assert_eq!(listed[0].stale_documents(&root), 0);
    }

    #[test]
    fn an_index_of_a_directory_outside_the_project_stays_absolute() {
        let (_dir, root, astria_dir) = project();
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = elsewhere.path().join("sdk");
        let (bytes, index) = index_for(&outside, "lib/run().");
        let (registered, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        assert!(Path::new(&registered.meta.root).is_absolute());
        assert_eq!(registered.root(&root), outside);
    }

    #[test]
    fn remove_takes_an_id_not_a_path() {
        let (_dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (registered, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        assert!(remove(&astria_dir, "../../db.sqlite").is_err());
        assert!(!remove(&astria_dir, "0000000000000000").unwrap());
        assert!(remove(&astria_dir, &registered.id).unwrap());
        assert!(!remove(&astria_dir, &registered.id).unwrap());
        assert!(list(&astria_dir).unwrap().is_empty());
    }

    #[test]
    fn a_sidecar_without_its_index_or_from_a_newer_astria_is_skipped() {
        let (_dir, root, astria_dir) = project();
        let (bytes, index) = index_for(&root, "lib/run().");
        let (registered, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        std::fs::remove_file(&registered.scip_path).unwrap();
        assert!(
            list(&astria_dir).unwrap().is_empty(),
            "an orphan sidecar is not an index"
        );

        let (registered, _) = register(&root, &astria_dir, &bytes, &index, "test-indexer").unwrap();
        let mut newer = registered.meta.clone();
        newer.schema = SCHEMA + 1;
        std::fs::write(
            &registered.meta_path,
            serde_json::to_vec_pretty(&newer).unwrap(),
        )
        .unwrap();
        assert!(
            list(&astria_dir).unwrap().is_empty(),
            "a newer format is left to the astria that wrote it"
        );
    }

    #[test]
    fn listing_an_empty_store_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list(&dir.path().join(".astria")).unwrap().is_empty());
        assert_eq!(applied_key(&[]), "");
    }
}
