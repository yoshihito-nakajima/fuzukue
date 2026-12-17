//! Scoped, read-only evidence traversal and revision comparison.
//! Callers must supply file grants independently of requests and saved references.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fuzukue_server_protocol::source_reference::{
    valid_source_id, SourceKind, SourceLocator, SourceReference, SourceRevision,
};
use serde::{Deserialize, Serialize};

use super::{Lookup, LookupFailure, Restricted, SourceBinding, SourceScope};
use files::File;

mod cli;
mod files;
mod native;

pub(crate) use cli::{run as cli, HELP};

const MAX_FILES: usize = 64;
const MAX_BYTES: usize = 96 * 1024 * 1024;
const MAX_EDGES: usize = 4096;
const MAX_SELECTIONS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Follow a source to known consumers.
    Forward,
    /// Follow a consumer back to known evidence.
    Reverse,
    /// Compare the seeds and their forward closure against the supplied baselines.
    Recheck,
    /// Capture just the requested current coordinates for later comparison.
    Record,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub source: String,
    pub locator: SourceLocator,
}

impl Point {
    pub fn new(source: impl Into<String>, locator: SourceLocator) -> Self {
        Self {
            source: source.into(),
            locator,
        }
    }

    fn valid(&self) -> bool {
        valid_source_id(&self.source) && self.locator.is_valid()
    }

    fn key(&self) -> String {
        serde_json::to_string(self).expect("valid source coordinates serialize")
    }
}

/// An observation of the current revision, never a release or review approval.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub reference: SourceReference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SelectionRevision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionRevision {
    pub version: u8,
    pub digest: SourceRevision,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Citation {
    Versioned(SourceReference),
    Unversioned(Point),
}

/// Caller-supplied relation from a native card, citation or reviewed mapping.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub dependent: Point,
    pub source: Citation,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub seeds: Vec<Point>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub baseline: Vec<Observation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unknown,
    Changed,
    Missing,
    Ambiguous,
    Restricted,
    Unchanged,
    Recorded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    NoBaseline,
    RevisionChanged,
    SelectionChanged,
    SelectionMatches,
    RevisionMatches,
    ReadChanged,
    Missing,
    Ambiguous,
    Restricted,
    Captured,
    Citation,
    NativeItemEvidence,
    EvidenceSelection,
    SlideItem,
    EmbeddedStudy,
    LegacyStudy,
    StudyPdf,
    UnboundStudy,
    DuplicateStudy,
    UnboundPdf,
}

impl Reason {
    fn review(self) -> &'static str {
        match self {
            Self::NoBaseline => "Record a baseline or locate the cited revision.",
            Self::RevisionChanged => "Review the cited location in the new file revision.",
            Self::SelectionChanged => "Review the changed selection and its consumers.",
            Self::SelectionMatches => "Check other inputs if the surrounding revision matters.",
            Self::RevisionMatches => "Check other inputs within the intended review scope.",
            Self::ReadChanged => "Retry after the file stops changing.",
            Self::Missing => "Check the granted file and the cited coordinate.",
            Self::Ambiguous => "Disambiguate the cited coordinate.",
            Self::Restricted => "Check the current grant and supported file format.",
            Self::Captured => "Keep the observation with the existing review input for comparison.",
            Self::Citation => "Review the cited material against its consumer.",
            Self::NativeItemEvidence => "Review the item's embedded evidence.",
            Self::EvidenceSelection => "Review the narrower citation in its evidence location.",
            Self::SlideItem => "Review the item on its slide.",
            Self::EmbeddedStudy => "Compare the embedded section with the Study manuscript.",
            Self::LegacyStudy => "Check the manuscript section cited by the imported slide.",
            Self::StudyPdf => "Review the cited page in the bound PDF.",
            Self::UnboundStudy => "Supply the authorized Study manuscript to continue.",
            Self::DuplicateStudy => "Select one authorized manuscript for the Study ID.",
            Self::UnboundPdf => "Supply the authorized PDF and a one-based page.",
        }
    }
}

