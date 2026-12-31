// walkers: tree-sitter AST extraction — structural pass (imports, classes,
// functions), inline call-graph pass, rationale comments, and the
// single-file driver that ties them together.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use tree_sitter::{Node, Parser};

use crate::builtins::is_language_builtin;
use crate::langs::javascript::{javascript_name, walk_javascript_function};
use crate::langs::php::php_route_name;
use crate::langs::python::python_overload_has_implementation;
use crate::langs::rust::{is_rust_test_function, rust_doc_comment, rust_is_pub, rust_module_doc};
use crate::langs::LanguageConfig;
use crate::naming::{file_stem, make_module_target_id, make_node_id, make_target_id};
use crate::schema::{ExtractedEdge, ExtractedNode, Extraction, ExtractionStatus};
use astria_core::AstriaError;

// ---------------------------------------------------------------------------
// AST text helpers
// ---------------------------------------------------------------------------

/// Extract UTF-8 text from a source byte slice for the given node.
pub(crate) fn node_text<'a>(node: &Node, source: &'a [u8]) -> &'a str {
    let range = node.byte_range();
    std::str::from_utf8(&source[range]).unwrap_or("")
}

/// Get the text of the first child of a node. Returns None if no children.
pub(crate) fn first_child_text<'a>(node: &Node<'a>, source: &'a [u8]) -> Option<&'a str> {
    let mut cursor = node.walk();
    let child = node.children(&mut cursor).next()?;
    Some(node_text(&child, source))
}

/// Get the second child of a tree-sitter node.
/// The nth (1-based) named child: positional naming for grammars without
/// named fields (HCL blocks name themselves from their label string, which
/// is the 2nd named child).
fn nth_named_child<'a>(node: &Node<'a>, n: usize) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    let named: Vec<_> = node
        .children(&mut cursor)
        .filter(|c| c.is_named())
        .collect();
    named.get(n.saturating_sub(1)).copied()
}

pub(crate) fn second_child<'a>(node: &Node<'a>) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    let child = node.children(&mut cursor).nth(1);
    drop(cursor);
    child
}

/// Find the body node using body_field first, then falling back to child types.
#[allow(clippy::manual_find)]
pub(crate) fn find_body<'a>(node: &Node<'a>, cfg: &LanguageConfig) -> Option<Node<'a>> {
    if let Some(field) = cfg.body_field {
        if let Some(body) = node.child_by_field_name(field) {
            return Some(body);
        }
    }
    // Fallback: look for a child whose kind is in body_fallback_types
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if cfg.body_fallback_types.contains(&child.kind()) {
            return Some(child);
        }
    }
    None
}

/// Signature line(s): source text from the item start to the start of its
/// body, whitespace-collapsed and capped. Lets agents see WHAT a symbol is
/// without opening the file.
pub(crate) fn node_signature(node: &Node, source: &[u8], cfg: &LanguageConfig) -> Option<String> {
    let body_start = find_body(node, cfg)
        .map(|b| b.byte_range().start)
        .unwrap_or_else(|| node.byte_range().end);
    let start = node.byte_range().start;
    if body_start <= start {
        return None;
    }
    let raw = std::str::from_utf8(&source[start..body_start.min(source.len())]).unwrap_or("");
    let mut sig = String::new();
    let raw = astria_core::security::redact_secrets(raw);
    for word in raw.split_whitespace() {
        sig.push_str(word);
        sig.push(' ');
        if sig.len() > 200 {
            break;
        }
    }
    let sig = sig.trim_end().to_string();
    if sig.is_empty() {
        None
    } else {
        Some(sig)
    }
}

/// Extract the docstring: the first string/expression in the body.
pub(crate) fn extract_docstring(
    node: &Node,
    source: &[u8],
    cfg: &LanguageConfig,
) -> Option<String> {
    let body = find_body(node, cfg)?;
    let mut cursor = body.walk();
    if let Some(child) = body.children(&mut cursor).next() {
        let kind = child.kind();
        if kind == "string" || kind == "string_literal" || kind == "expression_statement" {
            let text = node_text(&child, source);
            // Strip quotes
            let cleaned = text
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_start_matches("\"\"\"")
                .trim_end_matches("\"\"\"")
                .trim_start_matches("'''")
                .trim_end_matches("'''")
                .trim();
            if !cleaned.is_empty() {
                return Some(astria_core::security::sanitize_docstring(cleaned));
            }
        }
    }
    None
}

/// An item's docstring in the language's own convention: Rust documents
/// above the item (`///`), the others document inside the body.
pub(crate) fn item_docstring(state: &ExtractionState, node: &Node) -> Option<String> {
    if state.cfg.name == "Rust" {
        rust_doc_comment(node, state.source)
    } else {
        extract_docstring(node, state.source, state.cfg)
    }
}

/// Whitespace-collapsed declaration text of a const/static item, capped
/// like `node_signature`. There is no body to cut at — the initializer IS
/// the answer content ("pub const MODEL: ... = JinaEmbeddingsV2BaseCode;")
/// for value questions no function node can carry.
pub(crate) fn const_signature(node: &Node, source: &[u8]) -> Option<String> {
    let raw = node_text(node, source);
    let mut sig = String::new();
    let raw = astria_core::security::redact_secrets(raw);
    for word in raw.split_whitespace() {
        if sig.len() + word.len() + 1 > 200 {
            break;
        }
        if !sig.is_empty() {
            sig.push(' ');
        }
        sig.push_str(word);
    }
    let sig = sig.trim_end().to_string();
    (!sig.is_empty()).then_some(sig)
}

pub(crate) struct ExtractionState<'a> {
    pub cfg: &'a LanguageConfig,
    pub source: &'a [u8],
    pub file_id: String,
    pub file_path: PathBuf,
    pub nodes: Vec<ExtractedNode>,
    review_spans: Option<&'a mut HashMap<String, crate::review::Span>>,
    pub edges: Vec<ExtractedEdge>,
    pub current_class_id: Option<String>,
    /// Display label of the enclosing class, for scope-qualified closure
    /// labels (`PriceCalc::{closure#1}()`) that stay unique corpus-wide so
    /// the build's fuzzy label-dedup cannot merge two different closures.
    pub current_class_label: Option<String>,
    /// Identifier-shaped string literals already indexed for this file,
    /// keyed by lowercased literal (one reference node per distinct literal
    /// per file; the node itself is global across files).
    pub string_refs_seen: HashSet<String>,
    /// Anonymous-closure ordinals per scope (class id or file id). Ordinals
    /// are stable under line edits — only reordering or inserting a closure
    /// earlier in the same scope shifts later ones.
    pub closure_counts: HashMap<String, usize>,
    /// Lexical function/class nesting, independent of receiver class context.
    pub lexical_scopes: Vec<String>,
    /// Names bound by the parameters of each function whose body is being
    /// walked, innermost last. A bare call to one of them is a call through
    /// a runtime value and is never bound to a definition of that name.
    pub local_bindings: Vec<HashSet<String>>,
}

fn is_javascript(cfg: &LanguageConfig) -> bool {
    matches!(cfg.name, "JavaScript" | "TypeScript")
}

/// Maximum reference nodes extracted from one file — bounds the graph cost
/// of string-literal indexing.
const MAX_STRING_REFS_PER_FILE: usize = 40;

