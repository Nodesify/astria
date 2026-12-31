use super::snapshot::{is_code, Sources};
use super::{ChangedDeclaration, Consumer, CoverageIssue, EvidenceStep};
use astria_extract::{review, ExtractedNode};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

pub(super) struct Graph {
    pub nodes: HashMap<String, ExtractedNode>,
    ranges: HashMap<String, review::Span>,
    by_file: BTreeMap<String, Vec<String>>,
    incoming: HashMap<String, Vec<astria_extract::ExtractedEdge>>,
    members: HashMap<String, Vec<astria_extract::ExtractedEdge>>,
    owners: Vec<OwnerRule>,
    pub issues: Vec<CoverageIssue>,
    pub files_indexed: usize,
    pub identity: String,
    pub unresolved_edges: usize,
}

struct OwnerRule {
    matcher: ignore::gitignore::Gitignore,
    names: Vec<String>,
    source: String,
}

fn owners(files: &BTreeMap<String, Vec<u8>>) -> Vec<OwnerRule> {
    let Some((path, bytes)) = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"]
        .into_iter()
        .find_map(|path| files.get(path).map(|bytes| (path, bytes)))
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(bytes)
        .lines()
        .enumerate()
        .filter_map(|(line, text)| {
            let text = text.trim();
            if text.is_empty() || text.starts_with('#') {
                return None;
            }
            let mut fields = text.split_whitespace();
            let pattern = fields.next()?;
            // CODEOWNERS does not support negation, character ranges or escaped spaces.
            if pattern.starts_with('!') || pattern.contains('[') || pattern.contains('\\') {
                return None;
            }
            let names = fields
                .take_while(|v| !v.starts_with('#'))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let mut builder = ignore::gitignore::GitignoreBuilder::new("");
            builder.add_line(None, pattern).ok()?;
            Some(OwnerRule {
                matcher: builder.build().ok()?,
                names,
                source: format!("{path}:{}", line + 1),
            })
        })
        .collect()
}

pub(super) fn build_pair(before: Sources, after: Sources) -> (Graph, Graph) {
    let (mut old, old_files) = prepare(before);
    let (mut new, new_files) = prepare(after);
    let mut before_parsed = Vec::new();
    let mut after_parsed = Vec::new();

    for (path, bytes) in &old_files {
        if !is_code(path) {
            continue;
        }
        let parsed = parse(path, bytes);
        if new_files.get(path) == Some(bytes) {
            new.record(&mut after_parsed, parsed.clone());
        }
        old.record(&mut before_parsed, parsed);
    }
    for (path, bytes) in &new_files {
        if is_code(path) && old_files.get(path) != Some(bytes) {
            new.record(&mut after_parsed, parse(path, bytes));
        }
    }
    after_parsed.sort_by(|a, b| a.path().cmp(b.path()));
    old.bind(before_parsed, &old_files);
    new.bind(after_parsed, &new_files);
    (old, new)
}

type Files = BTreeMap<String, Vec<u8>>;

fn prepare(mut sources: Sources) -> (Graph, Files) {
    let mut graph = Graph {
        nodes: HashMap::new(),
        ranges: HashMap::new(),
        by_file: BTreeMap::new(),
        incoming: HashMap::new(),
        members: HashMap::new(),
        owners: owners(&sources.files),
        issues: sources
            .issues
            .into_iter()
            .map(|s| CoverageIssue::new("Unavailable source", s))
            .collect(),
        files_indexed: 0,
        identity: sources.identity,
        unresolved_edges: 0,
    };
    // Use the ignore policy at each revision, not the caller's current policy.
    let mut ignore_builder = ignore::gitignore::GitignoreBuilder::new("");
    if let Some(bytes) = sources.files.get(".astriaignore") {
        for line in String::from_utf8_lossy(bytes).lines() {
            if let Err(e) = ignore_builder.add_line(None, line) {
                graph.issues.push(CoverageIssue::new(
                    "Ignore rule errors",
                    format!(".astriaignore: {e}"),
                ));
            }
        }
    }
    let ignores = ignore_builder.build();
    if let Err(e) = &ignores {
        graph.issues.push(CoverageIssue::new(
            "Ignore rule errors",
            format!(".astriaignore: {e}"),
        ));
    }
    if let Ok(ignores) = ignores {
        sources.files.retain(|path, _| {
            if !ignores.matched_path_or_any_parents(path, false).is_ignore() {
                return true;
            }
            graph.issues.push(CoverageIssue::new(
                "Excluded by configuration",
                format!("{path}: excluded by revision .astriaignore"),
            ));
            false
        });
    }
    (graph, sources.files)
}

