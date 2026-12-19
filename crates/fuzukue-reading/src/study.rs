//! Pure study v1 validation and private HTML rendering. Media stays local.

use anyhow::{ensure, Context, Result};
use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(crate) mod embedded;
mod print;
pub(crate) mod slides;
pub use print::render_print;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Study {
    version: u8,
    id: String,
    title: String,
    #[serde(default)]
    terms: Vec<Term>,
    sections: Vec<Section>,
    #[serde(default)]
    related: Vec<Related>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Term {
    pub term: String,
    pub definition: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Related {
    title: String,
    path: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub id: String,
    pub chapter: String,
    pub title: String,
    pub source: Source,
    pub lecture: String,
    #[serde(default)]
    pub translation: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub figure: String,
}

impl Section {
    /// The permission used for original, quote, translation and notes in private slides.
    pub fn permits_excerpts(&self) -> bool {
        permits_excerpts(&self.source.rights)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub title: String,
    pub location: String,
    pub rights: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pdf: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub page: Option<u32>,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub original: String,
}

impl Source {
    /// A manuscript locator. This does not grant access to the named file.
    pub fn pdf_path(&self) -> Option<&str> {
        (!self.pdf.is_empty()).then_some(self.pdf.as_str())
    }
}

fn permits_excerpts(rights: &str) -> bool {
    const PERMITTED: &str = "原文・訳文の収録可";
    let rights = rights.trim();
    // The existing v1 permission can include a nonempty parenthesized basis.
    rights == PERMITTED
        || rights == "架空の教材。転載・改変可。"
        || rights
            .strip_prefix(PERMITTED)
            .and_then(|note| note.strip_prefix('（'))
            .and_then(|note| note.strip_suffix('）'))
            .is_some_and(|note| !note.trim().is_empty())
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn required(strings: &[&str]) -> Result<()> {
    ensure!(
        strings.iter().all(|s| !s.trim().is_empty()),
        "empty required study field"
    );
    Ok(())
}

fn local(name: &str, suffix: &str) -> Result<()> {
    ensure!(
        name.to_ascii_lowercase().ends_with(suffix)
            && !name.contains(['\\', ':', '%', '?', '#', '<', '>', '"', '|', '*'])
            && !name.contains(char::is_control),
        "unsafe study path"
    );

    for part in name.split('/') {
        ensure!(
            !part.trim().is_empty() && !part.ends_with(['.', ' ']),
            "unsafe study path component"
        );
    }
    Ok(())
}

// Derive also accepts positional arrays for structs. The interchange only
// allows arrays for these named lists, and HTML checks need decoded strings.
fn check_fields(value: &serde_json::Value, key: &str, lists: &[&str]) -> Result<()> {
    static HTML: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)<(?:/?[a-z][a-z0-9:-]*(?:\s[^>]*)?/?|![^>]*)>").unwrap()
    });
    match value {
        serde_json::Value::Object(fields) => {
            for (name, field) in fields {
                check_fields(field, name, lists)?;
            }
        }
        serde_json::Value::Array(items) => {
            ensure!(lists.contains(&key), "unexpected positional array");
            for item in items {
                check_fields(item, "", lists)?;
            }
        }
        serde_json::Value::String(text) => {
            ensure!(!HTML.is_match(text), "study fields must be plain text")
        }
        _ => {}
    }
    Ok(())
}

fn parse(input: &str) -> Result<Study> {
    let text = input.replace("\r\n", "\n");
    let json = text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .strip_prefix("```fuzukue-study\n")
        .and_then(|s| s.strip_suffix("\n```"))
        .context("expected only one fuzukue-study fenced block")?;
    let study: Study = serde_json::from_str(json).context("invalid study JSON")?;
    validate(&study, &serde_json::from_str(json)?)?;
    Ok(study)
}

fn validate(study: &Study, fields: &serde_json::Value) -> Result<()> {
    ensure!(
        study.version == 1 && !study.sections.is_empty(),
        "expected study v1 with sections"
    );
    required(&[&study.id, &study.title])?;
    check_fields(fields, "", &["sections", "related", "terms", "aliases"])?;
    for term in &study.terms {
        required(&[&term.term, &term.definition])?;
        for alias in &term.aliases {
            required(&[alias])?;
        }
    }

    let mut ids = HashSet::new();
    static URL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"^(?i:https?)://[\p{L}\p{N}_.-]+(:[0-9]+)?([/?#][^\s\\]*)?$").unwrap()
    });
    for section in &study.sections {
        let s = &section.source;
        required(&[
            &section.id,
            &section.title,
            &section.chapter,
            &section.lecture,
            &s.title,
            &s.location,
            &s.rights,
        ])?;
        ensure!(ids.insert(&section.id), "duplicate section id");
        ensure!(s.page != Some(0), "page must start at 1");
        ensure!(
            s.url.is_empty() || (URL.is_match(&s.url) && !s.url.contains(char::is_control)),
            "expected HTTP(S) site URL"
        );
        if !s.pdf.is_empty() {
            local(&s.pdf, ".pdf")?;
        }
    }
    for link in &study.related {
        required(&[&link.title])?;
        ensure!(
            !link.path.contains('/') && link.path.ends_with(".study.md"),
            "expected a sibling study file"
        );
        local(&link.path, ".study.md")?;
    }
    Ok(())
}

/// Read validated Study sections in memory without resolving their source paths.
pub fn source_sections(input: &str) -> Result<Vec<Section>> {
    Ok(source_document(input)?.1)
}

/// The native Study identity and sections, without opening cited files.
pub fn source_document(input: &str) -> Result<(String, Vec<Section>)> {
    ensure!(input.len() <= 1024 * 1024, "study exceeds 1 MiB");
    let study = parse(input)?;
    Ok((study.id, study.sections))
}

/// Validate a fenced v1 study and render a private, standalone reader.
/// Does not open any paths or URLs. Sibling links assume a colocated file.
pub fn render(input: &str) -> Result<String> {
    let study = parse(input)?;
    let data = serde_json::to_string(&study)?.replace('<', "\\u003c");
    let hash = format!("{:x}", Sha256::digest(data.as_bytes()));
    let script = [
        include_str!("assets/study-pptx.js"),
        include_str!("assets/study.js"),
    ]
    .join("\n")
    .replace("\r\n", "\n");
    let csp = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script.as_bytes()));
    let html = include_str!("assets/study.html")
        .replace("@@HASH@@", &csp)
        .replace("@@CSS@@", include_str!("assets/study.css"))
        .replace("@@JS@@", &script)
        .replace("@@ID@@", &hash)
        .replace("@@DATA@@", &data);
    Ok(html)
}
