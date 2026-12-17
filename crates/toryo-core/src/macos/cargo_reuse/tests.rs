use super::*;
use crate::{BuildReport, IsolationCapabilities, StopToken, TestSpec, ToryoCore};
use std::io::Write;
use std::sync::Arc;

// Nested sandbox-exec cannot install a second Seatbelt profile. Keep the
// actual admission, copies, lease, offline config and target selection, and
// launch only this synthetic, local project under the enclosing test runner.
#[derive(Default)]
struct LocalCargo {
    native: Option<crate::MacosSeatbeltRunner>,
}

impl Runner for LocalCargo {
    fn name(&self) -> &'static str {
        "synthetic-cargo"
    }

    fn isolation(&self) -> IsolationCapabilities {
        IsolationCapabilities {
            filesystem_isolation: true,
            read_only_enforcement: true,
            credential_isolation: true,
            network_isolation: true,
            process_tree_isolation: true,
            ..Default::default()
        }
    }

    fn run(&self, _: RunContext<'_>) -> RunOutcome {
        panic!("expected the configured test path")
    }

    fn configured_cargo_bin(&self) -> Option<&Path> {
        if let Some(runner) = &self.native {
            return runner.configured_cargo_bin();
        }
        Path::new(env!("CARGO")).parent()
    }

    fn run_configured_test(&self, ctx: RunContext<'_>, output: &Path, target: &Path) -> RunOutcome {
        assert!(crate::build_cache::clear(target).is_err(), "missing lease");
        assert!(!ctx.allow_network && !ctx.allow_local_connections);
        if ctx.working_tree.join("unknown").exists() {
            return RunOutcome::Unknown { started: true };
        }
        if let Some(runner) = &self.native {
            return runner.run_configured_test(ctx, output, target);
        }
        fs::create_dir(ctx.scratch).unwrap();
        let env = crate::macos::build_environment(
            ctx.working_tree,
            ctx.cwd,
            ctx.scratch,
            Some(output),
            target.parent(),
            &ctx.command.argv,
        )
        .unwrap();
        let bin = self.configured_cargo_bin().unwrap();
        let status = std::process::Command::new(bin.join("cargo"))
            .args(&ctx.command.argv[1..])
            .current_dir(ctx.cwd)
            .env_clear()
            .env("HOME", ctx.scratch)
            .env("TMPDIR", ctx.scratch)
            .env("PATH", crate::macos::launch::SANDBOX_PATH)
            .env("RUSTC", bin.join("rustc"))
            .env("RUSTDOC", bin.join("rustdoc"))
            .envs(env)
            .stdout(File::create_new(ctx.stdout).unwrap())
            .stderr(File::create_new(ctx.stderr).unwrap())
            .status()
            .unwrap();
        if ctx.working_tree.join("replace-deps").exists() {
            let deps = output.join("target/debug/deps");
            fs::rename(&deps, output.join("outside")).unwrap();
            std::os::unix::fs::symlink(output.join("outside"), deps).unwrap();
        }
        RunOutcome::Exit(status.code().unwrap())
    }
}

const PACKAGE: &str = "version = '1.0.0'\nedition = '2021'\n";
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";
const LIBS: [&str; 4] = ["leaf-a", "leaf-b", "leaf-c", "leaf-d"];