fn parse(path: &str, bytes: &[u8]) -> Result<review::ParsedFile, CoverageIssue> {
    let file = Path::new(path);
    let ext = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let Some(cfg) = astria_extract::langs::get_language_for_extension(&ext) else {
        return Err(CoverageIssue::new(
            "Unsupported languages",
            format!("{path}: no structural review parser"),
        ));
    };
    if matches!(
        ext.as_str(),
        "vue" | "svelte" | "astro" | "vb" | "pas" | "dpr" | "dpk" | "inc"
    ) || !cfg.compiled_in
    {
        return Err(CoverageIssue::new(
            "Unsupported languages",
            format!(
                "{path}: {} has no byte-based structural review parser",
                cfg.name
            ),
        ));
    }
    review::parse(file, cfg, bytes)
        .map_err(|e| CoverageIssue::new("Parse failures", format!("{path}: {e}")))
}

impl Graph {
    fn record(
        &mut self,
        parsed: &mut Vec<review::ParsedFile>,
        result: Result<review::ParsedFile, CoverageIssue>,
    ) {
        match result {
            Ok(file) => parsed.push(file),
            Err(issue) => self.issues.push(issue),
        }
    }

    fn bind(&mut self, mut parsed: Vec<review::ParsedFile>, files: &Files) {
        self.files_indexed = parsed.len();
        let spans: Vec<_> = parsed
            .iter_mut()
            .map(|f| (std::mem::take(&mut f.spans), f.line_count))
            .collect();
        let extractions = review::resolve(parsed, files);
        for (extraction, (spans, line_count)) in extractions.into_iter().zip(spans) {
            let file = extraction.file_path.to_string_lossy().into_owned();
            for node in extraction.nodes {
                if node.node_type == "file" {
                    self.ranges.insert(
                        node.id.clone(),
                        review::Span {
                            first: 1,
                            last: line_count,
                            start_column: 0,
                            end_column: usize::MAX,
                        },
                    );
                } else if let Some(span) = spans.get(&node.id) {
                    self.ranges.insert(node.id.clone(), *span);
                } else if matches!(
                    node.node_type.as_str(),
                    "function" | "class" | "method" | "test" | "constant"
                ) {
                    let message =
                        format!("{file}: declaration span unavailable for {}", node.label);
                    self.issues
                        .push(CoverageIssue::new("Unmapped declarations", message));
                }
                self.by_file
                    .entry(file.clone())
                    .or_default()
                    .push(node.id.clone());
                self.nodes.insert(node.id.clone(), node);
            }
            for edge in extraction.edges {
                if matches!(edge.relation.as_str(), "contains" | "method") {
                    self.members
                        .entry(edge.source.clone())
                        .or_default()
                        .push(edge);
                    continue;
                }
                if crate::affected::IMPACT_RELATIONS.contains(&edge.relation.as_str()) {
                    self.incoming
                        .entry(edge.target.clone())
                        .or_default()
                        .push(edge);
                }
            }
        }
        self.unresolved_edges = self
            .incoming
            .iter()
            .filter(|(target, _)| !self.nodes.contains_key(*target))
            .map(|(_, edges)| edges.len())
            .sum();
    }

