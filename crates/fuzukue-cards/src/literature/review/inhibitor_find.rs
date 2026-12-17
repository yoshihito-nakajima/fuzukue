//! Built-in inhibitor vocabulary, Tocris listings and reading leads.
use super::{discovery::*, *};
use regex::RegexSet;

const USAGE: &str = "expected inhibitor-find --drug TEXT [--alias TEXT]... --target TEXT \
    [--gene TEXT]... [--background ID]... [--citation ID]... [--limit N] (ID: PMID:123 or DOI:10.0000/example)";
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

const MAX_REFERENCES: usize = 128;
const MAX_SEARCH_OPTIONS: usize = 67;

#[derive(Default)]
struct Options<'a> {
    drug: &'a str,
    aliases: Vec<&'a str>,
    target: &'a str,
    genes: Vec<&'a str>,
    listings: Listings,
    limit: Option<usize>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        ensure!(
            args.len() % 2 == 0 && args.len() / 2 <= MAX_SEARCH_OPTIONS + MAX_REFERENCES,
            "{USAGE}"
        );
        let mut opts = Self::default();
        let mut references = 0;
        for pair in args.chunks_exact(2) {
            let (flag, value) = (pair[0].as_str(), pair[1].trim());
            if matches!(flag, "--background" | "--citation") {
                references += 1;
                ensure!(
                    references <= MAX_REFERENCES && value.len() <= 516,
                    "{USAGE}"
                );
                let id = listed_id(value).context(USAGE)?;
                let section = if flag == "--background" {
                    "background"
                } else {
                    "citations"
                };
                opts.listings
                    .entry(id)
                    .or_default()
                    .sections
                    .insert(section);
                continue;
            }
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
                    opts.limit = Some(parse_limit(value)?);
                }
                _ => bail!("{USAGE}"),
            }
        }
        ensure!(
            args.len() / 2 - references <= MAX_SEARCH_OPTIONS
                && !opts.drug.is_empty()
                && !opts.target.is_empty(),
            "{USAGE}"
        );
        Ok(opts)
    }
}

type ItemNames<'a> = BTreeMap<&'a str, Vec<&'a str>>;