impl From<LookupFailure> for (Status, Reason) {
    fn from(failure: LookupFailure) -> Self {
        match failure {
            LookupFailure::Missing => (Status::Missing, Reason::Missing),
            LookupFailure::Ambiguous => (Status::Ambiguous, Reason::Ambiguous),
            LookupFailure::Stale => (Status::Changed, Reason::ReadChanged),
            LookupFailure::Restricted => (Status::Restricted, Reason::Restricted),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub point: Point,
    pub status: Status,
    pub reason: Reason,
    pub review: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Observation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_revision: Option<SourceRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Connection {
    pub dependent: Point,
    pub source: Point,
    pub reason: Reason,
    pub review: &'static str,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded_revision: Option<SourceRevision>,
}

#[derive(Debug, Serialize)]
pub struct Gap {
    pub point: Point,
    pub status: Status,
    pub reason: Reason,
    pub review: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Unavailable {
    pub source: String,
    pub status: Status,
    pub reason: Reason,
}

#[derive(Debug, Serialize)]
pub struct Report {
    /// Counts each attempted bound file once and the bytes consumed by those reads.
    pub files_checked: usize,
    pub bytes_read: usize,
    pub points: Vec<Finding>,
    pub links: Vec<Connection>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<Unavailable>,
}

#[derive(Debug)]
struct Edge {
    dependent: Point,
    source: Point,
    reason: Reason,
    recorded_revision: Option<SourceRevision>,
}

struct Catalog<'a> {
    scope: &'a SourceScope,
    files: BTreeMap<&'a str, Lookup<File<'a>>>,
    resolved: BTreeMap<String, Lookup<Point>>,
}

impl<'a> Catalog<'a> {
    fn resolve(&mut self, point: Point) -> Point {
        let key = point.key();
        let result = self.resolved.entry(key).or_insert_with(|| {
            let file = self.files.get(point.source.as_str()).ok_or(Restricted)?;
            let file = file.as_ref().map_err(|error| *error)?;
            let locator = match file.resolve(&point.locator)? {
                // A native question is the existing question item on that slide.
                SourceLocator::Question { id } if matches!(file.data, files::Data::Deck(..)) => {
                    SourceLocator::Slide {
                        id,
                        item: Some("question".into()),
                    }
                }
                locator => locator,
            };
            Ok(Point::new(&point.source, locator))
        });
        let canonical = match result {
            Ok(at) => at.clone(),
            Err(_) => return point,
        };
        self.resolved
            .entry(canonical.key())
            .or_insert_with(|| Ok(canonical.clone()));
        canonical
    }

    fn file(&self, point: &Point) -> Lookup<&File<'a>> {
        let key = point.key();
        self.resolved
            .get(&key)
            .ok_or(Restricted)?
            .as_ref()
            .map_err(|error| *error)?;
        self.files
            .get(point.source.as_str())
            .ok_or(Restricted)?
            .as_ref()
            .map_err(|error| *error)
    }

    fn from_reference(
        &mut self,
        reference: &SourceReference,
        bindings: &[SourceBinding<'_>],
    ) -> Lookup<Point> {
        if reference.scope() != self.scope.id
            || bindings
                .iter()
                .find(|binding| binding.id == reference.source())
                .is_some_and(|binding| binding.kind != reference.kind())
        {
            return Err(Restricted);
        }
        Ok(self.resolve(Point::new(reference.source(), reference.locator().clone())))
    }

    fn finding(
        &self,
        point: Point,
        operation: Operation,
        before: Option<&Observation>,
    ) -> Lookup<Finding> {
        let (current, page, question, status, reason) = match self.file(&point) {
            Ok(file) => {
                let reference = SourceReference::new(
                    self.scope.id.clone(),
                    point.source.clone(),
                    file.binding.kind,
                    file.revision.clone(),
                    point.locator.clone(),
                    None,
                )
                .map_err(|_| Restricted)?;
                let selection = file
                    .selection_revision(&point.locator)
                    .map(|digest| SelectionRevision { version: 1, digest });
                let current = Observation {
                    reference,
                    selection,
                };
                let (page, question) = file.coordinates(&point);
                let (status, reason) = compare(operation, before, &current);
                (Some(current), page, question, status, reason)
            }
            Err(error) => {
                let (status, reason) = error.into();
                (None, None, None, status, reason)
            }
        };
        Ok(Finding {
            point,
            status,
            reason,
            review: reason.review(),
            current,
            page,
            question,
            previous_revision: before.map(|before| before.reference.revision().clone()),
        })
    }

    fn evidence_parent(&self, point: &Point) -> Option<Point> {
        let SourceLocator::Evidence { id, field, on } = &point.locator else {
            return None;
        };
        let locator = match self.file(point).ok()?.binding.kind {
            SourceKind::Study => SourceLocator::Section { id: id.clone() },
            SourceKind::Slide | SourceKind::Literature if field.is_some() || on.is_some() => {
                SourceLocator::Evidence {
                    id: id.clone(),
                    field: None,
                    on: None,
                }
            }
            _ => return None,
        };
        Some(Point::new(&point.source, locator))
    }
}

fn compare(
    operation: Operation,
    before: Option<&Observation>,
    current: &Observation,
) -> (Status, Reason) {
    let Some(before) = before else {
        return if operation == Operation::Record {
            (Status::Recorded, Reason::Captured)
        } else {
            (Status::Unknown, Reason::NoBaseline)
        };
    };
    if before.reference.revision() == current.reference.revision() {
        return (Status::Unchanged, Reason::RevisionMatches);
    }
    if let (Some(before), Some(current)) = (&before.selection, &current.selection) {
        if before.version == current.version {
            return if before.digest == current.digest {
                (Status::Unchanged, Reason::SelectionMatches)
            } else {
                (Status::Changed, Reason::SelectionChanged)
            };
        }
    }
    (Status::Changed, Reason::RevisionChanged)
}

/// Trace only the supplied scope and bindings. Results may omit unknown edges.
/// The operation never discovers files or writes an observation back to disk.
pub fn run<'a>(
    scope: &'a SourceScope,
    bindings: &'a [SourceBinding<'a>],
    operation: Operation,
    request: Request,
) -> Lookup<Report> {
    let Request {
        seeds,
        links,
        baseline,
    } = request;
    if bindings.len() > MAX_FILES
        || seeds.is_empty()
        || seeds.len() > MAX_SELECTIONS
        || links.len() > MAX_SELECTIONS
        || baseline.len() > MAX_SELECTIONS
        || (operation == Operation::Record && (!links.is_empty() || !baseline.is_empty()))
        || seeds.iter().any(|point| !point.valid())
        || links.iter().any(|link| {
            !link.dependent.valid()
                || matches!(&link.source, Citation::Unversioned(point) if !point.valid())
        })
    {
        return Err(Restricted);
    }
    let mut ids = BTreeSet::new();
    let mut paths = BTreeSet::new();
    for binding in bindings {
        if !valid_source_id(binding.id)
            || !ids.insert(binding.id)
            || !paths.insert(binding.relative_path)
        {
            return Err(Restricted);
        }
    }

    let mut remaining = MAX_BYTES;
    let mut catalog = Catalog {
        scope,
        files: BTreeMap::new(),
        resolved: BTreeMap::new(),
    };
    // Each binding is loaded once and serves all locators and saved revisions
    // in this operation. Never reopen a source named by a link.
    for binding in bindings {
        if operation != Operation::Record || seeds.iter().any(|point| point.source == binding.id) {
            catalog
                .files
                .insert(binding.id, File::load(scope, binding, &mut remaining));
        }
    }
    let mut edges = Vec::new();
    for link in links {
        let (source, recorded_revision) = match link.source {
            Citation::Unversioned(point) => (catalog.resolve(point), None),
            Citation::Versioned(reference) => (
                catalog.from_reference(&reference, bindings)?,
                Some(reference.revision().clone()),
            ),
        };
        edges.push(Edge {
            dependent: catalog.resolve(link.dependent),
            source,
            reason: Reason::Citation,
            recorded_revision,
        });
    }
    let mut gaps = if operation == Operation::Record {
        Vec::new()
    } else {
        native::connections(&catalog.files, bindings, &mut edges)?
    };
    let seeds: Vec<_> = seeds
        .into_iter()
        .map(|point| catalog.resolve(point))
        .collect();
    if operation != Operation::Record {
        // Join only known narrower citations to their native evidence containers.
        // This lets a section change reach field-level consumers without inventing
        // a citation to any other section or item.
        let parents: BTreeMap<_, _> = seeds
            .iter()
            .chain(
                edges
                    .iter()
                    .flat_map(|edge| [&edge.source, &edge.dependent]),
            )
            .filter_map(|point| {
                Some((
                    point.key(),
                    (point.clone(), catalog.evidence_parent(point)?),
                ))
            })
            .collect();
        if edges.len() + parents.len() > MAX_EDGES {
            return Err(Restricted);
        }
        edges.extend(parents.into_values().map(|(dependent, source)| Edge {
            dependent,
            source,
            reason: Reason::EvidenceSelection,
            recorded_revision: None,
        }));
    }
    let mut by_point = BTreeMap::<_, Vec<_>>::new();
    let mut dedup = BTreeSet::new();
    for mut edge in edges {
        if !edge.source.valid() || !edge.dependent.valid() {
            continue;
        }
        edge.dependent = catalog.resolve(edge.dependent);
        edge.source = catalog.resolve(edge.source);
        let dependent = edge.dependent.key();
        let source = edge.source.key();
        let revision = edge
            .recorded_revision
            .as_ref()
            .map(|revision| revision.as_str().to_owned());
        if dedup.insert((dependent.clone(), source.clone(), edge.reason, revision)) {
            let key = if operation == Operation::Reverse {
                dependent
            } else {
                source
            };
            by_point.entry(key).or_default().push(edge);
        }
    }
    let mut baselines: BTreeMap<_, Observation> = BTreeMap::new();
    for observation in baseline {
        let key = catalog
            .from_reference(&observation.reference, bindings)?
            .key();
        if let Some(existing) = baselines.get(&key) {
            if existing.reference.revision() != observation.reference.revision()
                || existing.selection != observation.selection
            {
                return Err(Restricted);
            }
        } else {
            baselines.insert(key, observation);
        }
    }

    let mut pending: VecDeque<_> = seeds.into();
    let mut visited = BTreeSet::new();
    let mut points = Vec::new();
    let mut links = Vec::new();
    while let Some(point) = pending.pop_front() {
        let key = point.key();
        if !visited.insert(key.clone()) {
            continue;
        }
        points.push(catalog.finding(point, operation, baselines.get(&key))?);
        for edge in by_point.remove(&key).into_iter().flatten() {
            let next = if operation == Operation::Reverse {
                &edge.source
            } else {
                &edge.dependent
            };
            pending.push_back(next.clone());
            let status = match (catalog.file(&edge.source), &edge.recorded_revision) {
                (Err(failure), _) => <(Status, Reason)>::from(failure).0,
                (Ok(_), None) => Status::Unknown,
                (Ok(file), Some(revision)) if &file.revision == revision => Status::Unchanged,
                (Ok(_), Some(_)) => Status::Changed,
            };
            links.push(Connection {
                dependent: edge.dependent,
                source: edge.source,
                reason: edge.reason,
                review: edge.reason.review(),
                status,
                recorded_revision: edge.recorded_revision,
            });
        }
    }
    gaps.retain(|gap| visited.contains(&gap.point.key()));
    let unavailable = catalog
        .files
        .iter()
        .filter_map(|(&source, file)| {
            let (status, reason) = (*file.as_ref().err()?).into();
            Some(Unavailable {
                source: source.into(),
                status,
                reason,
            })
        })
        .collect();
    Ok(Report {
        files_checked: catalog.files.len(),
        bytes_read: MAX_BYTES - remaining,
        points,
        links,
        gaps,
        unavailable,
    })
}

#[cfg(test)]
#[path = "impact/source_impact.rs"]
mod source_impact;
