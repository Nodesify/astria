//! High-confidence intent routing. Unknown or descriptive questions keep
//! lexical and semantic retrieval. Never guess which overload a name means.
use crate::impact::{self, Scope};
use astria_analyze::{affected::resolve_id, risk};
use astria_core::{AstriaError, Result};
use astria_query::{budgeted_page, count_response_tokens, QueryEdge, QueryResponse, View};
use rusqlite::Connection;
use std::{path::Path, time::Instant};

enum Intent<'a> {
    Calls(&'a str, bool),
    Consumers(&'a str),
    Tests(&'a str),
    Context(&'a str),
    Definition(&'a str),
    Path(&'a str, &'a str),
    Changes(bool),
    Search,
}

fn symbol(s: &str) -> Option<&str> {
    let s = s
        .trim()
        .trim_matches(['\x60', '"', '\''])
        .trim_end_matches("()");
    (!s.is_empty()
        && s.len() <= 256
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_$:.-/".contains(c)))
    .then_some(s)
}

fn intent(question: &str) -> Intent<'_> {
    let q = question
        .trim()
        .trim_end_matches(['?', '？', '。', '.'])
        .trim();
    let lower = q.to_ascii_lowercase();
    match lower.as_str() {
        "what changed"
        | "what has changed"
        | "show changes"
        | "what changed in the working tree"
        | "有什么变化"
        | "改了什么"
        | "有哪些改动" => return Intent::Changes(false),
        "what is staged"
        | "what changed in staged files"
        | "show staged changes"
        | "暂存区改了什么" => return Intent::Changes(true),
        _ => {}
    }
    for (prefix, join, suffix) in [
        ("how does ", " reach ", ""),
        ("path from ", " to ", ""),
        ("从", "到", "的路径"),
        ("", "如何调用", ""),
    ] {
        if let Some(body) = lower
            .strip_prefix(prefix)
            .and_then(|v| v.strip_suffix(suffix))
        {
            if let Some((left, _)) = body.split_once(join) {
                let mid = prefix.len() + left.len();
                if let (Some(a), Some(b)) = (
                    symbol(&q[prefix.len()..mid]),
                    symbol(&q[mid + join.len()..q.len() - suffix.len()]),
                ) {
                    return Intent::Path(a, b);
                }
            }
        }
    }
    for (pre, post) in [
        ("who calls ", ""),
        ("what calls ", ""),
        ("callers of ", ""),
        ("who invokes ", ""),
        ("where is ", " called"),
        ("谁调用了", ""),
        ("哪些地方调用了", ""),
        ("哪些地方调用", ""),
        ("谁调用", ""),
        ("哪些函数调用了", ""),
        ("", "有哪些调用方"),
        ("", "被谁调用"),
        ("what does ", " call"),
        ("callees of ", ""),
        ("", "调用了哪些函数"),
        ("", "调用哪些函数"),
        ("", "调用了什么"),
        ("", "调用了谁"),
        ("what breaks if i change ", ""),
        ("what breaks if ", " changes"),
        ("what depends on ", ""),
        ("impact of ", ""),
        ("修改", "会影响什么"),
        ("", "影响范围"),
        ("context for ", ""),
        ("", "的修改上下文"),
        ("tests for ", ""),
        ("", "有哪些关联测试"),
        ("where is ", " implemented"),
        ("where is ", " defined"),
        ("definition of ", ""),
        ("", "在哪里实现"),
        ("", "在哪实现"),
        ("", "在哪里定义"),
        ("", "在哪定义"),
    ] {
        if let Some(inner) = lower.strip_prefix(pre).and_then(|s| s.strip_suffix(post)) {
            if let Some(name) = symbol(&q[pre.len()..pre.len() + inner.len()]) {
                return match (pre, post) {
                    ("what does " | "callees of ", _)
                    | (_, "调用了哪些函数" | "调用哪些函数" | "调用了什么" | "调用了谁") => {
                        Intent::Calls(name, true)
                    }
                    (
                        "what breaks if i change " | "what depends on " | "impact of " | "修改",
                        _,
                    )
                    | (_, "影响范围" | " changes") => Intent::Consumers(name),
                    ("context for ", _) | (_, "的修改上下文") => Intent::Context(name),
                    ("tests for ", _) | (_, "有哪些关联测试") => Intent::Tests(name),
                    ("definition of ", _)
                    | (
                        _,
                        " implemented" | " defined" | "在哪里实现" | "在哪实现" | "在哪里定义"
                        | "在哪定义",
                    ) => Intent::Definition(name),
                    _ => Intent::Calls(name, false),
                };
            }
        }
    }
    Intent::Search
}

pub struct Request<'a> {
    pub question: &'a str,
    /// CLI symbol commands accept exact IDs, including punctuation and Unicode.
    pub operation: Option<SymbolOperation>,
    pub depth: Option<usize>,
    pub budget: i64,
    pub cursor: usize,
    pub mode: &'a str,
    pub directed: bool,
    pub high: bool,
    pub seeds: &'a [String],
    pub view: View,
    pub seen: &'a [String],
}

#[derive(Clone, Copy)]
pub enum SymbolOperation {
    Callers,
    Callees,
    Tests,
    Definition,
    Affected,
    Context,
}

fn select<'a>(r: &Request<'a>) -> Intent<'a> {
    if let Some(operation) = r.operation {
        return match operation {
            SymbolOperation::Context if !r.seeds.is_empty() || r.mode != "bfs" || r.directed => {
                Intent::Search
            }
            SymbolOperation::Context => match intent(r.question) {
                Intent::Search if !r.question.trim().contains(char::is_whitespace) => {
                    Intent::Context(r.question.trim())
                }
                other => other,
            },
            SymbolOperation::Callers => Intent::Calls(r.question, false),
            SymbolOperation::Callees => Intent::Calls(r.question, true),
            SymbolOperation::Tests => Intent::Tests(r.question),
            SymbolOperation::Definition => Intent::Definition(r.question),
            SymbolOperation::Affected => Intent::Consumers(r.question),
        };
    }
    if !r.seeds.is_empty() || r.mode != "bfs" {
        return Intent::Search;
    }
    match intent(r.question) {
        Intent::Path(a, b) if r.depth.is_none() => Intent::Path(a, b),
        Intent::Path(..) => Intent::Search,
        Intent::Calls(n, true) => Intent::Calls(n, true),
        _ if r.directed => Intent::Search,
        other => other,
    }
}

fn lines_page(text: &str, header: &str, route: &str, r: &Request<'_>) -> Result<QueryResponse> {
    let lines: Vec<_> = text.lines().collect();
    let rendering = Instant::now();
    let (text, next_cursor) = budgeted_page(header, lines.len(), r.cursor, r.budget, |i| {
        format!("{}\n", lines[i])
    })?;
    Ok(QueryResponse {
        text,
        next_cursor,
        route: route.into(),
        render_milliseconds: rendering.elapsed().as_millis() as u64,
        ..Default::default()
    })
}

/// Git questions can use the same no-index path as the risk command.
pub fn changes(root: &Path, r: &Request<'_>) -> Result<Option<QueryResponse>> {
    let Intent::Changes(staged) = select(r) else {
        return Ok(None);
    };
    if !root.join(".git").exists() {
        return Err(AstriaError::Graph(
            "Change review requires a Git project root".into(),
        ));
    }
    let scope = if staged {
        risk::DiffScope::Staged
    } else {
        risk::DiffScope::WorkingTree
    };
    let start = Instant::now();
    let report = risk::review(root, &scope, false)?;
    let mut response = lines_page(
        &report.text,
        if staged {
            "Git staged\n"
        } else {
            "Git working tree\n"
        },
        "risk",
        r,
    )?;
    response.elapsed_milliseconds = start.elapsed().as_millis() as u64;
    response.rendered_tokens = count_response_tokens(&response.text);
    Ok(Some(response))
}

fn disambiguate(
    db: &Connection,
    root: Option<&Path>,
    name: &str,
    choices: Vec<astria_analyze::affected::Seed>,
    r: &Request<'_>,
) -> Result<QueryResponse> {
    let dir = root.map(astria_paths::normalize);
    let fresh = root.map(|dir| {
        astria_detect::freshness::inspect_with_manifest(
            db,
            dir,
            false,
            Some(&astria_query::published_manifest(db)),
        )
    });
    let mut header = fresh
        .as_ref()
        .and_then(crate::freshness::warning)
        .unwrap_or_default();
    header.push_str(&format!(
        "Ambiguous symbol. Choose an exact ID from {} candidates.\n",
        choices.len()
    ));
    let mut candidates = choices
        .into_iter()
        .map(|n| astria_query::SeedCandidate {
            source_file: dir
                .as_deref()
                .map(|d| astria_paths::relative_display(&n.file, d))
                .unwrap_or(n.file),
            id: n.id,
            label: n.label,
            source_line: n.line.map(i64::from),
            repo: None,
        })
        .collect::<Vec<_>>();
    let (text, next_cursor) = budgeted_page(&header, candidates.len(), r.cursor, r.budget, |i| {
        let c = &candidates[i];
        let at = c.source_line.map(|l| format!(":{l}")).unwrap_or_default();
        format!("{}{}  {}\n", c.source_file, at, c.id)
    })?;
    candidates.truncate(next_cursor.unwrap_or(candidates.len()));
    candidates.drain(..r.cursor);
    Ok(QueryResponse {
        rendered_tokens: count_response_tokens(&text),
        text,
        next_cursor,
        route: "ambiguous".into(),
        graph_generation: fresh.as_ref().and_then(|f| f.graph_generation.clone()),
        graph_built_at: fresh.as_ref().and_then(|f| f.graph_built_at.clone()),
        freshness: fresh,
        ambiguous_seeds: vec![astria_query::AmbiguousSeed {
            seed: name.into(),
            candidates,
        }],
        ..Default::default()
    })
}

pub fn query(db: &Connection, db_path: &str, r: &Request<'_>) -> Result<QueryResponse> {
    let started = Instant::now();
    let depth = r.depth.unwrap_or(2);
    astria_query::validate_query(r.question, r.mode, depth, r.budget)?;
    let path = Path::new(db_path);
    let root = path
        .parent()
        .and_then(Path::parent)
        .filter(|_| path.ends_with(".astria/db.sqlite"));
    let mut route = select(r);
    if let Intent::Changes(_) = route {
        let dir = root.ok_or_else(|| AstriaError::Graph("Changes require a local graph".into()))?;
        if let Some(answer) = changes(dir, r)? {
            return Ok(answer);
        }
    }
    let high = if r.high { 0.9 } else { 0.0 };
    // Keep the graph generation fixed through endpoint resolution, evidence
    // assembly and manifest-bound snippet reads.
    let snapshot = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()?;
    let mut selected = None;
    if let Intent::Context(name)
    | Intent::Definition(name)
    | Intent::Calls(name, _)
    | Intent::Consumers(name)
    | Intent::Tests(name) = route
    {
        let choices = astria_analyze::affected::candidates(db, name)?;
        if choices.len() > 1 {
            let mut answer = disambiguate(db, root, name, choices, r)?;
            answer.elapsed_milliseconds = started.elapsed().as_millis() as u64;
            return Ok(answer);
        }
        if choices.is_empty() && matches!(route, Intent::Context(_)) {
            route = Intent::Search;
        }
        selected = choices.into_iter().next().map(|item| item.id);
    }
    let mut response = match route {
        Intent::Definition(_) | Intent::Search => {
            let mut explicit = Vec::new();
            if let Intent::Definition(name) = route {
                explicit.push(match selected {
                    Some(id) => id,
                    None => resolve_id(db, name)?,
                });
            }
            let defined = !explicit.is_empty();
            let limit = match r.view {
                View::Compact => r.budget,
                View::Signature => r.budget * 2 / 3,
                View::Source => r.budget / 2,
            };
            let retrieve = |limit| {
                astria_query::query_graph_with_metadata(
                    db,
                    db_path,
                    r.question,
                    r.mode,
                    if defined { r.depth.unwrap_or(0) } else { depth },
                    limit,
                    r.directed,
                    high,
                    r.cursor,
                    r.high,
                    if defined { &explicit } else { r.seeds },
                )
            };
            let mut answer = match retrieve(limit.max(160).min(r.budget)) {
                Err(AstriaError::Graph(e))
                    if limit < r.budget && e.starts_with("budget too small") =>
                {
                    retrieve(r.budget)?
                }
                other => other?,
            };
            answer.route = if defined { "definition" } else { "search" }.into();
            answer
        }
        _ => {
            let fresh = root.map(|dir| {
                astria_detect::freshness::inspect_with_manifest(
                    db,
                    dir,
                    false,
                    Some(&astria_query::published_manifest(db)),
                )
            });
            let header = fresh
                .as_ref()
                .map(|f| {
                    crate::freshness::warning(f)
                        .unwrap_or_else(|| "# source freshness: fresh\n".into())
                })
                .unwrap_or_else(|| "# source freshness: unknown\n".into());
            let mut answer = match route {
                Intent::Path(a, b) => {
                    let (found, hops, text) = astria_query::find_shortest_path(
                        db,
                        db_path,
                        &resolve_id(db, a)?,
                        &resolve_id(db, b)?,
                        true,
                        high,
                    )?;
                    let mut page = lines_page(&text, &header, "path", r)?;
                    if found {
                        page.edge_count = hops;
                        page.node_count = hops + 1;
                    }
                    page
                }
                Intent::Calls(name, _)
                | Intent::Consumers(name)
                | Intent::Tests(name)
                | Intent::Context(name) => {
                    let outgoing = matches!(route, Intent::Calls(_, true));
                    let calls = matches!(route, Intent::Calls(..));
                    let scope = Scope {
                        outgoing,
                        depth: r.depth.unwrap_or(if calls { 1 } else { 2 }) as u32,
                        relation: calls.then_some("calls"),
                        tests_only: matches!(route, Intent::Tests(_)),
                        context_view: matches!(route, Intent::Context(_)).then_some(r.view),
                        high: r.high,
                    };
                    let dir = root.map(astria_paths::normalize);
                    let render = |limit| {
                        impact::page(
                            db,
                            dir.as_deref(),
                            selected.as_deref().unwrap_or(name),
                            scope,
                            limit,
                            r.cursor,
                            &header,
                        )
                    };
                    let page = if scope.context_view.is_none()
                        && r.view != View::Compact
                        && r.budget >= 320
                    {
                        match render(r.budget / 2) {
                            Err(AstriaError::Graph(e)) if e.starts_with("budget too small") => {
                                render(r.budget)?
                            }
                            other => other?,
                        }
                    } else {
                        render(r.budget)?
                    };
                    let result = page.result;
                    let mut info = db.prepare_cached(
                        "SELECT label,file_type,source_file,source_line,signature FROM nodes WHERE id=?1"
                    )?;
                    let mut nodes = Vec::new();
                    for (i, id) in std::iter::once(&result.seed)
                        .chain(result.hits.iter().map(|h| &h.id))
                        .enumerate()
                    {
                        nodes.push(info.query_row([id], |row| {
                            let file: String = row.get(2)?;
                            let location = dir
                                .as_deref()
                                .map(|d| astria_paths::relative_display(&file, d))
                                .unwrap_or(file);
                            Ok(astria_query::QueryNode {
                                id: id.clone(),
                                label: row.get(0)?,
                                file_type: row.get(1)?,
                                source_file: location,
                                source_line: row.get(3)?,
                                signature: row
                                    .get::<_, Option<String>>(4)?
                                    .map(|s| s.chars().take(140).collect()),
                                community: None,
                                summary: None,
                                match_line: None,
                                retrieval_reason: if i == 0 {
                                    "target".into()
                                } else {
                                    let h = &result.hits[i - 1];
                                    format!(
                                        "{} · {} · hop {} · {}",
                                        impact::group(h),
                                        h.relation,
                                        h.depth,
                                        h.path_evidence
                                    )
                                },
                            })
                        })?);
                    }
                    let mut edges = Vec::new();
                    let mut emitted = std::collections::HashSet::new();
                    for h in &result.hits {
                        for step in h.path.iter().take(h.path.len().saturating_sub(1)) {
                            if emitted.insert((
                                &step.from,
                                &step.to,
                                &step.relation,
                                &step.file,
                                &step.evidence,
                                step.line,
                            )) {
                                edges.push(QueryEdge {
                                    source: step.from.clone(),
                                    target: step.to.clone(),
                                    relation: step.relation.clone(),
                                    confidence: step.evidence.clone(),
                                    confidence_score: None,
                                    source_file: step.file.clone(),
                                    source_line: step.line.map(i64::from),
                                });
                            }
                        }
                        for (parent, site, confidence) in &h.links {
                            let (a, b) = if outgoing {
                                (parent, &h.id)
                            } else {
                                (&h.id, parent)
                            };
                            if !emitted.insert((a, b, &h.relation, &h.via_file, confidence, *site))
                            {
                                continue;
                            }
                            edges.push(QueryEdge {
                                source: a.clone(),
                                target: b.clone(),
                                relation: h.relation.clone(),
                                confidence: confidence.clone(),
                                confidence_score: None,
                                source_file: h.via_file.clone(),
                                source_line: site.map(i64::from),
                            });
                        }
                    }
                    QueryResponse {
                        text: page.text,
                        next_cursor: page.next_cursor,
                        node_count: result.total + 1,
                        edge_count: page.total_edges.max(edges.len()),
                        ranking_milliseconds: page.ranking_milliseconds,
                        render_milliseconds: page.render_milliseconds,
                        nodes,
                        edges,
                        route: if scope.context_view.is_some() {
                            "context"
                        } else if outgoing {
                            "callees"
                        } else if calls {
                            "callers"
                        } else if scope.tests_only {
                            "tests"
                        } else {
                            "affected"
                        }
                        .into(),
                        ..Default::default()
                    }
                }
                _ => unreachable!(),
            };
            if let Some(f) = fresh {
                answer.graph_generation = f.graph_generation.clone();
                answer.graph_built_at = f.graph_built_at.clone();
                answer.freshness = Some(f);
            }
            answer
        }
    };
    let start = Instant::now();
    if matches!(
        route,
        Intent::Search
            | Intent::Definition(_)
            | Intent::Calls(..)
            | Intent::Consumers(_)
            | Intent::Tests(_)
            | Intent::Context(_)
    ) {
        astria_query::expand(db, db_path, &mut response, r.view, r.seen, r.budget)?;
    }
    if let Some(tx) = snapshot {
        tx.commit()?;
    }
    response.rendered_tokens = count_response_tokens(&response.text);
    response.render_milliseconds += start.elapsed().as_millis() as u64;
    response.elapsed_milliseconds = started.elapsed().as_millis() as u64;
    Ok(response)
}
