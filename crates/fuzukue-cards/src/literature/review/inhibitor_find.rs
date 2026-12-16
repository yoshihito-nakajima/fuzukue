//! Local candidate discovery. Co-occurrence in one entry is a reading lead.
use super::*;
use regex::RegexSet;

const USAGE: &str =
    "expected inhibitor-find --drug TEXT [--alias TEXT]... --target TEXT [--gene TEXT]... [--limit N]";
const DIFFERENTIATION: &[&str] = &[
    "differentiation",
    "differentiate",
    "differentiated",
    "differentiating",
    "分化",
];
const MYOGENIC: &[&str] = &["myogenesis", "myogenic differentiation", "筋分化", "筋形成"];
const MUSCLE: &[&str] = &[
    "muscle",
    "myoblast",
    "myoblasts",
    "myotube",
    "myotubes",
    "c2c12",
    "骨格筋",
    "筋芽細胞",
    "筋管",
];

#[derive(Default)]
struct Options<'a> {
    drug: &'a str,
    aliases: Vec<&'a str>,
    target: &'a str,
    genes: Vec<&'a str>,
    limit: Option<usize>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        ensure!(args.len() % 2 == 0 && args.len() <= 134, "{USAGE}");
        let mut opts = Self::default();
        for pair in args.chunks_exact(2) {
            let (flag, value) = (pair[0].as_str(), pair[1].trim());
            ensure!(
                !value.starts_with('-')
                    && value.len() <= 128
                    && !value.chars().any(char::is_control)
                    && value.chars().any(char::is_alphanumeric),
                "{USAGE}"
            );
            match flag {
                "--drug" if opts.drug.is_empty() => opts.drug = value,
                "--alias" => opts.aliases.push(value),
                "--target" if opts.target.is_empty() => opts.target = value,
                "--gene" => opts.genes.push(value),
                "--limit" if opts.limit.is_none() => {
                    let limit = value.parse().context("expected --limit from 1 to 200")?;
                    ensure!((1..=200).contains(&limit), "expected --limit from 1 to 200");
                    opts.limit = Some(limit);
                }
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(!opts.drug.is_empty() && !opts.target.is_empty(), "{USAGE}");
        Ok(opts)
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '-' | '‐' | '‑' | '‒' | '–' | '—' | '−' | '－')
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn compact(text: &str) -> String {
    normalize(text).replace(' ', "")
}

fn expression(term: &str, optional_spaces: bool) -> String {
    let mut pattern = String::new();
    let mut previous: Option<char> = None;
    for current in normalize(term).chars() {
        if current == ' ' {
            pattern.push_str(if optional_spaces { " ?" } else { " " });
        } else {
            // Letter/number boundaries cover compact identifier spellings.
            if previous.is_some_and(|p| {
                p.is_ascii_alphanumeric()
                    && current.is_ascii_alphanumeric()
                    && p.is_ascii_digit() != current.is_ascii_digit()
            }) {
                pattern.push_str(" ?");
            }
            pattern.push_str(&regex::escape(current.encode_utf8(&mut [0; 4])));
        }
        previous = Some(current);
    }
    if term
        .chars()
        .any(|c| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'))
        && !term.chars().any(|c| c.is_ascii_alphanumeric())
    {
        pattern
    } else {
        // Japanese prose commonly places an ASCII identifier next to kana
        // or kanji without spaces.
        let boundary = r"[\p{Han}\p{Hiragana}\p{Katakana}[^\p{L}\p{M}\p{N}_]]";
        format!(r"(?:^|{boundary}){pattern}(?:$|{boundary})")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Compound,
    Target,
    Gene,
    Differentiation,
    Muscle,
}

struct Matcher<'a> {
    terms: Vec<(Role, &'a str)>,
    patterns: RegexSet,
}

type Reasons<'a> = BTreeMap<Role, BTreeSet<&'a str>>;

impl<'a> Matcher<'a> {
    fn scan(&self, text: &str, reasons: &mut Reasons<'a>) {
        for index in self.patterns.matches(&normalize(text)) {
            let (role, term) = self.terms[index];
            reasons.entry(role).or_default().insert(term);
        }
    }

    fn value(&self, value: &Value, reasons: &mut Reasons<'a>) {
        match value {
            Value::String(text) => self.scan(text, reasons),
            Value::Sequence(values) => {
                for value in values {
                    self.value(value, reasons);
                }
            }
            Value::Mapping(fields) => self.fields(fields, reasons),
            _ => {}
        }
    }

    fn fields(&self, fields: &Mapping, reasons: &mut Reasons<'a>) {
        for key in [
            "title",
            "name",
            "product",
            "compound",
            "drug",
            "inhibitor",
            "alias",
            "aliases",
            "description",
            "text",
            "abstract",
            "keywords",
            "tags",
            "about",
            "scope",
            "context",
            "target",
            "targets",
            "molecular_target",
            "gene",
            "genes",
            "system",
            "cell_type",
            "process",
            "endpoint",
            "intervention",
            "treatment",
            "condition",
            "conditions",
            "assay",
            "observation",
            "observations",
            "outcome",
            "finding",
            "methods",
            "summary",
        ] {
            if let Some(value) = fields.get(key) {
                self.value(value, reasons);
            }
        }
    }
}

type ItemNames<'a> = BTreeMap<&'a str, Vec<&'a str>>;

fn item_names<'a>(items: &'a Value, opts: &Options<'_>) -> Result<(ItemNames<'a>, ItemNames<'a>)> {
    let mut by_id = BTreeMap::new();
    let mut by_source: ItemNames<'a> = BTreeMap::new();
    let seeded: BTreeSet<_> = std::iter::once(opts.drug)
        .chain(opts.aliases.iter().copied())
        .map(compact)
        .collect();
    let mut visit = |id, item: &'a Mapping| -> Result<()> {
        let mut names = Vec::new();
        for key in [
            "name", "title", "product", "compound", "drug", "alias", "aliases",
        ] {
            names.extend(text_values(item.get(key)));
        }
        if seeded.contains(&compact(id)) || names.iter().any(|name| seeded.contains(&compact(name)))
        {
            names.retain(|name| name.len() <= 128 && name.chars().any(char::is_alphanumeric));
            ensure!(
                by_id.insert(id, names.clone()).is_none(),
                "duplicate item ID"
            );
            for src in text_values(item.get("src").or_else(|| item.get("sources"))) {
                by_source.entry(src).or_default().push(id);
            }
        }
        Ok(())
    };
    match items {
        Value::Sequence(rows) => {
            for row in rows {
                let row = row.as_mapping().context("expected an item mapping")?;
                visit(string(row.get("id")).context("missing item ID")?, row)?;
            }
        }
        Value::Mapping(rows) => {
            for (id, row) in rows {
                visit(
                    id.as_str().context("expected an item ID")?,
                    row.as_mapping().context("expected an item mapping")?,
                )?;
            }
        }
        Value::Null => {}
        _ => bail!("expected pool/items.yaml to contain a list or mapping"),
    }
    Ok((by_id, by_source))
}

fn text_values(value: Option<&Value>) -> impl Iterator<Item = &str> {
    match value {
        Some(Value::Sequence(values)) => values.as_slice(),
        Some(value) => std::slice::from_ref(value),
        None => &[],
    }
    .iter()
    .filter_map(Value::as_str)
}

fn item_refs(fields: &Mapping) -> impl Iterator<Item = &str> {
    [
        Some(fields),
        fields.get("about").and_then(Value::as_mapping),
        fields.get("scope").and_then(Value::as_mapping),
    ]
    .into_iter()
    .flatten()
    .flat_map(|fields| {
        ["item", "items"]
            .into_iter()
            .flat_map(|key| text_values(fields.get(key)))
    })
}

struct Route {
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    total: usize,
    candidates: Vec<Json>,
}

impl Route {
    fn new(id: &'static str, label: &'static str, hint: &'static str) -> Self {
        Self {
            id,
            label,
            hint,
            total: 0,
            candidates: Vec::new(),
        }
    }

    fn json(self) -> Json {
        json!({
            "id": self.id, "label": self.label, "total": self.total,
            "returned": self.candidates.len(), "truncated": self.total > self.candidates.len(),
            "candidates": self.candidates,
            "next_search_hint": (self.total == 0).then_some(self.hint),
        })
    }
}

fn push(routes: &mut [Route; 4], reasons: Reasons<'_>, limit: usize, row: impl FnOnce() -> Json) {
    let compound = reasons.contains_key(&Role::Compound);
    let target = reasons.contains_key(&Role::Target);
    let differentiation = reasons.contains_key(&Role::Differentiation);
    let muscle = reasons.contains_key(&Role::Muscle);
    let selected = [
        compound && differentiation && muscle,
        compound && !(differentiation && muscle),
        target && differentiation,
        target && reasons.contains_key(&Role::Gene),
    ];
    let mut displayed = [false; 4];
    for ((route, selected), display) in routes.iter_mut().zip(selected).zip(&mut displayed) {
        if selected {
            route.total += 1;
            *display = route.candidates.len() < limit;
        }
    }
    if displayed.contains(&true) {
        let mut result = row();
        result["matched"] = json!(reasons);
        result["candidate_only"] = json!(true);
        for (route, display) in routes.iter_mut().zip(displayed) {
            if display {
                route.candidates.push(result.clone());
            }
        }
    }
}

fn citation(fields: &Mapping, id: Option<&str>, fallback: Option<&Mapping>) -> Json {
    let field = |key| {
        fields
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| fallback?.get(key))
    };
    let pmid = field("pmid")
        .or_else(|| field("pubmed"))
        .and_then(scalar)
        .or_else(|| Some(json!(id?.strip_prefix("PMID:")?)));
    let doi = string(field("doi")).or_else(|| {
        let id = id?;
        id.strip_prefix("doi:")
            .or_else(|| id.strip_prefix("https://doi.org/"))
            .or_else(|| id.starts_with("10.").then_some(id))
    });
    json!({"title": string(field("title")), "pmid": pmid, "doi": doi})
}

