//! Run the indexers astria knows: `rust-analyzer scip` for a Cargo project
//! and `scip-typescript` for a TypeScript one. Both come with the toolchains
//! astria already asks for — Rust through rustup, TypeScript through npm —
//! so an index costs no second language runtime.
use std::ffi::OsStr;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use astria_core::{AstriaError, Result};

use crate::scip_index::{project_root, project_root_uri, ScipIndex};

/// The indexers `astria scip` can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toolchain {
    RustAnalyzer,
    ScipTypeScript,
}

/// What an indexer run may do beyond the project's own toolchain.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunOptions {
    /// Let npx fetch `@sourcegraph/scip-typescript` when the project has
    /// not installed it.
    pub download: bool,
}

/// An index ready to be registered.
#[derive(Debug)]
pub struct ProducedIndex {
    pub bytes: Vec<u8>,
    /// The distilled index, with every document's content hash sealed.
    pub index: ScipIndex,
    /// What a new index of the same directory replaces: a toolchain's name,
    /// or the indexer's name for an imported file.
    pub family: String,
    /// Seconds the indexer took; importing a file takes none.
    pub seconds: u64,
}

/// Rust first runs a full `cargo check`; a large workspace takes minutes cold.
const RUST_LIMIT: Duration = Duration::from_secs(60 * 30);
const TYPESCRIPT_LIMIT: Duration = Duration::from_secs(60 * 10);
/// The most of an indexer's error output one message quotes.
const STDERR_TAIL: u64 = 4 * 1024;

impl Toolchain {
    /// How an index of this toolchain is named in `.astria/scip` and in
    /// status output; a new index of one family replaces the earlier one
    /// for the same directory.
    pub fn family(self) -> &'static str {
        match self {
            Toolchain::RustAnalyzer => "rust-analyzer",
            Toolchain::ScipTypeScript => "scip-typescript",
        }
    }

    /// The toolchain a directory's manifest asks for. A crate with a
    /// tsconfig beside it is still a crate.
    pub fn detect(dir: &Path) -> Option<Toolchain> {
        if dir.join("Cargo.toml").is_file() {
            Some(Toolchain::RustAnalyzer)
        } else if dir.join("tsconfig.json").is_file() {
            Some(Toolchain::ScipTypeScript)
        } else {
            None
        }
    }

    fn limit(self) -> Duration {
        match self {
            Toolchain::RustAnalyzer => RUST_LIMIT,
            Toolchain::ScipTypeScript => TYPESCRIPT_LIMIT,
        }
    }

    /// The command the user reads as "the indexer".
    fn what(self) -> &'static str {
        match self {
            Toolchain::RustAnalyzer => "`rust-analyzer scip`",
            Toolchain::ScipTypeScript => "`scip-typescript index`",
        }
    }

    /// The command that writes an index of `dir` to `output`.
    fn command(
        self,
        dir: &Path,
        output: &Path,
        options: &RunOptions,
        lookup: &dyn Fn(&str) -> Option<PathBuf>,
    ) -> Result<Command> {
        match self {
            Toolchain::RustAnalyzer => {
                let program = lookup("rust-analyzer").ok_or_else(|| {
                    not_installed(self, " — `rustup component add rust-analyzer`")
                })?;
                let mut command = Command::new(program);
                command.args(["scip", ".", "--output"]).arg(output);
                Ok(command)
            }
            Toolchain::ScipTypeScript => {
                let mut command = match local_typescript(dir) {
                    Some(program) => Command::new(program),
                    None if options.download => {
                        let program = lookup("npx").ok_or_else(|| {
                            AstriaError::Graph(
                                "npx is not on PATH — install Node.js, which ships it".into(),
                            )
                        })?;
                        let mut command = Command::new(program);
                        command.args(["--yes", "@sourcegraph/scip-typescript"]);
                        command
                    }
                    None => {
                        return Err(not_installed(
                            self,
                            &format!(
                                " in {} — run `npm install --save-dev @sourcegraph/scip-typescript`, \
                                 or pass --download to fetch it with npx for this run",
                                dir.display()
                            ),
                        ));
                    }
                };
                command.args(["index", "--output"]).arg(output);
                Ok(command)
            }
        }
    }
}

