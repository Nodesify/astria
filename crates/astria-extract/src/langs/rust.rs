use super::config::LanguageConfig;

pub fn config() -> &'static LanguageConfig {
    static CONFIG: LanguageConfig = LanguageConfig {
        name: astria_core::languages::LanguageId::Rust.registration().name,
        extensions: astria_core::languages::LanguageId::Rust
            .registration()
            .extensions,
        #[cfg(feature = "lang-rust")]
        language_fn: || tree_sitter_rust::LANGUAGE.into(),
        #[cfg(not(feature = "lang-rust"))]
        language_fn: || crate::langs::config::missing_language("rust"),
        compiled_in: cfg!(feature = "lang-rust"),
        class_types: &["struct_item", "enum_item", "trait_item", "impl_item"],
        function_types: &["function_item", "function_signature_item"],
        import_types: &["use_declaration"],
        call_type: "call_expression",
        name_child: None,
        name_field: "name",
        body_field: Some("body"),
        body_fallback_types: &["block"],
        class_call_names: &[],
        function_call_names: &[],
        import_call_names: &[],
        closure_types: &[],
    };
    &CONFIG
}

// --- Language-specific walker functions (moved from walkers.rs) ---
// These branches belong beside the language's config: each one encodes how
// THIS language's tree-sitter grammar names, documents, or classifies items.

#[allow(unused_imports)]
use crate::builtins::is_language_builtin;
#[allow(unused_imports)]
use crate::naming::{file_stem, make_node_id, make_target_id};
#[allow(unused_imports)]
use crate::schema::{ExtractedEdge, ExtractedNode, Extraction};
#[allow(unused_imports)]
use crate::walkers::ExtractionState;
#[allow(unused_imports)]
use crate::walkers::{
    const_signature, extract_docstring, find_body, first_child_text, item_docstring,
    node_signature, node_text, second_child, synthesize_closure_name, unquote_literal, walk_calls,
    walk_structural,
};
#[allow(unused_imports)]
use astria_core::AstriaError;
#[allow(unused_imports)]
use std::collections::{HashMap, HashSet};
#[allow(unused_imports)]
use tree_sitter::{Node, Parser};

