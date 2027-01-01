// astria-detect: file discovery, classification, and incremental detection

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use astria_core::FileType;
use astria_paths::normalize;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub file_type: FileType,
    pub language: Option<String>,
    pub content_hash: String,
    pub size_bytes: u64,
}

#[derive(Debug)]
pub struct DetectResult {
    pub new: Vec<FileEntry>,
    pub changed: Vec<FileEntry>,
    pub unchanged: Vec<FileEntry>,
    pub removed: Vec<FileEntry>,
    pub discovery_milliseconds: u64,
    pub read_hash_milliseconds: u64,
}

const DOC_EXTENSIONS: &[&str] = &[
    ".md", ".mdx", ".qmd", ".txt", ".rst", ".html", ".htm", ".yaml", ".yml", ".docx", ".xlsx",
    ".gdoc", ".gsheet", ".gslides",
];
/// Document extensions that are actually text — the minified-content
/// heuristic applies to these, never to the binary document formats
/// sharing the Document classification.
const TEXTUAL_DOC_EXTENSIONS: &[&str] = &[
    ".md", ".mdx", ".qmd", ".txt", ".rst", ".html", ".htm", ".yaml", ".yml",
];
const PAPER_EXTENSIONS: &[&str] = &[".pdf"];
const IMAGE_EXTENSIONS: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg"];
// Video/audio extension lists live in astria-core: detect classifies them
// and the astria-extract transcription route consumes the same lists.

pub fn classify_file(path: &Path) -> Option<FileType> {
    classify(path, astria_core::languages::for_path(path).is_some())
}

fn classify(path: &Path, has_language: bool) -> Option<FileType> {
    // Manifests first: `go.mod` has a `.mod` extension, the rest `.toml`/
    // `.json`/`.xml` — none of which map to a language otherwise.
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| astria_core::MANIFEST_FILENAMES.contains(&n.to_lowercase().as_str()))
        .unwrap_or(false)
    {
        return Some(FileType::Code);
    }
    // Minified vendor bundles (vis-network.min.js, vendored .min.css) are
    // extraction noise: millions of meaningless symbols that dominate the
    // god-node ranking.
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_lowercase();
        if lower.ends_with(".min.js") || lower.ends_with(".min.mjs") || lower.ends_with(".min.css")
        {
            return None;
        }
    }
    if has_language {
        return Some(FileType::Code);
    }
    let ext = path.extension()?.to_str()?.to_lowercase();
    let ext_with_dot = format!(".{}", ext);
    if DOC_EXTENSIONS.contains(&ext_with_dot.as_str()) {
        return Some(FileType::Document);
    }
    if PAPER_EXTENSIONS.contains(&ext_with_dot.as_str()) {
        return Some(FileType::Paper);
    }
    if IMAGE_EXTENSIONS.contains(&ext_with_dot.as_str()) {
        return Some(FileType::Image);
    }
    if astria_core::VIDEO_EXTENSIONS.contains(&ext_with_dot.as_str()) {
        return Some(FileType::Video);
    }
    if astria_core::AUDIO_EXTENSIONS.contains(&ext_with_dot.as_str()) {
        return Some(FileType::Audio);
    }
    None
}

pub fn language_for_extension(ext: &str) -> Option<&'static str> {
    astria_core::languages::for_extension(ext).map(|language| language.name)
}

