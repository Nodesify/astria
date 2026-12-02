//! Lexical retrieval scoring: tokenization, stemming, corpus mode, entry
//! intent, and `score_nodes`.
//!
//! Definition, scope, and path evidence are kept separate from prose mentions.
#![allow(unused_imports)]

use super::*;
use astria_paths::relative_display;
use petgraph::graph::{DiGraph, EdgeIndex, NodeIndex};
use petgraph::visit::EdgeRef;
use petgraph::Direction;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

/// Lowercase word tokens, splitting camelCase / snake_case / kebab-case and
/// punctuation so "parseExtraction", "parse_extraction" and
/// "parse-extraction" all tokenize identically. CJK runs (Chinese, Japanese,
/// Korean) carry no such boundaries — a whole sentence would otherwise come
/// back as one useless token — so they are segmented with jieba before
/// joining the token list. Non-CJK tokenization is unchanged.
pub(crate) fn tokenize(s: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            let prev_upper = current.chars().last().is_some_and(|c| c.is_uppercase());
            if !current.is_empty() && ch.is_uppercase() && !prev_upper {
                tokens.push(std::mem::take(&mut current).to_lowercase());
            }
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current).to_lowercase());
        }
    }
    if !current.is_empty() {
        tokens.push(current.to_lowercase());
    }
    if tokens.iter().any(|t| contains_cjk(t)) {
        tokens = tokens
            .into_iter()
            .flat_map(|t| {
                if contains_cjk(&t) {
                    segment_cjk(&t)
                } else {
                    vec![t]
                }
            })
            .collect();
    }
    tokens
}

/// True when `s` holds any CJK ideograph, kana, or hangul — scripts where
/// word boundaries are not written and lexical matching needs segmentation.
pub(crate) fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c as u32,
            0x3040..=0x30FF       // Hiragana + Katakana
            | 0x3400..=0x4DBF     // CJK Extension A
            | 0x4E00..=0x9FFF     // CJK Unified Ideographs
            | 0xAC00..=0xD7AF     // Hangul syllables
            | 0xF900..=0xFAFF     // CJK Compatibility Ideographs
            | 0x20000..=0x2FA1F) // CJK Extensions B–F
    })
}

/// Segment one CJK-bearing token with jieba (dictionary + HMM for words the
/// dictionary misses). The segmenter is built once and shared; short-token
/// cuts are microseconds, and non-CJK text never reaches this path.
pub(crate) fn segment_cjk(token: &str) -> Vec<String> {
    static JIEBA: std::sync::OnceLock<jieba_rs::Jieba> = std::sync::OnceLock::new();
    let jieba = JIEBA.get_or_init(jieba_rs::Jieba::new);
    jieba
        .cut(token, true)
        .into_iter()
        .map(|word| word.to_lowercase())
        .filter(|word| !word.trim().is_empty())
        .collect()
}

/// The `k` node labels most similar to `query` — did-you-mean suggestions
/// so a failed lookup hands the agent something actionable instead of a
/// dead end. Best Jaro-Winkler score across the query's terms wins. Terms
/// come from the shared tokenizer so CJK queries segment instead of
/// arriving as one unsplittable run.
pub(crate) fn nearest_labels(loaded: &LoadedGraph, query: &str, k: usize) -> Vec<String> {
    let terms: Vec<String> = tokenize(query)
        .into_iter()
        .filter(|t| !STOPWORDS.contains(&t.as_str()))
        .filter(|t| t.len() > 2)
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, &String)> = Vec::new();
    for idx in loaded.graph.node_indices() {
        let label = &loaded.graph[idx].label;
        let label_lower = label.to_lowercase();
        let best = terms
            .iter()
            .map(|t| strsim::jaro_winkler(&label_lower, t))
            .fold(0.0_f64, f64::max);
        if best > 0.6 {
            scored.push((best, label));
        }
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(b.1))
    });
    scored.truncate(k);
    scored.into_iter().map(|(_, l)| l.clone()).collect()
}

/// Strip a simple English plural suffix so "communities" matches
/// "community" and "users" matches "user". Cheap morphology for code terms.
/// Per-query scoring debug (`ASTRIA_QUERY_DEBUG_SCORES=1`): dumps the top
/// scored nodes with their match components plus the final seed list to
/// stderr, so a retrieval miss is diagnosable from one query run.
pub(crate) fn debug_scores_enabled() -> bool {
    std::env::var("ASTRIA_QUERY_DEBUG_SCORES")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "on"))
}

pub(crate) fn truncate_label(s: &str) -> String {
    s.chars().take(34).collect()
}

pub(crate) fn stem(token: &str) -> &str {
    if token.len() > 4 && token.ends_with("ies") {
        &token[..token.len() - 3] // "communities" -> "communit" (matches "community" prefix-wise)
    } else if token.len() > 3 && token.ends_with('s') && !token.ends_with("ss") {
        &token[..token.len() - 1]
    } else {
        token
    }
}

