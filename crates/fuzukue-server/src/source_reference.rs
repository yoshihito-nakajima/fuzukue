//! Read-only research lookup. The caller supplies a current root and exact
//! file binding independently of the reference or locator being resolved.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use fuzukue_server_protocol::source_reference::{
    valid_source_id, SourceKind, SourceLocator, SourceReference, SourceRevision,
};
use rustix::fd::OwnedFd;
use rustix::fs::OFlags;
use serde::Serialize;

use crate::confined_fs::{open_beneath, open_root};

mod adapters;
pub mod impact;
pub(crate) mod selection_context;
#[cfg(test)]
#[path = "source_reference/tests.rs"]
mod source_impact_shared_reference;

const TEXT_BYTES: usize = 4 * 1024 * 1024;
const CARD_BYTES: usize = 1024 * 1024;
const PDF_BYTES: usize = 50 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupFailure {
    Missing,
    Ambiguous,
    Stale,
    Restricted,
}

use LookupFailure::{Missing, Restricted, Stale};
type Lookup<T> = Result<T, LookupFailure>;

/// Exact authorization supplied by the host for the current operation.
/// Bind IDs from trusted project configuration or a user selection.
pub struct SourceBinding<'a> {
    pub id: &'a str,
    pub kind: SourceKind,
    pub relative_path: &'a Path,
    pub allow_excerpt: bool,
}

impl SourceBinding<'_> {
    // Shared by the local descriptor and the authenticated project-host stream.
    fn checked_limit(&self, locator: &SourceLocator, excerpt: bool) -> Lookup<usize> {
        if !valid_source_id(self.id)
            || (excerpt && (!self.allow_excerpt || !locator.names_excerpt()))
            || !locator.is_valid()
            || !self.kind.accepts(locator)
            || !valid_path(self.relative_path)
        {
            return Err(Restricted);
        }
        file_limit(self.kind, self.relative_path, locator)
    }
}

/// An authorized directory opened without following symlinks. Keep it for
/// the lifetime of one operation and reacquire authorization for a later one.
pub struct SourceScope {
    root: OwnedFd,
    id: String,
}

impl SourceScope {
    pub fn open(root: &Path, id: &str) -> Lookup<Self> {
        if root.as_os_str().is_empty() || !valid_source_id(id) {
            return Err(Restricted);
        }
        let path = std::path::absolute(root).map_err(|_| Restricted)?;
        if path.components().any(|c| c == Component::ParentDir)
            || crate::folder_grants::sensitive(&path)
            || path.components().any(
                |c| matches!(c, Component::Normal(name) if blocked_name(&name.to_string_lossy())),
            )
        {
            return Err(Restricted);
        }
        let root = open_root(&path).map_err(open_failure)?;
        Ok(Self {
            root,
            id: id.into(),
        })
    }

    /// Resolve a new coordinate. Excerpts require both a request and permission.
    pub fn resolve(
        &self,
        binding: &SourceBinding<'_>,
        locator: &SourceLocator,
        excerpt: bool,
    ) -> Lookup<SourceReference> {
        self.lookup(binding, locator, excerpt, None)
    }

    /// Compare the exact artifact revision before resolving the existing
    /// coordinate. A supplied excerpt is ignored and never copied to output.
    pub fn recheck(
        &self,
        binding: &SourceBinding<'_>,
        reference: &SourceReference,
        excerpt: bool,
    ) -> Lookup<SourceReference> {
        if reference.scope() != self.id
            || reference.source() != binding.id
            || reference.kind() != binding.kind
        {
            return Err(Restricted);
        }
        self.lookup(
            binding,
            reference.locator(),
            excerpt,
            Some(reference.revision()),
        )
    }

    fn lookup(
        &self,
        binding: &SourceBinding<'_>,
        locator: &SourceLocator,
        excerpt: bool,
        expected: Option<&SourceRevision>,
    ) -> Lookup<SourceReference> {
        let limit = binding.checked_limit(locator, excerpt)?;
        let bytes = self.read(binding.relative_path, limit)?;
        let revision = SourceRevision::from_bytes(&bytes);
        if expected.is_some_and(|expected| *expected != revision) {
            return Err(Stale);
        }
        let (locator, excerpt) =
            adapters::select(binding.kind, binding.relative_path, bytes, locator, excerpt)?;
        SourceReference::new(
            self.id.clone(),
            binding.id.into(),
            binding.kind,
            revision,
            locator,
            excerpt,
        )
        .map_err(|_| Restricted)
    }

    fn read(&self, path: &Path, limit: usize) -> Lookup<Vec<u8>> {
        self.read_bounded(path, limit, &mut (limit + 1))
    }

    fn read_bounded(&self, path: &Path, limit: usize, budget: &mut usize) -> Lookup<Vec<u8>> {
        let limit = limit.min(*budget);
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = File::from(open_beneath(&self.root, path, flags, true).map_err(open_failure)?);
        let before = file.metadata().map_err(|_| Restricted)?;
        if !ordinary(&before, limit) {
            return Err(Restricted);
        }
        let mut bytes = Vec::with_capacity(before.len() as usize);
        let read = (&file)
            .take((limit + 1).min(*budget) as u64)
            .read_to_end(&mut bytes);
        *budget -= bytes.len();
        read.map_err(|_| Restricted)?;
        let after = file.metadata().map_err(|_| Restricted)?;
        if !ordinary(&after, limit) || bytes.len() > limit {
            return Err(Restricted);
        }
        if bytes.len() as u64 != before.len()
            || before.len() != after.len()
            || (
                before.mtime(),
                before.mtime_nsec(),
                before.ctime(),
                before.ctime_nsec(),
            ) != (
                after.mtime(),
                after.mtime_nsec(),
                after.ctime(),
                after.ctime_nsec(),
            )
        {
            return Err(Stale);
        }
        Ok(bytes)
    }
}

