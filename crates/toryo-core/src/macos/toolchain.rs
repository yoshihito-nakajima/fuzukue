//! The Mac Dev launcher opts in to the installed toolchain that matches
//! the trusted server build. Never consult the job tree, PATH or rustup.
use crate::git::FileStamp;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Default)]
pub(super) enum Cargo {
    #[default]
    System,
    Missing,
    Pinned {
        bin: PathBuf,
        stamps: [FileStamp; 3],
    },
}

fn toolchain(home: &Path) -> Option<PathBuf> {
    let pin: toml::Table = include_str!("../../../../rust-toolchain.toml")
        .parse()
        .ok()?;
    let channel = pin.get("toolchain")?.get("channel")?.as_str()?;
    if channel.split('.').count() != 3 || !channel.split('.').all(|s| s.parse::<u32>().is_ok()) {
        return None;
    }
    let host = std::env::consts::ARCH;
    Some(
        home.join(".rustup/toolchains")
            .join(format!("{channel}-{host}-apple-darwin/bin")),
    )
}

fn stamps(bin: &Path) -> Option<[FileStamp; 3]> {
    if !bin.is_absolute() || bin.to_str().is_none() || bin.canonicalize().ok()? != bin {
        return None;
    }
    // Accept only this user's installation, with no group/world writes.
    // These paths are fixed and outside the test's writable roots.
    let uid = unsafe { libc::geteuid() };
    let trusted = |meta: &fs::Metadata| meta.uid() == uid && meta.mode() & 0o022 == 0;
    for dir in bin.ancestors().take(4) {
        let meta = dir.symlink_metadata().ok()?;
        if !meta.is_dir() || !trusted(&meta) {
            return None;
        }
    }
    let stamp = |name| {
        let tool = bin.join(name);
        let meta = tool.symlink_metadata().ok()?;
        if !meta.is_file() || !trusted(&meta) || meta.mode() & 0o100 == 0 {
            return None;
        }
        Some(FileStamp::of(meta))
    };
    Some([stamp("cargo")?, stamp("rustc")?, stamp("rustdoc")?])
}

impl Cargo {
    pub(super) fn configured() -> Self {
        if std::env::var_os("TORYO_DEV_PINNED_CARGO").as_deref() != Some("1".as_ref()) {
            return Self::System;
        }
        std::env::home_dir()
            .and_then(|home| toolchain(&home))
            .map(Self::pin)
            .unwrap_or(Self::Missing)
    }

    fn pin(bin: PathBuf) -> Self {
        match stamps(&bin) {
            Some(stamps) => Self::Pinned { bin, stamps },
            None => Self::Missing,
        }
    }