/// True when a string literal is identifier-shaped enough to index as a
/// reference: env-var style (`PLANE_URL`, `NODE_ENV`), snake_case keys
/// (`needs_human`), and dotted/kebab/slash chains (`cli.command`,
/// `harness/hr-101-fix-redis-leak`). Plain words ("retry", "error") are
/// deliberately excluded — they are prose/UI text far more often than
/// shared references, and would drown the graph in noise.
fn is_reference_literal(s: &str) -> bool {
    if s.is_empty() || s.len() < 3 || s.len() > 64 {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        && s.contains('_')
    {
        return true;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut separators = 0;
    for &b in bytes {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {}
            b'_' | b'.' | b'-' | b'/' => separators += 1,
            _ => return false,
        }
    }
    separators >= 1
}

/// Strip a string literal's raw source text down to its content: remove
/// surrounding quotes/backticks and language prefixes (`r#"..."`, `b".."`).
pub(crate) fn unquote_literal(raw: &str) -> &str {
    let t = raw.trim();
    let body = if t.len() > 2 && t.as_bytes()[0].is_ascii_alphabetic() {
        &t[1..]
    } else {
        t
    };
    let bytes = body.as_bytes();
    let quoted = bytes.len() >= 2
        && matches!(
            (bytes.first().copied(), bytes.last().copied()),
            (Some(b'"'), Some(b'"')) | (Some(b'\''), Some(b'\'')) | (Some(b'`'), Some(b'`'))
        );
    if quoted {
        &body[1..body.len() - 1]
    } else {
        body
    }
}

/// Collect an identifier-shaped string literal as a global reference node
/// (`str::<literal>` id) plus a `references` edge from this file's node.
fn collect_string_refs(state: &mut ExtractionState<'_>, node: &Node<'_>) {
    if state.string_refs_seen.len() >= MAX_STRING_REFS_PER_FILE {
        return;
    }
    let literal = unquote_literal(node_text(node, state.source));
    // Credential literals must not survive in reference IDs or edge targets,
    // even when their displayed labels would be redacted later.
    if !is_reference_literal(literal) || astria_core::security::redact_secrets(literal) != literal {
        return;
    }
    if !state.string_refs_seen.insert(literal.to_lowercase()) {
        return;
    }
    let line = node.start_position().row as u32 + 1;
    let ref_id = make_node_id(&["str", literal.to_lowercase().as_str()]);
    state.nodes.push(ExtractedNode {
        id: ref_id.clone(),
        label: literal.to_string(),
        source_file: state.file_path.clone(),
        source_line: Some(line),
        docstring: None,
        signature: None,
        node_type: "reference".to_string(),
    });
    state.edges.push(ExtractedEdge {
        source: state.file_id.clone(),
        target: ref_id,
        relation: "references".to_string(),
        confidence: "EXTRACTED".to_string(),
        confidence_score: Some(1.0),
        source_file: state.file_path.clone(),
        source_line: Some(line),
    });
}

// ---------------------------------------------------------------------------
// Anonymous closures (PHP): synthesized names and attribution boundaries
// ---------------------------------------------------------------------------

/// Synthesized name for an anonymous closure node: route label when PHP
/// routing detection matches, else a stable per-scope ordinal. The ordinal
/// label carries its scope (`PriceCalc::{closure#1}()`, or
/// `<file-stem>::{closure#1}()` at file scope) so two closures never share a
/// label — the build's fuzzy dedup merges same-label nodes and would
/// otherwise misattribute one closure's call edges onto the other.
pub(crate) fn synthesize_closure_name(state: &mut ExtractionState<'_>, node: &Node<'_>) -> String {
    if state.cfg.name == "PHP" {
        if let Some(route) = php_route_name(node, state.source) {
            return route;
        }
    }
    // ponytail: class-scope labels use the bare class label, so two
    // same-named classes can still collide; qualify by class id if that
    // shows up in practice.
    let (scope_key, scope_display) = match (&state.current_class_id, &state.current_class_label) {
        (Some(id), Some(label)) => (id.clone(), label.clone()),
        (Some(id), None) => (id.clone(), id.clone()),
        (None, _) => (state.file_id.clone(), state.file_id.clone()),
    };
    let count = state.closure_counts.entry(scope_key).or_insert(0);
    *count += 1;
    format!("{}::{{closure#{}}}", scope_display, count)
}

// Names here follow the installed grammar fields, never whole declaration text.
fn coverage_declaration<'a>(node: &Node<'a>, language: &str) -> Option<(Node<'a>, &'static str)> {
    let (field, child, node_type) = match (language, node.kind()) {
        ("Kotlin", "type_alias") => (Some("type"), "", "type"),
        ("C#", "delegate_declaration") => (Some("name"), "", "type"),
        ("Dart", "type_alias") => (None, "type_identifier", "type"),
        ("Swift", "macro_declaration") => (None, "simple_identifier", "macro"),
        _ => return None,
    };
    let name = if let Some(field) = field {
        node.child_by_field_name(field)?
    } else {
        let mut cursor = node.walk();
        let mut names = node
            .named_children(&mut cursor)
            .filter(|n| n.kind() == child);
        let name = names.next()?;
        if names.next().is_some() {
            return None;
        }
        name
    };
    (!node.has_error() && !name.is_missing()).then_some((name, node_type))
}

fn coverage_type_reference(state: &mut ExtractionState, node: &Node) {
    let name = match (state.cfg.name, node.kind()) {
        ("Kotlin", "user_type") => {
            let mut cursor = node.walk();
            let mut names = node
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "identifier");
            let Some(name) = names.next() else { return };
            // Qualified names require import/namespace evidence; never shorten them.
            if names.next().is_some() {
                return;
            }
            node_text(&name, state.source)
        }
        ("Dart", "type_identifier") if node.parent().is_some_and(|p| p.kind() == "type") => {
            node_text(node, state.source)
        }
        ("C#", "identifier")
            if node.parent().is_some_and(|p| {
                p.child_by_field_name("type").is_some_and(|n| n == *node)
                    || p.child_by_field_name("returns").is_some_and(|n| n == *node)
                    || p.kind() == "type_argument_list"
            }) =>
        {
            node_text(node, state.source)
        }
        _ => return,
    };
    if name.is_empty() || node.has_error() {
        return;
    }
    state.edges.push(ExtractedEdge {
        source: state
            .lexical_scopes
            .last()
            .unwrap_or(&state.file_id)
            .clone(),
        target: format!("type::{name}"),
        relation: "uses".to_string(),
        confidence: "INFERRED".to_string(),
        confidence_score: Some(0.7),
        source_file: state.file_path.clone(),
        source_line: Some(node.start_position().row as u32 + 1),
    });
}

fn swift_macro_call(state: &mut ExtractionState, caller: &str, node: &Node) {
    let mut cursor = node.walk();
    let mut names = node
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "simple_identifier");
    let Some(name) = names.next() else { return };
    if names.next().is_some() || node.has_error() {
        return;
    }
    let target = format!("macro::{}", node_text(&name, state.source));
    let line = Some(node.start_position().row as u32 + 1);
    if state
        .edges
        .iter()
        .any(|edge| edge.target == target && edge.source_line == line && edge.source == caller)
    {
        return;
    }
    state.edges.push(ExtractedEdge {
        source: caller.to_string(),
        target,
        relation: "calls".to_string(),
        confidence: "INFERRED".to_string(),
        confidence_score: Some(0.7),
        source_file: state.file_path.clone(),
        source_line: line,
    });
}

/// Rust expression macros whose token trees hold ordinary expressions: the
/// grammar keeps macro contents as raw tokens, so a call written inside
/// `println!("{}", helper())` or `vec![helper()]` is invisible to the
/// generic walker. The token tree is re-parsed as an expression to recover
/// those calls. `macro_rules!` bodies and custom DSL macros stay untouched
/// (anything not on this allowlist is skipped).
#[cfg(feature = "lang-rust")]
const RUST_EXPRESSION_MACROS: &[&str] = &[
    "println",
    "eprintln",
    "print",
    "eprint",
    "write",
    "writeln",
    "format",
    "format_args",
    "vec",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "matches",
    "dbg",
    "panic",
    "todo",
    "unimplemented",
    "unreachable",
];