/// Common filler and question words, filtered before scoring: they carry no
/// retrieval signal and let prose-heavy nodes win on stopwords alone.
pub(crate) const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "then", "than", "that", "this", "these", "those",
    "there", "here", "of", "in", "on", "at", "by", "for", "with", "from", "into", "about", "as",
    "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did", "doing", "have",
    "has", "had", "having", "will", "would", "shall", "should", "can", "could", "may", "might",
    "must", "to", "too", "it", "its", "itself", "they", "them", "their", "we", "us", "our", "you",
    "your", "i", "me", "my", "he", "she", "his", "her", "him", "what", "which", "who", "whom",
    "whose", "when", "where", "why", "how", "not", "no", "also", "just", "very", "some", "any",
    "each", "other", "more", "most",
];

/// Import-graph degree per node: how many `imports` edges leave and enter
/// each node. Entry-point questions ("what is the CLI entry point") ask for
/// a structural fact — the file execution starts from — that the import DAG
/// encodes (imports many modules, imported by none) and no file name spells
/// out; lexical scoring can never see it.
pub(crate) fn import_degrees(
    loaded: &LoadedGraph,
) -> (
    std::collections::HashMap<NodeIndex, u32>,
    std::collections::HashMap<NodeIndex, u32>,
) {
    let (mut out, mut inc) = (
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
    );
    for e in loaded.graph.edge_references() {
        if loaded.graph[e.id()].relation == "imports" {
            *out.entry(e.source()).or_insert(0u32) += 1;
            *inc.entry(e.target()).or_insert(0u32) += 1;
        }
    }
    (out, inc)
}

/// Test/spec/example files import many modules and are imported by none —
/// structurally indistinguishable from an entry file — but they are never
/// the program's front door, so they are excluded from entry candidacy.
pub(crate) fn is_testish_path(path: &str) -> bool {
    let p = path.to_lowercase().replace('\\', "/");
    p.split('/').any(|segment| {
        let words = tokenize(segment);
        words.iter().any(|word| {
            matches!(
                word.as_str(),
                "test"
                    | "tests"
                    | "spec"
                    | "specs"
                    | "example"
                    | "examples"
                    | "fixture"
                    | "fixtures"
                    | "benchmark"
                    | "benchmarks"
            )
        })
    })
}

/// Word sequences whose presence marks a question as asking for the
/// program's starting file rather than a concept. Matched as intact,
/// stem-equal token runs — never as substrings: "main file" must not fire
/// inside "domain files". Bare "bootstrap" is deliberately absent: too
/// many repos contain the CSS framework of that name, and a false entry
/// intent re-ranks import roots above every lexical match the question
/// actually earned.
pub(crate) const ENTRY_INTENT_PHRASES: &[&[&str]] = &[
    &["entry", "point"],
    &["entrypoint"],
    &["main", "file"],
    &["starting", "point"],
];

/// True when `tokens` contains an entry-intent phrase as a contiguous word
/// run, plural stems included ("entry points", "the entrypoints").
pub(crate) fn has_entry_intent(tokens: &[String]) -> bool {
    ENTRY_INTENT_PHRASES.iter().any(|phrase| {
        !phrase.is_empty()
            && tokens.windows(phrase.len()).any(|window| {
                window
                    .iter()
                    .zip(phrase.iter())
                    .all(|(token, word)| token.as_str() == *word || stem(token) == stem(word))
            })
    })
}

/// Minimum outgoing imports for a file to count as an entry candidate —
/// below this it is a leaf module, not a front door.
pub(crate) const ENTRY_MIN_IMPORTS: u32 = 3;

/// IDF floor/floor-cap: even a term in every label keeps a quarter of its
/// label weight, so ubiquitous terms still break ties, just never dominate.
pub(crate) const IDF_FLOOR: f64 = 0.25;

/// Normalize compound spelling within a segment while preserving qualifiers.
pub(crate) fn normalized_identifier(text: &str) -> String {
    let clean = text
        .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '?' | '!' | ';'))
        .trim_end_matches("()");
    clean
        .replace("::", ".")
        .split('.')
        .map(|segment| tokenize(segment).concat())
        .collect::<Vec<_>>()
        .join("::")
}

/// Match ordered lexical scope boundaries, excluding the file-id prefix.
/// A bare class discriminator may match a complete scope segment; a qualified
/// symbol must match complete trailing scope segments in their written order.
pub(crate) fn qualified_scope_match(term: &str, id: &str, label: &str) -> bool {
    if term.contains(['/', '\\']) {
        return false;
    }
    let want = normalized_identifier(term);
    let wanted: Vec<_> = want.split("::").collect();
    if wanted.iter().any(|segment| segment.is_empty()) {
        return false;
    }
    let mut structural: Vec<&str> = id.split("::").skip(1).collect();
    // JS repeated assignments add an extra numeric segment after the actual
    // declaration. Duplicate-id disambiguation can append __N to that ordinal.
    // A genuinely numeric label remains a declaration, not an assignment ordinal.
    if structural.len() > 1
        && structural.last().is_some_and(|tail| {
            let ordinal = tail.split("__").next().unwrap_or(tail);
            !ordinal.is_empty()
                && ordinal.bytes().all(|byte| byte.is_ascii_digit())
                && normalized_identifier(tail) != normalized_identifier(label)
        })
    {
        structural.pop();
    }
    // Declaration spelling and qualifiers come from the actual label; only
    // containing scope segments survive from structural identity metadata.
    structural.pop();
    let mut scopes: Vec<String> = structural.into_iter().map(normalized_identifier).collect();
    scopes.extend(normalized_identifier(label).split("::").map(str::to_string));
    if wanted.len() == 1 {
        scopes.iter().any(|scope| scope == wanted[0])
    } else {
        wanted.len() <= scopes.len()
            && scopes[scopes.len() - wanted.len()..]
                .iter()
                .zip(wanted)
                .all(|(actual, wanted)| actual == wanted)
    }
}

