use std::collections::btree_map::{BTreeMap, Entry};
use std::fmt;

use anyhow::{ensure, Result};

use super::{line, Reading};

/// The source and location for a particular row, when known.
#[derive(Debug)]
pub struct Citation<'a> {
    source: &'a str,
    locator: &'a str,
}

impl<'a> Citation<'a> {
    pub fn new(source: &'a str, locator: &'a str) -> Result<Self> {
        line(source)?;
        line(locator)?;
        Ok(Self { source, locator })
    }
}

impl fmt::Display for Citation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "［{}／{}］", self.source, self.locator)
    }
}

/// Raw comparable values. Display formatting has no effect on equality.
#[derive(Debug, PartialEq, Eq)]
pub enum ComparisonValue<'a> {
    Text(&'a str),
    Integer(i32),
    Integers(&'a [i32]),
}

impl fmt::Display for ComparisonValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Integer(n) => write!(f, "{n}"),
            Self::Integers(values) => {
                for (i, value) in values.iter().enumerate() {
                    if i > 0 {
                        f.write_str("、")?;
                    }
                    write!(f, "{value}")?;
                }
                Ok(())
            }
        }
    }
}

pub struct ComparisonRow<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub reading: Reading<ComparisonValue<'a>>,
    citation: Option<Citation<'a>>,
}

impl<'a> ComparisonRow<'a> {
    pub fn new(key: &'a str, label: &'a str, reading: Reading<ComparisonValue<'a>>) -> Self {
        Self {
            key,
            label,
            reading,
            citation: None,
        }
    }

    /// Attach the provenance for this row only. A citation does not change its status.
    pub fn with_citation(mut self, citation: Citation<'a>) -> Self {
        self.citation = Some(citation);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Same,
    Different,
    Held,
}

impl Relation {
    pub fn between<T: PartialEq>(left: &Reading<T>, right: &Reading<T>) -> Self {
        match (left, right) {
            (Reading::Observed { value: a }, Reading::Observed { value: b }) if a == b => {
                Self::Same
            }
            (Reading::NotApplicable, Reading::NotApplicable) => Self::Same,
            _ if left.comparable() && right.comparable() => Self::Different,
            _ => Self::Held,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Same => "共通",
            Self::Different => "差あり",
            Self::Held => "比較保留",
        }
    }
}

/// Ordered rows from one side of a comparison. Keys must be unique on each side.
pub struct ComparisonRows<'a> {
    rows: Vec<ComparisonRow<'a>>,
    by_key: BTreeMap<&'a str, usize>,
}

impl<'a> ComparisonRows<'a> {
    pub fn new(rows: Vec<ComparisonRow<'a>>) -> Result<Self> {
        let mut by_key = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            ensure!(!row.key.trim().is_empty(), "empty comparison row key");
            match by_key.entry(row.key) {
                Entry::Vacant(entry) => {
                    entry.insert(index);
                }
                Entry::Occupied(_) => anyhow::bail!("duplicate comparison row key"),
            }
        }
        Ok(Self { rows, by_key })
    }

    pub fn iter(&self) -> impl Iterator<Item = &ComparisonRow<'a>> {
        self.rows.iter()
    }

    pub fn get(&self, key: &str) -> Option<&ComparisonRow<'a>> {
        self.by_key.get(key).map(|&index| &self.rows[index])
    }

    /// Match by exact key, preserving left order followed by right-only rows in right order.
    pub fn compare<'rows>(
        &'rows self,
        right: &'rows Self,
    ) -> impl Iterator<Item = RowMatch<'rows, 'a>> {
        self.rows
            .iter()
            .map(|row| RowMatch {
                left: Some(row),
                right: right.get(row.key),
            })
            .chain(
                right
                    .rows
                    .iter()
                    .filter(|row| !self.by_key.contains_key(row.key))
                    .map(|row| RowMatch {
                        left: None,
                        right: Some(row),
                    }),
            )
    }
}

pub struct RowMatch<'rows, 'a> {
    left: Option<&'rows ComparisonRow<'a>>,
    right: Option<&'rows ComparisonRow<'a>>,
}

impl<'rows, 'a> RowMatch<'rows, 'a> {
    pub fn sides(&self) -> [Option<&'rows ComparisonRow<'a>>; 2] {
        [self.left, self.right]
    }

    pub fn key(&self) -> &'a str {
        self.left.or(self.right).unwrap().key
    }

    pub fn label(&self) -> &'a str {
        self.left.or(self.right).unwrap().label
    }

    pub fn relation(&self) -> Relation {
        match (self.left, self.right) {
            (Some(left), Some(right)) => Relation::between(&left.reading, &right.reading),
            _ => Relation::Held,
        }
    }

    /// Get both rows when their comparable values differ.
    pub fn difference(&self) -> Option<(&'rows ComparisonRow<'a>, &'rows ComparisonRow<'a>)> {
        let (left, right) = (self.left?, self.right?);
        (Relation::between(&left.reading, &right.reading) == Relation::Different)
            .then_some((left, right))
    }

    /// Write plain text with each side's own optional citation. Use
    /// [super::markdown] before embedding it in a Markdown document.
    pub fn write_values(
        &self,
        out: &mut impl fmt::Write,
        labels: [&str; 2],
        display: impl Fn(&ComparisonRow<'a>) -> String,
    ) -> fmt::Result {
        for (i, (label, row)) in labels.into_iter().zip(self.sides()).enumerate() {
            if i > 0 {
                out.write_str(" ／ ")?;
            }
            write!(out, "{label} ")?;
            if let Some(row) = row {
                out.write_str(&display(row))?;
                if let Some(citation) = &row.citation {
                    write!(out, " {citation}")?;
                }
            } else {
                out.write_str("未登録")?;
            }
        }
        Ok(())
    }
}