fn hash_bytes(bytes: &[u8], version: &str) -> String {
    let mut hasher = Sha256::new();
    // Versioned with the extraction scheme tag so scheme changes turn every
    // file "changed" once and force a clean full rebuild on upgrade.
    hasher.update(version.as_bytes());
    hasher.update([0u8]);
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// A single published graph's manifest. Its lifetime is tied to the query
/// snapshot, never to a mutable working tree or an independent timer.
#[derive(Default)]
pub struct PublishedManifest {
    rows: OnceLock<BTreeMap<String, FileEntry>>,
    // Used only for timing labels. Never skip discovery or hashing on a match.
    previous_delta: Mutex<Option<u64>>,
}

impl PublishedManifest {
    /// Only expose a bounded, indexed code file matching this publication.
    /// The path comes from graph data. Reject links in every component.
    pub fn verified_code(
        &self,
        root: &Path,
        relative: &str,
        remaining: &mut u64,
    ) -> Option<(String, &str)> {
        use astria_core::security::{confine_to_root, is_noise_path, is_sensitive_path};
        let entry = self.rows.get()?.get(relative)?;
        if entry.file_type != FileType::Code
            || entry.size_bytes > (*remaining).min(512 * 1024)
            || relative.contains(':')
            || relative.starts_with(".astria/")
            || is_sensitive_path(relative)
            || is_noise_path(relative)
        {
            return None;
        }
        let path = confine_to_root(root, relative, root)?;
        let mut current = root.to_owned();
        for part in path.strip_prefix(root).ok()?.components() {
            current.push(part);
            let meta = std::fs::symlink_metadata(&current).ok()?;
            if meta.is_symlink() || (!meta.is_dir() && !meta.is_file()) {
                return None;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return None;
                }
            }
        }
        if !path.is_file() || path.metadata().ok()?.len() != entry.size_bytes {
            return None;
        }
        *remaining -= entry.size_bytes;
        let bytes = std::fs::read(path).ok()?;
        let digest = hash_bytes(&bytes, astria_core::EXTRACTION_HASH_VERSION);
        if entry.content_hash.split(':').next()? != digest {
            return None;
        }
        Some((String::from_utf8(bytes).ok()?, &entry.content_hash))
    }

    pub fn entries(&self, db: &Connection) -> astria_core::Result<&BTreeMap<String, FileEntry>> {
        if let Some(entries) = self.rows.get() {
            return Ok(entries);
        }
        let mut entries = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT file_path, content_hash, file_type, language, size_bytes FROM file_manifest",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            entries.insert(
                path.clone(),
                FileEntry {
                    path: PathBuf::from(path),
                    content_hash: row.get(1)?,
                    file_type: FileType::from_str(&row.get::<_, String>(2)?)
                        .unwrap_or(FileType::Code),
                    language: row.get(3)?,
                    size_bytes: row.get::<_, i64>(4)?.max(0) as u64,
                },
            );
        }
        Ok(self.rows.get_or_init(|| entries))
    }
}

pub fn detect(root: &Path, db: &Connection) -> astria_core::Result<DetectResult> {
    detect_against(
        root,
        PublishedManifest::default().entries(db)?,
        astria_core::EXTRACTION_HASH_VERSION,
    )
}

fn detect_against(
    root: &Path,
    manifest: &BTreeMap<String, FileEntry>,
    version: &str,
) -> astria_core::Result<DetectResult> {
    let mut new_files = Vec::new();
    let mut changed_files = Vec::new();
    let mut unchanged_files = Vec::new();
    let mut seen = HashSet::with_capacity(manifest.len());

    let started = Instant::now();
    let mut paths = Vec::with_capacity(manifest.len());
    let mut ignore_builder = ignore::WalkBuilder::new(root);
    ignore_builder
        .hidden(false)
        .git_ignore(true)
        // Prune entire excluded trees before enumerating their contents.
        // A trailing slash applies the same directory rules as for child files.
        .filter_entry(|entry| {
            if entry.depth() == 0 || !entry.file_type().is_some_and(|t| t.is_dir()) {
                return true;
            }
            if entry.depth() == 1 && entry.file_name() == ".astria" {
                return false;
            }
            let dir = format!("{}/", entry.file_name().to_string_lossy());
            !astria_core::security::is_sensitive_path(&dir)
                && !astria_core::security::is_noise_path(&dir)
        })
        .add_custom_ignore_filename(".astriaignore");

    let astriaignore = root.join(".astriaignore");
    if astriaignore.exists() {
        // A read/parse failure must not silently proceed: the user's explicit
        // exclusions would not apply and the graph would contain files they
        // told astria to ignore. `add_ignore` returns Some(error) on failure
        // and parses the file eagerly, so malformed patterns are caught here.
        if let Some(error) = ignore_builder.add_ignore(&astriaignore) {
            return Err(astria_core::AstriaError::Graph(format!(
                "failed to load {}: {error}",
                astriaignore.display()
            )));
        }
    }

    for entry in ignore_builder.build() {
        let entry = entry.map_err(|error| {
            astria_core::AstriaError::Graph(format!("file discovery failed: {error}"))
        })?;
        // Never follow a symlink. A repository chooses the target of a link
        // it ships, so reading through it would ingest a file from outside
        // the scanned tree — a host credential, for instance — under an
        // innocent name that the sensitive-path check cannot see through.
        // The same file reached by its real path is still scanned.
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        paths.push(entry.into_path());
    }
    let discovery_milliseconds = started.elapsed().as_millis() as u64;
    let hashing = Instant::now();
    // Always read the bytes, even on a repeat query. Bound concurrent reads
    // of large media and keep the walker's order when joining the batches.
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4)
        .min(paths.len().div_ceil(32));
    let batches = if workers <= 1 {
        vec![read_files(root, &paths, version)?]
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .chunks(paths.len().div_ceil(workers))
                .map(|chunk| scope.spawn(move || read_files(root, chunk, version)))
                .collect();
            handles
                .into_iter()
                .map(|worker| {
                    worker.join().map_err(|_| {
                        astria_core::AstriaError::Graph("source hashing worker failed".into())
                    })?
                })
                .collect::<astria_core::Result<Vec<_>>>()
        })?
    };

    for (rel_str, entry) in batches.into_iter().flatten() {
        match manifest.get_key_value(&rel_str) {
            None => new_files.push(entry),
            Some((key, stored)) => {
                seen.insert(key);
                if stored.content_hash == entry.content_hash {
                    unchanged_files.push(entry);
                } else {
                    changed_files.push(entry);
                }
            }
        }
    }

    let removed_files = manifest
        .iter()
        .filter(|(key, _)| !seen.contains(*key))
        .map(|(_, entry)| entry.clone())
        .collect();

    let mut result = include_transcripts(
        root,
        version,
        DetectResult {
            new: new_files,
            changed: changed_files,
            unchanged: unchanged_files,
            removed: removed_files,
            discovery_milliseconds,
            read_hash_milliseconds: 0,
        },
    )?;
    result.read_hash_milliseconds = hashing.elapsed().as_millis() as u64;
    Ok(result)
}

