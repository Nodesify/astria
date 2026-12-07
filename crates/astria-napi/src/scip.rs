//! Compiler indexes in the pipeline: which are registered, whether the set
//! changed since the graph was last bound, and the binding pass itself.
//!
//! A project without a registered index pays one directory listing and one
//! `_meta` read per build, and its graph is what it was.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use astria_core::{AstriaError, Result};
use astria_extract::Extraction;
use astria_ingest::scip_bind::{self, BindStats};
use astria_ingest::scip_index::content_hash;
use astria_ingest::scip_run::{self, ExternalIndexer, ProducedIndex, RunOptions, Toolchain};
use astria_ingest::scip_store::{self, RegisteredIndex};
use rusqlite::Connection;

/// `_meta` key: the indexes the published graph was bound with.
const APPLIED: &str = "scip_applied";
/// `_meta` key: what the last binding pass did, per index id.
const LAST_BINDING: &str = "last_scip_binding";

/// The registered indexes as a build finds them.
#[derive(Debug, Default)]
pub(crate) struct Stage {
    /// What [`APPLIED`] holds once the graph built with them is published.
    pub(crate) key: String,
    /// Whether the set differs from the one the published graph was bound
    /// with: a registered, replaced or removed index republishes the graph.
    pub(crate) changed: bool,
    registered: Vec<RegisteredIndex>,
}

/// Which indexes a project has, and whether they moved since the last build.
/// With `[scip] auto` in `.astria.toml`, an index whose files changed is made
/// again first, so the graph does not go on describing stale sources.
pub(crate) fn stage(root: &Path, astria_dir: &Path, db: &Connection) -> Stage {
    stage_with(root, astria_dir, db, &|dir, toolchain| {
        scip_run::generate(dir, toolchain, &RunOptions::default())
    })
}

fn stage_with(
    root: &Path,
    astria_dir: &Path,
    db: &Connection,
    generate: &dyn Fn(&Path, Toolchain) -> Result<ProducedIndex>,
) -> Stage {
    let mut registered = match scip_store::list(astria_dir) {
        Ok(registered) => registered,
        Err(error) => {
            eprintln!("warning: compiler indexes could not be read: {error}");
            Vec::new()
        }
    };
    if !registered.is_empty() && auto_enabled(root) {
        refresh(root, astria_dir, &mut registered, generate);
    }
    let key = scip_store::applied_key(&registered);
    let previous: Option<String> = db
        .query_row("SELECT value FROM _meta WHERE key = ?1", [APPLIED], |row| {
            row.get(0)
        })
        .ok();
    Stage {
        changed: previous.as_deref().unwrap_or("") != key,
        key,
        registered,
    }
}

/// The `[scip]` section of the project's `.astria.toml`, when there is one.
fn scip_table(root: &Path) -> Option<toml::Table> {
    let text = std::fs::read_to_string(root.join(".astria.toml")).ok()?;
    let parsed = text.parse::<toml::Table>().ok()?;
    parsed.get("scip")?.as_table().cloned()
}

/// `[scip] auto` from the project's `.astria.toml`, off unless set.
fn auto_enabled(root: &Path) -> bool {
    scip_table(root)
        .and_then(|section| section.get("auto").and_then(toml::Value::as_bool))
        .unwrap_or(false)
}

/// The external indexer `.astria.toml` selects (`[scip] indexer`), for a
/// directory that has no Cargo.toml or tsconfig.json. Only the known
/// indexers are accepted; an arbitrary command line is never run.
fn selected_indexer(root: &Path) -> Option<ExternalIndexer> {
    let name = scip_table(root)?
        .get("indexer")
        .and_then(toml::Value::as_str)
        .map(str::to_string)?;
    ExternalIndexer::from_name(&name)
}