pub(crate) struct Fixture {
    pub(crate) core: ToryoCore,
    pub(crate) entry: crate::store::JobEntry,
    pub(crate) test: TestSpec,
    work: PathBuf,
    cache: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        Self::with_runner(LocalCargo::default(), 16 * 1024 * 1024)
    }

    fn with_runner(runner: LocalCargo, estimate: u64) -> Self {
        // The outer configured run sets TMPDIR to its HOME. Nesting the
        // fixture there would put its .cargo/config.toml above our cwd.
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("management")).unwrap();
        fs::write(
            root.join("management/build-copies.toml"),
            format!("estimated_output_bytes = {estimate}\n"),
        )
        .unwrap();
        let (core, entry, mut test, cache) =
            crate::shared_build::timeout_tests::setup_with_runner(&root, Arc::new(runner));
        test.argv = [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "--manifest-path",
            "app/Cargo.toml",
            "--lib",
            "--message-format=json",
        ]
        .map(String::from)
        .to_vec();
        test.timeout = 30_000;
        let work = core.inner.store.job(&entry).join("work");
        fs::create_dir_all(work.join("app/src")).unwrap();
        fs::create_dir_all(work.join("local/src")).unwrap();
        fs::write(
            work.join("local/Cargo.toml"),
            format!("[package]\nname='local'\n{PACKAGE}"),
        )
        .unwrap();
        fs::write(work.join("local/src/lib.rs"), "pub const VALUE: u32 = 1;").unwrap();
        let mut manifest = format!(
            "[workspace]\n[package]\nname='app'\n{PACKAGE}\n\
             [dependencies]\nlocal={{path='../local'}}\n"
        );
        let deps = LIBS.join("', '");
        let mut lock = format!(
            "version=4\n[[package]]\nname='app'\nversion='1.0.0'\n\
             dependencies=['local', '{deps}']\n\
             [[package]]\nname='local'\nversion='1.0.0'\n"
        );
        for name in LIBS {
            manifest.push_str(&format!("{name}='1'\n"));
            lock.push_str(&format!(
                "[[package]]\nname='{name}'\nversion='1.0.0'\nsource='{REGISTRY}'\n"
            ));
        }
        fs::write(work.join("app/Cargo.toml"), manifest).unwrap();
        let fixture = Self {
            core,
            entry,
            test,
            work,
            cache,
            _temp: temp,
        };
        fixture.install(&lock);
        fixture.source(1);
        fixture
    }

    fn source(&self, expected: u32) {
        fs::write(self.work.join("app/src/lib.rs"), format!(
            "#[test] fn current() {{ assert_eq!(local::VALUE, {expected}); assert_eq!(leaf_a::value(), 42); }}"
        )).unwrap();
    }

    fn install(&self, lock: &str) {
        fs::write(self.work.join("app/Cargo.lock"), lock).unwrap();
        let vendor = self
            .cache
            .join("offline-cargo")
            .join(format!("{:x}", Sha256::digest(lock)))
            .join("vendor");
        for name in LIBS {
            let dir = vendor.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\n{PACKAGE}"),
            )
            .unwrap();
            fs::write(dir.join("src/lib.rs"), "pub fn value() -> u32 {42}").unwrap();
            fs::write(
                dir.join(".cargo-checksum.json"),
                r#"{"files":{},"package":null}"#,
            )
            .unwrap();
        }
    }

    fn run(&self, session: Option<&mut Session>) -> BuildReport {
        self.run_as(&self.entry, session)
    }

    fn run_as(&self, entry: &crate::store::JobEntry, session: Option<&mut Session>) -> BuildReport {
        let (report, _) = self
            .core
            .inner
            .test_tree(
                entry,
                &self.work,
                &self.work.with_file_name("logs"),
                &self.test,
                &StopToken::default(),
                false,
                session,
            )
            .unwrap();
        report
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.core.shutdown().unwrap();
    }
}

pub(crate) fn check(report: &BuildReport, fresh: usize, passed: bool) {
    assert_eq!(report.passed, passed, "{}", report.stderr);
    let units: Vec<_> = report
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .collect();
    assert_eq!(units.len(), LIBS.len() + 2, "{}", report.stderr);
    for unit in &units {
        let name = unit["target"]["name"].as_str().unwrap();
        assert_eq!(
            unit["fresh"],
            fresh > 0 && name.starts_with("leaf_"),
            "{name}: {}",
            report.stderr
        );
    }
    assert!(
        report
            .stdout
            .contains(if passed { "1 passed" } else { "1 failed" }),
        "{}",
        report.stderr
    );
}

#[test]
fn repeated_worker_runs_compile_only_local_code_and_candidate_is_cold() {
    let fixture = Fixture::new();
    // Give rustc work beyond startup on this small local fixture.
    let bundle = fs::read_dir(fixture.cache.join("offline-cargo"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut source = String::from("pub fn value() -> u32 {42}\n");
    for index in 0..512 {
        source.push_str(&format!(
            "pub fn f{index}(x: u32) -> u32 {{ x.wrapping_mul({index}).rotate_left(7) }}\n"
        ));
    }
    for name in LIBS {
        fs::write(bundle.join("vendor").join(name).join("src/lib.rs"), &source).unwrap();
    }
    for _ in 0..3 {
        let mut session = Session::default();
        for (label, worker, fresh) in [
            ("cold", true, 0),
            ("warm", true, 4),
            ("candidate", false, 0),
        ] {
            let report = fixture.run(worker.then_some(&mut session));
            check(&report, fresh, true);
            let timing = report.timing.as_ref().unwrap();
            writeln!(
                io::stderr(),
                "cargo_reuse {label}: {} compiled, {fresh} fresh, {} ms total, {} ms copy",
                LIBS.len() + 2 - fresh,
                timing.total_ms,
                timing.source_copy_ms
            )
            .unwrap();
        }
    }
}

#[test]
fn concurrent_jobs_keep_independent_targets_and_drop_their_seeds() {
    let fixture = Fixture::new();
    let mut peer = fixture.entry.clone();
    peer.job.id = "another".into();
    let mut first = Session::default();
    let mut second = Session::default();
    check(&fixture.run(Some(&mut first)), 0, true);
    for peer_fresh in [0, 4] {
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| fixture.run(Some(&mut first)));
            let b = fixture.run_as(&peer, Some(&mut second));
            (a.join().unwrap(), b)
        });
        check(&a, 4, true);
        check(&b, peer_fresh, true);
        let executable = |report: &BuildReport| {
            report
                .stdout
                .lines()
                .find_map(|line| {
                    let v: serde_json::Value = serde_json::from_str(line).ok()?;
                    Some(PathBuf::from(v["executable"].as_str()?))
                })
                .unwrap()
        };
        assert_ne!(executable(&a), executable(&b));
    }
    let path = first.0.as_ref().unwrap().storage.dir.path().to_owned();
    let other = second.0.as_ref().unwrap().storage.dir.path();
    assert_ne!(path, other);
    drop(first);
    assert!(!path.exists() && other.is_dir());
    check(&fixture.run(Some(&mut second)), 0, true); // wrong job, same inputs
}