fn read_files(
    root: &Path,
    paths: &[PathBuf],
    version: &str,
) -> astria_core::Result<Vec<(String, FileEntry)>> {
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let rel_str = normalize(relative);
        if rel_str.starts_with(".astria/") {
            continue;
        }
        // Never ingest secrets or unknown hidden directories — content can
        // end up in exports and LLM API requests. Excluded files fall out
        // of the scan, so previously indexed entries are removed.
        if astria_core::security::is_sensitive_path(&rel_str) {
            continue;
        }
        // Skip build output, vendored dependencies, and bundler artifacts —
        // minified blobs flood the graph with one-letter function nodes.
        if astria_core::security::is_noise_path(&rel_str) {
            continue;
        }
        let selected_language = astria_core::languages::for_path(path);
        let Some(file_type) = classify(path, selected_language.is_some()) else {
            continue;
        };

        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() {
            continue;
        }
        let size_bytes = metadata.len();

        // Skip files that are too large
        if !astria_core::security::check_file_size(path, size_bytes) {
            continue;
        }

        let bytes = std::fs::read(path)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let ext_with_dot = format!(".{}", ext.to_lowercase());

        // The minified heuristic measures prose layout, so it is meaningful
        // only for textual source formats. Binary documents, PDFs, images,
        // and media have no line structure to measure — e.g. a large WAV
        // whose sampled prefix is zero bytes has no newlines and would be
        // misread as generated source, silently dropped before
        // transcription/office extraction ever ran.
        let heuristic_applies = file_type == FileType::Code
            || (file_type == FileType::Document
                && TEXTUAL_DOC_EXTENSIONS.contains(&ext_with_dot.as_str()));
        if heuristic_applies {
            // Minified/generated blobs (bundler output = few, huge lines) are
            // noise: they spawn single-letter function nodes that flood hubs
            // and query results.
            let sample_len = bytes.len().min(64 * 1024);
            let sample_newlines = bytes[..sample_len].iter().filter(|&&b| b == b'\n').count();
            if astria_core::security::looks_minified(
                bytes.len() as u64,
                sample_len,
                sample_newlines,
            ) {
                continue;
            }
        }

        let mut hash = hash_bytes(&bytes, version);
        if let Some(language) = selected_language {
            hash.push(':');
            hash.push_str(language.name);
        }

        let language = selected_language.map(|language| language.name.to_string());

        let entry = FileEntry {
            path: relative.to_path_buf(),
            file_type,
            language,
            content_hash: hash,
            size_bytes,
        };

        entries.push((rel_str, entry));
    }
    Ok(entries)
}

