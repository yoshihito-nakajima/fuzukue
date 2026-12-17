use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{bail, ensure};
use serde::Serialize;

use super::super::{default_scope, parse_kind};
use super::{Lookup, Operation, Report, Restricted, SourceBinding, SourceScope, Status, MAX_FILES};

pub(crate) const HELP: &str =
    "forward|reverse|recheck|record [--scope ID] [--bind ID=KIND:FILE]... [--allow-fingerprint ID]...\n\
    Bind exact project-relative files on the command line. Read a JSON request from stdin.\n\
    See guide slide references/source-impact.md.";

const REQUEST_BYTES: usize = 256 * 1024;

pub(crate) fn run(
    root: &Path,
    args: &[&str],
    input: impl Read,
    mut output: impl Write,
) -> anyhow::Result<()> {
    let (operation, args) = args.split_first().ok_or_else(|| anyhow::anyhow!(HELP))?;
    let operation = match *operation {
        "forward" => Operation::Forward,
        "reverse" => Operation::Reverse,
        "recheck" => Operation::Recheck,
        "record" => Operation::Record,
        _ => bail!("invalid source-impact operation"),
    };
    let mut scope = None;
    let mut bindings = Vec::new();
    let mut fingerprint = BTreeSet::new();
    let mut args = args.chunks_exact(2);
    for pair in &mut args {
        let [flag, value] = pair else { unreachable!() };
        match *flag {
            "--scope" if scope.is_none() => scope = Some(*value),
            "--bind" => {
                ensure!(
                    bindings.len() < MAX_FILES,
                    "too many source-impact bindings"
                );
                let (id, kind, path) = value
                    .split_once('=')
                    .and_then(|(id, spec)| {
                        spec.split_once(':').map(|(kind, path)| (id, kind, path))
                    })
                    .ok_or_else(|| anyhow::anyhow!("expected --bind ID=KIND:FILE"))?;
                let kind = parse_kind(kind).map_err(|_| anyhow::anyhow!("invalid binding kind"))?;
                bindings.push(SourceBinding {
                    id,
                    kind,
                    relative_path: Path::new(path),
                    allow_excerpt: false,
                });
            }
            "--allow-fingerprint" if fingerprint.len() < MAX_FILES => {
                ensure!(fingerprint.insert(*value), "repeated fingerprint grant");
            }
            _ => bail!("invalid source-impact option"),
        }
    }
    ensure!(
        args.remainder().is_empty(),
        "missing source-impact option value"
    );
    for binding in &mut bindings {
        binding.allow_excerpt = fingerprint.remove(binding.id);
    }
    ensure!(
        fingerprint.is_empty(),
        "fingerprint grant requires a file binding"
    );
    #[derive(Serialize)]
    struct Output<'a> {
        status: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        report: Option<Report>,
    }
    let response = match lookup(root, scope, &bindings, operation, input) {
        Ok(report) => Output {
            status: "ok",
            report: Some(report),
        },
        Err(error) => {
            let (status, _) = <(Status, _)>::from(error);
            let status = match status {
                Status::Missing => "missing",
                Status::Changed => "changed",
                Status::Ambiguous => "ambiguous",
                _ => "restricted",
            };
            Output {
                status,
                report: None,
            }
        }
    };
    serde_json::to_writer(&mut output, &response)?;
    writeln!(output)?;
    Ok(())
}

fn lookup(
    root: &Path,
    scope: Option<&str>,
    bindings: &[SourceBinding<'_>],
    operation: Operation,
    input: impl Read,
) -> Lookup<Report> {
    let mut bytes = Vec::new();
    input
        .take(REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Restricted)?;
    if bytes.len() > REQUEST_BYTES {
        return Err(Restricted);
    }
    let request = serde_json::from_slice(&bytes).map_err(|_| Restricted)?;
    let (root, default_id) = default_scope(root)?;
    let scope = SourceScope::open(&root, scope.unwrap_or(default_id.as_str()))?;
    super::run(&scope, bindings, operation, request)
}