#[cfg(feature = "lang-rust")]
fn rust_macro_token_calls(state: &mut ExtractionState, caller: &str, node: &Node) {
    let Some(name_node) = node.child_by_field_name("macro") else {
        return;
    };
    let macro_name = node_text(&name_node, state.source);
    if !RUST_EXPRESSION_MACROS.contains(&macro_name) {
        return;
    }
    let Some(tokens) = node
        .children(&mut node.walk())
        .find(|c| c.kind() == "token_tree")
    else {
        return;
    };
    let text = node_text(&tokens, state.source);
    // Strip only the outermost delimiter so nested trees keep theirs.
    let Some(inner) = text
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .or_else(|| text.strip_prefix('[').and_then(|t| t.strip_suffix(']')))
        .or_else(|| text.strip_prefix('{').and_then(|t| t.strip_suffix('}')))
    else {
        return;
    };
    thread_local! {
        static MACRO_PARSER: std::cell::RefCell<tree_sitter::Parser> =
            std::cell::RefCell::new({
                let mut parser = Parser::new();
                parser
                    .set_language(&tree_sitter_rust::LANGUAGE.into())
                    .expect("rust grammar registers");
                parser
            });
    }
    let Some(tree) = MACRO_PARSER.with_borrow_mut(|parser| parser.parse(inner, None)) else {
        return;
    };
    let first_line = tokens.start_position().row as u32 + 1;
    // Walk the re-parsed snippet independently: its nodes are not tied to
    // the file's source buffer, so the generic walker cannot see them.
    let mut seen = HashSet::new();
    let mut stack = vec![tree.root_node()];
    while let Some(current) = stack.pop() {
        if current.kind() == "call_expression" {
            if let Some(name) = extract_callee_name(&current, inner.as_bytes()) {
                if !is_language_builtin(&name, state.cfg.name) {
                    let callee_id = call_target(state, caller, &name);
                    let line = Some(first_line + current.start_position().row as u32);
                    if seen.insert((callee_id.clone(), line)) {
                        state.edges.push(ExtractedEdge {
                            source: caller.to_string(),
                            target: callee_id,
                            relation: "calls".to_string(),
                            confidence: "INFERRED".to_string(),
                            confidence_score: Some(0.7),
                            source_file: state.file_path.clone(),
                            source_line: line,
                        });
                    }
                }
            }
        }
        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            stack.push(child);
        }
    }
}

#[cfg(not(feature = "lang-rust"))]
fn rust_macro_token_calls(_state: &mut ExtractionState, _caller: &str, _node: &Node) {}

