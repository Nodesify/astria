//! Shared CLI and MCP projection of indexed consumers.
use astria_analyze::affected::{trace, AffectedHit, AffectedResult};
use astria_core::Result;
use astria_query::{budgeted_page, count_response_tokens};
use rusqlite::Connection;
use std::fmt::Write;

pub struct ImpactPage {
    pub result: AffectedResult,
    pub total_edges: usize,
    pub ranking_milliseconds: u64,
    pub render_milliseconds: u64,
    pub text: String,
    pub next_cursor: Option<usize>,
    pub rendered_tokens: usize,
}

#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub depth: u32,
    pub relation: Option<&'a str>,
    pub outgoing: bool,
    pub high: bool,
}

fn group(h: &AffectedHit) -> &'static str {
    let path = h.via_file.to_lowercase();
    if h.file_type == "test"
        || path.split('/').any(|p| {
            matches!(
                p,
                "tests" | "test" | "__tests__" | "spec" | "specs" | "fixtures" | "benchmarks"
            )
        })
        || path.contains(".test.")
        || path.contains(".spec.")
        || path.ends_with("_test.go")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|s| s.starts_with("test_") || s.ends_with("_test.py"))
    {
        return "Tests";
    }
    if h.file_type == "code" && !h.via_file.is_empty() {
        "Code"
    } else {
        "Other"
    }
}

fn key(h: &AffectedHit) -> (u32, u8, bool, &str, &str, &str) {
    let category = if h.provenance == "INFERRED" {
        3
    } else {
        match group(h) {
            "Code" => 0,
            "Tests" => 1,
            "Other" => 2,
            _ => 3,
        }
    };
    (
        h.depth,
        category,
        h.relation != "calls",
        &h.relation,
        &h.provenance,
        &h.via_file,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn page(
    db: &Connection,
    root: Option<&str>,
    node: &str,
    scope: Scope<'_>,
    budget: i64,
    cursor: usize,
    fresh: &str,
) -> Result<ImpactPage> {
    if scope.depth > 32 {
        return Err(astria_core::AstriaError::Graph(
            "depth must be 0..32".into(),
        ));
    }
    let start = std::time::Instant::now();
    let mut r = trace(
        db,
        node,
        scope.depth,
        scope.relation,
        scope.outgoing,
        scope.high,
    )?;
    let rel = |path: &str| match root {
        Some(root) => astria_paths::relative_display(path, root),
        None => path.into(),
    };
    r.seed_file = rel(&r.seed_file);
    for h in &mut r.hits {
        h.via_file = rel(&h.via_file);
    }
    r.hits.sort_by(|a, b| {
        key(a)
            .cmp(&key(b))
            .then_with(|| a.via_lines.cmp(&b.via_lines))
            .then_with(|| a.id.cmp(&b.id))
    });
    let ranking_milliseconds = start.elapsed().as_millis() as u64;
    let rendering = std::time::Instant::now();
    let total_edges = r.hits.iter().map(|h| h.links.len()).sum();
    let direct = r.hits.iter().filter(|h| h.depth == 1).count();
    let tests = r.hits.iter().filter(|h| group(h) == "Tests").count();
    let inferred = r.hits.iter().filter(|h| h.provenance == "INFERRED").count();
    let mut header = fresh.to_owned();
    let at = r.seed_line.map(|l| format!(":{l}")).unwrap_or_default();
    let direction = if scope.outgoing {
        "outgoing"
    } else {
        "incoming"
    };
    let via = scope.relation.unwrap_or("all impact relations");
    let _ = writeln!(
        header,
        "{} @ {}{at} | {direction} {via} depth {}",
        r.seed_label, r.seed_file, scope.depth
    );
    if !r.seed_defined {
        header.push_str("Reference only. No source definition.\n");
    }
    if r.total == 0 {
        header.push_str("No indexed references found. Runtime dependencies may be missing.\n");
    } else {
        let _ = writeln!(
            header,
            "{} direct · {} indirect · {tests} tests · {inferred} inferred. Static only.",
            direct,
            r.total - direct
        );
    }
    // One heavily reused caller must still be pageable.
    let mut rows = Vec::new();
    for (i, h) in r.hits.iter().enumerate() {
        if h.via_lines.is_empty() {
            rows.push((i, &[][..]));
        } else {
            rows.extend(h.via_lines.chunks(16).map(|lines| (i, lines)));
        }
    }
    let (text, next_cursor) = budgeted_page(&header, rows.len(), cursor, budget, |pos| {
        let (i, lines) = rows[pos];
        let h = &r.hits[i];
        let mut row = String::new();
        let prev = (pos > cursor).then(|| &r.hits[rows[pos - 1].0]);
        if prev.is_none_or(|p| {
            (p.depth, group(p), &p.relation, &p.provenance)
                != (h.depth, group(h), &h.relation, &h.provenance)
        }) {
            let _ = writeln!(
                row,
                "{} · hop {} · {} {}",
                group(h),
                h.depth,
                h.relation,
                h.provenance
            );
        }
        if prev.is_none_or(|p| key(p) != key(h)) {
            let _ = writeln!(row, "{}", h.via_file);
        }
        let lines = lines
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(row, "  {lines} {}", h.label);
        row
    })?;
    let mut delivered: Vec<AffectedHit> = Vec::new();
    for &(i, lines) in &rows[cursor..next_cursor.unwrap_or(rows.len())] {
        let hit = &r.hits[i];
        if delivered.last().is_none_or(|h| h.id != hit.id) {
            let mut h = hit.clone();
            h.via_lines.clear();
            delivered.push(h);
        }
        delivered
            .last_mut()
            .unwrap()
            .via_lines
            .extend_from_slice(lines);
    }
    for hit in &mut delivered {
        hit.links
            .retain(|(_, line, _)| line.is_none_or(|l| hit.via_lines.binary_search(&l).is_ok()));
    }
    r.hits = delivered;
    Ok(ImpactPage {
        total_edges,
        result: r,
        rendered_tokens: count_response_tokens(&text),
        ranking_milliseconds,
        render_milliseconds: rendering.elapsed().as_millis() as u64,
        text,
        next_cursor,
    })
}