fn not_installed(toolchain: Toolchain, hint: &str) -> AstriaError {
    AstriaError::Graph(format!("{} is not installed{hint}", toolchain.what()))
}

/// An absolute directory path, as the store and the binder need it.
pub fn absolute_dir(dir: &Path) -> Result<PathBuf> {
    std::path::absolute(dir)
        .map_err(|e| AstriaError::Graph(format!("{} cannot be made absolute: {e}", dir.display())))
}

/// Index `dir` with `toolchain`.
pub fn generate(dir: &Path, toolchain: Toolchain, options: &RunOptions) -> Result<ProducedIndex> {
    generate_bounded(dir, toolchain, options, &on_path, toolchain.limit())
}

fn generate_bounded(
    dir: &Path,
    toolchain: Toolchain,
    options: &RunOptions,
    lookup: &dyn Fn(&str) -> Option<PathBuf>,
    limit: Duration,
) -> Result<ProducedIndex> {
    let dir = absolute_dir(dir)?;
    if !dir.is_dir() {
        return Err(AstriaError::Graph(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    // A fresh file per run: the indexers only write, but a file left by an
    // earlier run would pass for this run's output.
    let workspace = tempfile::tempdir()?;
    let output = workspace.path().join("index.scip");
    let log = workspace.path().join("stderr.log");
    let what = toolchain.what();
    let mut command = toolchain.command(&dir, &output, options, lookup)?;
    command.current_dir(&dir);
    let started = Instant::now();
    let run = bounded_status(&mut command, &log, limit, what)?;
    if !run.status.success() {
        return Err(failed(what, &run));
    }
    finish(&dir, &output, what, toolchain.family(), started)
}

/// Read, parse and seal what an indexer just wrote.
fn finish(
    dir: &Path,
    output: &Path,
    what: &str,
    family: &str,
    started: Instant,
) -> Result<ProducedIndex> {
    let bytes =
        std::fs::read(output).map_err(|_| AstriaError::Graph(format!("{what} wrote no index")))?;
    let mut index = ScipIndex::parse(&bytes, dir, output)?;
    if index.documents.is_empty() {
        return Err(AstriaError::Graph(format!(
            "{what} indexed no files — check the project's include and exclude settings"
        )));
    }
    index.seal_from_disk();
    Ok(ProducedIndex {
        bytes,
        index,
        family: family.to_string(),
        seconds: started.elapsed().as_secs(),
    })
}

/// Indexers for languages whose projects astria does not build itself. They
/// are chosen by name in `.astria.toml` (`[scip] indexer`), never by an
/// arbitrary command line: the program and its arguments are literals here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalIndexer {
    ScipGo,
    ScipJava,
    ScipClang,
}

impl ExternalIndexer {
    /// The name `.astria.toml` selects.
    pub fn from_name(name: &str) -> Option<ExternalIndexer> {
        match name.trim().to_ascii_lowercase().as_str() {
            "scip-go" => Some(ExternalIndexer::ScipGo),
            "scip-java" => Some(ExternalIndexer::ScipJava),
            "scip-clang" => Some(ExternalIndexer::ScipClang),
            _ => None,
        }
    }

    pub fn family(self) -> &'static str {
        match self {
            ExternalIndexer::ScipGo => "scip-go",
            ExternalIndexer::ScipJava => "scip-java",
            ExternalIndexer::ScipClang => "scip-clang",
        }
    }

    fn program(self) -> &'static str {
        self.family()
    }

    /// Arguments before `--output <file>`, which the runner appends.
    fn args(self) -> &'static [&'static str] {
        match self {
            ExternalIndexer::ScipGo | ExternalIndexer::ScipJava => &["index"],
            // clang has no `index` subcommand; it reads a compilation
            // database from the working directory.
            ExternalIndexer::ScipClang => &["--compdb-path", "compile_commands.json"],
        }
    }

    fn limit(self) -> Duration {
        CUSTOM_LIMIT
    }

    fn hint(self) -> &'static str {
        match self {
            ExternalIndexer::ScipGo => {
                "install it with `go install github.com/sourcegraph/scip-go/cmd/scip-go@latest`"
            }
            ExternalIndexer::ScipJava => {
                "install it with `coursier install scip-java` (or from its releases)"
            }
            ExternalIndexer::ScipClang => {
                "download a release from https://github.com/sourcegraph/scip-clang"
            }
        }
    }
}

