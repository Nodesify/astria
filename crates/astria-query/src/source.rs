//! Bounded source search and progressive expansion of graph evidence.
use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Compact,
    Signature,
    Source,
}

impl View {
    pub fn parse(view: Option<&str>) -> astria_core::Result<Self> {
        Ok(match view.unwrap_or("compact") {
            "compact" => Self::Compact,
            "signature" => Self::Signature,
            "source" => Self::Source,
            _ => {
                return Err(astria_core::AstriaError::Graph(
                    "view must be compact, signature or source".into(),
                ))
            }
        })
    }
}

/// Retain the original wording (including identifiers). Add a small coding
/// vocabulary for mixed Chinese/English questions, without calling a model.
pub(super) fn query_terms(question: &str) -> Vec<String> {
    let mut terms: Vec<_> = question.split_whitespace().map(str::to_owned).collect();
    if contains_cjk(question) {
        for (word, key) in [
            ("事务", "transaction"),
            ("提交", "commit"),
            ("写入", "write"),
            ("保存", "save"),
            ("存储", "store"),
            ("读取", "read"),
            ("配置", "config"),
            ("索引", "index"),
            ("缓存", "cache"),
            ("更新", "update"),
            ("解析", "parse"),
            ("数据库", "database"),
            ("图谱", "graph"),
            ("图数据", "graph"),
            ("检索", "query"),
            ("查询", "query"),
            ("文档", "docs"),
            ("错误", "error"),
            ("验证", "validate"),
            ("登录", "login"),
            ("权限", "permission"),
            ("认证", "auth"),
            ("预算", "budget"),
            ("会话", "session"),
            ("路由", "route"),
            ("创建", "create"),
            ("加载", "load"),
        ] {
            if question.contains(word) {
                terms.push(key.into());
            }
        }
    }
    terms
}

fn search_words(terms: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    for token in terms.iter().flat_map(|t| tokenize(t)) {
        if token.len() < 3
            || contains_cjk(&token)
            || matches!(
                token.as_str(),
                "where"
                    | "what"
                    | "when"
                    | "how"
                    | "who"
                    | "are"
                    | "the"
                    | "does"
                    | "and"
                    | "can"
                    | "which"
                    | "this"
                    | "from"
                    | "into"
                    | "function"
                    | "implemented"
                    | "implement"
                    | "implementation"
                    | "code"
                    | "find"
                    | "with"
                    | "that"
                    | "for"
            )
        {
            continue;
        }
        let term = match token.as_str() {
            "committed" | "committing" => "commit",
            "writes" | "writing" | "written" => "write",
            "saved" | "saving" => "save",
            "stored" | "storing" => "store",
            "reads" | "reading" => "read",
            "parsed" | "parsing" => "parse",
            "loaded" | "loading" => "load",
            "created" | "creating" => "create",
            _ => &token,
        };
        if !keys.iter().any(|k| k == term) {
            keys.push(term.to_owned());
        }
        if keys.len() == 8 {
            break;
        }
    }
    keys
}

// Local edits invalidate relationships, but the manifest can still attest to
// individual byte-identical files. Unknown or incompatible snapshots stay closed.
fn can_verify(f: &astria_detect::freshness::GraphFreshness) -> bool {
    f.graph_generation.is_some()
        && f.source_changes_known
        && f.error.is_none()
        && !f.extraction_outdated
        && f.version_warning.is_none()
        && f.stale_external_indexes.is_empty()
        && f.artifacts_consistent != Some(false)
        && (f.status == "fresh" || (f.status == "stale" && f.added + f.modified + f.deleted > 0))
}

