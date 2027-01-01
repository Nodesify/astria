//! Aider-style budgeted repo orientation map.
use super::*;

/// Aider-style repo map: files ranked by PageRank over the file-level
/// reference graph, each with its most-connected symbols. One budgeted
/// blob that orients an agent over the whole repo — the "orient for a
/// fixed token cost" artifact that replaces scattered file reading.
pub fn repo_map(
    db: &Connection,
    db_path: &str,
    budget: i64,
    min_strength: f64,
) -> astria_core::Result<(String, usize)> {
    repo_map_with_header(db, db_path, budget, min_strength, "")
}

pub fn repo_map_with_header(
    db: &Connection,
    db_path: &str,
    budget: i64,
    min_strength: f64,
    header: &str,
) -> astria_core::Result<(String, usize)> {
    let token_budget = usize::try_from(budget)
        .ok()
        .filter(|n| (1..=100_000).contains(n))
        .ok_or_else(|| {
            astria_core::AstriaError::Graph(
                "budget must be a positive o200k_base token count".into(),
            )
        })?;
    let empty_response = |message: &str| {
        let message = format!("{header}{message}");
        if count_response_tokens(&message) > token_budget {
            Err(astria_core::AstriaError::Graph(
                "budget is too small for a repo-map response".into(),
            ))
        } else {
            Ok((message, 0))
        }
    };
    let loaded = load_graph_snapshot(db, db_path)?;
    if loaded.graph.node_count() == 0 {
        return empty_response("No nodes in graph.");
    }

    // Display-form file of each node (indexed by NodeIndex::index()).
    let file_of: Vec<String> = loaded
        .graph
        .node_indices()
        .map(|idx| loaded.display_path(&loaded.graph[idx].source_file))
        .collect();
    let eligible = |idx: NodeIndex| {
        !file_of[idx.index()].trim().is_empty()
            && !matches!(loaded.graph[idx].file_type.as_str(), "stub" | "reference")
    };
    let mut files: Vec<String> = loaded
        .graph
        .node_indices()
        .filter(|&idx| eligible(idx))
        .map(|idx| file_of[idx.index()].clone())
        .collect();
    files.sort();
    files.dedup();
    let n = files.len();
    if n == 0 {
        return empty_response("No located source files in graph.");
    }
    let file_rank: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();

    // File-level adjacency: undirected weight = cross-file edge count.
    let mut adj: Vec<HashMap<usize, f64>> = vec![HashMap::new(); n];
    let mut out_sum: Vec<f64> = vec![0.0; n];
    for e in loaded.graph.edge_references() {
        if !eligible(e.source()) || !eligible(e.target()) || !e.weight().meets_detail(min_strength)
        {
            continue;
        }
        let sf = &file_of[e.source().index()];
        let tf = &file_of[e.target().index()];
        let (a, b) = (file_rank[sf.as_str()], file_rank[tf.as_str()]);
        if a != b {
            *adj[a].entry(b).or_insert(0.0) += 1.0;
            *adj[b].entry(a).or_insert(0.0) += 1.0;
            out_sum[a] += 1.0;
            out_sum[b] += 1.0;
        }
    }

    // PageRank with dangling-mass redistribution.
    let damping = 0.85_f64;
    let mut rank: Vec<f64> = vec![1.0 / n as f64; n];
    for _ in 0..30 {
        let dangling: f64 = (0..n).filter(|&i| out_sum[i] <= 0.0).map(|i| rank[i]).sum();
        let mut next = vec![(1.0 - damping) / n as f64 + damping * dangling / n as f64; n];
        for i in 0..n {
            if out_sum[i] <= 0.0 {
                continue;
            }
            let share = damping * rank[i] / out_sum[i];
            for (&j, &w) in &adj[i] {
                next[j] += share * w;
            }
        }
        rank = next;
    }

    // Top symbols per file by degree (deterministic ties by label).
    let mut file_symbols: Vec<Vec<(NodeIndex, usize)>> = vec![Vec::new(); n];
    for idx in loaded.graph.node_indices() {
        if !eligible(idx) {
            continue;
        }
        let fi = file_rank[file_of[idx.index()].as_str()];
        file_symbols[fi].push((idx, loaded.graph.neighbors(idx).count()));
    }
    for syms in &mut file_symbols {
        syms.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| loaded.graph[a.0].label.cmp(&loaded.graph[b.0].label))
        });
        syms.truncate(3);
    }

    // Emit within budget.
    let mut order: Vec<usize> = (0..n).collect();
    let production: Vec<bool> = (0..n)
        .map(|i| {
            file_symbols[i].iter().any(|(idx, _)| {
                let n = &loaded.graph[*idx];
                n.file_type == "code" && n.source_line.is_some() && !label_is_file(&n.label)
            }) && !is_testish_path(&files[i])
        })
        .collect();
    order.sort_by(|a, b| {
        production[*b]
            .cmp(&production[*a])
            .then_with(|| rank[*b].total_cmp(&rank[*a]))
            .then_with(|| files[*a].cmp(&files[*b]))
    });

    let heading = format!("{header}Repo map ({n} files, production first):\n");
    let (out, next) = page_with_footer(
        &heading,
        n,
        0,
        budget,
        |pos| {
            let fi = order[pos];
            let mut block = format!("{}\n", files[fi]);
            for (idx, _) in &file_symbols[fi] {
                let node = &loaded.graph[*idx];
                let at = node
                    .source_line
                    .map(|l| format!(":{l}"))
                    .unwrap_or_default();
                block.push_str(&format!("  {}{at}\n", node.label));
            }
            block
        },
        |shown| format!("\n... (map truncated: {shown} of {n} files. Raise --budget for more.)\n"),
    )?;
    Ok((out, next.unwrap_or(n)))
}