/// Reservation applies to written identifiers, not ordinary prose terms.
pub(crate) fn is_explicit_identifier(term: &str) -> bool {
    let quoted = term.starts_with(['`', '\"', '\'']);
    let text = term.trim_matches(|c: char| matches!(c, '`' | '\"' | '\'' | ',' | '?' | '!' | ';'));
    quoted
        || text.contains(['_', '-', '.', '/', '\\', ':', '('])
        || text
            .chars()
            .zip(text.chars().skip(1))
            .any(|(a, b)| a.is_lowercase() && b.is_uppercase())
}

/// Match complete path components in order, including partial repository paths.
pub(crate) fn path_discriminator_match(term: &str, path: &str) -> bool {
    let clean = term.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '?' | '!' | ';'));
    let wanted: Vec<String> = clean
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .map(normalized_identifier)
        .collect();
    let actual: Vec<String> = path
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .map(normalized_identifier)
        .collect();
    !wanted.is_empty()
        && wanted.len() <= actual.len()
        && actual.windows(wanted.len()).any(|window| window == wanted)
}

/// Qualified module names may be carried by the source path instead of id scopes.
/// Keep qualifier order and require the final component to name this definition.
pub(crate) fn definition_identifier_match(term: &str, id: &str, label: &str, path: &str) -> bool {
    if normalized_identifier(term) == normalized_identifier(label)
        || qualified_scope_match(term, id, label)
    {
        return true;
    }
    let clean = term
        .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '?' | '!' | ';'))
        .trim_end_matches("()");
    let qualified = clean.replace("::", ".");
    let parts: Vec<_> = qualified.split('.').map(normalized_identifier).collect();
    if parts.len() < 2
        || parts.iter().any(String::is_empty)
        || parts.last() != Some(&normalized_identifier(label))
    {
        return false;
    }
    let source = path.replace('\\', "/");
    let mut modules: Vec<_> = source.split('/').map(normalized_identifier).collect();
    if let Some(stem) = std::path::Path::new(&source)
        .file_stem()
        .and_then(|s| s.to_str())
    {
        if let Some(last) = modules.last_mut() {
            *last = normalized_identifier(stem);
        }
    }
    let scope = &parts[..parts.len() - 1];
    scope.len() <= modules.len() && modules.ends_with(scope)
}

pub(crate) fn component_coverage(needle: &[String], haystack: &[String]) -> f64 {
    if needle.is_empty() {
        return 0.0;
    }
    needle
        .iter()
        .filter(|part| {
            haystack
                .iter()
                .any(|word| word == *part || stem(word) == stem(part))
        })
        .count() as f64
        / needle.len() as f64
}

/// Prose node types: chunked document bodies share the document lifecycle
/// (seed quota, priors) with whole-document nodes.
pub(crate) fn is_doc_type(file_type: &str) -> bool {
    matches!(file_type, "document" | "reference" | "paper" | "chunk")
}

/// Node types written only by semantic (LLM) extraction — concepts, entities,
/// patterns, and modules derived from prose. Structural graphs never contain
/// them, so priors and quotas keyed on these types leave plain pipelines
/// untouched.
pub(crate) fn is_semantic_type(file_type: &str) -> bool {
    matches!(file_type, "concept" | "entity" | "pattern" | "module")
}

/// Node types the doc-seed quota treats as prose: documents, the summaries
/// derived from them, and images. An image node carries a caption, and
/// caption terms match a question as readily as a document's — it must not
/// out-seed real code on a code-majority graph.
pub(crate) fn is_doc_seed_type(file_type: &str) -> bool {
    is_doc_type(file_type) || is_semantic_type(file_type) || file_type == "image"
}

/// Share of prose-like nodes: documents plus semantic-derived summaries. On
/// an LLM-enriched docs-only corpus the concept/code nodes the extractor adds
/// would otherwise push the document share under `DOCS_MAJORITY_PROSE_SHARE`
/// and strand the corpus with two prose seeds.
pub(crate) fn prose_share(loaded: &LoadedGraph) -> f64 {
    let prose = loaded
        .graph
        .node_indices()
        .filter(|&i| {
            is_doc_type(&loaded.graph[i].file_type) || is_semantic_type(&loaded.graph[i].file_type)
        })
        .count();
    prose as f64 / loaded.graph.node_count().max(1) as f64
}

/// Which corpus a query runs against — the designed distinction that
/// decides whether prose nodes (documents, chunks) rank as first-class
/// content or under code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CorpusMode {
    /// Code-majority graph: code symbols rank first, doc seeds are capped,
    /// chunk bodies score under code.
    CodeMajority,
    /// Docs-majority graph (transcript corpora, docs-only sites): there is
    /// no code to protect, so prose nodes ARE the corpus — the doc-seed
    /// quota opens and chunks rank like documents.
    DocsMajority,
}