fn scalar(value: &Value) -> Option<Json> {
    match value {
        Value::String(text) => Some(json!(text)),
        Value::Number(number) => Some(json!(number)),
        _ => None,
    }
}

// Return figure and section pointers without local file references.
fn locator(value: &Value) -> Option<Json> {
    match value {
        Value::String(text) if text.contains(['/', '\\']) => None,
        Value::Sequence(values) => {
            Some(json!(values.iter().filter_map(locator).collect::<Vec<_>>()))
        }
        Value::Mapping(fields) => {
            let mut out = serde_json::Map::new();
            for key in [
                "fig",
                "figure",
                "panel",
                "table",
                "page",
                "section",
                "paragraph",
                "methods",
            ] {
                if let Some(value) = fields.get(key).and_then(locator) {
                    out.insert(key.into(), value);
                }
            }
            (!out.is_empty()).then_some(Json::Object(out))
        }
        _ => scalar(value),
    }
}

fn locations(fields: &Mapping) -> Json {
    let mut out = serde_json::Map::new();
    for key in ["loc", "location", "fig", "figure", "panel"] {
        if let Some(value) = fields.get(key).and_then(locator) {
            out.insert(key.into(), value);
        }
    }
    Json::Object(out)
}

fn screening(value: Option<&Value>) -> &'static str {
    match value.and_then(|v| v.as_str().or_else(|| v.get("decision")?.as_str())) {
        Some("include") => "included",
        Some("exclude") => "excluded",
        _ if value.is_some() => "unknown",
        _ => "unscreened",
    }
}