pub(crate) fn walk_structural<'a>(state: &mut ExtractionState<'a>, node: &Node<'a>) {
    let kind = node.kind();
    coverage_type_reference(state, node);
    // Go interface nodes are added later by go_infer. Capture their syntax
    // here while we still have the tree, including grouped type declarations.
    if state.cfg.name == "Go" && matches!(kind, "type_spec" | "method_elem" | "method_spec") {
        if let Some(spans) = &mut state.review_spans {
            let name = |n: Node<'_>| {
                n.child_by_field_name("name")
                    .map(|v| node_text(&v, state.source))
            };
            if let Some(member) = name(*node) {
                let id = if kind == "type_spec" {
                    Some(make_node_id(&[&state.file_id, member]))
                } else {
                    node.parent()
                        .and_then(|n| n.parent())
                        .and_then(name)
                        .map(|owner| make_node_id(&[&state.file_id, owner, member]))
                };
                if let Some(id) = id {
                    spans.insert(id, crate::review::Span::of(node));
                }
            }
        }
    }

    if let Some((name, node_type)) = coverage_declaration(node, state.cfg.name) {
        let name = node_text(&name, state.source);
        let parent = state
            .lexical_scopes
            .last()
            .unwrap_or(&state.file_id)
            .clone();
        let id = make_node_id(&[&parent, name]);
        let line = Some(node.start_position().row as u32 + 1);
        state.declare(
            node,
            ExtractedNode {
                id: id.clone(),
                label: name.to_string(),
                source_file: state.file_path.clone(),
                source_line: line,
                docstring: item_docstring(state, node),
                signature: node_signature(node, state.source, state.cfg),
                node_type: node_type.to_string(),
            },
        );
        state.edges.push(ExtractedEdge {
            source: parent,
            target: id.clone(),
            relation: "contains".to_string(),
            confidence: "EXTRACTED".to_string(),
            confidence_score: Some(1.0),
            source_file: state.file_path.clone(),
            source_line: line,
        });
        state.lexical_scopes.push(id);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_structural(state, &child);
        }
        state.lexical_scopes.pop();
        return;
    }
    if state.cfg.name == "Swift" && kind == "macro_invocation" {
        let caller = state
            .lexical_scopes
            .last()
            .unwrap_or(&state.file_id)
            .clone();
        swift_macro_call(state, &caller, node);
    }

    // --- Identifier-shaped string literals ---
    // Kinds whose name ends in "string" are literals in every grammar we
    // support (string, string_literal, interpreted_string_literal,
    // template_string, ...) while type annotations ("string_type") are
    // excluded by the suffix rule. Literals that look like identifiers
    // (env vars, snake/dotted/kebab/slash keys) become global reference
    // nodes so agents can trace where a config key or status value is used.
    if kind.ends_with("string") {
        collect_string_refs(state, node);
        return;
    }

    // --- Imports ---
    if state.cfg.import_types.contains(&kind) {
        // Call-name filter: if import_call_names is non-empty, check first child text
        let passes_filter = if state.cfg.import_call_names.is_empty() {
            true
        } else {
            first_child_text(node, state.source)
                .map(|t| state.cfg.import_call_names.contains(&t))
                .unwrap_or(false)
        };

        if passes_filter {
            let import_text = node_text(node, state.source);
            // A Rust `use` tree names many paths (`a::{b, c}`), and a whole
            // path — not its first segment — is what cross-file resolution
            // binds. An alias rides along for re-export lookups.
            let targets: Vec<String> = if state.cfg.name == "Rust" {
                let leaves = crate::langs::rust::use_leaves(import_text);
                if leaves.is_empty() {
                    extract_import_module(import_text, kind, state.cfg.name)
                        .into_iter()
                        .collect()
                } else {
                    leaves
                        .into_iter()
                        .map(|leaf| match leaf.alias {
                            Some(alias) => format!("{} as {alias}", leaf.path),
                            None => leaf.path,
                        })
                        .collect()
                }
            } else {
                extract_import_module(import_text, kind, state.cfg.name)
                    .into_iter()
                    .collect()
            };
            for target in targets {
                state.edges.push(ExtractedEdge {
                    source: state.file_id.clone(),
                    target: make_module_target_id(&target),
                    relation: "imports".to_string(),
                    confidence: "EXTRACTED".to_string(),
                    confidence_score: Some(1.0),
                    source_file: state.file_path.clone(),
                    source_line: Some(node.start_position().row as u32 + 1),
                });
            }
        }
        // Still walk children for nested structures
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_structural(state, &child);
        }
        return;
    }

    // --- Classes / structs / enums ---
    if state.cfg.class_types.contains(&kind) {
        // Call-name filter: if class_call_names is non-empty, check first child text
        let passes_filter = if state.cfg.class_call_names.is_empty() {
            true
        } else {
            first_child_text(node, state.source)
                .map(|t| state.cfg.class_call_names.contains(&t))
                .unwrap_or(false)
        };

        if passes_filter {
            // Try name_field first, then fall back to second child for call-based languages.
            // Containers without a name field (e.g. Rust `impl_item`, whose fields are
            // "trait"/"type") fall back to their `type` field text, so methods scope under
            // the impl type instead of colliding at file level when several impls
            // define the same method name.
            let type_field_node = node.child_by_field_name("type");
            let positional = state.cfg.name_child.and_then(|n| nth_named_child(node, n));
            let name_node = node
                .child_by_field_name(state.cfg.name_field)
                .or(positional)
                .or(type_field_node);
            let name_node = match name_node {
                Some(n) => Some(n),
                None if !state.cfg.class_call_names.is_empty() => second_child(node),
                _ => None,
            };
            // A container named via the `type` fallback (an impl block) is a
            // scope boundary only: the real type node already exists (or will
            // come from the struct/enum declaration), so emitting one would
            // duplicate its id.
            let scope_only = type_field_node.is_some()
                && node.child_by_field_name(state.cfg.name_field).is_none()
                && kind == "impl_item";
            if let Some(name_node) = name_node {
                let name = node_text(&name_node, state.source).to_string();
                let parent_id = state
                    .lexical_scopes
                    .last()
                    .unwrap_or(&state.file_id)
                    .clone();
                let class_id = make_node_id(&[&parent_id, &name]);
                let docstring = item_docstring(state, node);

                if !scope_only {
                    state.declare(
                        node,
                        ExtractedNode {
                            id: class_id.clone(),
                            label: name.clone(),
                            source_file: state.file_path.clone(),
                            source_line: Some(node.start_position().row as u32 + 1),
                            docstring,
                            signature: node_signature(node, state.source, state.cfg),
                            node_type: "class".to_string(),
                        },
                    );

                    state.edges.push(ExtractedEdge {
                        source: parent_id,
                        target: class_id.clone(),
                        relation: "contains".to_string(),
                        confidence: "EXTRACTED".to_string(),
                        confidence_score: Some(1.0),
                        source_file: state.file_path.clone(),
                        source_line: Some(node.start_position().row as u32 + 1),
                    });
                }

                // Walk children inside this class context
                state.lexical_scopes.push(class_id.clone());
                let prev_class = state.current_class_id.replace(class_id);
                let prev_label = state.current_class_label.replace(name.clone());
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    walk_structural(state, &child);
                }
                state.current_class_id = prev_class;
                state.current_class_label = prev_label;
                state.lexical_scopes.pop();
                return;
            }
        }
    }

    // --- Anonymous closures (closure_types): route names / ordinals ---
    // These are function-attribution boundaries: calls inside attribute to
    // the closure itself, so walk_calls on the enclosing function skips them.
    if state.cfg.closure_types.contains(&kind) {
        let name = synthesize_closure_name(state, node);
        let parent_id = state
            .current_class_id
            .clone()
            .unwrap_or_else(|| state.file_id.clone());
        let func_id = make_node_id(&[&parent_id, &name]);

        state.declare(
            node,
            ExtractedNode {
                id: func_id.clone(),
                label: format!("{}()", name),
                source_file: state.file_path.clone(),
                source_line: Some(node.start_position().row as u32 + 1),
                docstring: extract_docstring(node, state.source, state.cfg),
                signature: node_signature(node, state.source, state.cfg),
                node_type: "function".to_string(),
            },
        );

        state.edges.push(ExtractedEdge {
            source: parent_id,
            target: func_id.clone(),
            relation: "contains".to_string(),
            confidence: "EXTRACTED".to_string(),
            confidence_score: Some(1.0),
            source_file: state.file_path.clone(),
            source_line: Some(node.start_position().row as u32 + 1),
        });

        // Pass 2 inline: calls inside attribute to the closure.
        if let Some(body) = find_body(node, state.cfg) {
            walk_calls(state, &func_id, &body);
        }

        // Walk children for nested closures.
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_structural(state, &child);
        }
        return;
    }

    // --- Rust constants / statics ---
    // A `pub` (or `///`-documented) const/static is a graph citizen: value
    // questions ("which embedding model", "what threshold") are answered by
    // the constant's initializer, which no function node can carry. Private
    // undocumented constants stay out — they are implementation detail, and
    // the graph measured a real miss from their absence, not their noise.
    // Rust-only: that is where the gap was observed.
    if state.cfg.name == "Rust" && matches!(kind, "const_item" | "static_item") {
        let docstring = rust_doc_comment(node, state.source);
        if let Some(name_node) = node.child_by_field_name("name") {
            if rust_is_pub(node) || docstring.is_some() {
                let name = node_text(&name_node, state.source).to_string();
                let parent_id = state
                    .current_class_id
                    .clone()
                    .unwrap_or_else(|| state.file_id.clone());
                let const_id = make_node_id(&[&parent_id, &name]);

                state.declare(
                    node,
                    ExtractedNode {
                        id: const_id.clone(),
                        label: name.clone(),
                        source_file: state.file_path.clone(),
                        source_line: Some(node.start_position().row as u32 + 1),
                        docstring: docstring.clone(),
                        signature: const_signature(node, state.source),
                        node_type: "constant".to_string(),
                    },
                );

                state.edges.push(ExtractedEdge {
                    source: parent_id,
                    target: const_id.clone(),
                    relation: "contains".to_string(),
                    confidence: "EXTRACTED".to_string(),
                    confidence_score: Some(1.0),
                    source_file: state.file_path.clone(),
                    source_line: Some(node.start_position().row as u32 + 1),
                });

                // A const initializer can call functions (`Size::MAX`, const
                // fns); attribute those calls to the constant itself.
                if let Some(value) = node.child_by_field_name("value") {
                    walk_calls(state, &const_id, &value);
                }
            }
        }

        // Walk children for nested structure (string refs in the value).
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_structural(state, &child);
        }
        return;
    }

    // --- Functions / methods ---
    if state.cfg.function_types.contains(&kind) {
        if state.cfg.name == "Python" && python_overload_has_implementation(*node, state.source) {
            return;
        }
        if is_javascript(state.cfg) {
            walk_javascript_function(state, node);
            return;
        }
        // Call-name filter: if function_call_names is non-empty, check first child text
        let passes_filter = if state.cfg.function_call_names.is_empty() {
            true
        } else {
            first_child_text(node, state.source)
                .map(|t| state.cfg.function_call_names.contains(&t))
                .unwrap_or(false)
        };

        if passes_filter {
            // Try name_field first, then a positional named child, then fall
            // back to second child for call-based languages
            let positional = state.cfg.name_child.and_then(|n| nth_named_child(node, n));
            // R names functions by assignment (`greet <- function(...) {...}`):
            // the name lives on the enclosing binary_operator's `lhs`.
            let r_lhs = if state.cfg.name == "R" {
                node.parent().and_then(|p| p.child_by_field_name("lhs"))
            } else {
                None
            };
            let name_node = r_lhs
                .or_else(|| node.child_by_field_name(state.cfg.name_field))
                .or(positional)
                .or_else(|| {
                    if !state.cfg.function_call_names.is_empty() {
                        second_child(node)
                    } else {
                        None
                    }
                });
            if let Some(name_node) = name_node {
                let name = node_text(&name_node, state.source).to_string();
                let func_label = format!("{}()", name);
                let parent_id = state
                    .lexical_scopes
                    .last()
                    .or(state.current_class_id.as_ref())
                    .unwrap_or(&state.file_id)
                    .clone();
                let func_id = make_node_id(&[&parent_id, &name]);

                let docstring = item_docstring(state, node);

                state.declare(
                    node,
                    ExtractedNode {
                        id: func_id.clone(),
                        label: func_label,
                        source_file: state.file_path.clone(),
                        source_line: Some(node.start_position().row as u32 + 1),
                        docstring,
                        signature: node_signature(node, state.source, state.cfg),
                        node_type: if state.cfg.name == "Rust"
                            && is_rust_test_function(*node, state.source)
                        {
                            "test"
                        } else {
                            "function"
                        }
                        .to_string(),
                    },
                );

                state.edges.push(ExtractedEdge {
                    source: parent_id,
                    target: func_id.clone(),
                    relation: "contains".to_string(),
                    confidence: "EXTRACTED".to_string(),
                    confidence_score: Some(1.0),
                    source_file: state.file_path.clone(),
                    source_line: Some(node.start_position().row as u32 + 1),
                });

                // Pass 2 inline: walk function body for call expressions
                if let Some(body) = find_body(node, state.cfg) {
                    let bindings = parameter_bindings(state, node);
                    state.local_bindings.push(bindings);
                    walk_calls(state, &func_id, &body);
                    state.local_bindings.pop();
                }
                state.lexical_scopes.push(func_id);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    walk_structural(state, &child);
                }
                state.lexical_scopes.pop();
                return;
            }
        }

        // Walk children for nested functions
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_structural(state, &child);
        }
        return;
    }

    // Default: recurse into children
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_structural(state, &child);
    }
}