    /// An unbound call with the spelling of a changed symbol is a coverage
    /// gap, never a confirmed caller. Unrelated external names are counted
    /// in unresolved_edges without invalidating every review.
    pub fn unresolved_calls(&self, seeds: &BTreeSet<String>, snapshot: &str) -> Vec<CoverageIssue> {
        let mut names = BTreeSet::new();
        for id in seeds {
            let node = &self.nodes[id];
            let members = self
                .members
                .get(id)
                .into_iter()
                .flatten()
                .filter(|_| node.node_type == "class")
                .filter_map(|edge| self.nodes.get(&edge.target));
            for symbol in std::iter::once(node).chain(members) {
                if matches!(
                    symbol.node_type.as_str(),
                    "function" | "class" | "method" | "test"
                ) {
                    let name = symbol
                        .label
                        .trim_end_matches("()")
                        .rsplit('.')
                        .next()
                        .unwrap_or_default();
                    names.insert(astria_core::ids::normalize_symbol_id(name, false));
                }
            }
        }
        let mut gaps = BTreeMap::<String, usize>::new();
        if !names.is_empty() {
            for (target, edges) in &self.incoming {
                if self.nodes.contains_key(target) {
                    continue;
                }
                let tail = target.rsplit("::").next().unwrap_or_default();
                let name = astria_core::ids::normalize_symbol_id(tail, false);
                if names.contains(&name) {
                    let calls = edges.iter().filter(|edge| edge.relation == "calls").count();
                    if calls > 0 {
                        *gaps.entry(name).or_default() += calls;
                    }
                }
            }
        }
        gaps.into_iter().map(|(name, count)| {
            let message = format!(
                "{snapshot}: {count} unresolved call(s) share the changed name '{name}' and may be missing from the caller list"
            );
            CoverageIssue::new("Unresolved calls", message)
        }).collect()
    }

