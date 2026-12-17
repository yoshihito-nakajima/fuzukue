//! Literal vocabulary matching for local candidate discovery.
use super::*;
use regex::RegexSet;
use std::borrow::Cow;

pub(in crate::literature::review) fn normalize(text: &str) -> Cow<'_, str> {
    // Search metadata is often already in canonical ASCII form.
    if text.is_ascii()
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && !text.as_bytes().windows(2).any(|pair| pair == b"  ")
        && !text
            .bytes()
            .any(|b| b.is_ascii_uppercase() || b == b'-' || matches!(b, b'\t'..=b'\r'))
    {
        return Cow::Borrowed(text);
    }
    let lower = text.to_lowercase();
    let mut normalized = String::with_capacity(lower.len());
    let mut space = false;
    for c in lower.chars() {
        if c.is_whitespace() || matches!(c, '-' | '‐' | '‑' | '‒' | '–' | '—' | '−' | '－')
        {
            space = !normalized.is_empty();
        } else {
            if space {
                normalized.push(' ');
                space = false;
            }
            normalized.push(c);
        }
    }
    Cow::Owned(normalized)
}

pub(in crate::literature::review) fn expression(term: &str, optional_spaces: bool) -> String {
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

pub(in crate::literature::review) type Reasons<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

pub(in crate::literature::review) struct Matcher<'a> {
    terms: Vec<Vec<(&'a str, &'a str)>>,
    patterns: RegexSet,
}

impl<'a> Matcher<'a> {
    pub(in crate::literature::review) fn new(
        terms: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
    ) -> Result<Self> {
        // One expression can satisfy multiple groups or have several spellings to report.
        let mut expressions = BTreeMap::<_, BTreeSet<_>>::new();
        for (group, term, optional_spaces) in terms {
            expressions
                .entry(expression(term, optional_spaces))
                .or_default()
                .insert((group, term));
        }
        let (patterns, terms): (Vec<_>, Vec<_>) = expressions
            .into_iter()
            .map(|(pattern, terms)| (pattern, terms.into_iter().collect()))
            .unzip();
        Ok(Self {
            patterns: RegexSet::new(patterns)?,
            terms,
        })
    }

    pub(super) fn scan(&self, text: &str, reasons: &mut Reasons<'a>) {
        if text.is_empty() {
            return;
        }
        for index in self.patterns.matches(&normalize(text)) {
            for &(group, term) in &self.terms[index] {
                reasons.entry(group).or_default().insert(term);
            }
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

    pub(super) fn fields(&self, fields: &Mapping, reasons: &mut Reasons<'a>) {
        for (key, value) in fields {
            // This allowlist keeps paths, derived keys and a ledger's query out of matching.
            if matches!(
                key.as_str(),
                Some(
                    "title"
                        | "name"
                        | "product"
                        | "compound"
                        | "drug"
                        | "inhibitor"
                        | "alias"
                        | "aliases"
                        | "description"
                        | "text"
                        | "abstract"
                        | "keywords"
                        | "tags"
                        | "about"
                        | "scope"
                        | "context"
                        | "target"
                        | "targets"
                        | "molecular_target"
                        | "gene"
                        | "genes"
                        | "system"
                        | "cell_type"
                        | "process"
                        | "endpoint"
                        | "intervention"
                        | "treatment"
                        | "condition"
                        | "conditions"
                        | "assay"
                        | "observation"
                        | "observations"
                        | "outcome"
                        | "finding"
                        | "methods"
                        | "summary"
                )
            ) {
                self.value(value, reasons);
            }
        }
    }
}

pub(in crate::literature::review) fn text_values(
    value: Option<&Value>,
) -> impl Iterator<Item = &str> {
    match value {
        Some(Value::Sequence(values)) => values.as_slice(),
        Some(value) => std::slice::from_ref(value),
        None => &[],
    }
    .iter()
    .filter_map(Value::as_str)
}