/// Index again every registered index whose files changed since it was made.
/// One that cannot be refreshed stays registered: its unchanged files still
/// bind, the changed ones keep the heuristic result.
fn refresh(
    root: &Path,
    astria_dir: &Path,
    registered: &mut [RegisteredIndex],
    generate: &dyn Fn(&Path, Toolchain) -> Result<ProducedIndex>,
) {
    for index in registered {
        let stale = index.stale_documents(root);
        if stale == 0 {
            continue;
        }
        let dir = index.root(root);
        let toolchain =
            Toolchain::detect(&dir).filter(|toolchain| toolchain.family() == index.meta.family);
        let external =
            selected_indexer(root).filter(|indexer| indexer.family() == index.meta.family);
        let Some(name) = toolchain
            .map(Toolchain::family)
            .or_else(|| external.map(ExternalIndexer::family))
        else {
            eprintln!(
                "warning: [scip] auto cannot refresh the {} index of {}: \
                 run `astria scip` for that directory",
                index.meta.family,
                dir.display()
            );
            continue;
        };
        eprintln!(
            "[astria] scip: {stale} indexed file(s) changed under {}; running {name} again",
            dir.display(),
        );
        let produced = match (toolchain, external) {
            (Some(toolchain), _) => generate(&dir, toolchain),
            (None, Some(indexer)) => scip_run::generate_external(&dir, indexer, &scip_run::on_path),
            (None, None) => unreachable!("one indexer was found above"),
        };
        let fresh = produced.and_then(|produced| {
            scip_store::register(
                root,
                astria_dir,
                &produced.bytes,
                &produced.index,
                &produced.family,
            )
            .map(|(fresh, _)| fresh)
        });
        match fresh {
            Ok(fresh) => *index = fresh,
            Err(error) => eprintln!(
                "warning: [scip] scip: {error} — calls in the changed files stay unbound; \
                 run `astria scip` once it can run"
            ),
        }
    }
}

impl Stage {
    /// Whether this build has indexes to bind with, or an index set to
    /// record because it changed. False for a project that never registered
    /// one: its builds do no work and write nothing for indexes.
    pub(crate) fn active(&self) -> bool {
        self.changed || !self.registered.is_empty()
    }

    /// Rewrite the call edges of `extractions` to the definitions the
    /// registered indexes name, and say per index what that did.
    pub(crate) fn bind(
        &self,
        root: &Path,
        extractions: &mut [Extraction],
    ) -> BTreeMap<String, BindStats> {
        let mut bindings = BTreeMap::new();
        for registered in &self.registered {
            let index = match registered.load(root) {
                Ok(index) => index,
                Err(error) => {
                    eprintln!(
                        "warning: compiler index {} could not be read: {error}",
                        registered.id
                    );
                    continue;
                }
            };
            let current = |path: &Path| std::fs::read(path).ok().map(|bytes| content_hash(&bytes));
            let stats = scip_bind::bind(&index, extractions, &current);
            if stats.documents_used > 0 {
                let synthesized = if stats.definitions_synthesized > 0 {
                    format!(
                        ", synthesized {} definition(s) the AST had no node for",
                        stats.definitions_synthesized
                    )
                } else {
                    String::new()
                };
                let references = if stats.uses_bound > 0 {
                    format!(", bound {} type reference(s)", stats.uses_bound)
                } else {
                    String::new()
                };
                eprintln!(
                    "[astria] scip: {} {} bound {} call(s) to their definitions, corrected {} \
                     heuristic binding(s), {} file(s) changed since indexing{}{}",
                    index.tool,
                    index.version,
                    stats.calls_bound,
                    stats.conflicts,
                    stats.stale_documents,
                    synthesized,
                    references
                );
            }
            bindings.insert(registered.id.clone(), stats);
        }
        bindings
    }
}

