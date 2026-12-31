//! Rust path resolution, run over the whole corpus after the generic resolver.
//!
//! A qualified Rust path says where its item lives. `crate::a::b::f` and
//! `astria_core::a::b::f` name module `a::b` — the file `a/b.rs` or
//! `a/b/mod.rs` — and item `f` in it; `self::` and `super::` count from the
//! calling file. A name a module only re-exports (`pub use inner::f;` in
//! `lib.rs`) lives one more hop away. The generic resolver keys files by
//! path and stem, so none of these bound: `astria_core` is not the file
//! `astria-core/src/lib.rs`, and `crate` is not any file at all.
//!
//! The module layout is read from source paths and Cargo manifests, and
//! re-exports are followed along the `use` leaves the walker recorded — each
//! only where it is in scope. A `use` written inside a function or an inline
//! module (`mod tests { … }`) serves that scope alone, a plain `use` serves
//! its own module and its children, and from anywhere else only a re-export
//! (`pub use`, `pub(crate) use`) shows at all; the file is parsed once more
//! to learn which is which, since the flattened extraction drops scopes.
//! Every decision is name-derived and fail-closed — two candidate
//! definitions bind nothing — and external crates are left exactly as the
//! generic extractor produced them.

use crate::naming::make_target_id;
use crate::schema::{ExtractedNode, Extraction};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Parser};

/// How many re-exports one lookup follows before giving up: glob re-exports
/// can be cyclic (`mod a { pub use b::*; }`, `mod b { pub use a::*; }`).
const MAX_REEXPORT_HOPS: usize = 8;

/// What a resolved path names.
#[derive(Debug, Clone, Copy)]
enum Target<'a> {
    /// A module: the file that declares it.
    Module(&'a Extraction),
    /// A definition.
    Item(&'a ExtractedNode),
}

/// The Rust module layout of a corpus.
struct RustModules<'a> {
    /// Rust source files by normalized path.
    files: HashMap<String, &'a Extraction>,
    /// Directories holding a `Cargo.toml`.
    packages: HashSet<String>,
    /// Crate name as paths spell it (`astria_core`) → root file. A name two
    /// crates share is left out: nothing can tell which one a path means.
    crates: HashMap<String, String>,
    /// Per module file, the names its `use` leaves bind, the path each one
    /// was imported from, and where each is in scope. A glob is a leaf whose
    /// name is `*`.
    uses: HashMap<String, Vec<ScopedUse>>,
    /// Per file, the lines of its inline modules (`mod tests { … }`).
    inline: HashMap<String, Vec<(u32, u32)>>,
    /// Definitions by module file and the name a path spells them with
    /// (`f`, `Type::method`), lowercased.
    definitions: HashMap<(String, String), Vec<&'a ExtractedNode>>,
}

/// A `use` leaf and where it is in scope.
struct ScopedUse {
    name: String,
    path: Vec<String>,
    /// The line the `use` is written on.
    line: u32,
    /// First and last line of the scope around it.
    scope: (u32, u32),
    /// A re-export — `pub use` in any of its forms — which other modules can
    /// reach. A bare `use` serves its own module and its children alone.
    public: bool,
}

/// Where a path is written: a file and the line of its `use` or call. What
/// `super::` means and which `use` leaves are in scope both follow from it.
#[derive(Debug, Clone)]
struct Site {
    file: String,
    line: u32,
}

/// The lines of the scope a module-level `use` is written in: the whole file.
const WHOLE_FILE: (u32, u32) = (1, u32::MAX);

