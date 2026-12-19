//! Field-independent reading states, cited annotations, and comparison rows.

mod comparison;
mod panel;

pub use comparison::{
    Citation, ComparisonRow, ComparisonRows, ComparisonValue, Relation, RowMatch,
};
pub use panel::{AnnotationKind, CitedText, Panel, PanelField};

use std::net::Ipv4Addr;
use std::sync::LazyLock;

use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// A reading and its status in the source. Only an observed reading has a value.
#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", from = "ReadingInput<T>")]
pub enum Reading<T> {
    Observed { value: T },
    Unreported,
    NotChecked,
    NotApplicable,
}

// Serde's internally tagged unit variants can ignore fields. Empty struct
// variants reject them while keeping the v1 object representation.
#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum ReadingInput<T> {
    Observed { value: T },
    Unreported {},
    NotChecked {},
    NotApplicable {},
}

impl<T> From<ReadingInput<T>> for Reading<T> {
    fn from(input: ReadingInput<T>) -> Self {
        match input {
            ReadingInput::Observed { value } => Self::Observed { value },
            ReadingInput::Unreported {} => Self::Unreported,
            ReadingInput::NotChecked {} => Self::NotChecked,
            ReadingInput::NotApplicable {} => Self::NotApplicable,
        }
    }
}

/// Why a reading is still missing. A confirmed lack of applicability is comparable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingStatus {
    Unreported,
    NotChecked,
}

impl<T> Default for Reading<T> {
    fn default() -> Self {
        Self::NotChecked
    }
}

impl<T> Reading<T> {
    pub fn observed(&self) -> Option<&T> {
        match self {
            Self::Observed { value } => Some(value),
            _ => None,
        }
    }

    pub fn missing(&self) -> Option<MissingStatus> {
        match self {
            Self::Unreported => Some(MissingStatus::Unreported),
            Self::NotChecked => Some(MissingStatus::NotChecked),
            Self::Observed { .. } | Self::NotApplicable => None,
        }
    }

    pub fn comparable(&self) -> bool {
        self.missing().is_none()
    }

    /// Borrow or convert the observed value while preserving the reading state.
    pub fn map<'a, U>(&'a self, convert: impl FnOnce(&'a T) -> U) -> Reading<U> {
        match self {
            Self::Observed { value } => Reading::Observed {
                value: convert(value),
            },
            Self::Unreported => Reading::Unreported,
            Self::NotChecked => Reading::NotChecked,
            Self::NotApplicable => Reading::NotApplicable,
        }
    }

    /// Display using the Literature reading labels.
    pub fn show(&self, format: impl FnOnce(&T) -> String) -> String {
        match self {
            Self::Observed { value } => format!("確認済み：{}", format(value)),
            _ => self.show_value(format),
        }
    }

    /// Display the observed value without its status prefix, or the status itself.
    pub fn show_value(&self, format: impl FnOnce(&T) -> String) -> String {
        match self {
            Self::Observed { value } => format(value),
            Self::Unreported => "記載なし".into(),
            Self::NotChecked => "未確認".into(),
            Self::NotApplicable => "該当なし".into(),
        }
    }
}

/// Permission to reproduce source passages or private lecture notes.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rights {
    Permitted,
    Restricted,
    Unverified,
}

impl Rights {
    pub fn may_reproduce(self, verified: bool) -> bool {
        verified && self == Self::Permitted
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Permitted => "原文・訳文の収録可",
            Self::Restricted => "原文・訳文の収録制限あり",
            Self::Unverified => "原文・訳文の収録権限未確認",
        }
    }
}

/// References within a source. A panel is meaningful only within its figure.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub figure: Option<String>,
    pub panel: Option<String>,
    pub methods: Option<String>,
    pub results: Option<String>,
    pub other: Option<String>,
}