    // Called before queueing (including success receipt reuse) and at start.
    // A changed or missing pin must never silently select another compiler.
    pub(super) fn resolve(&self, program: &str) -> Result<Option<&Path>, &'static str> {
        match self {
            Self::System => Ok(None),
            _ if program != "cargo" => Ok(None),
            Self::Pinned {
                bin,
                stamps: pinned,
            } if stamps(bin).as_ref() == Some(pinned) => Ok(Some(bin)),
            _ => Err(
                "The pinned Mac Dev Rust toolchain is missing, untrusted or changed. Check cargo, rustc and rustdoc, then restart Dev before retrying.\n",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn cargo_reuse_only_exact_configured_cargo_uses_the_unchanged_pin() {
        use crate::{MacosSeatbeltRunner, Runner};

        let root = tempfile::tempdir().unwrap();
        let bin = toolchain(&root.path().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(&bin).unwrap();
        for name in ["cargo", "rustc", "rustdoc"] {
            let tool = bin.join(name);
            fs::write(&tool, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let pinned = Cargo::pin(bin.clone());
        assert_eq!(pinned.resolve("cargo").unwrap(), Some(bin.as_path()));
        for name in ["rustc", "./cargo", "/tmp/cargo", "sh"] {
            assert_eq!(pinned.resolve(name).unwrap(), None);
        }
        assert_eq!(Cargo::System.resolve("cargo").unwrap(), None);
        let runner = MacosSeatbeltRunner {
            cargo: Cargo::pin(bin.clone()),
            unavailable: None,
        };
        assert_eq!(runner.configured_cargo_bin(), Some(bin.as_path()));
        fs::rename(bin.join("rustc"), bin.join("old")).unwrap();
        assert!(runner.configured_cargo_bin().is_none());
        assert!(pinned.resolve("cargo").is_err());
        symlink(bin.join("old"), bin.join("rustc")).unwrap();
        assert!(Cargo::pin(bin.clone()).resolve("cargo").is_err());
        fs::remove_file(bin.join("rustc")).unwrap();
        fs::copy(bin.join("old"), bin.join("rustc")).unwrap();
        assert!(runner.configured_cargo_bin().is_none());
        assert!(pinned.resolve("cargo").is_err());
        fs::set_permissions(bin.join("cargo"), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(Cargo::pin(bin).resolve("cargo").is_err());
    }

    #[test]
    fn pinned_cargo_runs_offline_under_seatbelt() {
        use crate::{
            Command, MacosSeatbeltRunner, Mode, Placement, RunContext, RunOutcome, Runner, Source,
            Time, Version,
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let work = root.join("work");
        let output = root.join("output");
        let manifest = work.join("crates/fuzukue");
        fs::create_dir_all(manifest.join("src")).unwrap();
        fs::create_dir(&output).unwrap();
        fs::write(
            manifest.join("Cargo.toml"),
            "[package]\nname = 'mac-cargo-check'\nversion = '0.1.0'\nedition = '2021'\n",
        )
        .unwrap();
        fs::write(
            manifest.join("Cargo.lock"),
            "version = 4\n[[package]]\nname = 'mac-cargo-check'\nversion = '0.1.0'\n",
        )
        .unwrap();
        fs::write(
            manifest.join("src/lib.rs"),
            "#[test] fn works() { assert_eq!(1+1, 2); }",
        )
        .unwrap();
        // Do not consult a workspace override, even on machines running
        // the real pinned toolchain with TORYO_DEV_PINNED_CARGO=1.
        fs::write(
            work.join("rust-toolchain.toml"),
            "[toolchain]\nchannel='never-install'\n",
        )
        .unwrap();
        let mut runner = MacosSeatbeltRunner::default();
        if matches!(runner.cargo, Cargo::System) {
            let bin = toolchain(&root).unwrap();
            fs::create_dir_all(&bin).unwrap();
            for name in ["cargo", "rustc", "rustdoc"] {
                let path = bin.join(name);
                fs::write(
                    &path,
                    r#"#!/bin/sh
set -eu
test "$PATH" = /usr/bin:/bin:/usr/sbin:/sbin
test "$RUSTC" = "${0%/*}/rustc"
test "$RUSTDOC" = "${0%/*}/rustdoc"
test "$1" = test
test -e "$3"
test -d "$HOME"
test -z "${TORYO_DEV_PINNED_CARGO:-}"
"#,
                )
                .unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            runner.cargo = Cargo::pin(bin);
        }
        assert_eq!(runner.configured_test_start_error("cargo"), None);
        let stderr = root.join("stderr");
        let outcome = runner.run_configured_test(
            RunContext {
                job: &"fixture".into(),
                input: &Version {
                    id: "snapshot".into(),
                    ws: "workspace".into(),
                    source: Source::Registered,
                    document_limits: None,
                    base_commit: None,
                    excluded_inputs: Vec::new(),
                    expires_at: Time(0),
                },
                command: &Command {
                    argv: [
                        "cargo",
                        "test",
                        "--manifest-path",
                        "crates/fuzukue/Cargo.toml",
                        "--locked",
                        "--offline",
                    ]
                    .map(String::from)
                    .to_vec(),
                    cwd: ".".into(),
                    timeout: 30_000,
                    mode: Mode::Writable,
                    placement: Placement::SharedBuild,
                },
                skills: &Default::default(),
                mcp: &Default::default(),
                allow_network: false,
                allow_local_connections: false,
                working_tree: &work,
                cwd: &work,
                scratch: &root.join("scratch"),
                interruption: None,
                stdout: &root.join("stdout"),
                stderr: &stderr,
                stop: &Default::default(),
            },
            &output,
            &root.join("cache/target"),
        );
        assert_eq!(
            outcome,
            RunOutcome::Exit(0),
            "{:?}",
            fs::read_to_string(stderr)
        );
    }
}