impl<'a> RustModules<'a> {
    /// `None` for a corpus without Rust: nothing to resolve.
    fn build(
        results: &'a [Extraction],
        manifests: &[(std::path::PathBuf, Option<String>)],
        mut scopes_for: impl FnMut(&Path) -> FileScopes,
    ) -> Option<Self> {
        let files: HashMap<String, &'a Extraction> = results
            .iter()
            .filter(|extraction| extraction.language == "Rust")
            .map(|extraction| (key(&extraction.file_path), extraction))
            .collect();
        if files.is_empty() {
            return None;
        }
        let packages: HashSet<String> = manifests
            .iter()
            .filter_map(|(path, _)| path.parent().map(key))
            .collect();
        let mut crates: HashMap<String, Vec<String>> = HashMap::new();
        for (path, name) in manifests {
            let Some(name) = name else {
                continue;
            };
            // Other crates link a library; a binary's tree is its own.
            let root = ["lib.rs", "main.rs"].into_iter().find_map(|entry| {
                let root = key(&path.parent()?.join("src").join(entry));
                files.contains_key(&root).then_some(root)
            });
            if let Some(root) = root {
                crates.entry(crate_key(name)).or_default().push(root);
            }
        }
        let crates: HashMap<String, String> = crates
            .into_iter()
            .filter_map(|(name, mut roots)| {
                (roots.len() == 1).then(|| (name, roots.swap_remove(0)))
            })
            .collect();

        let mut uses: HashMap<String, Vec<ScopedUse>> = HashMap::new();
        let mut inline: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut definitions: HashMap<(String, String), Vec<&'a ExtractedNode>> = HashMap::new();
        for (path, extraction) in &files {
            // Definitions are scoped under the file's own id.
            let file_id = extraction
                .nodes
                .iter()
                .find(|node| node.node_type == "file")
                .map(|node| node.id.as_str());
            for node in &extraction.nodes {
                if !matches!(node.node_type.as_str(), "function" | "class" | "test") {
                    continue;
                }
                let Some(name) = file_id.and_then(|file_id| path_name(file_id, &node.id)) else {
                    continue;
                };
                definitions
                    .entry((path.clone(), make_target_id(&name)))
                    .or_default()
                    .push(node);
            }

            let leaves: Vec<((String, Vec<String>), u32)> = extraction
                .edges
                .iter()
                .filter(|edge| edge.relation == "imports")
                .filter_map(|edge| Some((use_target(&edge.target)?, edge.source_line.unwrap_or(1))))
                .collect();
            // The scopes matter where a `use` is followed or a path starts
            // with `super::`; a file with neither needs no second parse.
            let qualified = extraction.edges.iter().any(|edge| {
                edge.relation == "calls"
                    && edge.confidence == "INFERRED"
                    && edge.target.contains("::")
            });
            if leaves.is_empty() && !qualified {
                continue;
            }
            let scopes = scopes_for(&extraction.file_path);
            let names: Vec<ScopedUse> = leaves
                .into_iter()
                .map(|((name, path), line)| {
                    // A line the tree has no `use` on: the leaf still serves
                    // its own file.
                    let (scope, public) = scopes
                        .uses
                        .get(&line)
                        .copied()
                        .unwrap_or((WHOLE_FILE, false));
                    ScopedUse {
                        name,
                        path,
                        line,
                        scope,
                        public,
                    }
                })
                .collect();
            if !names.is_empty() {
                uses.insert(path.clone(), names);
            }
            if !scopes.inline.is_empty() {
                inline.insert(path.clone(), scopes.inline);
            }
        }
        Some(Self {
            files,
            packages,
            crates,
            uses,
            inline,
            definitions,
        })
    }

