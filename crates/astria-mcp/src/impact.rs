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
    pub tests_only: bool,
    pub context_view: Option<astria_query::View>,
}

pub fn group(h: &AffectedHit) -> &'static str {
    h.category
}

fn through(h: &AffectedHit, outgoing: bool) -> String {
    let mut hops = h
        .path
        .iter()
        .take(h.path.len().saturating_sub(1))
        .map(|step| {
            let id = if outgoing { &step.to } else { &step.from };
            let name = id.rsplit("::").next().unwrap_or(id);
            let at = step.line.map(|l| format!(":{l}")).unwrap_or_default();
            format!("{name} ({}{at}, {})", step.file, step.evidence)
        })
        .collect::<Vec<_>>();
    if !outgoing {
        hops.reverse();
    }
    if hops.is_empty() {
        String::new()
    } else {
        format!(" via {}", hops.join(" → "))
    }
}

fn key(h: &AffectedHit) -> (u32, u8, bool, &str, &str, &str) {
    let category = if h.path_evidence == "INFERRED" {
        5
    } else {
        match group(h) {
            "Code" => 0,
            "Tests" => 1,
            "Other" => 2,
            "Fixtures" => 3,
            _ => 4,
        }
    };
    (
        h.depth,
        category,
        h.relation != "calls",
        &h.relation,
        &h.path_evidence,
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
        root,
    )?;
    let rel = |path: &str| match root {
        Some(root) => astria_paths::relative_display(path, root),
        None => path.into(),
    };
    r.seed_file = rel(&r.seed_file);
    for h in &mut r.hits {
        h.via_file = rel(&h.via_file);
        for step in &mut h.path {
            step.file = rel(&step.file);
        }
    }
    if scope.tests_only {
        // Traverse through production code first so indirect tests remain reachable.
        r.hits.retain(|h| group(h) == "Tests");
        r.total = r.hits.len();
    }
    r.hits.sort_by(|a, b| {
        key(a)
            .cmp(&key(b))
            .then_with(|| a.via_lines.cmp(&b.via_lines))
            .then_with(|| a.id.cmp(&b.id))
    });
    // Keep a direct production site and a test visible even with a large fan-in.
    if scope.context_view.is_some() {
        let mut offset = 0;
        for kind in ["Code", "Tests"] {
            let candidates = &r.hits[offset..];
            let first = candidates
                .iter()
                .position(|h| group(h) == kind && h.depth == 1 && h.relation == "calls")
                .or_else(|| candidates.iter().position(|h| group(h) == kind));
            if let Some(i) = first {
                r.hits[offset..=offset + i].rotate_right(1);
                offset += 1;
            }
        }
    }
    let ranking_milliseconds = start.elapsed().as_millis() as u64;
    let rendering = std::time::Instant::now();
    let total_edges = r.hits.iter().map(|h| h.links.len()).sum();
    let direct = r.hits.iter().filter(|h| h.depth == 1).count();
    let tests = r.hits.iter().filter(|h| group(h) == "Tests").count();
    let inferred = r
        .hits
        .iter()
        .filter(|h| h.path_evidence == "INFERRED")
        .count();
    let mut header = fresh.to_owned();
    if scope.context_view.is_some() && r.seed_defined {
        header.push_str("Definition ");
    }
    let at = r.seed_line.map(|l| format!(":{l}")).unwrap_or_default();
    let direction = if scope.outgoing {
        "outgoing"
    } else {
        "incoming"
    };
    let via = if scope.context_view.is_some() {
        "edit context"
    } else if scope.tests_only {
        "related tests"
    } else {
        scope.relation.unwrap_or("all impact relations")
    };
    let _ = writeln!(
        header,
        "{} @ {}{at} | {direction} {via} depth {}",
        r.seed_label, r.seed_file, scope.depth
    );
    if !r.seed_defined {
        header.push_str("Reference only. No source definition.\n");
    }
    if scope.context_view.is_some() || r.total == 0 {
        match db.query_row(
            "SELECT count(*), sum(CASE WHEN extraction_status='complete' THEN 0 ELSE 1 END)
             FROM file_manifest WHERE file_type IN ('code','test')",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        ) {
            Ok((_, Some(0))) => {}
            Ok((files, Some(gaps))) => {
                let _ = writeln!(
                    header,
                    "Partial or unknown extraction in {gaps}/{files} indexed code files."
                );
            }
            _ => header.push_str("Index coverage unknown.\n"),
        }
    }
    if scope.tests_only && r.total == 0 {
        header.push_str("No related tests found within the indexed depth. Coverage is unknown.\n");
    } else if r.total == 0 {
        header.push_str("No indexed references found. Runtime dependencies may be missing.\n");
    } else {
        let _ = writeln!(
            header,
            "{} direct · {} indirect · {tests} tests · {inferred} inferred. Static only.",
            direct,
            r.total - direct
        );
    }
    if scope.context_view.is_some() {
        let calls = r
            .hits
            .iter()
            .filter(|h| h.depth == 1 && h.relation == "calls" && group(h) == "Code")
            .count();
        let _ = writeln!(
            header,
            "{calls} direct production callers. Runtime and test coverage unknown."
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
    if scope.context_view.is_some() {
        // Do not spend both reserved rows on a caller with many sites.
        if let Some(second) = rows.iter().position(|(i, _)| *i == 1) {
            rows[1..=second].rotate_right(1);
        }
    }
    let record = |pos: usize| {
        let (i, lines) = rows[pos];
        let h = &r.hits[i];
        let mut row = String::new();
        let prev = (pos > cursor).then(|| &r.hits[rows[pos - 1].0]);
        if prev.is_none_or(|p| {
            (p.depth, group(p), &p.relation, &p.path_evidence)
                != (h.depth, group(h), &h.relation, &h.path_evidence)
        }) {
            let _ = writeln!(
                row,
                "{} · hop {} · {} {}",
                group(h),
                h.depth,
                h.relation,
                h.path_evidence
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
        let terminal = if h.provenance != h.path_evidence {
            format!(" [edge {}]", h.provenance)
        } else {
            String::new()
        };
        let _ = writeln!(
            row,
            "  {lines} {}{terminal}{}",
            h.label,
            through(h, scope.outgoing)
        );
        row
    };
    // Spend remaining space on source only after the first distinct groups
    // fit. Row order and cursor semantics do not depend on the page size.
    let wanted = match scope.context_view {
        Some(astria_query::View::Source) => budget * 3 / 5,
        Some(astria_query::View::Signature) => budget * 3 / 4,
        _ => budget,
    };
    let paging = |limit| budgeted_page(&header, rows.len(), cursor, limit, record);
    let (text, next_cursor) = if wanted < budget && cursor < rows.len() {
        let first = count_response_tokens(&header)
            + (cursor..(cursor + 2).min(rows.len()))
                .map(|i| count_response_tokens(&record(i)))
                .sum::<usize>()
            + 16;
        let limit = wanted.max(first as i64).min(budget);
        match paging(limit) {
            Err(astria_core::AstriaError::Graph(e))
                if limit < budget && e.starts_with("budget too small") =>
            {
                paging(budget)?
            }
            page => page?,
        }
    } else {
        paging(budget)?
    };
    let mut delivered = Vec::<AffectedHit>::new();
    let mut positions = std::collections::HashMap::new();
    for &(i, lines) in &rows[cursor..next_cursor.unwrap_or(rows.len())] {
        let idx = *positions.entry(i).or_insert_with(|| {
            let mut hit = r.hits[i].clone();
            hit.via_lines.clear();
            delivered.push(hit);
            delivered.len() - 1
        });
        delivered[idx].via_lines.extend_from_slice(lines);
    }
    for hit in &mut delivered {
        let count = hit.links.len();
        hit.links
            .retain(|(_, line, _)| line.is_none_or(|l| hit.via_lines.binary_search(&l).is_ok()));
        if count != hit.links.len() {
            hit.select_path(scope.outgoing, |id| r.hits.iter().find(|h| &h.id == id));
        }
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