fn include_transcripts(
    root: &Path,
    version: &str,
    mut detected: DetectResult,
) -> astria_core::Result<DetectResult> {
    // The normal walker intentionally excludes .astria. Sidecars nevertheless
    // need the same manifest/removal lifecycle as ordinary documents.
    let transcripts = root.join(".astria/transcripts");
    if transcripts.is_dir() {
        for entry in std::fs::read_dir(transcripts)? {
            let path = entry?.path();
            if !path.is_file()
                || !matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("txt" | "md")
                )
            {
                continue;
            }
            let bytes = std::fs::read(&path)?;
            if !astria_core::check_file_size(&path, bytes.len() as u64) {
                continue;
            }
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            let stored = detected
                .removed
                .iter()
                .position(|e| e.path == relative)
                .map(|index| detected.removed.remove(index));
            let entry = FileEntry {
                path: relative,
                file_type: astria_core::FileType::Document,
                language: None,
                content_hash: hash_bytes(&bytes, version),
                size_bytes: bytes.len() as u64,
            };
            match stored {
                None => detected.new.push(entry),
                Some(old) if old.content_hash == entry.content_hash => {
                    detected.unchanged.push(entry)
                }
                Some(_) => detected.changed.push(entry),
            }
        }
    }
    Ok(detected)
}