    pub fn select(
        &self,
        path: &str,
        hunks: &[super::snapshot::Hunk],
        whole_file: bool,
    ) -> BTreeSet<String> {
        let ids = self.by_file.get(path).map(Vec::as_slice).unwrap_or(&[]);
        let mut selected = BTreeSet::new();
        if whole_file {
            selected.extend(
                ids.iter()
                    .filter(|id| self.ranges.contains_key(*id))
                    .cloned(),
            );
            return selected;
        }
        for hunk in hunks {
            for line in hunk.first..=hunk.last {
                let mut matches = Vec::new();
                for id in ids {
                    let Some(span) = self.ranges.get(id) else {
                        continue;
                    };
                    if line < span.first || line > span.last {
                        continue;
                    }
                    let start = (span.first, span.start_column);
                    let end = (span.last, span.end_column);
                    if let Some((a, b)) = hunk.columns {
                        // For a pure insertion the old side is a point.
                        if (line, a) >= end || (line, b) < start || (a != b && (line, b) == start) {
                            continue;
                        }
                    }
                    matches.push((start, std::cmp::Reverse(end), id));
                }
                // AST spans are nested or disjoint. After ordering outer
                // declarations first, the next range identifies a child.
                matches.sort_unstable();
                let mut groups = matches.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)).peekable();
                while let Some(group) = groups.next() {
                    if groups.peek().is_some_and(|next| next[0].1 >= group[0].1) {
                        continue;
                    }
                    selected.extend(group.iter().map(|(_, _, id)| (*id).clone()));
                }
            }
        }
        selected
    }

    fn ownership(&self, file: &str) -> (Vec<String>, Option<String>) {
        self.owners
            .iter()
            .rev()
            .find(|rule| {
                rule.matcher
                    .matched_path_or_any_parents(file, false)
                    .is_ignore()
            })
            .map(|rule| (rule.names.clone(), Some(rule.source.clone())))
            .unwrap_or_default()
    }

    pub fn declaration(&self, id: &str, snapshot: &str, change: &str) -> ChangedDeclaration {
        let node = &self.nodes[id];
        let file = node.source_file.to_string_lossy().replace('\\', "/");
        let (owners, owner_source) = self.ownership(&file);
        let span = self.ranges[id];
        ChangedDeclaration {
            id: id.into(),
            label: node.label.clone(),
            file,
            line: span.first,
            end_line: span.last,
            kind: node.node_type.clone(),
            snapshot: snapshot.into(),
            change: change.into(),
            owners,
            owner_source,
        }
    }

    pub fn consumers(
        &self,
        seeds: &BTreeSet<String>,
        snapshot: &str,
        after: &Graph,
        full: bool,
    ) -> Vec<Consumer> {
        let mut results = Vec::new();
        // Traverse each seed independently so every review item retains the
        // actual changed declaration and a complete supporting chain.
        for seed in seeds {
            let mut callers = BTreeMap::<String, Consumer>::new();
            let mut direct = HashMap::<String, Vec<EvidenceStep>>::new();
            let mut visited = HashMap::from([(seed.clone(), (0u32, 0u8))]);
            let mut queue = VecDeque::from([(
                seed.clone(),
                Vec::<EvidenceStep>::new(),
                "EXTRACTED".to_owned(),
                0u32,
            )]);
            // A changed type signature can affect callers of its members. This
            // expansion applies only to a selected type, never to a method-only
            // edit or an unrelated declaration sharing the same source file.
            if self.nodes[seed].node_type == "class" {
                for member in self.members.get(seed).into_iter().flatten() {
                    if !self.nodes.contains_key(&member.target) {
                        continue;
                    }
                    visited.insert(member.target.clone(), (0, 0));
                    queue.push_back((
                        member.target.clone(),
                        vec![EvidenceStep {
                            from: member.source.clone(),
                            to: member.target.clone(),
                            relation: member.relation.clone(),
                            evidence: member.confidence.clone(),
                            file: member.source_file.to_string_lossy().replace('\\', "/"),
                            line: member.source_line,
                        }],
                        member.confidence.clone(),
                        0,
                    ));
                }
            }
            while let Some((current, path, evidence, depth)) = queue.pop_front() {
                for edge in self.incoming.get(&current).into_iter().flatten() {
                    let Some(node) = self.nodes.get(&edge.source) else {
                        continue;
                    };
                    // Deduplicate graph traversal, not the source locations a
                    // reviewer needs to inspect. Only direct edges fan out.
                    let step = || EvidenceStep {
                        from: edge.source.clone(),
                        to: current.clone(),
                        relation: edge.relation.clone(),
                        evidence: edge.confidence.clone(),
                        file: edge.source_file.to_string_lossy().replace('\\', "/"),
                        line: edge.source_line,
                    };
                    if depth == 0 && visited.get(&edge.source).is_none_or(|(d, _)| *d != 0) {
                        direct.entry(edge.source.clone()).or_default().push(step());
                    }
                    let tier = weaker(&evidence, &edge.confidence).to_owned();
                    let priority = (depth + 1, evidence_weight(&tier));
                    if visited
                        .get(&edge.source)
                        .is_some_and(|best| *best <= priority)
                    {
                        continue;
                    }
                    visited.insert(edge.source.clone(), priority);
                    let mut chain = Vec::new();
                    if full {
                        chain.clone_from(&path);
                        chain.push(step());
                    }
                    let file = node.source_file.to_string_lossy().replace('\\', "/");
                    let (owners, owner_source) = if full || depth == 0 {
                        self.ownership(&file)
                    } else {
                        (Vec::new(), None)
                    };
                    let candidate = Consumer {
                        id: node.id.clone(),
                        label: node.label.clone(),
                        file: file.clone(),
                        line: node.source_line,
                        snapshot: snapshot.into(),
                        changed_id: seed.clone(),
                        depth: depth + 1,
                        evidence: tier.clone(),
                        still_present: after.nodes.contains_key(&node.id),
                        relationship: if snapshot == "after" {
                            super::Relationship::Current
                        } else if !after.nodes.contains_key(&node.id) {
                            super::Relationship::CallerRemoved
                        } else if !after.nodes.contains_key(seed) {
                            super::Relationship::TargetRemoved
                        } else {
                            super::Relationship::BeforeOnly
                        },
                        direct_sites: Vec::new(),
                        is_test: node.node_type == "test" || is_test_file(&file),
                        owners,
                        owner_source,
                        path: chain.clone(),
                    };
                    callers.insert(node.id.clone(), candidate);
                    queue.push_back((edge.source.clone(), chain, tier, depth + 1));
                }
            }
            for (id, mut caller) in callers {
                if let Some(mut sites) = direct.remove(&id) {
                    sites.sort_unstable_by(|a, b| {
                        (&a.file, a.line, &a.relation, &a.to, &a.evidence).cmp(&(
                            &b.file,
                            b.line,
                            &b.relation,
                            &b.to,
                            &b.evidence,
                        ))
                    });
                    sites.dedup();
                    caller.direct_sites = sites;
                }
                results.push(caller);
            }
        }
        results
    }
}

fn weaker<'a>(left: &'a str, right: &'a str) -> &'a str {
    if evidence_weight(left) >= evidence_weight(right) {
        left
    } else {
        right
    }
}

fn evidence_weight(value: &str) -> u8 {
    match value {
        "DECLARED" | "EXTRACTED" => 0,
        "RESOLVED" => 1,
        _ => 2,
    }
}

fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower
        .split('/')
        .any(|p| matches!(p, "test" | "tests" | "__tests__" | "spec" | "specs"))
        || lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.ends_with("_test.go")
        || Path::new(&lower)
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|p| p.starts_with("test_"))
}