/// Prose share at and above which auto-detection calls a graph
/// docs-majority. A designed threshold, not a tuning knob: mixed graphs
/// (real repos — mostly code plus docs) stay code-majority; corpora that
/// are effectively all prose cross it. Pin either way with
/// `ASTRIA_CORPUS_MODE=docs|code` when auto-detection guesses wrong.
pub(crate) const DOCS_MAJORITY_PROSE_SHARE: f64 = 0.95;

/// Parsed `ASTRIA_CORPUS_MODE=docs|code` pin. Unrecognized values warn and
/// fall back to auto-detection — a typo must not silently pin a mode.
pub(crate) fn corpus_mode_pin() -> Option<CorpusMode> {
    let value = astria_core::env_var("CORPUS_MODE")?;
    match corpus_mode_pin_value(value.trim()) {
        Some(mode) => Some(mode),
        None => {
            eprintln!(
                "warning: ASTRIA_CORPUS_MODE={value:?} not recognized (docs|code); using auto-detection"
            );
            None
        }
    }
}

pub(crate) fn corpus_mode_pin_value(value: &str) -> Option<CorpusMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "docs" | "doc" | "documents" => Some(CorpusMode::DocsMajority),
        "code" => Some(CorpusMode::CodeMajority),
        _ => None,
    }
}

/// The corpus mode for one loaded graph: the env pin when set, otherwise
/// auto-detection from the prose share.
pub(crate) fn corpus_mode(loaded: &LoadedGraph) -> CorpusMode {
    corpus_mode_from(prose_share(loaded), corpus_mode_pin())
}

pub(crate) fn corpus_mode_from(share: f64, pin: Option<CorpusMode>) -> CorpusMode {
    pin.unwrap_or(if share >= DOCS_MAJORITY_PROSE_SHARE {
        CorpusMode::DocsMajority
    } else {
        CorpusMode::CodeMajority
    })
}

pub(crate) fn wants_docs(terms: &[String]) -> bool {
    terms.iter().flat_map(|t| tokenize(t)).any(|t| {
        matches!(
            t.as_str(),
            "docs" | "documentation" | "readme" | "guide" | "tutorial"
        )
    })
}

/// Ranked nodes plus the evidence the ranking was built on.
///
/// `salient_terms` are the query's highest-IDF terms — the ones that
/// identify the answer — and `max_salient_hits` is the best salient-term
/// coverage any node achieved. `max_matched_terms` of `effective_count`
/// is the best term coverage any node achieved at all, `entry_intent`
/// records whether structural entry-point candidates exist (those queries
/// are lexical-by-design). `missing_terms` are the effective terms that
/// matched nothing anywhere. Together these let callers tell "the graph
/// has evidence for what the question is about" from "nothing matched the
/// question's identifying terms" (the no-confident-match case).
pub(crate) struct ScoredNodes {
    pub(crate) ranked: Vec<(f64, NodeIndex)>,
    pub(crate) salient_terms: Vec<String>,
    pub(crate) max_salient_hits: usize,
    pub(crate) max_matched_terms: usize,
    pub(crate) effective_count: usize,
    pub(crate) entry_intent: bool,
    pub(crate) missing_terms: Vec<String>,
}

pub(crate) struct LexicalIndex {
    located_candidates: Vec<NodeIndex>,
    labels_lower: Vec<String>,
    labels_normalized: Vec<String>,
    label_components: Vec<Vec<String>>,
    doc_components: Vec<Vec<String>>,
    id_components: Vec<Vec<String>>,
    file_components: Vec<Vec<String>>,
    docs_lower: Vec<Option<String>>,
    document_frequency: HashMap<String, usize>,
}

impl LexicalIndex {
    fn new(loaded: &LoadedGraph) -> Self {
        let mut index = Self {
            located_candidates: Vec::new(),
            labels_lower: Vec::new(),
            labels_normalized: Vec::new(),
            label_components: Vec::new(),
            doc_components: Vec::new(),
            id_components: Vec::new(),
            file_components: Vec::new(),
            docs_lower: Vec::new(),
            document_frequency: HashMap::new(),
        };
        for node_idx in loaded.graph.node_indices() {
            let node = &loaded.graph[node_idx];
            let located = !node.source_file.is_empty()
                && !matches!(node.file_type.as_str(), "stub" | "reference");
            if located {
                index.located_candidates.push(node_idx);
            }
            let label = tokenize(&node.label);
            let doc: Vec<_> = node
                .docstring
                .as_deref()
                .map(|d| tokenize(d).into_iter().take(400).collect())
                .unwrap_or_default();
            // Unresolved receiver IDs encode their caller/expression, not a definition.
            let id = if located {
                tokenize(&node.id)
            } else {
                Vec::new()
            };
            let unique: HashSet<_> = label
                .iter()
                .chain(&doc)
                .chain(&id)
                .map(|t| stem(t).to_string())
                .collect();
            for term in unique {
                *index.document_frequency.entry(term).or_default() += 1;
            }
            index.labels_lower.push(node.label.to_lowercase());
            index
                .labels_normalized
                .push(normalized_identifier(&node.label));
            index
                .docs_lower
                .push(node.docstring.as_deref().map(str::to_lowercase));
            // Corpus-relative path tokens only: the filesystem location of
            // the corpus root is environment noise, and root segments
            // ("home", "runner", "work", ...) must not dilute or sway path
            // coverage — ranking must not depend on where the corpus sits.
            index
                .file_components
                .push(tokenize(&loaded.display_path(&node.source_file)));
            index.label_components.push(label);
            index.doc_components.push(doc);
            index.id_components.push(id);
        }
        index
    }