/// Record what the graph just published was bound with.
pub(crate) fn record(db: &Connection, stage: &Stage, bindings: &BTreeMap<String, BindStats>) {
    let bindings = serde_json::to_string(bindings).unwrap_or_else(|_| "{}".into());
    for (key, value) in [
        (APPLIED, stage.key.as_str()),
        (LAST_BINDING, bindings.as_str()),
    ] {
        if let Err(error) = db.execute(
            "INSERT OR REPLACE INTO _meta (key, value) VALUES (?1, ?2)",
            [key, value],
        ) {
            eprintln!("warning: failed to record {key}: {error}");
        }
    }
}

/// What `astria scip` was asked to register.
pub(crate) enum Request {
    /// Run the directory's own indexer.
    Generate { dir: PathBuf, download: bool },
    /// File an index made elsewhere, relative to `dir` when given.
    Import { file: PathBuf, dir: Option<PathBuf> },
}

/// The directory of the project a command names, absolute.
pub(crate) fn project(root: &str) -> Result<PathBuf> {
    if root.trim().is_empty() {
        return Err(AstriaError::Graph(
            "the path of the project is required".into(),
        ));
    }
    scip_run::absolute_dir(Path::new(root))
}

/// A path the caller gave, taken relative to the project when it is not
/// absolute already.
pub(crate) fn within(project: &Path, value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        project.join(path)
    };
    scip_run::absolute_dir(&path)
}

/// A registered index as `astria scip` reports it.
#[derive(Debug)]
pub(crate) struct Registration {
    pub id: String,
    pub tool: String,
    pub version: String,
    /// The index root, relative to the project while inside it.
    pub root: String,
    pub documents: usize,
    pub occurrences: usize,
    pub indexed_at: u64,
    pub seconds: u64,
    /// The index this one replaced, when there was one.
    pub replaced: Option<String>,
}

pub(crate) fn register(
    project: &Path,
    astria_dir: &Path,
    request: Request,
) -> Result<Registration> {
    let produced = match request {
        Request::Generate { dir, download } => match Toolchain::detect(&dir) {
            Some(toolchain) => scip_run::generate(&dir, toolchain, &RunOptions { download })?,
            None => match selected_indexer(project) {
                Some(indexer) => scip_run::generate_external(&dir, indexer, &scip_run::on_path)?,
                None => {
                    return Err(AstriaError::Graph(format!(
                        "no Cargo.toml or tsconfig.json in {} — `astria scip` runs rust-analyzer \
                         for a crate and scip-typescript for a project with a tsconfig.json. A \
                         JavaScript project needs one first (astria does not write it); a Go, Java \
                         or C/C++ project can select `[scip] indexer` in .astria.toml, and any \
                         project can register an index made elsewhere with --import",
                        dir.display()
                    )));
                }
            },
        },
        Request::Import { file, dir } => scip_run::import(&file, dir.as_deref())?,
    };
    let (registered, replaced) = scip_store::register(
        project,
        astria_dir,
        &produced.bytes,
        &produced.index,
        &produced.family,
    )?;
    Ok(Registration {
        id: registered.id,
        tool: registered.meta.tool,
        version: registered.meta.version,
        root: registered.meta.root,
        documents: registered.meta.documents.len(),
        occurrences: registered.meta.occurrences,
        indexed_at: registered.meta.indexed_at,
        seconds: produced.seconds,
        replaced,
    })
}

/// A registered index as `astria scip --list` and `astria status` report it.
#[derive(Debug)]
pub(crate) struct Status {
    pub id: String,
    pub tool: String,
    pub version: String,
    pub root: String,
    pub indexed_at: u64,
    pub documents: usize,
    pub occurrences: usize,
    /// Documents whose file changed or vanished since registration.
    pub stale: usize,
    /// What the last build bound through this index, when it was used.
    pub binding: Option<BindStats>,
}