impl Location {
    pub fn display(&self) -> String {
        let mut refs = Vec::new();
        if let Some(figure) = present(&self.figure) {
            refs.push(match present(&self.panel) {
                Some(panel) => format!("Figure {figure}（パネル {panel}）"),
                None => format!("Figure {figure}"),
            });
        }
        for (label, field) in [
            ("Methods", &self.methods),
            ("Results", &self.results),
            ("参照箇所", &self.other),
        ] {
            if let Some(text) = present(field) {
                refs.push(format!("{label} {text}"));
            }
        }
        refs.join("／")
    }

    /// Whether the location identifies a figure or a Methods passage.
    pub fn traceable(&self) -> bool {
        present(&self.figure).is_some() || present(&self.methods).is_some()
    }

    pub fn validate(&self) -> Result<()> {
        optional_lines([
            &self.figure,
            &self.panel,
            &self.methods,
            &self.results,
            &self.other,
        ])?;
        ensure!(
            present(&self.panel).is_none() || present(&self.figure).is_some(),
            "panel requires figure"
        );
        ensure!(
            [&self.figure, &self.methods, &self.results, &self.other]
                .into_iter()
                .any(|value| present(value).is_some()),
            "evidence requires a location"
        );
        Ok(())
    }
}

pub(super) fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|s| !s.trim().is_empty())
}

/// Validate nonempty plain text. Use [markdown] when writing it into Markdown.
pub fn text(value: &str) -> Result<()> {
    static HTML: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<(?:/?[a-z][a-z0-9:-]*(?:\s[^>]*)?/?|![^>]*)>").unwrap());
    ensure!(
        !value.trim().is_empty()
            && !value.chars().any(|c| c != '\n' && c.is_control())
            && !HTML.is_match(value),
        "expected nonempty plain text without HTML or control characters"
    );
    Ok(())
}

/// Validate a trimmed plain-text line of at most 4096 UTF-8 bytes.
pub fn line(value: &str) -> Result<()> {
    text(value)?;
    ensure!(
        value.len() <= 4096 && value.trim() == value && !value.contains('\n'),
        "expected a trimmed single line within 4096 UTF-8 bytes"
    );
    Ok(())
}

pub(super) fn optional_lines<const N: usize>(fields: [&Option<String>; N]) -> Result<()> {
    for field in fields.into_iter().filter_map(present) {
        line(field)?;
    }
    Ok(())
}

/// Validate an HTTP(S) URL without credentials. This performs no network access.
pub fn url(value: &str) -> Result<()> {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^https?://([a-z0-9-]+(?:\.[a-z0-9-]+)*\.?)(?::([0-9]{1,5}))?(?:[/?#][^\s\\<>]*)?$"
    ).unwrap()
    });
    let parts = URL
        .captures(value)
        .context("expected an HTTP(S) URL without credentials")?;
    let host = parts[1].trim_end_matches('.');
    let last = host.rsplit('.').next().unwrap_or("");
    let numeric_host =
        last.bytes().all(|b| b.is_ascii_digit()) || last.to_ascii_lowercase().starts_with("0x");
    ensure!(
        (!numeric_host || host.parse::<Ipv4Addr>().is_ok())
            && host.len() <= 253
            && host
                .split('.')
                .all(|part| part.len() <= 63 && !part.starts_with('-') && !part.ends_with('-'))
            && parts
                .get(2)
                .is_none_or(|port| port.as_str().parse::<u16>().is_ok())
            && !value.chars().any(char::is_control),
        "invalid HTTP(S) host or port"
    );
    Ok(())
}

/// Escape plain text for Markdown, preserving paragraphs and hard line breaks.
pub fn markdown(text: &str) -> String {
    // Preserve literal plain text and paragraph boundaries. Single line breaks
    // use Markdown hard breaks so the conditions read as separate rows.
    text.lines()
        .map(|line| {
            let mut escaped = String::new();
            // Leading spaces in user text cannot turn surrounding metadata into a code block.
            for c in line.trim_start().chars() {
                if c.is_ascii_punctuation() {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            escaped
        })
        .collect::<Vec<_>>()
        .join("  \n")
        .replace("  \n  \n", "\n\n")
}