/// The string literal `text` starts with, without its quotes.
fn quoted_literal(text: &str) -> Option<&str> {
    let quote = *text.as_bytes().first()?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let inner = &text[1..];
    let end = inner.find(quote as char).unwrap_or(inner.len());
    Some(&inner[..end])
}

/// The module of `import … from 'm'` and `export … from 'm'`: the string
/// after the `from` keyword. Only a whole word is that keyword — a binding
/// may be called `fromEvent`, and the first substring used to win.
fn module_after_from(text: &str) -> Option<&str> {
    let is_identifier_byte =
        |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    for (start, _) in text.match_indices("from") {
        let end = start + "from".len();
        let word_start = start == 0 || !is_identifier_byte(text.as_bytes()[start - 1]);
        let after = &text[end..];
        let word_end = !after
            .as_bytes()
            .first()
            .is_some_and(|byte| is_identifier_byte(*byte));
        if word_start && word_end {
            if let Some(module) = quoted_literal(after.trim_start()).filter(|m| !m.is_empty()) {
                return Some(module);
            }
        }
    }
    None
}

/// Best-effort module name extraction from import text.
/// Dispatches on language first to avoid conflicts between languages
/// that share the same tree-sitter node kinds (e.g. "import_statement"
/// is used by both Python and JavaScript).
fn extract_import_module(text: &str, kind: &str, language: &str) -> Option<String> {
    match (language, kind) {
        ("Python", "import_statement" | "import_from_statement") => {
            let cleaned = text
                .trim()
                .trim_start_matches("import ")
                .trim_start_matches("from ");
            let first = cleaned.split_whitespace().next()?;
            let module = first.split('.').next()?;
            Some(module.to_string())
        }
        (
            "JavaScript" | "TypeScript",
            "import_statement" | "import_declaration" | "export_statement",
        ) => {
            // `import { x } from 'm'`, and the same of a re-export.
            if let Some(module) = module_after_from(text) {
                return Some(module.to_string());
            }
            // Side-effect import: `import 'm'`.
            let side_effect = text
                .trim()
                .strip_prefix("import")
                .map(str::trim_start)
                .and_then(quoted_literal)
                .filter(|module| !module.is_empty())
                .map(str::to_string);
            if side_effect.is_some() {
                return side_effect;
            }
            // Require-style: require('module')
            if let Some(pos) = text.find("require(") {
                let after = &text[pos + 8..];
                let module = after
                    .trim_start_matches('"')
                    .trim_start_matches('\'')
                    .split(&['"', '\'', ')'][..])
                    .next()
                    .unwrap_or("");
                if !module.is_empty() {
                    return Some(module.to_string());
                }
            }
            None
        }
        ("Rust", "use_declaration") => {
            let cleaned = text.trim_start_matches("use").trim().trim_end_matches(';');
            let first = cleaned.split("::").next()?.trim();
            if !first.is_empty() {
                return Some(first.to_string());
            }
            None
        }
        ("Go", "import_declaration") => {
            let cleaned = text.trim_start_matches("import").trim();
            let module = cleaned
                .trim_start_matches('"')
                .split(&['"', '\n'][..])
                .next()
                .unwrap_or("");
            if !module.is_empty() {
                return Some(module.to_string());
            }
            None
        }
        ("Java" | "Scala", "import_declaration") => {
            let cleaned = text
                .trim_start_matches("import")
                .trim_start_matches("static")
                .trim()
                .trim_end_matches(';');
            let parts: Vec<&str> = cleaned.split('.').collect();
            if !parts.is_empty() {
                return Some(parts.join("."));
            }
            None
        }
        ("Swift", "import_declaration") => {
            let cleaned = text.trim_start_matches("import").trim();
            let module = cleaned.split_whitespace().next()?;
            if !module.is_empty() {
                return Some(module.to_string());
            }
            None
        }
        ("C" | "C++", "preproc_include") => {
            let cleaned = text.trim_start_matches("#include").trim();
            let module = cleaned
                .trim_start_matches('<')
                .trim_start_matches('"')
                .split(&['>', '"'][..])
                .next()
                .unwrap_or("");
            if !module.is_empty() {
                return Some(module.to_string());
            }
            None
        }
        ("CSS", "import_statement") => {
            let cleaned = text.trim_start_matches("@import").trim();
            let module = cleaned
                .trim_start_matches('"')
                .trim_start_matches('\'')
                .trim_start_matches("url(")
                .trim_start_matches('"')
                .trim_start_matches('\'')
                .split(&['"', '\'', ')'][..])
                .next()
                .unwrap_or("");
            if !module.is_empty() {
                return Some(module.to_string());
            }
            None
        }
        ("Julia", "import_statement" | "using_statement") => {
            let cleaned = text.trim();
            let keyword = cleaned.split_whitespace().next()?;
            if !matches!(keyword, "using" | "import") {
                return None;
            }
            let after = cleaned.trim_start_matches(keyword).trim();
            let module = after.split(&[' ', ',', '.'][..]).next()?;
            if module.is_empty() {
                None
            } else {
                Some(module.to_string())
            }
        }
        ("Groovy", "import_declaration") => {
            let cleaned = text
                .trim_start_matches("import")
                .trim()
                .trim_end_matches(';');
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned.to_string())
            }
        }
        ("Solidity", "import_directive") => {
            // import "x.sol"; | import {A} from "x.sol"; | import * as B from "x.sol";
            let last_quote = text.rfind('"')?;
            let start = text[..last_quote].rfind('"')?;
            let module = &text[start + 1..last_quote];
            if module.is_empty() {
                None
            } else {
                Some(module.to_string())
            }
        }
        ("OCaml" | "OCaml Interface", "open_module" | "include_module") => {
            let cleaned = text.trim();
            let keyword = cleaned.split_whitespace().next()?;
            if !matches!(keyword, "open" | "include") {
                return None;
            }
            let after = cleaned.trim_start_matches(keyword).trim();
            let module = after.split_whitespace().next()?;
            if module.is_empty() {
                None
            } else {
                Some(module.to_string())
            }
        }
        ("Objective-C" | "DreamMaker", "preproc_include" | "module_import") => {
            let cleaned = text
                .trim_start_matches("#import")
                .trim_start_matches("#include")
                .trim_start_matches("@import")
                .trim();
            let module = cleaned
                .trim_start_matches('<')
                .trim_start_matches('"')
                .split(&['>', '"'][..])
                .next()
                .unwrap_or("");
            if module.is_empty() {
                None
            } else {
                Some(module.to_string())
            }
        }
        ("Elixir", "call") => {
            // Elixir imports: use MyModule, import MyModule, alias My.Module, require MyModule
            let cleaned = text.trim();
            let keyword = cleaned.split_whitespace().next()?;
            if !matches!(keyword, "use" | "import" | "alias" | "require") {
                return None;
            }
            let after_keyword = cleaned.trim_start_matches(keyword).trim();
            let module = after_keyword.split(&[' ', ',', '.'][..]).next()?;
            if !module.is_empty() {
                return Some(module.to_string());
            }
            None
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pass 2: Call-graph extraction (walked inline during pass 1)
// ---------------------------------------------------------------------------

pub(crate) fn walk_calls<'a>(state: &mut ExtractionState<'a>, caller_id: &str, body: &Node<'a>) {
    let kind = body.kind();
    if state.cfg.name == "Swift" && kind == "macro_invocation" {
        swift_macro_call(state, caller_id, body);
    }
    if state.cfg.name == "Rust" && kind == "macro_invocation" {
        rust_macro_token_calls(state, caller_id, body);
    }
    // An expression-bodied arrow can return another function directly.
    // That returned function owns its calls, just like a nested declaration.
    if state.cfg.function_types.contains(&kind) || state.cfg.class_types.contains(&kind) {
        return;
    }

    if kind == state.cfg.call_type {
        let callee_name = if is_javascript(state.cfg) {
            body.child_by_field_name("function")
                .and_then(|callee| javascript_name(callee, state.source))
        } else {
            extract_callee_name(body, state.source)
        };
        if let Some(name) = callee_name {
            // Skip language builtins: they resolve to bare-name stubs that
            // merge corpus-wide and pollute god-node rankings. Skip a call
            // to a name the enclosing scope binds as a parameter, too: its
            // target is a runtime value, never a same-named definition.
            if !is_language_builtin(&name, state.cfg.name) && !binds_parameter(state, &name) {
                let callee_id = call_target(state, caller_id, &name);
                state.edges.push(ExtractedEdge {
                    source: caller_id.to_string(),
                    target: callee_id,
                    relation: "calls".to_string(),
                    confidence: "INFERRED".to_string(),
                    confidence_score: Some(0.7),
                    source_file: state.file_path.clone(),
                    source_line: Some(body.start_position().row as u32 + 1),
                });
            }
        }
    }

    // Recurse into children. Closures are attribution boundaries: their inner
    // calls are attributed by walk_structural when it names the closure, so
    // they must not also attribute to the enclosing function.
    let mut cursor = body.walk();
    for child in body.children(&mut cursor) {
        if state.cfg.closure_types.contains(&child.kind())
            || state.cfg.function_types.contains(&child.kind())
            || state.cfg.class_types.contains(&child.kind())
        {
            continue;
        }
        // A closure attributed to the enclosing function still binds its own
        // parameters inside its body.
        let bindings = inline_closure_bindings(state, &child);
        if let Some(bindings) = &bindings {
            state.local_bindings.push(bindings.clone());
        }
        walk_calls(state, caller_id, &child);
        if bindings.is_some() {
            state.local_bindings.pop();
        }
    }
}