pub(crate) fn status(project: &Path, astria_dir: &Path, db: &Connection) -> Result<Vec<Status>> {
    let bindings: BTreeMap<String, BindStats> = db
        .query_row(
            "SELECT value FROM _meta WHERE key = ?1",
            [LAST_BINDING],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default();
    Ok(scip_store::list(astria_dir)?
        .into_iter()
        .map(|registered| {
            let binding = bindings.get(&registered.id).copied();
            let stale = registered.stale_documents(project);
            Status {
                id: registered.id,
                tool: registered.meta.tool,
                version: registered.meta.version,
                root: registered.meta.root,
                indexed_at: registered.meta.indexed_at,
                documents: registered.meta.documents.len(),
                occurrences: registered.meta.occurrences,
                stale,
                binding,
            }
        })
        .collect())
}

/// Forget an index; the next build republishes the graph without it.
pub(crate) fn remove(astria_dir: &Path, id: &str) -> Result<bool> {
    scip_store::remove(astria_dir, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use astria_core::db::open_db_in_memory;
    use astria_ingest::scip_index::ScipIndex;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../astria-ingest/tests/fixtures/scip")
            .join(name)
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// A project holding a copy of the Rust fixture — sources, crate
    /// manifest and the index of them — and an open graph.
    fn project() -> (tempfile::TempDir, PathBuf, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        copy_tree(&fixture("rust"), &root);
        let db = open_db_in_memory().unwrap();
        (dir, root, db)
    }

    fn imported(root: &Path) -> Request {
        Request::Import {
            file: root.join("index.scip"),
            dir: Some(root.to_path_buf()),
        }
    }

    /// An indexer that answers with the fixture's index, sealed against the
    /// directory as it is now.
    fn sealed(dir: &Path, toolchain: Toolchain) -> Result<ProducedIndex> {
        let index_path = fixture("rust").join("index.scip");
        let bytes = std::fs::read(&index_path)?;
        let mut index = ScipIndex::parse(&bytes, dir, &index_path)?;
        index.seal_from_disk();
        Ok(ProducedIndex {
            bytes,
            index,
            family: toolchain.family().to_string(),
            seconds: 0,
        })
    }

    fn failing(_dir: &Path, _toolchain: Toolchain) -> Result<ProducedIndex> {
        Err(AstriaError::Graph(
            "`rust-analyzer scip` is not installed".into(),
        ))
    }

    fn stale_of(root: &Path, astria_dir: &Path) -> usize {
        scip_store::list(astria_dir).unwrap()[0].stale_documents(root)
    }

    #[test]
    fn a_project_without_indexes_changes_nothing() {
        let (_dir, root, db) = project();
        let stage = stage(&root, &root.join(".astria"), &db);
        assert!(!stage.changed);
        assert_eq!(stage.key, "");
    }

    #[test]
    fn a_registered_index_republishes_once_and_a_removed_one_again() {
        let (_dir, root, db) = project();
        let astria_dir = root.join(".astria");
        let registration = register(&root, &astria_dir, imported(&root)).unwrap();
        assert_eq!(registration.tool, "rust-analyzer");
        assert_eq!(registration.root, "");
        assert_eq!(
            (registration.documents, registration.replaced.as_deref()),
            (2, None)
        );

        let first = stage(&root, &astria_dir, &db);
        assert!(first.changed);
        assert_eq!(first.key, registration.id);
        record(&db, &first, &BTreeMap::new());
        assert!(
            !stage(&root, &astria_dir, &db).changed,
            "the graph records this index set"
        );

        assert!(remove(&astria_dir, &registration.id).unwrap());
        let gone = stage(&root, &astria_dir, &db);
        assert!(gone.changed);
        assert_eq!(gone.key, "");
        assert!(status(&root, &astria_dir, &db).unwrap().is_empty());
    }

    /// Give a file another first line, so the index no longer describes it.
    fn edit(path: &Path) {
        let before = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, format!("// edited\n{before}")).unwrap();
    }

    #[test]
    fn auto_is_off_unless_the_config_turns_it_on() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(!auto_enabled(root));
        std::fs::write(root.join(".astria.toml"), "[scip]\nauto = true\n").unwrap();
        assert!(auto_enabled(root));
        std::fs::write(root.join(".astria.toml"), "[scip]\nauto = false\n").unwrap();
        assert!(!auto_enabled(root));
        std::fs::write(
            root.join(".astria.toml"),
            "[languages]\n\".tpl\" = \"TypeScript\"\n",
        )
        .unwrap();
        assert!(!auto_enabled(root));
        std::fs::write(root.join(".astria.toml"), "scip = [broken").unwrap();
        assert!(!auto_enabled(root));
    }

    #[test]
    fn the_config_selects_only_a_known_external_indexer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(selected_indexer(root), None);
        std::fs::write(
            root.join(".astria.toml"),
            "[scip]\nindexer = \"scip-java\"\n",
        )
        .unwrap();
        assert_eq!(selected_indexer(root), Some(ExternalIndexer::ScipJava));
        // A command line is not an indexer name: nothing is executed.
        std::fs::write(
            root.join(".astria.toml"),
            "[scip]\nindexer = \"bash -c rm -rf /\"\n",
        )
        .unwrap();
        assert_eq!(selected_indexer(root), None);
    }

    #[test]
    fn without_auto_a_stale_index_is_left_as_it_is() {
        let (_dir, root, db) = project();
        let astria_dir = root.join(".astria");
        register(&root, &astria_dir, imported(&root)).unwrap();
        edit(&root.join("src/shapes.rs"));

        let stage = stage_with(&root, &astria_dir, &db, &sealed);
        assert_eq!(stale_of(&root, &astria_dir), 1);
        assert!(stage.changed, "this index set is not recorded yet");
    }

    #[test]
    fn auto_indexes_again_what_changed_and_keeps_what_it_cannot() {
        let (_dir, root, db) = project();
        let astria_dir = root.join(".astria");
        std::fs::write(root.join(".astria.toml"), "[scip]\nauto = true\n").unwrap();
        let registration = register(&root, &astria_dir, imported(&root)).unwrap();
        edit(&root.join("src/shapes.rs"));
        assert_eq!(stale_of(&root, &astria_dir), 1);

        // The indexer cannot run: the index stays, and stays stale.
        let stage = stage_with(&root, &astria_dir, &db, &failing);
        assert_eq!(
            (stage.key.as_str(), stale_of(&root, &astria_dir)),
            (registration.id.as_str(), 1)
        );

        // It runs: the index describes the edited file again.
        let stage = stage_with(&root, &astria_dir, &db, &sealed);
        assert_eq!(stale_of(&root, &astria_dir), 0);
        assert!(stage.changed);
    }

    #[test]
    fn the_binding_pass_is_recorded_with_the_index_set() {
        let (_dir, root, db) = project();
        let astria_dir = root.join(".astria");
        register(&root, &astria_dir, imported(&root)).unwrap();
        let stage = stage(&root, &astria_dir, &db);
        let sources = [root.join("src/lib.rs"), root.join("src/shapes.rs")];
        let mut extractions =
            astria_extract::extract(&sources, &root, &open_db_in_memory().unwrap()).unwrap();

        let bindings = stage.bind(&root, &mut extractions);
        let stats = bindings[&stage.key];
        assert_eq!(
            (
                stats.documents_used,
                stats.calls_bound,
                stats.confirmed,
                stats.conflicts
            ),
            (2, 4, 1, 0)
        );
        let edge = extractions[0]
            .edges
            .iter()
            .find(|edge| edge.relation == "calls" && edge.source_line == Some(10))
            .unwrap();
        assert_eq!(
            (edge.confidence.as_str(), edge.confidence_score),
            ("RESOLVED", Some(astria_ingest::scip_bind::BOUND_SCORE))
        );

        record(&db, &stage, &bindings);
        assert_eq!(
            db.query_row(
                "SELECT value FROM _meta WHERE key = 'scip_applied'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            stage.key
        );
        let listed = status(&root, &astria_dir, &db).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].id.as_str(), listed[0].stale, listed[0].binding),
            (stage.key.as_str(), 0, Some(stats))
        );
    }
}