fn item_names<'a>(items: &'a Value, opts: &Options<'_>) -> Result<(ItemNames<'a>, ItemNames<'a>)> {
    let mut by_id = BTreeMap::new();
    let mut by_source: ItemNames<'a> = BTreeMap::new();
    let seeded: BTreeSet<_> = std::iter::once(opts.drug)
        .chain(opts.aliases.iter().copied())
        .map(|name| normalize(name).replace(' ', ""))
        .collect();
    let mut visit = |id, item: &'a Mapping| -> Result<()> {
        let mut names = Vec::new();
        for key in [
            "name", "title", "product", "compound", "drug", "alias", "aliases",
        ] {
            names.extend(text_values(item.get(key)));
        }
        let seeded_name = |name: &str| seeded.contains(&normalize(name).replace(' ', ""));
        if seeded_name(id) || names.iter().any(|name| seeded_name(name)) {
            names.retain(|name| name.len() <= 128 && name.chars().any(char::is_alphanumeric));
            ensure!(by_id.insert(id, names).is_none(), "duplicate item ID");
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

// These are pointers to fields to read, never findings. Do not follow a
// citation, a search query, derived keywords or a product description.
fn leads(fields: &Mapping, inline: Option<&Mapping>, body: &str, locations: &Json) -> Json {
    let vendor = |row: &Mapping| {
        ["kind", "type", "provenance"]
            .iter()
            .filter_map(|key| string(row.get(*key)))
            .any(|tag| {
                matches!(
                    tag.to_ascii_lowercase().as_str(),
                    "vendor"
                        | "manufacturer"
                        | "catalogue"
                        | "catalog"
                        | "product"
                        | "product_description"
                )
            })
    };
    if vendor(fields) || inline.is_some_and(vendor) {
        return json!({});
    }
    static PATTERNS: LazyLock<RegexSet> = LazyLock::new(|| {
        RegexSet::new([
            r"(?i)\b(?:gene expression|expression profil(?:e|es|ing)|mrna|(?:sc|sn)?rna ?seq(?:uencing)?|transcriptom(?:e|es|ic|ics)|rt ?qpcr|qpcr|microarrays?)\b|遺伝子発現|発現量|トランスクリプトーム",
            r"(?i)\b(?:degs?|differential(?:ly expressed genes?| (?:gene )?expression))\b|発現変動遺伝子|差次的発現",
            r"(?i)\b(?:supplementary|supplemental|supplements?|suppl?|supporting information|(?:fig(?:ure)?\.?|table|data(?:set)?) ?s[0-9]+[a-z]?)\b|補足(?:資料|図|表|データ)|付表",
        ]).unwrap()
    });
    let mut pointers: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    let mut scan = |key, text: &str| {
        for index in PATTERNS.matches(&normalize(text)) {
            let label = ["expression", "deg", "supplement"][index];
            pointers.entry(label).or_default().insert(key);
        }
    };
    scan("body", body);
    for row in std::iter::once(fields).chain(inline) {
        for scope in [
            Some(row),
            row.get("about").and_then(Value::as_mapping),
            row.get("scope").and_then(Value::as_mapping),
        ]
        .into_iter()
        .flatten()
        {
            for key in [
                "title",
                "abstract",
                "text",
                "about",
                "assay",
                "endpoint",
                "methods",
                "observation",
                "observations",
                "outcome",
                "finding",
                "results",
                "summary",
                "legend",
            ] {
                for text in text_values(scope.get(key)) {
                    scan(key, text);
                }
            }
        }
    }
    scan_location(locations, "", &mut |text| scan("locations", text));
    json!(pointers)
}

pub(super) fn run(root: &Path, args: &[String]) -> Result<Json> {
    let opts = Options::parse(args)?;
    let limit = opts.limit.unwrap_or(DEFAULT_LIMIT);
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
    let mut seen_genes = BTreeSet::new();
    let genes = opts.genes.iter().copied().filter(|gene| {
        // One mention of the target should not also count as a gene mention.
        seen_genes.insert(*gene)
            && !Regex::new(&expression(gene, false))
                .expect("escaped gene pattern")
                .is_match(&target)
    });
    let matcher = Matcher::new(
        compounds
            .into_values()
            .map(|term| ("compound", term, true))
            .chain([("target", opts.target, false)])
            .chain(genes.map(|term| ("gene", term, false)))
            .chain(
                DIFFERENTIATION
                    .iter()
                    .chain(MYOGENIC)
                    .map(|&term| ("differentiation", term, false)),
            )
            .chain(
                MUSCLE
                    .iter()
                    .chain(MYOGENIC)
                    .map(|&term| ("muscle", term, false)),
            ),
    )?;
    let gene_hint = if opts.genes.is_empty() {
        "Supply one or more differentiation-related gene names with --gene."
    } else {
        "Check the target with each distinct gene symbol and its full name in local records."
    };
    let routes = vec![
        Route::new(
            "same_compound_muscle_differentiation", "Same compound + muscle differentiation",
            "Check compound names with myogenesis, skeletal muscle differentiation or myoblast differentiation.",
            vec!["compound", "differentiation", "muscle"], vec![],
        ),
        Route::new(
            "same_compound_other_systems", "Same compound in other systems",
            "Look for compound names with a specific model, cell type or experimental system.",
            vec!["compound"], vec![vec!["differentiation", "muscle"]],
        ),
        Route::new(
            "same_target_differentiation", "Same molecular target + differentiation",
            "Check target synonyms with differentiation, lineage or maturation terms.",
            vec!["target", "differentiation"], vec![],
        ),
        Route::new(
            "target_differentiation_gene", "Target + differentiation-related gene", gene_hint,
            vec!["target", "gene"], vec![],
        ),
    ];
    let bibliography = Bibliography {
        route: Route::new(
            "bibliographic_only",
            "Listed references outside the keyword routes",
            "Check the supplied identifiers and the four keyword routes.",
            vec![],
            vec![],
        ),
        references: opts.listings,
        match_field: "tocris_matches",
    };
    let items = ItemMatches {
        ids: items.into_keys().collect(),
        by_source: source_items,
        group: "compound",
        term: opts.drug,
    };
    let mut discovery = Discovery::new(routes, limit, Some(bibliography));
    discovery.scan(&h, &matcher, Some(&items), Some(leads));
    let (mut result, bibliography) = discovery.finish();
    let bibliography = bibliography.expect("inhibitor search always has a bibliography");
    result["bibliographic_leads"] = bibliography.route;
    result["tocris_references"] = json!(bibliography.references);
    result["tocris_missing"] = json!(bibliography.missing);
    Ok(result)
}