/// An indexer run may take minutes; a foreign toolchain is given the widest
/// bound astria applies.
pub const CUSTOM_LIMIT: Duration = Duration::from_secs(60 * 30);

/// Run one of the named external indexers against `dir`.
pub fn generate_external(
    dir: &Path,
    indexer: ExternalIndexer,
    lookup: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<ProducedIndex> {
    let dir = absolute_dir(dir)?;
    if !dir.is_dir() {
        return Err(AstriaError::Graph(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    let program = lookup(indexer.program()).ok_or_else(|| {
        AstriaError::Graph(format!(
            "`{}` is not installed — {}",
            indexer.program(),
            indexer.hint()
        ))
    })?;
    let workspace = tempfile::tempdir()?;
    let output = workspace.path().join("index.scip");
    let log = workspace.path().join("stderr.log");
    let what = format!("`{}`", indexer.program());
    let mut command = Command::new(program);
    command.args(indexer.args()).arg("--output").arg(&output);
    command.current_dir(&dir);
    let started = Instant::now();
    let run = bounded_status(&mut command, &log, indexer.limit(), &what)?;
    if !run.status.success() {
        return Err(failed(&what, &run));
    }
    finish(&dir, &output, &what, indexer.family(), started)
}

/// An index made elsewhere, ready to register. Its documents are relative
/// to `dir`; without one, to the directory the index names, which has to
/// exist here — an index built in CI names the checkout of that machine.
pub fn import(file: &Path, dir: Option<&Path>) -> Result<ProducedIndex> {
    let bytes = std::fs::read(file).map_err(|e| AstriaError::Parse {
        file: file.display().to_string(),
        message: format!("read failed: {e}"),
    })?;
    let root = match dir {
        Some(dir) => absolute_dir(dir)?,
        None => {
            let indexed = project_root(&bytes, file)
                .ok()
                .filter(|root| root.is_absolute() && root.is_dir());
            let Some(root) = indexed else {
                let uri = project_root_uri(&bytes, file)?;
                return Err(AstriaError::Graph(format!(
                    "the index was made for {uri}, which is not a directory on this machine — \
                     pass --root <dir> to say where it is here"
                )));
            };
            root
        }
    };
    let mut index = ScipIndex::parse(&bytes, &root, file)?;
    if index.documents.is_empty() {
        return Err(AstriaError::Graph(
            "the index has no documents — check the indexer's include settings".into(),
        ));
    }
    index.seal_from_disk();
    let family = imported_family(&index);
    Ok(ProducedIndex {
        bytes,
        index,
        family,
        seconds: 0,
    })
}

/// The family of an imported index: its indexer's name, lowercased, so it
/// sorts with the toolchains astria runs itself.
fn imported_family(index: &ScipIndex) -> String {
    let family: String = index
        .tool
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let family = family.trim_matches('-').to_string();
    if family.is_empty() {
        "imported".into()
    } else {
        family
    }
}

/// `scip-typescript` as the project installed it: in `node_modules/.bin`
/// of `dir` or of a workspace above it.
fn local_typescript(dir: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "scip-typescript.cmd"
    } else {
        "scip-typescript"
    };
    dir.ancestors()
        .map(|ancestor| ancestor.join("node_modules").join(".bin").join(name))
        .find(|program| program.is_file())
}

/// Where a program is on `PATH`. On Windows that means trying the
/// `PATHEXT` suffixes: `Command` runs `npx.cmd`, but it does not find it
/// from the name `npx`.
pub fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let suffixes: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .map(|value| {
                value
                    .split(';')
                    .filter(|suffix| !suffix.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_else(|_| {
                [".COM", ".EXE", ".BAT", ".CMD"]
                    .iter()
                    .map(|suffix| suffix.to_string())
                    .collect()
            })
    } else {
        vec![String::new()]
    };
    find_on_path(&path, program, &suffixes)
}

/// `program` under the first entry of `path` that holds it, with each of
/// `suffixes` tried in turn.
fn find_on_path(path: &OsStr, program: &str, suffixes: &[String]) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|directory| {
        suffixes
            .iter()
            .map(|suffix| directory.join(format!("{program}{suffix}")))
            .find(|candidate| is_executable(candidate))
    })
}

#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

/// What a finished indexer run left behind.
struct ToolOutput {
    status: ExitStatus,
    stderr: String,
}

/// `Command::status` under a deadline, with the tool's standard error going
/// to a file. A pipe would have to be read for as long as anything holds its
/// write end — npx's grandchild included — and reading it would wait on one.
fn bounded_status(
    command: &mut Command,
    log: &Path,
    limit: Duration,
    what: &str,
) -> Result<ToolOutput> {
    let stderr = std::fs::File::create(log)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .map_err(|error| {
            let reason = match error.kind() {
                std::io::ErrorKind::NotFound => format!("{what} is not installed"),
                _ => format!("{what} could not be started: {error}"),
            };
            AstriaError::Graph(reason)
        })?;
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AstriaError::Graph(format!(
                    "{what} did not finish within {} minutes",
                    limit.as_secs() / 60
                )));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    // Opened again: the handle handed to the child shares this one's cursor.
    Ok(ToolOutput {
        status,
        stderr: tail(log),
    })
}

/// The last of what an indexer wrote to standard error.
fn tail(path: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let start = file
        .metadata()
        .map(|metadata| metadata.len())
        .unwrap_or(0)
        .saturating_sub(STDERR_TAIL);
    let mut bytes = Vec::new();
    if file.seek(std::io::SeekFrom::Start(start)).is_ok() {
        let _ = file.take(STDERR_TAIL).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn failed(what: &str, run: &ToolOutput) -> AstriaError {
    let status = match run.status.code() {
        Some(code) => format!("status {code}"),
        None => "a signal".to_string(),
    };
    let detail = if run.stderr.is_empty() {
        String::new()
    } else {
        format!(":\n{}", run.stderr)
    };
    AstriaError::Graph(format!("{what} exited with {status}{detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip_index::content_hash;
    use crate::scip_index::test_support::{definition, reference, rust, serialized};

    const SOURCE: &str = "pub fn run() {}\n";

    /// A directory with `src/lib.rs` and `fixture.scip`, an index of that
    /// file made for another machine.
    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
        let fixture = root.join("fixture.scip");
        std::fs::write(
            &fixture,
            serialized(
                "file:///elsewhere",
                "rust-analyzer",
                vec![("src/lib.rs", vec![definition(1, &rust("lib/run()."))])],
            ),
        )
        .unwrap();
        (dir, root, fixture)
    }

    fn tool_path(directory: &Path, name: &str) -> PathBuf {
        directory.join(if cfg!(windows) {
            format!("{name}.cmd")
        } else {
            name.to_string()
        })
    }

    /// A fake tool in `directory`: `body` runs in cmd.exe or in sh.
    fn fake_tool(directory: &Path, name: &str, body: &str) {
        let path = tool_path(directory, name);
        let text = if cfg!(windows) {
            format!("@echo off\r\n{body}\r\n")
        } else {
            format!("#!/bin/sh\n{body}\n")
        };
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// A fake tool that writes `fixture` to the path after `--output`, its
    /// `argument`th argument counting from one.
    fn copying_tool(directory: &Path, name: &str, fixture: &Path, argument: usize) {
        if cfg!(windows) {
            fake_tool(
                directory,
                name,
                &format!("copy /b /y \"{}\" \"%~{argument}\" >nul", fixture.display()),
            );
        } else {
            fake_tool(
                directory,
                name,
                &format!("cat '{}' > \"${argument}\"", fixture.display()),
            );
        }
    }

    /// A lookup that finds tools in `directory` and nowhere else.
    fn in_dir(directory: PathBuf) -> impl Fn(&str) -> Option<PathBuf> {
        move |program| {
            let candidate = tool_path(&directory, program);
            candidate.is_file().then_some(candidate)
        }
    }

    fn never(_program: &str) -> Option<PathBuf> {
        None
    }

    fn run(
        dir: &Path,
        toolchain: Toolchain,
        options: &RunOptions,
        lookup: &dyn Fn(&str) -> Option<PathBuf>,
    ) -> Result<ProducedIndex> {
        generate_bounded(dir, toolchain, options, lookup, Duration::from_secs(120))
    }

    #[test]
    fn a_toolchain_is_detected_from_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Toolchain::detect(dir.path()), None);
        std::fs::write(dir.path().join("tsconfig.json"), "{}").unwrap();
        assert_eq!(
            Toolchain::detect(dir.path()),
            Some(Toolchain::ScipTypeScript)
        );
        std::fs::write(dir.path().join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(
            Toolchain::detect(dir.path()),
            Some(Toolchain::RustAnalyzer),
            "a crate with a tsconfig beside it is still a crate"
        );
    }

    #[test]
    fn running_an_indexer_seals_the_index_against_the_sources() {
        let (_dir, root, fixture) = project();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        let tools = root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        copying_tool(&tools, "rust-analyzer", &fixture, 4);

        let produced = run(
            &root,
            Toolchain::RustAnalyzer,
            &RunOptions::default(),
            &in_dir(tools.clone()),
        )
        .unwrap();
        assert_eq!(produced.family, "rust-analyzer");
        assert_eq!(produced.index.root, root);
        assert_eq!(produced.bytes, std::fs::read(&fixture).unwrap());
        assert_eq!(produced.index.documents.len(), 1);
        assert_eq!(
            produced.index.documents[0].content_hash,
            content_hash(SOURCE.as_bytes())
        );
        assert_eq!(produced.seconds, 0);
    }

    #[test]
    fn a_missing_indexer_says_how_to_install_it() {
        let (dir, _root, _fixture) = project();
        let root = dir.path().join("crate");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();

        let error = run(
            &root,
            Toolchain::RustAnalyzer,
            &RunOptions::default(),
            &never,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(
                "`rust-analyzer scip` is not installed — `rustup component add rust-analyzer`"
            ),
            "{error}"
        );

        let package = dir.path().join("package");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("tsconfig.json"), "{}").unwrap();
        let error = run(
            &package,
            Toolchain::ScipTypeScript,
            &RunOptions::default(),
            &never,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("npm install --save-dev @sourcegraph/scip-typescript"),
            "{error}"
        );
        assert!(error.contains("--download"), "{error}");
    }

    #[test]
    fn typescript_runs_npx_only_when_asked_and_says_what_it_runs() {
        let (_dir, root, fixture) = project();
        std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
        let record = root.join("npx.args");
        // The fake npx records its arguments, then writes the index to its
        // fifth argument.
        if cfg!(windows) {
            fake_tool(
                &root,
                "npx",
                &format!(
                    "echo %* > \"{}\"\r\ncopy /b /y \"{}\" \"%~5\" >nul",
                    record.display(),
                    fixture.display()
                ),
            );
        } else {
            fake_tool(
                &root,
                "npx",
                &format!(
                    "echo \"$@\" > '{}'\ncat '{}' > \"$5\"",
                    record.display(),
                    fixture.display()
                ),
            );
        }
        let lookup = in_dir(root.clone());

        assert!(
            run(
                &root,
                Toolchain::ScipTypeScript,
                &RunOptions::default(),
                &lookup
            )
            .is_err(),
            "without --download an uninstalled indexer is not fetched"
        );
        assert!(!record.exists(), "npx did not run");

        let produced = run(
            &root,
            Toolchain::ScipTypeScript,
            &RunOptions { download: true },
            &lookup,
        )
        .unwrap();
        assert_eq!(produced.family, "scip-typescript");
        assert_eq!(produced.index.root, root);
        let arguments = std::fs::read_to_string(&record).unwrap();
        assert!(
            arguments.contains("--yes @sourcegraph/scip-typescript index --output"),
            "{arguments}"
        );
    }

    #[test]
    fn typescript_prefers_the_local_install_up_to_a_workspace_root() {
        let (_dir, root, fixture) = project();
        let package = root.join("packages/web");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("tsconfig.json"), "{}").unwrap();
        // node_modules/.bin is hoisted to the workspace root; the package
        // gets `src/` only through the index, whose root is the workspace.
        let hoisted = root.join("node_modules/.bin");
        std::fs::create_dir_all(&hoisted).unwrap();
        copying_tool(&hoisted, "scip-typescript", &fixture, 3);
        assert_eq!(
            local_typescript(&package),
            Some(tool_path(&hoisted, "scip-typescript"))
        );
        // The path is looked up under a workspace root other than this one.
        let elsewhere = tempfile::tempdir().unwrap();
        assert_eq!(local_typescript(elsewhere.path()), None);

        let called = root.join("npx.ran");
        if cfg!(windows) {
            fake_tool(
                &root,
                "npx",
                &format!("type nul > \"{}\"\r\nexit /b 1", called.display()),
            );
        } else {
            fake_tool(
                &root,
                "npx",
                &format!("touch '{}'\nexit 1", called.display()),
            );
        }
        // The index's documents are relative to the workspace root, so that
        // is what gets indexed here.
        let produced = run(
            &root,
            Toolchain::ScipTypeScript,
            &RunOptions { download: true },
            &in_dir(root.clone()),
        )
        .unwrap();
        assert_eq!(produced.index.root, root);
        assert!(!called.exists(), "npx is not asked for a local install");
    }

    #[test]
    fn a_failing_indexer_is_reported_with_its_last_words() {
        let (_dir, root, _fixture) = project();
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        let body = if cfg!(windows) {
            "echo boom: cannot load workspace 1>&2\r\nexit /b 3"
        } else {
            "echo 'boom: cannot load workspace' 1>&2\nexit 3"
        };
        fake_tool(&root, "rust-analyzer", body);
        let error = run(
            &root,
            Toolchain::RustAnalyzer,
            &RunOptions::default(),
            &in_dir(root.clone()),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("`rust-analyzer scip` exited with status 3"),
            "{error}"
        );
        assert!(error.contains("boom: cannot load workspace"), "{error}");
    }

    #[test]
    fn an_indexer_that_hangs_is_killed_at_its_deadline() {
        let (_dir, root, _fixture) = project();
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        let body = if cfg!(windows) {
            "ping -n 4 127.0.0.1 >nul"
        } else {
            "sleep 3"
        };
        fake_tool(&root, "rust-analyzer", body);
        let started = Instant::now();
        let error = generate_bounded(
            &root,
            Toolchain::RustAnalyzer,
            &RunOptions::default(),
            &in_dir(root.clone()),
            Duration::from_millis(1000),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("`rust-analyzer scip` did not finish within 0 minutes"),
            "{error}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the indexer was killed, not waited out"
        );
    }

    #[test]
    fn an_index_without_documents_is_not_an_index() {
        let (_dir, root, _fixture) = project();
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        let empty = root.join("empty.scip");
        std::fs::write(
            &empty,
            serialized("file:///elsewhere", "rust-analyzer", vec![]),
        )
        .unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        copying_tool(&bin, "rust-analyzer", &empty, 4);
        let error = run(
            &root,
            Toolchain::RustAnalyzer,
            &RunOptions::default(),
            &in_dir(bin),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("indexed no files"), "{error}");
    }

    #[test]
    fn an_imported_index_takes_its_root_from_the_flag_or_itself() {
        let (_dir, root, _fixture) = project();
        let documents = || vec![("src/lib.rs", vec![definition(1, &rust("lib/run()."))])];
        let here = url::Url::from_file_path(&root).unwrap().to_string();
        let file = root.join("made.scip");

        std::fs::write(&file, serialized(&here, "rust-analyzer", documents())).unwrap();
        let produced = import(&file, None).unwrap();
        assert_eq!(produced.index.root, root);
        assert_eq!(produced.family, "rust-analyzer");
        assert_eq!(produced.seconds, 0);
        assert_eq!(
            produced.index.documents[0].content_hash,
            content_hash(SOURCE.as_bytes())
        );

        // Built in CI: the root it names is nowhere on this machine.
        std::fs::write(
            &file,
            serialized("file:///ci/checkout", "scip-typescript", documents()),
        )
        .unwrap();
        let error = import(&file, None).unwrap_err().to_string();
        assert!(error.contains("file:///ci/checkout"), "{error}");
        assert!(error.contains("--root <dir>"), "{error}");
        let produced = import(&file, Some(&root)).unwrap();
        assert_eq!(produced.family, "scip-typescript");

        std::fs::write(
            &file,
            serialized(
                &here,
                "Go indexer v2",
                vec![("src/lib.rs", vec![reference(1, "x y().")])],
            ),
        )
        .unwrap();
        assert_eq!(import(&file, None).unwrap().family, "go-indexer-v2");
        assert!(import(&root.join("missing.scip"), None).is_err());
    }

    #[test]
    fn an_external_indexer_runs_its_known_command() {
        let (_dir, root, fixture) = project();
        let tools = root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        // `scip-go index --output <file>`: the file is the third argument.
        copying_tool(&tools, "scip-go", &fixture, 3);
        let produced = generate_external(&root, ExternalIndexer::ScipGo, &in_dir(tools)).unwrap();
        assert_eq!(produced.family, "scip-go");
        assert_eq!(produced.index.root, root);
        assert_eq!(produced.index.documents.len(), 1);
        assert_eq!(produced.bytes, std::fs::read(&fixture).unwrap());
    }

    #[test]
    fn an_unknown_external_indexer_name_is_rejected() {
        assert_eq!(
            ExternalIndexer::from_name("scip-go"),
            Some(ExternalIndexer::ScipGo)
        );
        assert_eq!(
            ExternalIndexer::from_name(" SCIP-JAVA "),
            Some(ExternalIndexer::ScipJava)
        );
        assert_eq!(ExternalIndexer::from_name("bash -c rm -rf"), None);
    }

    #[test]
    fn a_missing_external_indexer_says_how_to_install_it() {
        let (_dir, root, _fixture) = project();
        let error = generate_external(&root, ExternalIndexer::ScipGo, &never)
            .unwrap_err()
            .to_string();
        assert!(error.contains("`scip-go` is not installed"), "{error}");
        assert!(error.contains("go install"), "{error}");
    }

    #[test]
    fn a_program_is_found_by_its_path_entry_and_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let name = if cfg!(windows) {
            "fake-tool.cmd"
        } else {
            "fake-tool"
        };
        std::fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let suffixes: Vec<String> = if cfg!(windows) {
            [".exe", ".cmd"]
                .iter()
                .map(|suffix| suffix.to_string())
                .collect()
        } else {
            vec![String::new()]
        };
        let path = std::env::join_paths([dir.path().join("missing"), bin.clone()]).unwrap();
        assert_eq!(
            find_on_path(&path, "fake-tool", &suffixes),
            Some(bin.join(name))
        );
        assert_eq!(find_on_path(&path, "no-such-tool", &suffixes), None);
    }
}