/// Whether a function whose body is being walked binds `name` as a parameter.
fn binds_parameter(state: &ExtractionState<'_>, name: &str) -> bool {
    state
        .local_bindings
        .iter()
        .any(|bindings| bindings.contains(name))
}

/// Names a function's own signature binds: its parameters. A bare call to
/// one of them inside the body is a call through a runtime value — a
/// callback the caller passed in — so its target is unknown, and binding it
/// to an unrelated same-named definition elsewhere would fabricate an edge.
///
/// Read per language family, where the grammar is known to put the bound
/// name. Other languages bind nothing here yet, which only leaves their
/// calls exactly as they were.
pub(crate) fn parameter_bindings(
    state: &ExtractionState<'_>,
    function: &Node<'_>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    // Python's lambda makes the field optional.
    let Some(list) = function.child_by_field_name("parameters") else {
        return names;
    };
    let mut cursor = list.walk();
    match state.cfg.name {
        "Python" => {
            for parameter in list.children(&mut cursor) {
                python_parameter_names(parameter, state.source, &mut names);
            }
        }
        _ if is_javascript(state.cfg) => {
            // A lone arrow parameter (`x => ...`) is the identifier itself.
            if list.kind() == "formal_parameters" {
                for parameter in list.children(&mut cursor) {
                    javascript_parameter_names(parameter, state.source, &mut names);
                }
            } else {
                javascript_parameter_names(list, state.source, &mut names);
            }
        }
        _ => {}
    }
    names
}

/// A closure whose calls belong to the enclosing function as far as this
/// walker is concerned.
fn inline_closure_bindings(
    state: &ExtractionState<'_>,
    node: &Node<'_>,
) -> Option<HashSet<String>> {
    // A Python lambda is not a function type: its calls attribute to the
    // enclosing function.
    (state.cfg.name == "Python" && node.kind() == "lambda").then(|| parameter_bindings(state, node))
}

/// Python: an untyped parameter is the identifier itself; the others lead
/// with the name, ahead of any annotation or default value, which are not
/// bindings. A function's list and a lambda's share these node kinds.
fn python_parameter_names(node: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    match node.kind() {
        "identifier" => {
            names.insert(node_text(&node, source).to_string());
        }
        "typed_parameter" | "typed_default_parameter" | "default_parameter" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .or_else(|| node.named_child(0))
            {
                python_parameter_names(name, source, names);
            }
        }
        // `*args`, `**kwargs`, `(a, b)` and a parenthesised splat wrap names.
        "tuple_pattern"
        | "list_splat_pattern"
        | "dictionary_splat_pattern"
        | "parenthesized_list_splat_pattern" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                python_parameter_names(child, source, names);
            }
        }
        _ => {}
    }
}

/// JavaScript family: a parameter carries its binding in `pattern`.
fn javascript_parameter_names(parameter: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    javascript_pattern_names(
        parameter
            .child_by_field_name("pattern")
            .unwrap_or(parameter),
        source,
        names,
    );
}

fn javascript_pattern_names(pattern: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    let mut bind = |child: Node<'_>| javascript_pattern_names(child, source, names);
    match pattern.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            names.insert(node_text(&pattern, source).to_string());
        }
        // `{ a, b: c }`: only the value side binds.
        "pair_pattern" => {
            if let Some(value) = pattern.child_by_field_name("value") {
                bind(value);
            }
        }
        // `x = 1`: the left side binds; the default is an expression.
        "assignment_pattern" => {
            if let Some(left) = pattern.child_by_field_name("left") {
                bind(left);
            }
        }
        "object_pattern" | "array_pattern" | "rest_pattern" => {
            let mut cursor = pattern.walk();
            for child in pattern.named_children(&mut cursor) {
                bind(child);
            }
        }
        _ => {}
    }
}

/// Extract the callee name from a call expression.
fn extract_callee_name(call_node: &Node, source: &[u8]) -> Option<String> {
    // Java/Groovy and Ruby split receiver and method into separate fields;
    // Rust/Python/Go keep their qualified callee in the function field.
    if let Some(method) = call_node
        .child_by_field_name("name")
        .or_else(|| call_node.child_by_field_name("method"))
    {
        if let Some(receiver) = call_node
            .child_by_field_name("object")
            .or_else(|| call_node.child_by_field_name("receiver"))
        {
            return Some(format!(
                "{}.{}",
                node_text(&receiver, source),
                node_text(&method, source)
            ));
        }
        return Some(node_text(&method, source).to_string());
    }
    if let Some(function) = call_node.child_by_field_name("function") {
        // A turbofish — `serde_json::from_str::<Meta>(text)` — parses as a
        // generic_function whose own `function` field is the callee; the
        // type arguments are not part of its name. Read through it, or the
        // last path segment is `<Meta>` and the call binds to `Meta`.
        if function.kind() == "generic_function" {
            if let Some(inner) = function.child_by_field_name("function") {
                return Some(node_text(&inner, source).to_string());
            }
        }
        return Some(node_text(&function, source).to_string());
    }
    let mut cursor = call_node.walk();
    let func_child = call_node.named_children(&mut cursor).next()?;

    let text = node_text(&func_child, source);
    // Keep the receiver. A bare method name cannot identify an instance type.
    Some(text.to_string())
}

/// Retain unknown instance receivers in a namespace that cannot match a
/// declaration. Only explicit self/this and static paths provide type evidence.
fn call_target(state: &ExtractionState<'_>, caller: &str, name: &str) -> String {
    let qualified = name.replace("->", ".");
    if let Some((receiver, method)) = qualified.rsplit_once('.') {
        if matches!(receiver, "self" | "this" | "$this" | "Self") {
            if let Some(class) = &state.current_class_id {
                return make_node_id(&[class, method]);
            }
        }
        // JavaScript supports assigned dotted declarations, but an arbitrary
        // instance must never be interpreted as a module or a bare method.
        return format!("receiver::{caller}::{}", make_target_id(&qualified));
    }
    if let Some(method) = name.strip_prefix("Self::") {
        if let Some(class) = &state.current_class_id {
            return make_node_id(&[class, method]);
        }
    }
    make_target_id(name)
}