/// Update the file manifest from a detection run. `deferred` files (their
/// extraction could not run this pass — missing tooling, absent workspace
/// credentials) keep their previous manifest row: an unchanged content
/// hash would otherwise mark them fresh even though their extraction was
/// skipped, so the promised retry after installing the dependency would
/// never fire.
pub fn update_manifest(
    result: &DetectResult,
    deferred: &[PathBuf],
    db: &Connection,
) -> astria_core::Result<()> {
    let deferred_keys: std::collections::HashSet<String> =
        deferred.iter().map(|p| normalize(p)).collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();

    let all_entries: Vec<&FileEntry> = result
        .new
        .iter()
        .chain(result.changed.iter())
        .chain(result.unchanged.iter())
        .collect();
    for entry in &all_entries {
        if deferred_keys.contains(&normalize(&entry.path)) {
            continue;
        }
        db.execute(
            "INSERT OR REPLACE INTO file_manifest (file_path, content_hash, file_type, language, last_seen_at, size_bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                normalize(&entry.path),
                entry.content_hash,
                entry.file_type.as_str(),
                entry.language,
                now,
                // SQLite has no unsigned integer; a size never approaches the
                // signed range, so the widest value stands in if one ever did.
                i64::try_from(entry.size_bytes).unwrap_or(i64::MAX),
            ],
        )?;
    }
    for entry in &result.removed {
        db.execute(
            "DELETE FROM file_manifest WHERE file_path = ?1",
            rusqlite::params![normalize(&entry.path)],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use astria_core::db::open_db_in_memory;
    use std::fs;

    #[test]
    fn binary_media_is_not_filtered_as_minified() {
        // A large WAV whose prefix is zero-valued samples has no newlines:
        // the prose-layout heuristic would have silently excluded it before
        // transcription ever ran. Binary formats must skip the heuristic.
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("talk.wav");
        let zeros = vec![0u8; 100_000];
        fs::write(&wav, zeros).unwrap();
        // Control: the same bytes as .js WOULD be filtered (generated blob).
        let js = dir.path().join("bundle.js");
        fs::write(&js, vec![b'a'; 100_000]).unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();
        let seen: Vec<&str> = result
            .new
            .iter()
            .map(|e| e.path.to_str().unwrap())
            .collect();
        assert!(
            seen.iter().any(|p| p.ends_with("talk.wav")),
            "binary media must survive discovery: {seen:?}"
        );
        assert!(
            !seen.iter().any(|p| p.ends_with("bundle.js")),
            "newline-free large source is still filtered: {seen:?}"
        );
    }

    #[test]
    fn classify_known_extensions() {
        assert_eq!(classify_file(Path::new("foo.py")), Some(FileType::Code));
        assert_eq!(classify_file(Path::new("foo.rs")), Some(FileType::Code));
        assert_eq!(classify_file(Path::new("foo.md")), Some(FileType::Document));
        assert_eq!(
            classify_file(Path::new("foo.qmd")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("foo.html")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("foo.yaml")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("foo.yml")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("foo.docx")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("foo.xlsx")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("report.gdoc")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("budget.gsheet")),
            Some(FileType::Document)
        );
        assert_eq!(
            classify_file(Path::new("deck.gslides")),
            Some(FileType::Document)
        );
        assert_eq!(classify_file(Path::new("foo.pdf")), Some(FileType::Paper));
        assert_eq!(classify_file(Path::new("foo.png")), Some(FileType::Image));
        assert_eq!(classify_file(Path::new("foo.mp4")), Some(FileType::Video));
        assert_eq!(classify_file(Path::new("foo.mp3")), Some(FileType::Audio));
        assert_eq!(classify_file(Path::new("foo.wav")), Some(FileType::Audio));
        assert_eq!(classify_file(Path::new("foo.xyz")), None);
        assert_eq!(classify_file(Path::new("Makefile")), None);
    }

    #[test]
    fn language_for_ext() {
        assert_eq!(language_for_extension(".py"), Some("Python"));
        assert_eq!(language_for_extension(".rs"), Some("Rust"));
        assert_eq!(language_for_extension(".xyz"), None);
    }

    #[test]
    fn detect_new_files_in_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.py"), "def hello(): pass\n").unwrap();
        fs::write(dir.path().join("readme.md"), "# Hello\n").unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();

        assert_eq!(result.new.len(), 2);
        assert_eq!(result.changed.len(), 0);
        assert_eq!(result.removed.len(), 0);
        assert!(result
            .new
            .iter()
            .any(|f| f.path.to_string_lossy().contains("main.py")));
        assert!(result
            .new
            .iter()
            .any(|f| f.language.as_deref() == Some("Python")));
    }

    #[test]
    fn detect_changed_files_after_update() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.py"), "def hello(): pass\n").unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();
        update_manifest(&result, &[], &db).unwrap();

        fs::write(dir.path().join("main.py"), "def goodbye(): pass\n").unwrap();
        let result2 = detect(dir.path(), &db).unwrap();

        assert_eq!(result2.new.len(), 0);
        assert_eq!(result2.changed.len(), 1);
    }

    #[test]
    fn detect_removed_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.py"), "a\n").unwrap();
        fs::write(dir.path().join("b.py"), "b\n").unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();
        update_manifest(&result, &[], &db).unwrap();

        fs::remove_file(dir.path().join("b.py")).unwrap();
        let result2 = detect(dir.path(), &db).unwrap();

        assert_eq!(result2.removed.len(), 1);
        assert!(result2.removed[0].path.to_string_lossy().contains("b.py"));
    }

    #[test]
    fn detect_respects_astriaignore() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("keep.py"), "a\n").unwrap();
        fs::write(dir.path().join("skip.py"), "b\n").unwrap();
        fs::write(dir.path().join(".astriaignore"), "skip.py\n").unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();

        assert!(result
            .new
            .iter()
            .any(|f| f.path.to_string_lossy().contains("keep.py")));
        assert!(!result
            .new
            .iter()
            .any(|f| f.path.to_string_lossy().contains("skip.py")));
    }

    #[cfg(unix)]
    #[test]
    fn detect_does_not_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("host.py"), "def host_secret(): pass\n").unwrap();
        let host_dir = outside.path().join("hostdir");
        fs::create_dir(&host_dir).unwrap();
        fs::write(host_dir.join("token.py"), "TOKEN = 'x'\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.py"), "def real(): pass\n").unwrap();
        // A repository chooses the target of a link it ships: read through it
        // and a file from the host is ingested under an innocent name.
        symlink(outside.path().join("host.py"), dir.path().join("notes.py")).unwrap();
        symlink(&host_dir, dir.path().join("vendor")).unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db).unwrap();

        let found = |name: &str| {
            result
                .new
                .iter()
                .any(|f| f.path.to_string_lossy().contains(name))
        };
        assert!(found("real.py"));
        assert!(
            !found("notes.py"),
            "a symlink was followed into a file outside the scanned tree"
        );
        assert!(
            !found("token.py"),
            "a symlinked directory outside the scanned tree was descended into"
        );
    }

    #[test]
    fn detect_fails_loudly_when_astriaignore_cannot_be_loaded() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.py"), "def hello(): pass\n").unwrap();
        // A directory where the ignore file should be makes `add_ignore`
        // fail deterministically on every platform.
        fs::create_dir(dir.path().join(".astriaignore")).unwrap();

        let db = open_db_in_memory().unwrap();
        let result = detect(dir.path(), &db);

        let error = result.expect_err(
            "a .astriaignore that cannot be loaded must fail the run instead of silently proceeding without the user's exclusions",
        );
        assert!(error.to_string().contains(".astriaignore"));
    }
}
pub mod freshness;