    /// Everything a path names where it is written, following `use`
    /// re-exports.
    fn targets(&self, site: &Site, path: &[String]) -> Vec<Target<'a>> {
        self.targets_within(site, path, 0, &mut HashSet::new())
    }

    fn targets_within(
        &self,
        site: &Site,
        path: &[String],
        hops: usize,
        seen: &mut HashSet<(String, Vec<String>)>,
    ) -> Vec<Target<'a>> {
        if hops > MAX_REEXPORT_HOPS || !seen.insert((site.file.clone(), path.to_vec())) {
            return Vec::new();
        }
        let Some((file, rest)) = self.module_of(site, path) else {
            return Vec::new();
        };
        let Some((first, tail)) = rest.split_first() else {
            // The path names the module itself.
            return self
                .files
                .get(&file)
                .map(|module| vec![Target::Module(module)])
                .unwrap_or_default();
        };
        let mut found: Vec<Target<'a>> = self
            .definitions
            .get(&(file.clone(), rest.join("::")))
            .into_iter()
            .flatten()
            .map(|node| Target::Item(node))
            .collect();
        // Or the name only reached this module through a `use`: the item
        // lives at the end of the path that `use` names.
        for used in self.visible_uses(&file, site) {
            let followed = match used.name.as_str() {
                "*" => [used.path.as_slice(), std::slice::from_ref(first)].concat(),
                name if name == first.as_str() => used.path.clone(),
                _ => continue,
            };
            let followed = [followed.as_slice(), tail].concat();
            // The followed path is written where that `use` is.
            let site = Site {
                file: file.clone(),
                line: used.line,
            };
            found.extend(self.targets_within(&site, &followed, hops + 1, seen));
        }
        found
    }

    /// The `use` leaves of module `file` a path written at `site` can go
    /// through. Inside their own file that is a matter of scope — a `use`
    /// written in a function or an inline module serves only that scope.
    /// Across files only module-level `use`s count, scoped the way Rust
    /// scopes them: a child module sees what its parents imported privately —
    /// which is what `use super::*` relies on — and a re-export (`pub use`,
    /// `pub(crate) use`) reaches wherever its visibility says.
    fn visible_uses(&self, file: &str, site: &Site) -> impl Iterator<Item = &ScopedUse> {
        // Copied out of `site`, so the iterator borrows nothing but `self`.
        let (same_file, line) = (file == site.file, site.line);
        let beneath = !same_file && self.within(&site.file, file);
        self.uses
            .get(file)
            .into_iter()
            .flatten()
            .filter(move |used| {
                if same_file {
                    used.scope.0 <= line && line <= used.scope.1
                } else {
                    used.scope == WHOLE_FILE && (used.public || beneath)
                }
            })
    }

    /// Whether `file` is module `ancestor` itself or one of its descendants.
    fn within(&self, file: &str, ancestor: &str) -> bool {
        let mut current = file.to_string();
        while current != ancestor {
            current = match self.parent_module(&current) {
                Some(parent) => parent,
                None => return false,
            };
        }
        true
    }

    /// The file a path written at `site` lands in, and what it still names
    /// there.
    fn module_of<'p>(&self, site: &Site, path: &'p [String]) -> Option<(String, &'p [String])> {
        let (mut file, mut rest) = self.root(site, path)?;
        while let Some((name, tail)) = rest.split_first() {
            let dir = module_location(&file).1;
            let Some(submodule) = self.submodule(&dir, name) else {
                break;
            };
            // `mod names; pub use names::names;`: the module and the item
            // re-exported beside it share a name but not a namespace, and a
            // path that stops here names the item.
            if tail.is_empty() && self.declares(&file, name, site) {
                break;
            }
            file = submodule;
            rest = tail;
        }
        Some((file, rest))
    }

    /// Whether module `file` defines or re-exports `name`, as seen from
    /// `site`.
    fn declares(&self, file: &str, name: &str, site: &Site) -> bool {
        self.definitions
            .contains_key(&(file.to_string(), make_target_id(name)))
            || self.visible_uses(file, site).any(|used| used.name == name)
    }

    /// Where a path written at `site` starts: the crate root for `crate::`
    /// and crate names, the module itself for `self::`, the parent for
    /// `super::`.
    fn root<'p>(&self, site: &Site, path: &'p [String]) -> Option<(String, &'p [String])> {
        let (first, rest) = path.split_first()?;
        match first.as_str() {
            "crate" => Some((self.crate_root(&site.file)?, rest)),
            "self" => Some((site.file.clone(), rest)),
            "super" => {
                // Each `super` climbs one module. Inside an inline module
                // (`mod tests { … }`) the first ones climb out of it into the
                // file's own scope — where the file's definitions and `use`s
                // are — and only then up the file's modules.
                let mut file = site.file.clone();
                let mut inline = self.inline_depth(&site.file, site.line);
                let mut rest = path;
                while rest.first().is_some_and(|segment| segment == "super") {
                    if let Some(outer) = inline.checked_sub(1) {
                        inline = outer;
                    } else {
                        file = self.parent_module(&file)?;
                    }
                    rest = &rest[1..];
                }
                Some((file, rest))
            }
            // By Rust's uniform paths a bare first segment is a crate — or a
            // submodule, an item, or a name a `use` brought into the current
            // module. The walk and the re-export pass decide between those.
            name => match self.crates.get(name) {
                Some(root) => Some((root.clone(), rest)),
                None => Some((site.file.clone(), path)),
            },
        }
    }

    /// How many inline modules the line is written in.
    fn inline_depth(&self, file: &str, line: u32) -> u32 {
        self.inline
            .get(file)
            .into_iter()
            .flatten()
            .filter(|(first, last)| *first <= line && line <= *last)
            .count() as u32
    }

    /// The file declaring module `name` under `dir`: `dir/name.rs` or
    /// `dir/name/mod.rs`. Rust forbids both; neither is a miss.
    fn submodule(&self, dir: &str, name: &str) -> Option<String> {
        let beside = join(dir, &format!("{name}.rs"));
        let inline = join(dir, &format!("{name}/mod.rs"));
        match (
            self.files.contains_key(&beside),
            self.files.contains_key(&inline),
        ) {
            (true, false) => Some(beside),
            (false, true) => Some(inline),
            _ => None,
        }
    }

    /// The module whose children live in the directory around `file`: `a/b.rs`
    /// and `a/b/mod.rs` both sit in module `a`. A crate root has none.
    fn parent_module(&self, file: &str) -> Option<String> {
        let root = self.crate_root(file)?;
        if root == file {
            return None;
        }
        // The directory the parent module owns ...
        let children = module_location(file).1;
        let owned = parent_dir(&children)?;
        // ... is the crate root's own whenever the file sits directly under a
        // crate's source directory, whatever that root is named.
        if module_location(&root).1 == owned {
            return Some(root);
        }
        // Else the parent module is the file beside that directory (`a/b.rs`
        // for `a/b/mod.rs` and `a/b/c.rs`) or the directory's `mod.rs`.
        let beside = join(parent_dir(owned)?, &format!("{}.rs", file_name(owned)));
        let inline = join(owned, "mod.rs");
        match (
            self.files.contains_key(&beside),
            self.files.contains_key(&inline),
        ) {
            (true, false) => Some(beside),
            (false, true) => Some(inline),
            _ => None,
        }
    }

    /// The root file of the crate `file` belongs to.
    fn crate_root(&self, file: &str) -> Option<String> {
        self.manifested_root(file)
            .or_else(|| self.nearest_root(file))
    }

    /// The crate root the way Cargo lays packages out.
    fn manifested_root(&self, file: &str) -> Option<String> {
        let parent = parent_dir(file)?;
        // `build.rs` beside a manifest, and a `lib.rs` or `main.rs` beside
        // one, are each a crate of their own.
        if self.packages.contains(parent)
            && matches!(file_name(file), "build.rs" | "lib.rs" | "main.rs")
        {
            return Some(file.to_string());
        }
        // Walk up to the crate's source directory, keeping the path below it.
        let mut below: Vec<&str> = Vec::new();
        let mut dir = parent;
        while !self.is_source_dir(dir) {
            below.push(file_name(dir));
            dir = parent_dir(dir)?;
        }
        match (file_name(dir), below.as_slice()) {
            // Everything under `src/` belongs to the library, or to the
            // binary of a package without one — a file directly in `src/`
            // is a module of that crate, not a crate of its own.
            ("src", _) => ["lib.rs", "main.rs"]
                .into_iter()
                .map(|entry| join(dir, entry))
                .find(|root| self.files.contains_key(root)),
            // Every other file directly in a source directory is its own
            // crate: an integration test, a bench, an example, a binary.
            (_, []) => Some(file.to_string()),
            // Below one of those, the crate root is the module on top.
            (_, [top, ..]) => self.submodule(dir, top),
        }
    }

    /// A package's `src`, `tests`, `benches` and `examples` directories, and
    /// its `src/bin`.
    fn is_source_dir(&self, dir: &str) -> bool {
        let under_package =
            |dir: &str| parent_dir(dir).is_some_and(|parent| self.packages.contains(parent));
        match file_name(dir) {
            "bin" => {
                parent_dir(dir).is_some_and(|src| file_name(src) == "src" && under_package(src))
            }
            "src" | "tests" | "benches" | "examples" => under_package(dir),
            _ => false,
        }
    }

    /// Where a file with no manifest to go by takes its crate root: itself
    /// for a `main.rs`, else the nearest `lib.rs` above it, or the nearest
    /// `main.rs`.
    fn nearest_root(&self, file: &str) -> Option<String> {
        if file_name(file) == "main.rs" {
            return Some(file.to_string());
        }
        let mut dir = parent_dir(file).unwrap_or_default().to_string();
        loop {
            for entry in ["lib.rs", "main.rs"] {
                let candidate = join(&dir, entry);
                if self.files.contains_key(&candidate) {
                    return Some(candidate);
                }
            }
            dir = parent_dir(&dir)?.to_string();
        }
    }

    /// The file a path written at `site` lands in, whatever it names there.
    fn landing(&self, site: &Site, path: &[String]) -> Option<&'a Extraction> {
        let (file, _) = self.module_of(site, path)?;
        self.files.get(&file).copied()
    }

    /// Whether a path written at `site` walks from its own module into a
    /// submodule that module declares.
    fn leaves_module(&self, site: &Site, path: &[String]) -> bool {
        self.module_of(site, path)
            .is_some_and(|(_, rest)| rest.len() < path.len())
    }
}

