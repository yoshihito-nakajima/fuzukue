//! Bibliography, screening and safe section and figure pointers.
use super::*;

// Bibliographic identifiers never go through the compound name tokenizer.
fn pmid(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let digits = match raw.split_once(':') {
        Some((prefix, digits)) if prefix.eq_ignore_ascii_case("pmid") => digits,
        _ => raw,
    };
    ((1..=20).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit()))
    .then(|| format!("PMID:{digits}"))
}

pub(super) fn doi(raw: &str) -> Option<String> {
    if raw.len() > 540 {
        return None;
    }
    static DOI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^10\.[0-9]{4,9}/[-._;()/:a-z0-9]+$").unwrap());
    let raw = raw.trim().to_ascii_lowercase();
    let id = [
        "doi:",
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
    ]
    .into_iter()
    .find_map(|prefix| raw.strip_prefix(prefix))
    .unwrap_or(&raw);
    (DOI.is_match(id)
        && id
            .split_once('/')?
            .1
            .bytes()
            .any(|b| b.is_ascii_alphanumeric()))
    .then(|| format!("DOI:{id}"))
}

pub(in crate::literature::review) fn listed_id(value: &str) -> Option<String> {
    let (prefix, raw) = value.split_once(':')?;
    if prefix.eq_ignore_ascii_case("pmid") && raw.bytes().all(|b| b.is_ascii_digit()) {
        pmid(raw)
    } else if prefix.eq_ignore_ascii_case("doi") && raw.starts_with("10.") {
        doi(raw)
    } else {
        None
    }
}

#[derive(Serialize)]
pub(super) struct Citation<'a> {
    title: Option<&'a str>,
    pmid: Option<Json>,
    doi: Option<&'a str>,
}

pub(super) fn citation<'a>(
    fields: &'a Mapping,
    id: Option<&'a str>,
    fallback: Option<&'a Mapping>,
) -> Citation<'a> {
    // A linked source can supply a missing bibliography, but must not add a
    // second paper's identifiers to an entry with its own bibliography.
    let fallback = fallback.filter(|_| {
        id.is_some()
            || !["pmid", "pubmed", "doi"]
                .iter()
                .any(|key| fields.get(*key).is_some_and(|v| !v.is_null()))
    });
    let field = |key| {
        fields
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| fallback?.get(key))
    };
    let pmid = field("pmid")
        .or_else(|| field("pubmed"))
        .and_then(scalar)
        .or_else(|| {
            let (prefix, digits) = id?.split_once(':')?;
            (prefix.eq_ignore_ascii_case("pmid") && digits.bytes().all(|c| c.is_ascii_digit()))
                .then(|| json!(digits))
        });
    let doi = string(field("doi")).or_else(|| {
        let id = id?;
        doi(id)?;
        Some(
            id.split_once(':')
                .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("doi"))
                .map(|(_, key)| key)
                .or_else(|| id.strip_prefix("https://doi.org/"))
                .unwrap_or(id),
        )
    });
    Citation {
        title: string(field("title")),
        pmid,
        doi,
    }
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
                "supplement",
                "supplementary",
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

pub(super) fn locations(fields: &Mapping, inline: Option<&Mapping>) -> Json {
    let mut out = serde_json::Map::new();
    for key in [
        "loc",
        "location",
        "fig",
        "figure",
        "panel",
        "table",
        "supplement",
        "supplementary",
    ] {
        if let Some(value) = fields
            .get(key)
            .or_else(|| inline?.get(key))
            .and_then(locator)
        {
            out.insert(key.into(), value);
        }
    }
    Json::Object(out)
}

pub(in crate::literature::review) fn scan_location(
    value: &Json,
    key: &str,
    scan: &mut impl FnMut(&str),
) {
    match value {
        Json::Object(fields) => {
            for (key, value) in fields {
                scan_location(value, key, scan);
            }
        }
        Json::Array(values) => {
            for value in values {
                scan_location(value, key, scan);
            }
        }
        Json::String(text) => scan(&format!("{key} {text}")),
        Json::Number(_) => scan(key),
        _ => {}
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Screening {
    Included,
    Excluded,
    Conflicting,
    Unknown,
    Unscreened,
}

impl Screening {
    pub(super) fn from_choices<'a>(choices: impl IntoIterator<Item = Option<&'a Value>>) -> Self {
        let mut choices = choices.into_iter().flatten();
        let choice = match (choices.next(), choices.next()) {
            (Some(_), Some(_)) => return Self::Conflicting,
            (choice, _) => choice,
        };
        match choice.and_then(|v| v.as_str().or_else(|| v.get("decision")?.as_str())) {
            Some("include") => Self::Included,
            Some("exclude") => Self::Excluded,
            _ if choice.is_some() => Self::Unknown,
            _ => Self::Unscreened,
        }
    }

    pub(super) fn deferred(self) -> bool {
        matches!(self, Self::Excluded | Self::Conflicting | Self::Unknown)
    }
}

#[derive(Default, Serialize)]
pub(in crate::literature::review) struct Listing {
    pub(in crate::literature::review) sections: BTreeSet<&'static str>,
    keyword_candidates: usize,
    bibliographic_only: usize,
    excluded: usize,
    conflicting: usize,
    unknown: usize,
    capped: usize,
}

pub(in crate::literature::review) type Listings = BTreeMap<String, Listing>;

impl Citation<'_> {
    pub(super) fn exact_matches(
        &self,
        references: &mut Listings,
        keyword_match: bool,
        screening: Option<Screening>,
    ) -> BTreeMap<String, BTreeSet<&'static str>> {
        let pmid = match &self.pmid {
            Some(Json::Number(n)) => pmid(&n.to_string()),
            Some(Json::String(s)) => pmid(s),
            _ => None,
        };
        let doi = self.doi.and_then(doi);
        let mut matches = BTreeMap::new();
        for id in [pmid, doi].into_iter().flatten() {
            if let Some(entry) = references.get_mut(&id) {
                if keyword_match {
                    entry.keyword_candidates += 1;
                } else {
                    entry.bibliographic_only += 1;
                }
                match screening {
                    Some(Screening::Excluded) => entry.excluded += 1,
                    Some(Screening::Conflicting) => entry.conflicting += 1,
                    Some(Screening::Unknown) => entry.unknown += 1,
                    _ => {}
                }
                entry.capped += 1;
                matches.insert(id, entry.sections.clone());
            }
        }
        matches
    }
}

impl Listing {
    pub(super) fn missing(&self) -> bool {
        self.keyword_candidates + self.bibliographic_only == 0
    }

    pub(super) fn mark_returned(&mut self) {
        self.capped -= 1;
    }
}