/// Rust `///` doc comment block attached to the item above it. Rust doc
/// comments are sibling `line_comment`/`block_comment` nodes — unlike the
/// in-body docstrings `extract_docstring` handles — so they need their own
/// walk up the sibling chain. Non-doc comments stop the walk; `//!` module
/// comments are not item docs and never start it.
pub(crate) fn rust_doc_comment(node: &Node, source: &[u8]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = node.prev_sibling();
    while let Some(comment) = current {
        let raw = node_text(&comment, source);
        let trimmed = raw.trim_start();
        let is_doc = trimmed.starts_with("///") || trimmed.starts_with("/**");
        if !is_doc {
            break;
        }
        let stripped = trimmed
            .trim_start_matches("///")
            .trim_start_matches("/**")
            .trim_end_matches("*/")
            .trim()
            .to_string();
        lines.push(stripped);
        current = comment.prev_sibling();
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    let joined = lines.join(" ").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}

/// Rust `//!` module doc block: contiguous inner doc comments at the top of
/// the file, describing the module itself — the file node's own words for
/// "what is this file" questions. A leading plain comment (license header)
/// stops the block, so only a genuine module doc is captured.
pub(crate) fn rust_module_doc(root: &Node, source: &[u8]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "line_comment" {
            break;
        }
        let raw = node_text(&child, source);
        let Some(doc) = raw.trim_start().strip_prefix("//!") else {
            break;
        };
        lines.push(doc.trim().to_string());
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join(" ").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}

/// True when the item carries a visibility modifier (`pub`, `pub(crate)`,
/// ...). Prefers the grammar's `visibility` field, with a kind-scan
/// fallback for grammar versions without it.
pub(crate) fn rust_is_pub(node: &Node) -> bool {
    if node.child_by_field_name("visibility").is_some() {
        return true;
    }
    let mut cursor = node.walk();
    let any = node
        .children(&mut cursor)
        .any(|child| child.kind() == "visibility_modifier");
    any
}

// ---------------------------------------------------------------------------
// Pass 1: Structural extraction + inline call-graph
// ---------------------------------------------------------------------------

/// Rust attributes are sibling AST nodes, not part of a function's text.
/// Inspect only attached attributes and enclosing items so strings/comments
/// mentioning tests cannot classify production functions as tests.
pub(crate) fn is_rust_test_function(node: Node<'_>, source: &[u8]) -> bool {
    let mut current = Some(node);
    while let Some(item) = current {
        if item.kind() == "mod_item"
            && item
                .child_by_field_name("name")
                .is_some_and(|name| node_text(&name, source) == "tests")
        {
            return true;
        }
        let mut previous = item.prev_named_sibling();
        while let Some(attribute) = previous {
            match attribute.kind() {
                "attribute_item" => {
                    let text: String = node_text(&attribute, source)
                        .chars()
                        .filter(|ch| !ch.is_whitespace())
                        .collect();
                    let content = text.strip_prefix("#[").and_then(|s| s.strip_suffix(']'));
                    if content.is_some_and(|content| {
                        content == "cfg(test)"
                            || ["test", "tokio::test", "async_std::test"]
                                .iter()
                                .any(|name| {
                                    content == *name
                                        || content
                                            .strip_prefix(name)
                                            .is_some_and(|suffix| suffix.starts_with('('))
                                })
                    }) {
                        return true;
                    }
                }
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            previous = attribute.prev_named_sibling();
        }
        current = item.parent();
    }
    false
}

// ---------------------------------------------------------------------------
// `use` declarations
// ---------------------------------------------------------------------------

/// One name a `use` declaration brings into scope: the path it names and the
/// alias it is bound to, if any. A glob is the path plus `::*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UseLeaf {
    pub path: String,
    pub alias: Option<String>,
}

/// Every leaf of a `use` tree. `use a::{b, c::d as e};` names `a::b` and
/// `a::c::d` (as `e`), `use a::{self}` names `a` itself, and `use a::*` is
/// the glob over `a`. Keeping only the first segment — as the generic import
/// extractor does — lost which module and item a path names, which is what
/// cross-file resolution needs. Empty for text that is not a well-formed
/// declaration; callers fall back to the first segment then.
pub(crate) fn use_leaves(text: &str) -> Vec<UseLeaf> {
    let Some(tokens) = tokens(text) else {
        return Vec::new();
    };
    // Visibility (`pub`, `pub(crate)`, `pub(in path)`) precedes the keyword.
    let Some(start) = tokens
        .iter()
        .position(|token| matches!(token, Token::Ident(word) if word == "use"))
    else {
        return Vec::new();
    };
    let mut parser = UseTreeParser {
        tokens: &tokens[start + 1..],
        position: 0,
    };
    let mut leaves = Vec::new();
    // A well-formed declaration consumes every token up to its `;`.
    let complete = parser.tree("", &mut leaves) && parser.position == parser.tokens.len();
    if complete {
        leaves
    } else {
        Vec::new()
    }
}

/// The tokens of a use tree, up to its `;`. `None` for text holding anything
/// a use tree cannot (a string, a macro invocation, ...).
fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        match rest.as_bytes().first().copied() {
            None | Some(b';') => return Some(tokens),
            Some(b':') if rest.starts_with("::") => {
                tokens.push(Token::ColonColon);
                rest = &rest[2..];
            }
            Some(b'{') => {
                tokens.push(Token::LBrace);
                rest = &rest[1..];
            }
            Some(b'}') => {
                tokens.push(Token::RBrace);
                rest = &rest[1..];
            }
            Some(b',') => {
                tokens.push(Token::Comma);
                rest = &rest[1..];
            }
            Some(b'*') => {
                tokens.push(Token::Star);
                rest = &rest[1..];
            }
            Some(b'(') => {
                tokens.push(Token::LParen);
                rest = &rest[1..];
            }
            Some(b')') => {
                tokens.push(Token::RParen);
                rest = &rest[1..];
            }
            Some(b'/') if rest.starts_with("//") => {
                rest = rest.split_once('\n').map_or("", |(_, after)| after);
            }
            Some(b'/') if rest.starts_with("/*") => {
                let end = rest[2..].find("*/")?;
                rest = &rest[end + 2..];
            }
            _ => {
                // Raw identifiers name ordinary items: `r#type` is `type`.
                let start = if rest.starts_with("r#") { 2 } else { 0 };
                let word: usize = rest[start..]
                    .chars()
                    .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                    .map(char::len_utf8)
                    .sum();
                if word == 0 {
                    return None;
                }
                tokens.push(Token::Ident(rest[start..start + word].to_string()));
                rest = &rest[start + word..];
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    ColonColon,
    LBrace,
    RBrace,
    Comma,
    Star,
    LParen,
    RParen,
}

/// Recursive descent over the use-tree grammar:
/// `tree ::= path (:: tree | :: { tree, ... } | :: *)? (as name)?`.
struct UseTreeParser<'t> {
    tokens: &'t [Token],
    position: usize,
}

impl UseTreeParser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn take(&mut self, token: &Token) -> bool {
        match self.peek() == Some(token) {
            true => {
                self.position += 1;
                true
            }
            false => false,
        }
    }

    fn ident(&mut self) -> Option<String> {
        let Token::Ident(word) = self.tokens.get(self.position)? else {
            return None;
        };
        self.position += 1;
        Some(word.clone())
    }

    /// Parse the tree continuing the path `prefix` (empty, or ending in `::`).
    /// Returns false when the tokens do not form a use tree.
    fn tree(&mut self, prefix: &str, leaves: &mut Vec<UseLeaf>) -> bool {
        let Some(name) = self.ident() else {
            return self.glob(prefix, leaves);
        };
        // `a::{self}` names `a` itself.
        let path = match name.as_str() {
            "self" if !prefix.is_empty() => prefix.trim_end_matches("::").to_string(),
            _ => format!("{prefix}{name}"),
        };
        if self.take(&Token::ColonColon) {
            if self.take(&Token::LBrace) {
                let inner = format!("{path}::");
                return self.list(&inner, leaves) && self.take(&Token::RBrace);
            }
            if self.peek() == Some(&Token::Star) {
                return self.glob(&format!("{path}::"), leaves);
            }
            return self.tree(&format!("{path}::"), leaves);
        }
        let aliased = matches!(self.peek(), Some(Token::Ident(word)) if word == "as");
        let alias = if aliased {
            self.position += 1;
            match self.ident() {
                Some(alias) => Some(alias),
                None => return false,
            }
        } else {
            None
        };
        // A leaf ends its tree: nothing, a comma or the closing brace follows.
        if !matches!(self.peek(), None | Some(Token::Comma) | Some(Token::RBrace)) {
            return false;
        }
        leaves.push(UseLeaf { path, alias });
        true
    }

    /// A glob over the path `prefix` names: `prefix*`.
    fn glob(&mut self, prefix: &str, leaves: &mut Vec<UseLeaf>) -> bool {
        if prefix.is_empty() || !self.take(&Token::Star) {
            return false;
        }
        leaves.push(UseLeaf {
            path: format!("{prefix}*"),
            alias: None,
        });
        true
    }

    /// `{ tree, tree, ... }`, each continuing the path `prefix`.
    fn list(&mut self, prefix: &str, leaves: &mut Vec<UseLeaf>) -> bool {
        loop {
            if self.peek() == Some(&Token::RBrace) {
                return true;
            }
            if !self.tree(prefix, leaves) {
                return false;
            }
            if !self.take(&Token::Comma) {
                return self.peek() == Some(&Token::RBrace);
            }
        }
    }
}