fn ordinary(meta: &Metadata, limit: usize) -> bool {
    meta.is_file() && meta.nlink() == 1 && meta.len() <= limit as u64
}

fn open_failure(error: rustix::io::Errno) -> LookupFailure {
    match error {
        rustix::io::Errno::NOENT => Missing,
        rustix::io::Errno::STALE => Stale,
        _ => Restricted,
    }
}

fn blocked_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), ".git" | ".env" | ".fuzukue" | ".config")
        || name.starts_with(".env.")
        || name.contains("credential")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn valid_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    !text.is_empty()
        && text.len() <= 1024
        && !text.contains(['\\', ':', '%'])
        && !text.chars().any(char::is_control)
        && text.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with([' ', '.'])
                && !blocked_name(part)
        })
        && !crate::folder_grants::sensitive(path)
}

fn file_limit(kind: SourceKind, path: &Path, locator: &SourceLocator) -> Lookup<usize> {
    if kind == SourceKind::Literature
        && (matches!(locator, SourceLocator::Evidence { .. }) == has_suffix(path, ".md"))
    {
        return Err(Restricted);
    }
    binding_limit(kind, path)
}

fn binding_limit(kind: SourceKind, path: &Path) -> Lookup<usize> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    match (kind, ext) {
        (SourceKind::Pdf, "pdf") => Ok(PDF_BYTES),
        (SourceKind::Text, "txt" | "md" | "tex" | "rs" | "lean")
            if !has_suffix(path, ".study.md") =>
        {
            Ok(TEXT_BYTES)
        }
        (SourceKind::Slide, "json") if has_suffix(path, ".slides.json") => {
            Ok(fuzukue_reading::deck::MAX_JSON)
        }
        (SourceKind::Study, "md") if has_suffix(path, ".study.md") => Ok(CARD_BYTES),
        (SourceKind::Literature, "yaml" | "yml") => Ok(TEXT_BYTES),
        (SourceKind::Literature | SourceKind::Method | SourceKind::Writing | SourceKind::Book, "md") => Ok(CARD_BYTES),
        _ => Err(Restricted),
    }
}

fn default_scope(root: &Path) -> Lookup<(PathBuf, SourceRevision)> {
    let absolute = std::path::absolute(root).map_err(|_| Restricted)?;
    let root: PathBuf = absolute.components().collect();
    let id = SourceRevision::from_bytes(root.as_os_str().as_encoded_bytes());
    Ok((root, id))
}

fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(suffix))
}

pub(crate) const HELP: &str = "KIND FILE [--scope ID] [--id ID] [--excerpt] [--recheck]\n\
    KIND: literature, method, writing, book, slide, study, pdf, text\n\
    Read a JSON locator from stdin, or a v1 source reference with --recheck.";

pub(crate) struct CliOptions<'a> {
    pub root: &'a Path,
    pub path: &'a Path,
    pub kind: &'a str,
    pub scope: Option<&'a str>,
    pub id: Option<&'a str>,
    pub excerpt: bool,
    pub recheck: bool,
}

pub(crate) fn cli(
    options: CliOptions<'_>,
    input: impl Read,
    mut output: impl io::Write,
) -> anyhow::Result<()> {
    match cli_lookup(options, input) {
        Ok(reference) => serde_json::to_writer(
            &mut output,
            &serde_json::json!({
                "status": "resolved",
                "reference": reference,
            }),
        )?,
        Err(status) => {
            serde_json::to_writer(&mut output, &serde_json::json!({ "status": status }))?
        }
    }
    writeln!(output)?;
    Ok(())
}

fn parse_kind(kind: &str) -> Lookup<SourceKind> {
    Ok(match kind {
        "pdf" => SourceKind::Pdf,
        "text" => SourceKind::Text,
        "literature" => SourceKind::Literature,
        "method" => SourceKind::Method,
        "writing" => SourceKind::Writing,
        "book" => SourceKind::Book,
        "slide" => SourceKind::Slide,
        "study" => SourceKind::Study,
        _ => return Err(Restricted),
    })
}

fn cli_lookup(options: CliOptions<'_>, input: impl Read) -> Lookup<SourceReference> {
    use fuzukue_server_protocol::source_reference::MAX_SOURCE_REFERENCE_JSON_BYTES;
    let kind = parse_kind(options.kind)?;
    let mut bytes = Vec::new();
    input
        .take(MAX_SOURCE_REFERENCE_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Restricted)?;
    if bytes.len() > MAX_SOURCE_REFERENCE_JSON_BYTES || !valid_path(options.path) {
        return Err(Restricted);
    }
    let scoped_path = SourceRevision::from_bytes(options.path.as_os_str().as_encoded_bytes());
    let binding = SourceBinding {
        id: options.id.unwrap_or(scoped_path.as_str()),
        kind,
        relative_path: options.path,
        allow_excerpt: options.excerpt,
    };
    let (root, default_scope) = default_scope(options.root)?;
    let scope = SourceScope::open(&root, options.scope.unwrap_or(default_scope.as_str()))?;
    if options.recheck {
        let reference = serde_json::from_slice(&bytes).map_err(|_| Restricted)?;
        scope.recheck(&binding, &reference, options.excerpt)
    } else {
        let locator = serde_json::from_slice(&bytes).map_err(|_| Restricted)?;
        scope.resolve(&binding, &locator, options.excerpt)
    }
}