fn ledger_candidates(h: &Harness, matcher: &Matcher<'_>, routes: &mut [Route; 4], limit: usize) {
    for (search_id, search) in &h.searches {
        let metadata = search.fields.get("hits").and_then(Value::as_mapping);
        let decisions = search.fields.get("decisions").and_then(Value::as_mapping);
        let mut seen = BTreeSet::new();
        let mut visit = |id: &str, inline: Option<&Mapping>| {
            let saved = metadata
                .and_then(|rows| rows.get(id))
                .and_then(Value::as_mapping);
            let Some(primary) = saved.or(inline) else {
                return;
            };
            let mut reasons = Reasons::new();
            matcher.fields(primary, &mut reasons);
            if let Some(inline) = inline.filter(|_| saved.is_some()) {
                matcher.fields(inline, &mut reasons);
            }
            if reasons.is_empty() || !seen.insert(id.to_owned()) {
                return;
            }
            let choice = decisions.and_then(|rows| rows.get(id));
            let inline_choice = inline
                .and_then(|row| row.get("decisions"))
                .or_else(|| saved.and_then(|row| row.get("decisions")));
            let state = match (choice, inline_choice) {
                (Some(_), Some(_)) => "conflicting",
                _ => screening(choice.or(inline_choice)),
            };
            push(routes, reasons, limit, || {
                json!({
                    "kind": "ledger_hit", "id": id, "search_id": search_id,
                    "search_source_id": string(search.fields.get("src")),
                    "screening": state, "citation": citation(primary, Some(id), inline),
                    "locations": locations(primary),
                })
            });
        };
        if let Some(raw) = ledger::ids(h, search) {
            // Use the canonical ledger line separators for inline hit metadata.
            for line in raw.split([
                '\r', '\n', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}',
                '\u{2029}',
            ]) {
                let line = line.trim_matches(space);
                if line.starts_with('{') {
                    if let Ok(inline) = serde_json::from_str::<Mapping>(line) {
                        match inline.get("id") {
                            Some(Value::String(id)) => visit(id, Some(&inline)),
                            Some(Value::Number(id)) => visit(&id.to_string(), Some(&inline)),
                            _ => {}
                        }
                    }
                }
            }
        }
        for id in metadata
            .into_iter()
            .flat_map(Mapping::keys)
            .filter_map(Value::as_str)
        {
            visit(id, None);
        }
    }
}