#[test]
fn unavailable_space_and_lost_snapshot_run_cold() {
    let small = Fixture::with_runner(LocalCargo::default(), i64::MAX as u64);
    let mut session = Session::default();
    check(&small.run(Some(&mut session)), 0, true);
    assert!(session.0.is_none());
    let fixture = Fixture::new();
    check(&fixture.run(Some(&mut session)), 0, true);
    let seed = session.0.as_ref().unwrap();
    fs::remove_dir_all(seed.storage.dir.path().join("target")).unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
    let vendor = &session.0.as_ref().unwrap().key.vendor;
    fs::write(
        vendor.join("leaf-a/src/lib.rs"),
        "pub fn value() -> u32 { 40 + 2 }",
    )
    .unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
}

#[test]
fn untrusted_links_are_never_seeds_and_unknown_completion_keeps_the_copy() {
    let fixture = Fixture::new();
    let mut session = Session::default();
    fs::write(fixture.work.join("replace-deps"), "").unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
    assert!(session.0.is_none());
    fs::remove_file(fixture.work.join("replace-deps")).unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
    assert!(session.0.is_some());
    fs::write(fixture.work.join("unknown"), "").unwrap();
    let report = fixture.run(Some(&mut session));
    assert!(!report.passed && report.outcome.contains("Unknown"));
    assert!(session.0.is_none());
    let copies = fixture._temp.path().join("management/build-copies");
    assert!(fs::read_dir(copies)
        .unwrap()
        .flatten()
        .any(|copy| copy.path().join("keep").is_file()));
}

#[test]
fn ambiguous_names_and_transitive_path_users_are_ineligible() {
    let lock = format!(
        r#"
        [[package]]
        name = "local"
        [[package]]
        name = "local"
        source = "{REGISTRY}"
        [[package]]
        name = "parent"
        dependencies = ["local 1.0.0"]
        source = "{REGISTRY}"
        [[package]]
        name = "above"
        dependencies = ["parent"]
        source = "{REGISTRY}"
        [[package]]
        name = "ok"
        source = "{REGISTRY}"
    "#
    );
    assert_eq!(
        registry_libraries(&lock).unwrap(),
        BTreeSet::from(["ok".into()])
    );
}

#[test]
#[ignore = "requires host Seatbelt and TORYO_DEV_PINNED_CARGO=1"]
fn native_seatbelt_repeats_with_private_output() {
    let native = crate::MacosSeatbeltRunner::default();
    assert!(native.configured_cargo_bin().is_some());
    assert_eq!(native.unavailable(), None);
    let fixture = Fixture::with_runner(
        LocalCargo {
            native: Some(native),
        },
        16 * 1024 * 1024,
    );
    let mut session = Session::default();
    check(&fixture.run(Some(&mut session)), 0, true);
    check(&fixture.run(Some(&mut session)), 4, true);
    check(&fixture.run(None), 0, true);
}

#[test]
fn edited_test_path_dependency_lock_manifest_and_flags() {
    let mut fixture = Fixture::new();
    let mut session = Session::default();
    check(&fixture.run(Some(&mut session)), 0, true);
    fixture.source(2);
    check(&fixture.run(Some(&mut session)), 4, false);
    assert!(session.0.is_none(), "failed test must discard the seed");
    let path = fixture.work.join("local/src/lib.rs");
    fs::write(&path, "pub const VALUE: u32 = 2;").unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
    fs::write(&path, "pub const VALUE: u32 = 3;").unwrap();
    File::open(&path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    fixture.source(3);
    check(&fixture.run(Some(&mut session)), 4, true);
    let lock = fs::read_to_string(fixture.work.join("app/Cargo.lock")).unwrap();
    fixture.install(&format!("# changed\n{lock}"));
    check(&fixture.run(Some(&mut session)), 0, true);
    let manifest = fixture.work.join("local/Cargo.toml");
    fs::OpenOptions::new()
        .append(true)
        .open(manifest)
        .unwrap()
        .write_all(b"# changed\n")
        .unwrap();
    check(&fixture.run(Some(&mut session)), 0, true);
    fixture.test.argv.push("--no-default-features".into());
    check(&fixture.run(Some(&mut session)), 0, true);
}