/// Search a short list of implementation files. A body match is a location
/// hint, never evidence for a new call edge.
pub(super) fn rerank(
    graph: &LoadedGraph,
    question: &str,
    terms: &[String],
    scores: &mut Vec<(f64, NodeIndex)>,
    fresh: Option<&astria_detect::freshness::GraphFreshness>,
) -> HashMap<NodeIndex, i64> {
    let mut hits = HashMap::new();
    let docs = wants_docs(terms);
    let top = scores.first().map_or(1.0, |p| p.0.max(1.0));
    if docs {
        scores.sort_by_key(|(_, i)| !is_doc_seed_type(&graph.graph[*i].file_type));
        for (s, i) in scores.iter_mut() {
            if is_doc_seed_type(&graph.graph[*i].file_type) {
                *s += top;
            }
        }
        return hits;
    }
    let literal = question
        .match_indices(['"', '\x60', '\''])
        .find_map(|(pos, quote)| {
            let (_, rest) = question.split_at(pos + quote.len());
            let (phrase, _) = rest.split_once(quote)?;
            ((3..=128).contains(&phrase.len()) && phrase.trim() == phrase).then_some(phrase)
        })
        .map(str::to_lowercase);
    let words = search_words(terms);
    let natural = question.split_whitespace().count() >= 3 || contains_cjk(question);
    if literal.is_none() && (!natural || words.len() < 2) {
        return hits;
    }
    let Some(root) = graph
        .root
        .as_deref()
        .filter(|_| fresh.is_some_and(can_verify))
    else {
        return hits;
    };
    let mut files = HashMap::<&str, Vec<NodeIndex>>::new();
    let mut priority = HashMap::<&str, usize>::new();
    for (_, idx) in scores.iter().take(100) {
        let n = &graph.graph[*idx];
        if n.file_type == "code" {
            *priority.entry(&n.source_file).or_default() += 1;
        }
    }
    for idx in graph.graph.node_indices() {
        let n = &graph.graph[idx];
        if n.file_type != "code"
            || n.source_line.is_none()
            || n.source_file.is_empty()
            || label_is_file(&n.label)
        {
            continue;
        }
        files.entry(&n.source_file).or_default().push(idx);
        // Also consider callers of a matching operation, even when the
        // caller's own name contains none of the search vocabulary.
        for edge in graph.graph.edges(idx) {
            if edge.weight().relation != "calls" {
                continue;
            }
            let called = graph.graph[edge.target()].label.to_ascii_lowercase();
            if words.iter().any(|w| called.contains(w)) {
                *priority.entry(&n.source_file).or_default() += 2;
            }
        }
    }
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by_cached_key(|(p, _)| {
        (
            is_testish_path(p),
            std::cmp::Reverse(priority.get(p).copied().unwrap_or(0)),
            *p,
        )
    });
    let mut remaining = 4 * 1024 * 1024;
    let mut strength = Vec::new();
    for (file, mut defs) in files.into_iter().take(96) {
        if remaining == 0 {
            break;
        }
        let rel = graph.display_path(file);
        let Some((text, _)) = graph
            .manifest
            .verified_code(Path::new(root), &rel, &mut remaining)
        else {
            continue;
        };
        let lines: Vec<_> = text.lines().collect();
        // An imported library disambiguates a body match but cannot
        // qualify a definition or supply the cited line by itself.
        let mut imports = 0u16;
        for line in lines.iter().take(48) {
            let line = line.trim_start();
            if line.starts_with("use ")
                || line.starts_with("import ")
                || line.starts_with("from ")
                || line.starts_with("#include ")
                || line.contains("require(")
            {
                let line = line.to_ascii_lowercase();
                for (i, word) in words.iter().enumerate() {
                    if line.contains(word) {
                        imports |= 1 << i;
                    }
                }
            }
        }
        defs.sort_by_key(|i| graph.graph[*i].source_line);
        for (k, &idx) in defs.iter().enumerate() {
            let start = graph.graph[idx].source_line.unwrap_or(0).max(1) as usize - 1;
            let end = defs
                .get(k + 1)
                .and_then(|j| graph.graph[*j].source_line)
                .map_or(lines.len(), |l| l.saturating_sub(1).max(0) as usize)
                .min(lines.len())
                .min(start + 160);
            if start >= end {
                continue;
            }
            let mut matched = 0u16;
            let mut best = (0usize, start);
            let mut exact = false;
            let mut operation = false;
            for (offset, line) in lines[start..end].iter().enumerate() {
                if line.len() > 1500 || line.trim_start().starts_with("//") {
                    continue;
                }
                let line = line.to_ascii_lowercase();
                let mut call = false;
                let mask = words.iter().enumerate().fold(0u16, |m, (j, w)| {
                    let sql_write = w == "write"
                        && (line.contains("insert into ")
                            || line.contains("insert or ")
                            || line.contains("update ") && line.contains(" set "));
                    if line.contains(w) || sql_write {
                        call |= line
                            .split(w)
                            .skip(1)
                            .any(|s| s.trim_start().starts_with('('));
                        m | (1 << j)
                    } else {
                        m
                    }
                });
                let quote = literal.as_ref().is_some_and(|s| line.contains(s));
                matched |= mask;
                exact |= quote;
                operation |= call;
                let weight = mask.count_ones() as usize * 2
                    + usize::from(call) * 3
                    + usize::from(quote) * 20;
                if weight > best.0 {
                    best = (weight, start + offset);
                }
            }
            let count = matched.count_ones() as usize;
            if exact || count >= 2 && count * 2 >= words.len() {
                hits.insert(idx, (best.1 + 1) as i64);
                let support = usize::from(imports & !matched != 0) + usize::from(operation);
                strength.push((idx, count + support + usize::from(exact) * 10));
            }
        }
    }
    if hits.is_empty() {
        return hits;
    }
    let mut by_node: HashMap<_, _> = scores.iter().map(|(s, i)| (*i, *s)).collect();
    for (idx, weight) in strength {
        let value = by_node.entry(idx).or_default();
        let connected = graph
            .graph
            .edges(idx)
            .any(|e| e.weight().relation == "calls" && hits.contains_key(&e.target()));
        let score = (weight as f64 / words.len().max(1) as f64).min(1.5);
        *value += top * (score + if connected { 0.25 } else { 0.0 });
    }
    *scores = by_node.into_iter().map(|(idx, s)| (s, idx)).collect();
    scores.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| graph.graph[a.1].id.cmp(&graph.graph[b.1].id))
    });
    hits
}