#[cfg(test)]
mod use_tests {
    use super::use_leaves;

    fn leaves(text: &str) -> Vec<(String, Option<String>)> {
        use_leaves(text)
            .into_iter()
            .map(|leaf| (leaf.path, leaf.alias))
            .collect()
    }

    fn leaf(path: &str) -> (String, Option<String>) {
        (path.to_string(), None)
    }

    #[test]
    fn single_paths_keep_their_whole_path() {
        assert_eq!(leaves("use std::io::Write;"), vec![leaf("std::io::Write")]);
        assert_eq!(
            leaves("pub use crate::langs::config::missing_language;"),
            vec![leaf("crate::langs::config::missing_language")]
        );
        assert_eq!(leaves("use super::*;"), vec![leaf("super::*")]);
    }

    #[test]
    fn braces_list_every_leaf() {
        assert_eq!(
            leaves("pub use db::{open_db, open_db_in_memory};"),
            vec![leaf("db::open_db"), leaf("db::open_db_in_memory")]
        );
        assert_eq!(leaves("pub use types::*;"), vec![leaf("types::*")]);
        // `self` names the module the list continues.
        assert_eq!(
            leaves("use crate::langs::{self, config};"),
            vec![leaf("crate::langs"), leaf("crate::langs::config")]
        );
        assert_eq!(leaves("use std::collections{};"), Vec::new());
    }

    #[test]
    fn nested_braces_and_aliases_keep_their_full_path() {
        assert_eq!(
            leaves("use crate::a::{b::{x, y as z}, w as v, self as s};"),
            vec![
                leaf("crate::a::b::x"),
                ("crate::a::b::y".to_string(), Some("z".to_string())),
                ("crate::a::w".to_string(), Some("v".to_string())),
                ("crate::a".to_string(), Some("s".to_string())),
            ]
        );
    }

    #[test]
    fn visibility_whitespace_and_comments_are_tolerated() {
        assert_eq!(
            leaves("pub(crate) use a::b as c;"),
            vec![("a::b".to_string(), Some("c".to_string()))]
        );
        assert_eq!(leaves("pub(in crate::outer) use a::b;"), vec![leaf("a::b")]);
        assert_eq!(
            leaves("use std::{\n    io,   // reads\n    fs,\n};"),
            vec![leaf("std::io"), leaf("std::fs")]
        );
        assert_eq!(leaves("use r#type::r#fn;"), vec![leaf("type::fn")]);
    }

    #[test]
    fn text_that_is_not_a_use_tree_yields_nothing() {
        assert_eq!(leaves("use \"literal\";"), Vec::new());
        assert_eq!(leaves("fn not_a_use() {}"), Vec::new());
        assert_eq!(leaves("use a::{b,;"), Vec::new());
    }
}