/// How many edges one run bound.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub calls: usize,
    pub imports: usize,
}

/// Bind the Rust paths the generic resolver left open.
pub fn run(results: &mut [Extraction]) -> Stats {
    let manifests: Vec<_> = results
        .iter()
        .filter(|ext| {
            ext.file_path
                .file_name()
                .is_some_and(|name| name == "Cargo.toml")
        })
        .map(|ext| {
            (
                ext.file_path.clone(),
                crate::manifest::read_crate_name(&ext.file_path),
            )
        })
        .collect();
    let config = crate::langs::rust::config();
    let mut parser = Parser::new();
    let grammar = config.compiled_in && parser.set_language(&(config.language_fn)()).is_ok();
    resolve(results, &manifests, |path| {
        read_scopes(path, grammar.then_some(&mut parser))
    })
}

pub(crate) fn resolve(
    results: &mut [Extraction],
    manifests: &[(std::path::PathBuf, Option<String>)],
    scopes_for: impl FnMut(&Path) -> FileScopes,
) -> Stats {
    let mut stats = Stats::default();
    let Some(modules) = RustModules::build(results, manifests, scopes_for) else {
        return stats;
    };
    // Decisions are collected against the index, then applied to the edges.
    let mut bound: Vec<(usize, usize, String)> = Vec::new();
    let mut collapsed: Vec<(usize, usize, String)> = Vec::new();
    for (file, extraction) in results.iter().enumerate() {
        if extraction.language != "Rust" {
            continue;
        }
        let from = key(&extraction.file_path);
        for (index, edge) in extraction.edges.iter().enumerate() {
            // Where the path is written decides what `super::` means and
            // which `use` leaves are in scope around it.
            let site = Site {
                file: from.clone(),
                line: edge.source_line.unwrap_or(1),
            };
            if edge.relation == "calls" && edge.confidence == "INFERRED" {
                let path = segments(&edge.target);
                if path.len() < 2 {
                    continue;
                }
                // A module is never what a call invokes.
                let mut items: Vec<&ExtractedNode> = modules
                    .targets(&site, &path)
                    .into_iter()
                    .filter_map(|target| match target {
                        Target::Item(node) => Some(node),
                        Target::Module(_) => None,
                    })
                    .collect();
                let mut ids = HashSet::new();
                items.retain(|node| ids.insert(&node.id));
                if let [only] = items.as_slice() {
                    bound.push((file, index, only.id.clone()));
                    stats.calls += 1;
                }
            } else if edge.relation == "imports" && edge.confidence == "EXTRACTED" {
                let path = segments(
                    edge.target
                        .split_once(" as ")
                        .map_or(edge.target.as_str(), |(leaf, _)| leaf),
                );
                if path.len() < 2 {
                    continue;
                }
                let mut owners: Vec<&Extraction> = Vec::new();
                for target in modules.targets(&site, &path) {
                    let owner = match target {
                        Target::Module(module) => Some(module),
                        Target::Item(node) => modules.files.get(&key(&node.source_file)).copied(),
                    };
                    if let Some(owner) = owner {
                        if !owners.iter().any(|seen| seen.file_path == owner.file_path) {
                            owners.push(owner);
                        }
                    }
                }
                // An item extraction has no node for (a macro, a const) still
                // sits in the module the path lands in — but only a path that
                // is known to name a module lands anywhere: an unknown crate
                // must not fall back to the importing file itself.
                let rooted = matches!(path[0].as_str(), "crate" | "self" | "super")
                    || modules.crates.contains_key(&path[0])
                    || modules.leaves_module(&site, &path);
                let owner = match owners.as_slice() {
                    [only] => Some(*only),
                    _ if rooted => modules.landing(&site, &path),
                    _ => None,
                };
                // Importing from its own file is not a dependency.
                let owner = owner.filter(|owner| owner.file_path != extraction.file_path);
                match owner
                    .and_then(|owner| owner.nodes.iter().find(|node| node.node_type == "file"))
                {
                    Some(file_node) => {
                        bound.push((file, index, file_node.id.clone()));
                        stats.imports += 1;
                    }
                    // Nothing in the corpus says where this lives: the edge
                    // keeps the shape it always had, named after the crate.
                    None => collapsed.push((file, index, path[0].clone())),
                }
            }
        }
    }
    for (file, index, target) in bound {
        let edge = &mut results[file].edges[index];
        edge.target = target;
        edge.confidence = "RESOLVED".to_string();
        edge.confidence_score = Some(0.85);
    }
    for (file, index, target) in collapsed {
        results[file].edges[index].target = target;
    }
    // One `use` statement is one import edge, as it was before its leaves
    // were kept apart.
    for extraction in results.iter_mut().filter(|e| e.language == "Rust") {
        let mut seen = HashSet::new();
        extraction.edges.retain(|edge| {
            edge.relation != "imports" || seen.insert((edge.target.clone(), edge.source_line))
        });
    }
    stats
}