fn fits(out: &mut String, fragment: &str, budget: i64) -> bool {
    let old = out.len();
    out.push_str(fragment);
    if count_response_tokens(out) > budget as usize {
        out.truncate(old);
        return false;
    }
    true
}

/// References survive an unrelated publication within this checkout. Every
/// read rechecks file bytes and redaction. Increment the policy tag when it changes.
pub fn expand(
    db: &Connection,
    db_path: &str,
    response: &mut QueryResponse,
    view: View,
    seen: &[String],
    budget: i64,
) -> astria_core::Result<()> {
    if seen.len() > 128 || seen.iter().any(|s| s.len() > 80) {
        return Err(astria_core::AstriaError::Graph(
            "at most 128 short snippet references".into(),
        ));
    }
    let out = &mut response.text;
    if view == View::Signature {
        for node in response.nodes.iter().take(10) {
            if let Some(s) = node.signature.as_ref().or(node.summary.as_ref()) {
                fits(out, &format!("{}  {}\n", node.label, s), budget);
            }
        }
    }
    if view != View::Source {
        return Ok(());
    }
    let Some(fresh) = response.freshness.as_ref().filter(|f| can_verify(f)) else {
        fits(out, "Source unavailable: verify freshness.\n", budget);
        return Ok(());
    };
    if fresh.status != "fresh" {
        fits(
            out,
            "Index stale. Excerpts checked per file. Relationships may have changed.\n",
            budget,
        );
    }
    let path = Path::new(db_path);
    let Some(root) = path
        .parent()
        .filter(|d| d.ends_with(".astria") && path.ends_with("db.sqlite"))
        .and_then(Path::parent)
    else {
        return Ok(());
    };
    let manifest = published_manifest(db);
    manifest.entries(db)?;
    let mut files = HashMap::new();
    let mut remaining = 4 * 1024 * 1024;
    let mut ranges = Vec::new();
    // For an edit, show the definition before spending tokens on call sites.
    if response.route == "context" {
        if let Some(n) = response.nodes.first() {
            if let Some(line) = n.source_line {
                ranges.push((n.source_file.as_str(), line));
            }
        }
    }
    // Use graph locations only. Never read arbitrary supplied file names.
    for n in &response.nodes {
        if let Some(l) = n.match_line {
            ranges.push((n.source_file.as_str(), l));
        }
    }
    for e in &response.edges {
        if let Some(l) = e.source_line.filter(|_| e.relation != "contains") {
            ranges.push((e.source_file.as_str(), l));
        }
    }
    for n in &response.nodes {
        if let Some(l) = n.source_line {
            ranges.push((n.source_file.as_str(), l));
        }
    }
    let mut covered = HashSet::new();
    let mut suppressed = HashSet::new();
    let seen: Vec<_> = seen
        .iter()
        .filter_map(|s| {
            let (id, span) = s.split_once(':')?;
            let (lo, hi) = span.split_once('-')?;
            Some((id, lo.parse::<usize>().ok()?..=hi.parse::<usize>().ok()?))
        })
        .collect();
    for (file, at) in ranges.into_iter().filter(|(_, l)| *l > 0).take(24) {
        if response.snippet_refs.len() >= 6 || count_response_tokens(out) + 16 >= budget as usize {
            break;
        }
        let data = files.entry(file).or_insert_with(|| {
            let (source, hash) = manifest.verified_code(root, file, &mut remaining)?;
            let key = Sha256::digest(
                format!(
                    "source-v2\0{db_path}\0{}\0{file}\0{hash}",
                    fresh.current_extraction_hash_version
                )
                .as_bytes(),
            );
            let safe = astria_core::security::redact_secrets(&source);
            if safe.lines().count() != source.lines().count() {
                return None;
            }
            let lines: Vec<_> = safe.lines().map(str::to_owned).collect();
            Some((format!("{key:x}")[..16].to_owned(), lines))
        });
        let Some((key, lines)) = data else {
            continue;
        };
        let at = at as usize;
        if at > lines.len() {
            continue;
        }
        let mut free = |n| {
            if covered.contains(&(file, n)) {
                return false;
            }
            if seen
                .iter()
                .any(|(id, range)| *id == key.as_str() && range.contains(&n))
            {
                suppressed.insert((file, n));
                return false;
            }
            true
        };
        let show = free(at);
        let lo = if at > 1 && free(at - 1) { at - 1 } else { at };
        let hi = if at < lines.len() && free(at + 1) {
            at + 1
        } else {
            at
        };
        if !show {
            continue;
        }
        for (lo, hi) in [(lo, hi), (at, at)] {
            let handle = format!("{key}:{lo}-{hi}");
            let mut body = format!("@{file}:{lo}-{hi} [{handle}]\n");
            if lines[lo - 1..hi].iter().any(|s| s.len() > 640) {
                continue;
            }
            for n in lo..=hi {
                let line: String = lines[n - 1]
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\t')
                    .collect();
                body.push_str(&format!("  {n} | {line}\n"));
            }
            if fits(out, &body, budget) {
                response.snippet_refs.push(handle);
                covered.extend((lo..=hi).map(|n| (file, n)));
                break;
            }
        }
    }
    response.suppressed_lines = suppressed.len();
    let unavailable = files.values().filter(|data| data.is_none()).count();
    if unavailable > 0 {
        fits(
            out,
            &format!("{unavailable} source file(s) could not be verified or read within limits.\n"),
            budget,
        );
    }
    if response.snippet_refs.is_empty() && unavailable == 0 {
        fits(
            out,
            if response.suppressed_lines > 0 {
                "Source already shown.\n"
            } else {
                "No verified source fit this page.\n"
            },
            budget,
        );
    }
    Ok(())
}