pub(super) fn run(root: &Path, args: &[String]) -> Result<Json> {
    let opts = Options::parse(args)?;
    let limit = opts.limit.unwrap_or(20);
    let mut input = Input::new(root)?;
    let h = Harness::load_input(&mut input, &BTreeMap::new())?;
    let path = Path::new("pool/items.yaml");
    let item_table = match input.read_optional(path)? {
        Some(raw) => {
            input
                .parse_yaml(&raw)
                .context("invalid pool/items.yaml")?
                .value
        }
        None => Value::Null,
    };
    let (items, source_items) = item_names(&item_table, &opts)?;
    let mut compounds = BTreeMap::new();
    for name in std::iter::once(opts.drug)
        .chain(opts.aliases.iter().copied())
        .chain(items.values().flatten().copied())
    {
        compounds.entry(normalize(name)).or_insert(name);
        ensure!(
            compounds.len() <= 128,
            "too many compound aliases; narrow the input"
        );
    }
    let target = normalize(opts.target);
    let genes = opts.genes.iter().copied().filter(|gene| {
        // One mention of the target should not also count as a gene mention.
        !Regex::new(&expression(gene, false))
            .expect("escaped gene pattern")
            .is_match(&target)
    });
    let mut terms = Vec::new();
    for (role, names) in [
        (Role::Compound, compounds.into_values().collect::<Vec<_>>()),
        (Role::Target, vec![opts.target]),
        (Role::Gene, genes.collect()),
        (
            Role::Differentiation,
            DIFFERENTIATION.iter().chain(MYOGENIC).copied().collect(),
        ),
        (
            Role::Muscle,
            MUSCLE.iter().chain(MYOGENIC).copied().collect(),
        ),
    ] {
        terms.extend(names.into_iter().map(|name| (role, name)));
    }
    let patterns = RegexSet::new(
        terms
            .iter()
            .map(|(role, name)| expression(name, *role == Role::Compound)),
    )?;
    let matcher = Matcher { terms, patterns };
    let gene_hint = if opts.genes.is_empty() {
        "Supply one or more differentiation-related gene names with --gene."
    } else {
        "Check the target with each distinct gene symbol and its full name in local records."
    };
    let mut routes = [
        Route::new("same_compound_muscle_differentiation", "Same compound + muscle differentiation",
            "Check compound names with myogenesis, skeletal muscle differentiation or myoblast differentiation."),
        Route::new("same_compound_other_systems", "Same compound in other systems",
            "Look for compound names with a specific model, cell type or experimental system."),
        Route::new("same_target_differentiation", "Same molecular target + differentiation",
            "Check target synonyms with differentiation, lineage or maturation terms."),
        Route::new("target_differentiation_gene", "Target + differentiation-related gene", gene_hint),
    ];
    let mut visit = |kind,
                     id: &str,
                     fields: &Mapping,
                     body: &str,
                     source_ids: BTreeSet<&str>,
                     record_ids: BTreeSet<&str>| {
        let mut reasons = Reasons::new();
        matcher.fields(fields, &mut reasons);
        matcher.scan(body, &mut reasons);
        if let Some(value) = fields.get("value") {
            // A description record can carry derived keys beside the vendor text.
            for text in [value.as_str(), value.get("text").and_then(Value::as_str)]
                .into_iter()
                .flatten()
            {
                matcher.scan(text, &mut reasons);
            }
        }
        let linked_items = item_refs(fields).filter(|id| items.contains_key(id));
        let source_item_ids = source_items
            .get(id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|_| kind == "source");
        let item_ids: BTreeSet<_> = linked_items.chain(source_item_ids).collect();
        if !item_ids.is_empty() {
            reasons.entry(Role::Compound).or_default().insert(opts.drug);
        }
        push(&mut routes, reasons, limit, || {
            let source = source_ids
                .first()
                .filter(|_| source_ids.len() == 1)
                .and_then(|id| h.sources.get(*id))
                .map(|card| &card.metadata.fields);
            json!({
                "kind": kind, "id": id, "source_ids": source_ids, "record_ids": record_ids,
                "item_ids": item_ids,
                "citation": citation(fields, None, source), "locations": locations(fields),
            })
        });
    };
    // Stable record IDs preserve different experiments from the same paper.
    for (id, record) in &h.records {
        visit(
            "record",
            id,
            &record.fields,
            "",
            text_values(record.fields.get("src")).collect(),
            BTreeSet::new(),
        );
    }
    for (id, card) in &h.sources {
        visit(
            "source",
            id,
            &card.metadata.fields,
            &card.body,
            BTreeSet::from([id.as_str()]),
            BTreeSet::new(),
        );
    }
    for (id, claim) in &h.claims {
        let record_ids: BTreeSet<_> = h.statuses[id]
            .groups
            .iter()
            .map(|(_, record)| record)
            .collect();
        let source_ids = record_ids
            .iter()
            .filter_map(|id| h.records.get(*id))
            .flat_map(|r| text_values(r.fields.get("src")))
            .collect();
        visit(
            "claim",
            id,
            &claim.metadata.fields,
            &claim.body,
            source_ids,
            record_ids,
        );
    }
    ledger_candidates(&h, &matcher, &mut routes, limit);
    Ok(json!({
        "version": 1, "limit_per_route": limit,
        "routes": routes.into_iter().map(Route::json).collect::<Vec<_>>(),
    }))
}