/// Where a file's `use` declarations are written, and its inline modules —
/// the one thing about scope the flattened extraction does not record.
#[derive(Default, Clone)]
pub(crate) struct FileScopes {
    /// By the line a `use` starts on: the lines of the scope around it, and
    /// whether it re-exports.
    uses: HashMap<u32, ((u32, u32), bool)>,
    /// First and last line of each inline module (`mod tests { … }`).
    inline: Vec<(u32, u32)>,
}

/// Parse a file for its scopes. Without a tree — no grammar, an unreadable
/// file — nothing is recorded: every `use` then counts as a private one at
/// module level, which serves its own file and nothing else.
fn read_scopes(file: &Path, parser: Option<&mut Parser>) -> FileScopes {
    let (Some(source), Some(parser)) = (std::fs::read(file).ok(), parser) else {
        return FileScopes::default();
    };
    let Some(tree) = parser.parse(&source, None) else {
        return FileScopes::default();
    };
    collect(tree.root_node())
}

pub(crate) fn collect(root: Node<'_>) -> FileScopes {
    let mut scopes = FileScopes::default();
    scope_of(root, WHOLE_FILE, &mut scopes);
    scopes
}

/// Record each `use` with the scope around it, and each inline module with
/// its lines. A `use` is only ever written directly inside a scope.
fn scope_of(node: Node, scope: (u32, u32), scopes: &mut FileScopes) {
    let first = node.start_position().row as u32 + 1;
    let last = node.end_position().row as u32 + 1;
    let inner = match node.kind() {
        "use_declaration" => {
            // A re-export in any of its forms — `pub use`, `pub(crate) use`,
            // `pub(super) use` — is what other modules can reach. A
            // visibility modifier is always the first child.
            let public = node
                .child(0)
                .is_some_and(|child| child.kind() == "visibility_modifier");
            scopes.uses.insert(first, (scope, public));
            return;
        }
        "mod_item" if node.child_by_field_name("body").is_some() => {
            scopes.inline.push((first, last));
            Some((first, last))
        }
        // A `use` inside one of these serves its body alone.
        "function_item" | "function_signature_item" | "closure_expression" => Some((first, last)),
        _ => None,
    };
    let inner = inner.unwrap_or(scope);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        scope_of(child, inner, scopes);
    }
}

