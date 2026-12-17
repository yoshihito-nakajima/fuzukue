//! One disposable seed per worker MCP session. Never hand Cargo a previous
//! command's writable directory. Keep the target inside the new output grant.
use crate::build_copies::{BuildCopies, SeedDirectory};
use crate::git::{self, FileStamp};
use crate::{offline_cargo, JobId, RunContext, RunOutcome, Runner, WorkspaceId};
use rustix::fs::{open, openat, Dir, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub(crate) struct Session(Option<Seed>);

#[derive(Debug)]
struct Seed {
    key: Key,
    created: Instant,
    storage: SeedDirectory,
    sources: BTreeMap<PathBuf, FileStamp>,
}

#[derive(Debug, Eq, PartialEq)]
struct Key {
    job: JobId,
    workspace: WorkspaceId,
    argv: Vec<String>,
    bin: PathBuf,
    // This canonical path includes the selected lock's SHA-256.
    vendor: PathBuf,
    installation: FileStamp,
    manifests: [u8; 32],
    libraries: BTreeSet<String>,
}

impl Session {
    pub(crate) fn run(
        &mut self,
        pool: &BuildCopies,
        runner: &dyn Runner,
        context: RunContext<'_>,
        output: &Path,
        target: &Path,
    ) -> (RunOutcome, Option<Duration>) {
        let key = (context.stop.reason().is_none() && pool.seed_capacity() > 0)
            .then(|| Key::new(runner, &context, target))
            .flatten();
        if let Some(previous) = self.0.take() {
            if key.as_ref() == Some(&previous.key)
                && previous.created.elapsed() < Duration::from_millis(pool.ttl_ms())
                && previous.sources.iter().all(|(path, stamp)| {
                    source_stamp(&previous.key.vendor, path).as_ref() == Some(stamp)
                })
            {
                // Atomic and one-shot. Failure leaves the new target absent.
                let _ = fs::rename(
                    previous.storage.dir.path().join("target"),
                    output.join("target"),
                );
            }
        }
        let stop = context.stop;
        let result = runner.run_configured_test_timed(context, output, target);
        if result.0 == RunOutcome::Exit(0) && stop.reason().is_none() {
            self.0 = key
                .filter(|key| runner.configured_cargo_bin() == Some(key.bin.as_path()))
                .and_then(|key| snapshot(output, key, pool.reserve_seed()?).ok());
        }
        result
    }
}

impl Key {
    fn new(runner: &dyn Runner, context: &RunContext<'_>, target: &Path) -> Option<Self> {
        let argv = &context.command.argv;
        if context.allow_network
            || context.allow_local_connections
            || argv.first()? != "cargo"
            || argv.get(1)? != "test"
        {
            return None;
        }
        let args = argv.split(|s| s == "--").next()?;
        if !args.iter().any(|s| s == "--locked" || s == "--frozen")
            || args.iter().any(|s| {
                s.starts_with("--config")
                    || s.starts_with("--target")
                    || s.starts_with("--profile")
                    || s == "--release"
                    || s == "-r"
            })
        {
            return None;
        }
        let bin = runner.configured_cargo_bin()?.to_owned();
        let work = context.working_tree;
        let (mut lock, vendor) = offline_cargo::bundle(target.parent()?, work, argv).ok()??;
        let mut text = String::new();
        lock.read_to_string(&mut text).ok()?;
        let libraries = registry_libraries(&text)?;
        if libraries.is_empty() {
            return None;
        }
        Some(Self {
            job: context.job.clone(),
            workspace: context.input.ws.clone(),
            argv: argv.clone(),
            bin,
            installation: FileStamp::of(vendor.symlink_metadata().ok()?),
            vendor,
            manifests: manifest_digest(work).ok()?,
            libraries,
        })
    }
}

// Inspect the private copy before any job code runs. Cargo looks for config
// from cwd upward and the pinned runner supplies a fresh home on every run.
fn manifest_digest(work: &Path) -> io::Result<[u8; 32]> {
    fn visit(work: &Path, dir: &Path, hash: &mut Sha256) -> io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable_by_key(|item| item.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(work, &path, hash)?;
            } else if entry.file_name().eq_ignore_ascii_case("Cargo.toml") {
                if !kind.is_file() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let relative = path.strip_prefix(work).map_err(io::Error::other)?;
                hash.update(relative.as_os_str().len().to_le_bytes());
                hash.update(relative.as_os_str().as_encoded_bytes());
                hash.update(git::hash_file(&mut File::open(&path)?)?.1);
            }
        }
        Ok(())
    }
    for config in [".cargo/config", ".cargo/config.toml"] {
        if !matches!(git::open_regular(work, Path::new(config)), Ok(None)) {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let mut hash = Sha256::new();
    visit(work, work, &mut hash)?;
    Ok(hash.finalize().into())
}

// A path package may have the same name as a registry package at another
// version. Exclude every ambiguous name, including transitive path inputs.
fn registry_libraries(text: &str) -> Option<BTreeSet<String>> {
    #[derive(serde::Deserialize)]
    struct Lock {
        package: Vec<Package>,
    }
    #[derive(serde::Deserialize)]
    struct Package {
        name: String,
        source: Option<String>,
        #[serde(default)]
        dependencies: Vec<String>,
    }
    let lock: Lock = toml::from_str(text).ok()?;
    let mut names: BTreeSet<_> = lock.package.iter().map(|p| p.name.clone()).collect();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut exclude = Vec::new();
    for p in &lock.package {
        if p.source.as_deref() != Some("registry+https://github.com/rust-lang/crates.io-index") {
            exclude.push(p.name.as_str());
        }
        for id in &p.dependencies {
            let name = id.split(' ').next()?;
            if !names.contains(name) {
                return None;
            }
            dependents.entry(name).or_default().push(&p.name);
        }
    }
    while let Some(name) = exclude.pop() {
        if names.remove(name) {
            exclude.extend(dependents.remove(name).unwrap_or_default());
        }
    }
    Some(names)
}

fn source_stamp(vendor: &Path, relative: &Path) -> Option<FileStamp> {
    let file = git::open_regular(vendor, relative).ok()??;
    Some(FileStamp::of(file.metadata().ok()?))
}

// Accept only simple rustc dep-info entirely inside this immutable bundle.
// Never use a path supplied by the previous test as a host read root.
fn record_inputs(
    dep_info: &File,
    vendor: &Path,
    remaining: &mut usize,
) -> Option<BTreeMap<PathBuf, FileStamp>> {
    let mut sources = BTreeMap::new();
    let mut line = String::new();
    BufReader::new(dep_info.take(1024 * 1024))
        .read_line(&mut line)
        .ok()?;
    let (_, inputs) = line.strip_suffix('\n')?.split_once(": ")?;
    for path in inputs.split(' ') {
        let relative = Path::new(path).strip_prefix(vendor).ok()?;
        *remaining = remaining.checked_sub(1)?;
        if !crate::paths::relative(relative) {
            return None;
        }
        let stamp = source_stamp(vendor, relative)?;
        sources.insert(relative.to_owned(), stamp);
    }
    Some(sources)
}

// Enumerate a single pinned directory. Everything under output is untrusted,
// even after exit (an escaped descendant could still rename paths).
fn snapshot(output: &Path, key: Key, mut storage: SeedDirectory) -> io::Result<Seed> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = open(output, flags, Mode::empty())?;
    for part in ["target", "debug", ".fingerprint"] {
        dir = openat(&dir, part, flags, Mode::empty())?;
    }
    let profile = Path::new("target/debug");
    let root = storage.dir.path();
    fs::create_dir_all(root.join(profile).join("deps"))?;
    fs::create_dir(root.join(profile).join(".fingerprint"))?;
    let mut sources = BTreeMap::new();
    // Bound work on job-controlled directories and dep-info, including
    // duplicate paths and units that turn out to be unusable.
    let mut remaining = 65_536;
    for item in Dir::read_from(&dir)?.take(8192) {
        if remaining == 0 {
            break;
        }
        let item = item?;
        let Ok(unit) = item.file_name().to_str() else {
            continue;
        };
        let Some((name, hash)) = unit.rsplit_once('-') else {
            continue;
        };
        if hash.len() != 16
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || !key.libraries.contains(name)
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            continue;
        }
        let lib = name.replace('-', "_");
        let fingerprint = profile.join(".fingerprint").join(unit);
        let deps = profile.join("deps");
        let files = [
            deps.join(format!("lib{lib}-{hash}.rlib")),
            deps.join(format!("lib{lib}-{hash}.rmeta")),
            fingerprint.join(format!("lib-{lib}")),
            fingerprint.join(format!("lib-{lib}.json")),
            fingerprint.join(format!("dep-lib-{lib}")),
            fingerprint.join("invoked.timestamp"),
        ];
        // Skip build scripts, proc macros, test binaries and unknown layouts.
        let mut inputs = Vec::new();
        for relative in &files {
            let Some(file) = git::open_regular(output, relative).map_err(io::Error::other)? else {
                break;
            };
            inputs.push(file);
        }
        if inputs.len() != files.len() {
            continue;
        }
        let dep_info = deps.join(format!("{lib}-{hash}.d"));
        let Some(mut info) = git::open_regular(output, &dep_info).map_err(io::Error::other)? else {
            continue;
        };
        let stamp = FileStamp::of(info.metadata()?);
        let Some(inputs_for_unit) = record_inputs(&info, &key.vendor, &mut remaining) else {
            continue;
        };
        sources.extend(inputs_for_unit);
        fs::create_dir(root.join(fingerprint))?;
        for (file, path) in inputs.into_iter().zip(&files) {
            copy_file(&file, &root.join(path), &mut storage.budget)?;
        }
        std::io::Seek::rewind(&mut info)?;
        copy_file(&info, &root.join(dep_info), &mut storage.budget)?;
        if FileStamp::of(info.metadata()?) != stamp {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if sources.is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(Seed {
        key,
        created: Instant::now(),
        storage,
        sources,
    })
}

fn copy_file(file: &File, destination: &Path, budget: &mut u64) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.nlink() != 1 || meta.mode() & 0o111 != 0 || meta.len() > *budget {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let len = meta.len();
    *budget -= len;
    let mut out = File::create_new(destination)?;
    if io::copy(&mut file.take(len), &mut out)? != len
        || FileStamp::of(file.metadata()?) != FileStamp::of(meta.clone())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    out.set_modified(meta.modified()?)
}

#[cfg(test)]
pub(crate) mod tests;