    fn frequency(&self, parts: &[String]) -> usize {
        if parts.len() == 1 {
            return self
                .document_frequency
                .get(stem(&parts[0]))
                .copied()
                .unwrap_or(0);
        }
        self.label_components
            .iter()
            .zip(self.doc_components.iter().zip(&self.id_components))
            .filter(|(label, (doc, id))| {
                component_coverage(parts, label) == 1.0
                    || component_coverage(parts, doc) == 1.0
                    || component_coverage(parts, id) == 1.0
            })
            .count()
    }
}

pub(crate) fn score_nodes(loaded: &LoadedGraph, terms: &[String]) -> ScoredNodes {
    // In a behavior question, a trailing verb of asking is a question cue,
    // not a request for symbols: "work" in "how does git status work" would
    // otherwise request gitWorkTreeStatus, and "show" in "what does the
    // diagnose health report show" requested showInfoForNode. Such a cue is
    // often the question's rarest word, and so its salient term: the viewer
    // function outranked diagnose() on that one word (#156). Preserve the
    // words in other contexts (work queues, explicit identifiers, and
    // document questions).
    let behavior_question = match (terms.first(), terms.get(1)) {
        (Some(first), Some(second)) => {
            let action = second.to_lowercase();
            (first.eq_ignore_ascii_case("how")
                && matches!(action.as_str(), "does" | "do" | "is" | "are"))
                || (first.eq_ignore_ascii_case("what") && matches!(action.as_str(), "does" | "do"))
        }
        _ => false,
    };
    let trimmed_terms = if behavior_question
        && terms.last().is_some_and(|term| {
            matches!(
                term.trim_end_matches(['?', '.', '!']),
                "work" | "works" | "show" | "shows"
            )
        }) {
        &terms[..terms.len() - 1]
    } else {
        terms
    };
    let terms = trimmed_terms;
    // IDF weights + per-node lowercase labels, one shared pre-pass.
    let n_nodes = loaded.graph.node_count().max(1) as f64;
    let ln_nodes = n_nodes.ln().max(1.0);
    let lexical = loaded.lexical.get_or_init(|| LexicalIndex::new(loaded));
    let labels_lower = &lexical.labels_lower;
    let docs_majority = matches!(corpus_mode(loaded), CorpusMode::DocsMajority);
    let label_components = &lexical.label_components;
    // Chunk and document bodies feed the IDF pre-pass too: scoring matches
    // those terms against docstrings, so a term that is common in bodies
    // but rare in first lines ("group", "friends" in transcripts) would
    // otherwise get near-max weight and let any node that merely mentions
    // it outrank the node whose text actually answers.
    // Qualified ids participate in IDF like labels and bodies: id tokens
    // repeat across a repo ("src", "core", "tests") and must not act as
    // rare discriminators.
    let id_components = &lexical.id_components;
    let term_components: HashMap<&str, Vec<String>> = terms
        .iter()
        .map(|term| (term.trim(), tokenize(term.trim())))
        .collect();
    let mut idf: std::collections::HashMap<&str, f64> = std::collections::HashMap::new();
    let mut effective: Vec<&String> = Vec::new();
    for term in terms {
        let t = term.trim();
        if t.len() <= 2 || STOPWORDS.contains(&t.to_lowercase().as_str()) {
            continue;
        }
        effective.push(term);
    }
    // Effective terms with zero coverage hits anywhere — the question's
    // vocabulary the graph does not share, named in a refusal message.
    let mut missing_terms: Vec<String> = Vec::new();
    for term in &effective {
        let hits = lexical.frequency(&term_components[term.trim()]);
        let w = if hits == 0 {
            missing_terms.push((*term).clone());
            1.0
        } else {
            ((n_nodes / hits as f64).ln() / ln_nodes).clamp(IDF_FLOOR, 1.0)
        };
        idf.insert(term.as_str(), w);
    }
    let idf_weight = |term: &str| -> f64 { idf.get(term).copied().unwrap_or(1.0) };

    // Salient-term coverage: the query's highest-IDF terms are the ones
    // that identify the answer. A long natural-language description
    // (RepoQA-style numbered specifications, issue bodies) otherwise lets
    // nodes that match many WEAK terms ("line", "code", "output") outrank
    // the node matching the few strong ones — the unnormalized term sum
    // buried the true function outside the seed set. Nodes are scaled by
    // how much of the salient set they touch: full salient coverage keeps
    // the score, zero salient evidence is damped to 60%.
    let mut salient_terms: Vec<&String> = effective.clone();
    salient_terms.sort_by(|a, b| {
        idf_weight(b)
            .partial_cmp(&idf_weight(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cmp(b))
    });
    let salient_k = effective.len().div_ceil(4).clamp(1, 3);
    salient_terms.truncate(salient_k);
    let salient_set: std::collections::HashSet<&str> =
        salient_terms.iter().map(|t| t.as_str()).collect();
    let salient_owned: Vec<String> = salient_terms.iter().map(|t| (*t).clone()).collect();

    // Entry-point intent: detect once, pay for the degree maps only then.
    // Phrase runs are matched over the token stream, not a joined string.
    let question_tokens: Vec<String> = terms.iter().flat_map(|t| tokenize(t)).collect();
    let wants_tests = question_tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "test"
                | "tests"
                | "testing"
                | "spec"
                | "specs"
                | "benchmark"
                | "benchmarks"
                | "example"
                | "examples"
        )
    });
    let wants_docs = wants_docs(terms);
    let wants_history = question_tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "historical" | "history" | "resolved" | "superseded" | "previous" | "past"
        )
    });
    // A capitalized subject can name a simple type (Parser, Work), even
    // without a scope separator or a camelCase boundary. Keep exact type
    // lookup ahead of unrelated functions matching only its module path.
    let named_type = behavior_question
        && terms.iter().skip(2).any(|term| {
            term.chars().next().is_some_and(char::is_uppercase)
                && lexical.located_candidates.iter().any(|&idx| {
                    let node = &loaded.graph[idx];
                    node.source_line.is_some()
                        && !node.label.ends_with("()")
                        && !label_is_file(&node.label)
                        && !is_doc_type(&node.file_type)
                        && !is_semantic_type(&node.file_type)
                        && normalized_identifier(term) == lexical.labels_normalized[idx.index()]
                })
        });
    let behavior_intent = behavior_question && !docs_majority && !wants_docs && !named_type;
    let code_intent = !wants_docs
        && (behavior_intent
            || terms.iter().any(|t| is_explicit_identifier(t))
            || question_tokens.iter().any(|t| {
                matches!(
                    t.as_str(),
                    "implementation"
                        | "implement"
                        | "implemented"
                        | "implements"
                        | "function"
                        | "method"
                        | "class"
                        | "symbol"
                        | "definition"
                        | "code"
                        | "source"
                )
            }));
    let identifiers: Vec<_> = effective
        .iter()
        .copied()
        .filter(|term| is_explicit_identifier(term))
        .collect();
    // Plain names need a declaration cue immediately before them. Do not
    // turn every word in a code-oriented prose question into a symbol request.
    let bare_symbols: Vec<&String> = if code_intent {
        terms
            .iter()
            .enumerate()
            .filter_map(|(index, term)| {
                let clean = term
                    .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '?' | '!' | ';'));
                if is_explicit_identifier(term)
                    || clean.len() <= 2
                    || !clean.chars().all(|c| c.is_alphanumeric())
                    || STOPWORDS.contains(&clean.to_lowercase().as_str())
                {
                    return None;
                }
                let mut previous = index.checked_sub(1)?;
                if matches!(
                    terms[previous].to_lowercase().as_str(),
                    "named" | "called" | "of" | "for"
                ) {
                    previous = previous.checked_sub(1)?;
                }
                matches!(
                    terms[previous].to_lowercase().as_str(),
                    "function"
                        | "method"
                        | "class"
                        | "symbol"
                        | "definition"
                        | "implementation"
                        | "implement"
                )
                .then_some(term)
            })
            .collect()
    } else {
        Vec::new()
    };
    let wants_entry = has_entry_intent(&question_tokens);
    let (imports_out, imports_in) = if wants_entry {
        import_degrees(loaded)
    } else {
        (
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        )
    };

    let mut scored: Vec<(f64, NodeIndex)> = Vec::new();
    let mut entry_candidates = HashSet::new();
    let mut definition_candidates = HashSet::new();
    let debug_scores = debug_scores_enabled();
    // Per-node (matched_terms, salient_hits) in node-index order, for the dump.
    let mut debug_rows: HashMap<NodeIndex, (usize, usize)> = HashMap::new();
    let mut max_salient_hits = 0usize;
    let mut max_matched_terms = 0usize;
    let effective_terms_count = terms
        .iter()
        .filter(|t| {
            let t = t.trim();
            t.len() > 2 && !STOPWORDS.contains(&t.to_lowercase().as_str())
        })
        .count();
    let candidates: Box<dyn Iterator<Item = NodeIndex> + '_> = if code_intent {
        Box::new(lexical.located_candidates.iter().copied())
    } else {
        Box::new(loaded.graph.node_indices())
    };
    for idx in candidates {
        let i = idx.index();
        let node = &loaded.graph[idx];
        // Code answers rank above documentation and speculative stubs on
        // equal term evidence: without the prior, prose-heavy doc nodes and
        // std-call stubs crowd code symbols out of the seed set.
        let is_chunk = node.file_type == "chunk";
        let is_doc = is_chunk
            || is_doc_type(&node.file_type)
            // An image ranks like the document its caption belongs to.
            || node.file_type == "image";
        let symbol_parts = &label_components[i];
        let is_test = node.file_type == "test"
            || is_testish_path(&node.source_file)
            || symbol_parts
                .first()
                .is_some_and(|p| matches!(p.as_str(), "test" | "tests" | "spec" | "bench"))
            || node.id.contains("::tests::");
        if code_intent && is_test && !wants_tests {
            continue;
        }
        let mut prior = if is_test {
            if wants_tests {
                1.25
            } else {
                0.4
            }
        } else if is_chunk {
            // Chunked prose out-scoring code on body-term luck displaced
            // exact code answers by a couple of ranks; in code-majority
            // graphs chunks rank under documents, while on docs-majority
            // graphs they ARE the corpus and rank like any document.
            if docs_majority {
                if wants_docs {
                    1.25
                } else {
                    0.55
                }
            } else {
                0.45
            }
        } else if is_doc {
            if wants_docs {
                1.25
            } else {
                0.55
            }
        } else if is_semantic_type(&node.file_type) {
            // LLM-derived concept/summary nodes keyword-match prose questions
            // as strongly as the documents they were extracted from, and at
            // the code prior (1.0) they crowd both code symbols and the
            // primary document that actually holds the answer. Rank them
            // just under primary documents on doc-intent questions, under
            // code otherwise.
            if wants_docs {
                1.1
            } else {
                0.55
            }
        } else if node.source_file.is_empty()
            && matches!(node.file_type.as_str(), "stub" | "reference")
        {
            0.05
        } else {
            1.0
        };
        // Behavior is implemented by callable declarations. Return types,
        // constants and prose may describe it, but should not displace the
        // executable symbol when they share the same query vocabulary.
        if behavior_intent
            && node.label.ends_with("()")
            && !is_doc
            && !is_semantic_type(&node.file_type)
            && node.source_line.is_some()
        {
            prior *= 2.0;
        }
        if !wants_history
            && node.signature.as_deref().is_some_and(|s| {
                s.starts_with("astria-document: ")
                    && (s.contains("status=resolved") || s.contains("status=superseded"))
            })
        {
            prior *= 0.25;
        }
        // Consecutive question tokens that appear verbatim in a node's label
        // or docstring ("blast radius") mark the node as the concept's home;
        // token-level scoring alone treats the words as unrelated and loses
        // to weaker-but-lexically-luckier matches.
        let doc_lower = &lexical.docs_lower[i];
        let label_lower_full = &labels_lower[i];
        let mut phrase_bonus = 0.0f64;
        for w in terms.windows(2) {
            let phrase = format!("{} {}", w[0].to_lowercase(), w[1].to_lowercase());
            let hit = label_lower_full.contains(&phrase)
                || doc_lower.as_deref().is_some_and(|d| d.contains(&phrase));
            if hit {
                phrase_bonus += 0.5;
            }
        }
        let phrase_bonus = phrase_bonus.min(1.0);
        let label_tokens = &label_components[i];
        let file_tokens = &lexical.file_components[i];
        // Chunked prose bodies live in the docstring; 400 tokens keeps
        // whole-chunk scoring affordable while matching deep into the chunk.
        let doc_tokens = &lexical.doc_components[i];
        let mut score = 0.0;
        let mut matched_terms = 0usize;
        let mut salient_hits = 0usize;
        for term in terms {
            let term = term.trim();
            if term.len() <= 2 {
                continue;
            }
            let term_lower = term.to_lowercase();
            // Question words carry no retrieval signal: "where is the SSRF
            // validation and what does it check" must score on ssrf/url/
            // validation/check, not on "where"/"does" matching every doc
            // heading that contains them.
            if STOPWORDS.contains(&term_lower.as_str()) {
                continue;
            }
            let term_tokens = &term_components[term];
            let normalized = normalized_identifier(term);
            let label_normalized = &lexical.labels_normalized[i];
            let coverage = component_coverage(term_tokens, label_tokens);
            // Chunk labels are a truncated first line of the chunk's own
            // body, which the docstring below scores in full. Amplifying
            // that prefix at label weight double-counts body text, so a
            // lucky opening line (a later session re-mentioning a topic)
            // outranks the chunk whose body actually answers the question.
            let label_score = if is_chunk {
                0.0
            } else if &normalized == label_normalized {
                4.0
            } else if coverage == 1.0 {
                2.0
            } else {
                0.5 * coverage * coverage
            };
            let doc_coverage = component_coverage(term_tokens, doc_tokens);
            let path_coverage = component_coverage(term_tokens, file_tokens);
            // A qualified question term ("BaseCommand.get_usage") matches a
            // node's scope-qualified id even though every same-name symbol
            // shares one bare label ("get_usage()"); without id evidence the
            // tie falls to degree and a same-name symbol from the wrong
            // class wins the answer slot.
            let id_coverage = component_coverage(term_tokens, &id_components[i]);
            let scope_match = is_explicit_identifier(term)
                && definition_identifier_match(term, &node.id, &node.label, &node.source_file);
            let path_match =
                is_explicit_identifier(term) && path_discriminator_match(term, &node.source_file);
            let id_score = if scope_match {
                4.0
            } else {
                let coefficient = if is_explicit_identifier(term) {
                    0.25
                } else {
                    1.0
                };
                coefficient * id_coverage * id_coverage
            };
            // A chunk's body is its content: body evidence there scores at
            // label parity, so label luck (a speaker name in the first line)
            // cannot outrank the chunk that actually answers the question.
            let doc_coeff = if is_chunk { 1.1 } else { 0.35 };
            let doc_score = doc_coeff * doc_coverage * doc_coverage;
            let path_score = if path_match {
                3.0
            } else {
                0.55 * path_coverage * path_coverage
            };
            let fuzzy_score = if label_score + doc_score + path_score == 0.0
                && term_tokens.len() == 1
                && label_tokens
                    .iter()
                    .any(|lt| strsim::jaro_winkler(lt, &term_tokens[0]) > 0.9)
            {
                0.15
            } else {
                0.0
            };
            if label_score + doc_score + path_score + id_score + fuzzy_score > 0.0 {
                matched_terms += 1;
                if salient_set.contains(term) {
                    salient_hits += 1;
                }
            }
            score += (label_score.max(doc_score) + id_score + path_score + fuzzy_score)
                * idf_weight(term);
        }
        // Reserve a ranking tier for actual definitions satisfying every written
        // discriminator. Prose mentions and wrong-scope same-name methods cannot
        // enter this tier. Document intent keeps its existing lexical behavior.
        let behavior_definition = behavior_intent
            && identifiers.is_empty()
            && bare_symbols.is_empty()
            && node.label.ends_with("()")
            && node.source_line.is_some()
            && matched_terms > 0;
        let named_definition = code_intent
            && (!identifiers.is_empty() || !bare_symbols.is_empty())
            && bare_symbols
                .iter()
                .all(|term| normalized_identifier(term) == normalized_identifier(&node.label))
            && identifiers.iter().all(|term| {
                definition_identifier_match(term, &node.id, &node.label, &node.source_file)
                    || path_discriminator_match(term, &node.source_file)
            });
        if (behavior_definition || named_definition)
            && !is_doc
            && !is_semantic_type(&node.file_type)
            && node.file_type != "stub"
            && !label_is_file(&node.label)
            && (!is_test || wants_tests)
        {
            definition_candidates.insert(idx);
        }
        // Questions are multi-term: a node covering most of them outranks a
        // lexically lucky single-term match ("paint" in a speaker line vs
        // the chunk holding melanie + painted + sunrise).
        if effective_terms_count > 0 {
            score *= 0.8 + 0.2 * (matched_terms as f64 / effective_terms_count as f64);
        }
        // Salient-term coverage scaling (see the salient_terms pre-pass):
        // matches on the query's rarest terms are worth structurally more
        // than matches on its common ones.
        if !salient_terms.is_empty() {
            score *= 0.6 + 0.4 * (salient_hits as f64 / salient_terms.len() as f64);
        }
        // Entry-point intent: a file that imports many modules and is
        // imported by none is the program's front door, whatever it is
        // named ("index.ts", "main.rs", "cli.py").
        if wants_entry
            && label_is_file(&node.label)
            && node.file_type == "code"
            && !is_test
            && imports_in.get(&idx).copied().unwrap_or(0) == 0
            && imports_out.get(&idx).copied().unwrap_or(0) >= ENTRY_MIN_IMPORTS
        {
            entry_candidates.insert(idx);
        }
        if score > 0.0 || entry_candidates.contains(&idx) {
            scored.push(((score + phrase_bonus) * prior, idx));
        }
        max_salient_hits = max_salient_hits.max(salient_hits);
        max_matched_terms = max_matched_terms.max(matched_terms);
        if debug_scores {
            debug_rows.insert(idx, (matched_terms, salient_hits));
        }
    }
    if !definition_candidates.is_empty() && !wants_entry {
        let ceiling = scored
            .iter()
            .map(|(score, _)| *score)
            .fold(0.0_f64, f64::max);
        for (score, idx) in &mut scored {
            if definition_candidates.contains(idx) {
                *score += ceiling + 1.0;
            }
        }
    }
    // Explicit entry intent gives import roots precedence over lexical
    // mentions of "entry point". The tier is derived from this candidate
    // set, so changing lexical weights cannot drown out structural evidence.
    if !entry_candidates.is_empty() {
        let lexical_ceiling = scored
            .iter()
            .map(|(score, _)| *score)
            .fold(0.0_f64, f64::max);
        for (score, idx) in &mut scored {
            if entry_candidates.contains(idx) {
                *score += lexical_ceiling + 1.0;
            }
        }
    }
    // Deterministic order: score desc, then label, then id.
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| loaded.graph[a.1].label.cmp(&loaded.graph[b.1].label))
            .then_with(|| loaded.graph[a.1].id.cmp(&loaded.graph[b.1].id))
    });
    if debug_scores {
        eprintln!(
            "-- score dump: top {} of {} scored (matched/effective, salient/k) --",
            scored.len().min(15),
            scored.len()
        );
        for (rank, (score, idx)) in scored.iter().take(15).enumerate() {
            let n = &loaded.graph[*idx];
            let (matched, salient) = debug_rows.get(idx).copied().unwrap_or((0, 0));
            eprintln!(
                "  #{:<2} score={:<9.3} matched={:<3}/{} salient={:<2}/{} {} [{}]",
                rank + 1,
                score,
                matched,
                effective_terms_count,
                salient,
                salient_terms.len(),
                truncate_label(&n.label),
                truncate_label(&n.id),
            );
        }
    }
    ScoredNodes {
        ranked: scored,
        salient_terms: salient_owned,
        max_salient_hits,
        max_matched_terms,
        effective_count: effective_terms_count,
        entry_intent: !entry_candidates.is_empty(),
        missing_terms,
    }
}