// ---------------------------------------------------------------------------
// Rationale comment extraction
// ---------------------------------------------------------------------------

const RATIONALE_TAGS: &[&str] = &["NOTE", "WHY", "HACK", "IMPORTANT", "TODO", "FIXME"];

fn extract_rationale(state: &mut ExtractionState, source: &[u8]) {
    let comment_prefix = rationale_prefix(state.cfg.name);
    let text = match std::str::from_utf8(source) {
        Ok(t) => t,
        Err(_) => return,
    };

    // Build a sorted list of (line, node_id) to find nearest parent above each rationale
    let mut nodes_by_line: Vec<(u32, String)> = state
        .nodes
        .iter()
        .filter_map(|n| n.source_line.map(|l| (l, n.id.clone())))
        .collect();
    nodes_by_line.sort_by_key(|(l, _)| *l);

    for (lineno, line_text) in text.lines().enumerate() {
        let stripped = line_text.trim();
        let tag = match find_rationale_tag(stripped, comment_prefix) {
            Some(t) => t,
            None => continue,
        };

        let comment_text = stripped
            .trim_start_matches(comment_prefix)
            .trim_start_matches(&format!("{}:", tag))
            .trim();

        if comment_text.is_empty() {
            continue;
        }

        let line_num = lineno as u32 + 1;
        let rid = make_node_id(&[&state.file_id, "rationale", &line_num.to_string()]);

        // Find nearest parent node above this line
        let parent_id = nodes_by_line
            .iter()
            .rev()
            .find(|(l, _)| *l < line_num)
            .map(|(_, id)| id.clone())
            .unwrap_or_else(|| state.file_id.clone());

        let comment_text = astria_core::security::redact_secrets(comment_text);
        let label = format!(
            "{}: {}",
            tag,
            comment_text.chars().take(80).collect::<String>()
        );

        state.nodes.push(ExtractedNode {
            id: rid.clone(),
            label,
            source_file: state.file_path.clone(),
            source_line: Some(line_num),
            docstring: None,
            signature: None,
            node_type: "rationale".to_string(),
        });

        state.edges.push(ExtractedEdge {
            source: rid,
            target: parent_id,
            relation: "rationale_for".to_string(),
            confidence: "EXTRACTED".to_string(),
            confidence_score: Some(1.0),
            source_file: state.file_path.clone(),
            source_line: Some(line_num),
        });
    }
}

/// Line-comment prefix per language, used for rationale (`// NOTE:`-style) scans.
/// Languages without line comments fall through to `//` and simply never match.
fn rationale_prefix(language: &str) -> &'static str {
    match language {
        "Python" | "Shell" | "Ruby" | "Julia" | "R" | "Groovy" | "Elixir" | "Terraform/HCL" => "#",
        "Lua" | "Luau" | "SQL" | "Haskell" => "--",
        "Common Lisp" => ";",
        "VB.NET" => "'",
        "Fortran" => "!",
        _ => "//",
    }
}

fn find_rationale_tag(line: &str, comment_prefix: &str) -> Option<&'static str> {
    for tag in RATIONALE_TAGS {
        let pattern = format!("{} {}:", comment_prefix, tag);
        if line.starts_with(&pattern) {
            return Some(tag);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Single-file extraction
// ---------------------------------------------------------------------------

impl ExtractionState<'_> {
    /// Key ranges by the emitted ID, including scoped anonymous functions.
    /// Only in-memory change reviews need the extra coordinates.
    pub(crate) fn declare(&mut self, syntax: &Node<'_>, symbol: ExtractedNode) {
        if let Some(spans) = &mut self.review_spans {
            // Keep the same first declaration as the cfg-twin deduplication.
            spans
                .entry(symbol.id.clone())
                .or_insert_with(|| crate::review::Span::of(syntax));
        }
        self.nodes.push(symbol);
    }
}

pub(crate) fn extract_single(
    path: &Path,
    cfg: &LanguageConfig,
    naming: &Path,
) -> Result<Extraction, AstriaError> {
    let source = std::fs::read(path)?;
    extract_source(path, cfg, naming, &source)
}

/// Extract code from immutable bytes, preserving the provided source path and
/// relative naming path. Useful for comparing Git revisions without checkout.
pub fn extract_source(
    path: &Path,
    cfg: &LanguageConfig,
    naming: &Path,
    source: &[u8],
) -> Result<Extraction, AstriaError> {
    if !cfg.compiled_in {
        warn_once_not_compiled(cfg.name);
        return Ok(Extraction::status_only(
            path.to_path_buf(),
            cfg.name,
            ExtractionStatus::Unsupported,
            "grammar not compiled into this build",
        ));
    }
    let tree = parse_source(path, cfg, source)?;
    Ok(extract_tree(
        path,
        cfg,
        naming,
        source,
        tree.root_node(),
        None,
    ))
}

pub(crate) fn parse_source(
    path: &Path,
    cfg: &LanguageConfig,
    source: &[u8],
) -> Result<tree_sitter::Tree, AstriaError> {
    let language = if cfg.name == "TypeScript"
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tsx"))
    {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    } else {
        (cfg.language_fn)()
    };
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| AstriaError::Parse {
            file: path.display().to_string(),
            message: e.to_string(),
        })?;

    parser
        .parse(source, None)
        .ok_or_else(|| AstriaError::Parse {
            file: path.display().to_string(),
            message: "parse returned None".to_string(),
        })
}

pub(crate) fn extract_tree(
    path: &Path,
    cfg: &LanguageConfig,
    naming: &Path,
    source: &[u8],
    root: Node<'_>,
    review_spans: Option<&mut HashMap<String, crate::review::Span>>,
) -> Extraction {
    let fid = file_stem(naming);
    let file_id = make_node_id(&[&fid]);

    let mut state = ExtractionState {
        cfg,
        review_spans,
        source,
        file_id,
        file_path: path.to_path_buf(),
        nodes: Vec::new(),
        edges: Vec::new(),
        current_class_id: None,
        current_class_label: None,
        string_refs_seen: HashSet::new(),
        closure_counts: HashMap::new(),
        lexical_scopes: Vec::new(),
        local_bindings: Vec::new(),
    };

    // Add file node. Rust module docs (`//!` block at the top) describe the
    // file in the language's own convention — capture them so file-level
    // questions match the file's own words.
    state.nodes.push(ExtractedNode {
        id: state.file_id.clone(),
        label: path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string(),
        source_file: path.to_path_buf(),
        source_line: None,
        docstring: if cfg.name == "Rust" {
            rust_module_doc(&root, source)
        } else {
            None
        },
        signature: None,
        node_type: "file".to_string(),
    });

    // Walk the AST (pass 1 structural + inline pass 2 call graph)
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        walk_structural(&mut state, &child);
    }

    // Post-pass: extract rationale comments
    extract_rationale(&mut state, source);

    // Drop malformed edges: an unresolved reference can leave an empty
    // endpoint, and an empty target would fail build validation wholesale.
    state
        .edges
        .retain(|e| !e.source.is_empty() && !e.target.is_empty());

    // Cfg-gated twins (#[cfg(feature)] / #[cfg(not)]) textually duplicate a
    // definition; only one exists per build, so keep the first occurrence of
    // each id and drop the rest.
    let mut seen_node_ids: HashSet<String> = HashSet::new();
    state.nodes.retain(|n| seen_node_ids.insert(n.id.clone()));

    // Completeness: a tree with ERROR/MISSING nodes means the parser
    // recovered but parts of the file were not understood — downstream
    // consumers must be able to tell "no relationship exists" from
    // "extraction did not fully understand this file". Error locations are
    // the first few, best-effort (tree-sitter points are 0-based).
    let mut notes: Vec<String> = Vec::new();
    collect_parse_errors(root, &mut notes);
    // nodes[0] is always the file node itself; a code file with nothing
    // beyond it parsed cleanly yet lost every symbol — suspicious, not
    // data-only.
    let symbols = state.nodes.len().saturating_sub(1);
    let status = if !notes.is_empty() {
        if symbols == 0 {
            notes.push("no symbols recovered".to_string());
        }
        ExtractionStatus::Partial
    } else if symbols == 0 {
        ExtractionStatus::SuspiciousEmpty
    } else {
        ExtractionStatus::Complete
    };

    Extraction {
        file_path: path.to_path_buf(),
        language: cfg.name.to_string(),
        nodes: state.nodes,
        edges: state.edges,
        status,
        notes,
    }
}