/// The name a `use` leaf binds and the path it binds it to, in the spelling
/// call targets use. `use a::b as c` binds `c`, `use a::b::*` binds a glob,
/// and `use a::b` binds `b`.
fn use_target(target: &str) -> Option<(String, Vec<String>)> {
    let (leaf, alias) = target.split_once(" as ").unwrap_or((target, ""));
    let glob = leaf.ends_with("::*");
    let path = segments(leaf);
    if path.is_empty() {
        return None;
    }
    let name = match (alias, glob) {
        (alias, false) if !alias.is_empty() => make_target_id(alias),
        (_, true) => "*".to_string(),
        (_, false) => path.last()?.clone(),
    };
    Some((name, path))
}

/// The segments of a path, in the normalized spelling targets use.
fn segments(path: &str) -> Vec<String> {
    make_target_id(path)
        .split("::")
        .filter(|segment| !segment.is_empty() && *segment != "*")
        .map(str::to_string)
        .collect()
}

/// The name a Rust path spells a definition with, read from its id: `<file>::f`
/// is `f`, and an impl or trait method — scoped by the walker as
/// `<file>_Type::f` — is `Type::f`.
fn path_name(file_id: &str, id: &str) -> Option<String> {
    let mut segments = id
        .strip_prefix(file_id)?
        .split("::")
        .filter(|segment| !segment.is_empty());
    let scope = segments.next()?;
    match segments.next() {
        None => Some(scope.to_string()),
        // Only the walker's one flattened scope is a path. Deeper ones are
        // items nested in a function body, which no module path reaches.
        Some(name) if segments.next().is_none() => {
            Some(format!("{}::{name}", scope.strip_prefix('_')?))
        }
        Some(_) => None,
    }
}

/// A crate name as paths spell it: `astria-core` is `astria_core`.
fn crate_key(name: &str) -> String {
    make_target_id(&name.replace('-', "_"))
}

/// A path in the spelling targets use: forward slashes.
fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `dir/name`, without a leading slash at the corpus root.
fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent_dir(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once('/').map_or("", |(parent, _)| parent))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// The directory a module's children live in: `a/b.rs` and `a/b/mod.rs`
/// both own `a/b/`. A crate root — `lib.rs`, `main.rs`, `build.rs`, a
/// `mod.rs` — keeps its own.
fn module_location(file: &str) -> (String, String) {
    let dir = parent_dir(file).unwrap_or_default();
    let dir = match file_name(file) {
        "lib.rs" | "main.rs" | "mod.rs" | "build.rs" => dir.to_string(),
        name => join(dir, name.strip_suffix(".rs").unwrap_or(name)),
    };
    (file.to_string(), dir)
}