/// First few parse-error locations ("parse error at line N"), scanning the
/// tree breadth-first with a node budget so pathological recoveries cannot
/// make status collection cost more than the parse itself.
fn collect_parse_errors<'tree>(root: tree_sitter::Node<'tree>, notes: &mut Vec<String>) {
    const MAX_NOTES: usize = 3;
    const MAX_SCANNED: usize = 4_096;
    let mut queue: std::collections::VecDeque<tree_sitter::Node<'tree>> =
        std::collections::VecDeque::new();
    queue.push_back(root);
    let mut scanned = 0usize;
    while let Some(node) = queue.pop_front() {
        scanned += 1;
        if scanned > MAX_SCANNED {
            return;
        }
        if matches!(node.kind(), "ERROR" | "MISSING") {
            if notes.len() < MAX_NOTES {
                notes.push(format!(
                    "parse error at line {}",
                    node.start_position().row + 1
                ));
            } else {
                return;
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            queue.push_back(child);
        }
    }
}

/// One warning per disabled language per process, so a build compiled
/// without a grammar explains itself exactly once instead of per file.
fn warn_once_not_compiled(language: &str) {
    use std::sync::{Mutex, OnceLock};
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let set = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = set.lock() {
        if set.insert(language.to_string()) {
            eprintln!(
                "[astria] language {language} is not compiled into this build (its lang-* cargo feature is off); files of this language are skipped"
            );
        }
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;
    use crate::langs;

    #[test]
    fn clean_code_file_is_complete() {
        let cfg = langs::get_language_for_extension("rs").unwrap();
        let extraction =
            extract_source(Path::new("a.rs"), cfg, Path::new("a.rs"), b"fn main() {}\n").unwrap();
        assert_eq!(extraction.status, ExtractionStatus::Complete);
        assert!(extraction.notes.is_empty());
    }

    #[test]
    fn broken_syntax_is_partial_with_error_lines() {
        let cfg = langs::get_language_for_extension("rs").unwrap();
        // Unbalanced braces force the parser into ERROR recovery while the
        // leading fn still extracts: partial, with the error location kept.
        let extraction = extract_source(
            Path::new("b.rs"),
            cfg,
            Path::new("b.rs"),
            b"fn broken() {\n  fn {\n}\n",
        )
        .unwrap();
        assert_eq!(extraction.status, ExtractionStatus::Partial);
        assert!(
            extraction
                .notes
                .iter()
                .any(|n| n.contains("parse error at line")),
            "notes should carry error locations: {:?}",
            extraction.notes
        );
    }

    #[test]
    fn code_file_without_symbols_is_suspiciously_empty() {
        let cfg = langs::get_language_for_extension("rs").unwrap();
        // Only a comment: clean parse, zero symbols beyond the file node —
        // flagged rather than reported as understood.
        let extraction = extract_source(
            Path::new("c.rs"),
            cfg,
            Path::new("c.rs"),
            b"// nothing here\n",
        )
        .unwrap();
        assert_eq!(extraction.status, ExtractionStatus::SuspiciousEmpty);
    }
}

/// A bare call to a name the enclosing function binds — a parameter — is a
/// call through a runtime value. Its target is unknown, and binding it to an
/// unrelated same-named definition elsewhere fabricates an edge.
#[cfg(test)]
mod parameter_binding_tests {
    use super::*;

    /// Extract `files` as one corpus and return the extraction named `pick`.
    fn extract(dir: &Path, files: &[(&str, &str)], pick: &str) -> Extraction {
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|(name, source)| {
                let file = dir.join(name);
                std::fs::write(&file, source).unwrap();
                file
            })
            .collect();
        let db = astria_core::db::open_db_in_memory().unwrap();
        let results = crate::extract(&paths, dir, &db).unwrap();
        let picked = dir.join(pick);
        results.into_iter().find(|e| e.file_path == picked).unwrap()
    }

    fn call_targets(extraction: &Extraction) -> Vec<String> {
        extraction
            .edges
            .iter()
            .filter(|edge| edge.relation == "calls")
            .map(|edge| edge.target.clone())
            .collect()
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn python_parameter_call_is_not_bound_to_a_same_named_definition() {
        let dir = tempfile::tempdir().unwrap();
        let app = extract(
            dir.path(),
            &[
                (
                    "lib.py",
                    "class Service:\n    pass\n\n\ndef notify():\n    pass\n\n\ndef prepare():\n    pass\n",
                ),
                (
                    "app.py",
                    "def run(notify, handler: Callable = None, *args, **kwargs):\n    prepare()\n    notify()\n    handler(notify)\n\n\ndef make(client: Service):\n    return Service()\n",
                ),
            ],
            "app.py",
        );
        let calls = call_targets(&app);
        // A genuine call still resolves...
        assert!(
            calls.iter().any(|t| t.ends_with("::prepare")),
            "calls: {calls:?}"
        );
        // ...but a parameter is a runtime callback with an unknown target,
        // whatever else in the corpus shares its name.
        assert!(
            !calls.iter().any(|t| t.ends_with("::notify")),
            "a parameter was bound to an unrelated definition: {calls:?}"
        );
        assert!(
            !calls.iter().any(|t| t.ends_with("handler")),
            "a parameter was bound to an unrelated definition: {calls:?}"
        );
        // An annotation names a type, not a binding: a call to it stands.
        assert!(
            calls.iter().any(|t| t.ends_with("::Service")),
            "calls: {calls:?}"
        );
    }

    #[cfg(feature = "lang-python")]
    #[test]
    fn python_lambda_parameter_call_is_not_bound_to_a_same_named_definition() {
        // A lambda's calls belong to the enclosing function, but its own
        // parameters bind inside its body.
        let dir = tempfile::tempdir().unwrap();
        let app = extract(
            dir.path(),
            &[
                ("lib.py", "def save():\n    pass\n"),
                (
                    "app.py",
                    "def handle(event):\n    write = lambda save: save(event)\n    return write\n",
                ),
            ],
            "app.py",
        );
        let calls = call_targets(&app);
        assert!(
            !calls.iter().any(|t| t.ends_with("::save")),
            "a lambda parameter was bound to an unrelated definition: {calls:?}"
        );
    }

    #[cfg(feature = "lang-javascript")]
    #[test]
    fn javascript_parameter_call_is_not_bound_to_a_same_named_definition() {
        let dir = tempfile::tempdir().unwrap();
        let app = extract(
            dir.path(),
            &[(
                "app.js",
                "function format(value) {\n  return value;\n}\n\nfunction render(format) {\n  return format(\"x\");\n}\n\nconst run = (notify) => notify();\n\nfunction handle({ notify }) {\n  notify();\n}\n",
            )],
            "app.js",
        );
        let calls = call_targets(&app);
        assert!(
            calls
                .iter()
                .all(|t| !t.ends_with("::format") && !t.ends_with("notify")),
            "a parameter was bound to an unrelated definition: {calls:?}"
        );
    }
}
