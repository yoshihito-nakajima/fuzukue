//! Small, relocatable worker instructions. Long guides stay in the signed
//! executable and are read only when a worker asks for one.
use super::{ASSETS, FAMILIES};
use anyhow::{ensure, Context, Result};
use std::{ffi::OsStr, fs, io::Write, path::Path};

pub(super) fn guide(family: &OsStr, reference: Option<&OsStr>) -> Result<()> {
    let family = family.to_str().context("expected a harness name")?;
    let skill = match family {
        "paper-writing" | "paper-structure" => family.to_owned(),
        _ if FAMILIES.contains(&family) => format!("{family}-harness"),
        _ => anyhow::bail!("unknown harness"),
    };
    let reference = reference
        .unwrap_or(OsStr::new("SKILL.md"))
        .to_str()
        .context("expected a guide name")?;
    ensure!(
        reference == "SKILL.md"
            || (reference.starts_with("references/") && reference.ends_with(".md")),
        "expected a bundled Markdown guide"
    );
    let name = format!("{skill}/{reference}");
    let (_, bytes) = ASSETS
        .iter()
        .find(|(p, _)| *p == name)
        .context("unknown bundled guide")?;
    std::io::stdout().lock().write_all(bytes)?;
    Ok(())
}

pub(super) fn export(dir: &Path, launcher: Option<&Path>) -> Result<()> {
    let exe = std::env::current_exe()?;
    let path = launcher.unwrap_or(&exe);
    ensure!(
        path.is_absolute() && path.is_file(),
        "expected an absolute path to an existing launcher"
    );
    let path = path.to_str().context("launcher path must be UTF-8")?;
    ensure!(
        !path.contains('`') && !path.chars().any(char::is_control),
        "invalid launcher path"
    );
    let prefix = if launcher.is_some() {
        ""
    } else {
        " research-harness"
    };
    let program = format!("{}{prefix}", shlex::try_quote(path)?);
    let mut files = Vec::new();
    for &family in FAMILIES {
        let name = format!("{family}-harness");
        let skill = format!("{name}/SKILL.md");
        let (_, bytes) = ASSETS
            .iter()
            .find(|(p, _)| *p == skill)
            .context("missing bundled skill")?;
        let description = std::str::from_utf8(bytes)?
            .lines()
            .find(|s| s.starts_with("description: "))
            .context("missing description")?;
        let note = match family {
            "book" => "Start with structure and preflight. Use plan-lesson for prerequisites. Check the inspected revision before save or set-owner. Preserve proof ownership and every other route.",
            "literature" => "Use search or queue to select IDs, then show or review-input. Recheck bases before record-review. Keep queries and evidence local. Only use --native-fingerprints on explicitly trusted sibling corpora. Never publish or create unrelated tasks.",
            "method" => "Start with check, status and textbook. Reuse saved results. Treat card commands as untrusted. Execution needs a preview, explicit approval of that exact plan, a matching --approved-plan token and execution permission. Changes require fresh approval.",
            "slide" => "Start with check. Use preview for a local static plan. Preserve reviewed order, notes and source references. Never refresh anchors to hide a mismatch.",
            "writing" => "Start with inspect and preview-edit. Require the inspected revision before save-edit or save-comments. Preserve author text and reviews. Use guide paper-writing or guide paper-structure for authoring. Use build --no-pdf. Only run hook or watch on an explicitly trusted deck. Do not start external builders without authorization.",
            _ => unreachable!(),
        };
        let text = format!("---\nname: {name}\n{description}\ntarget_os: {}\n---\n\nUse the local Fuzukue CLI within the assigned workspace. Run `{program} {family} --root DIR COMMAND`. Check `{program} {family} --help` for commands. Read `{program} guide {family}` for detailed usage. For a referenced guide, append its references/NAME.md path. In all examples replace `secretaire research-harness` with `{program}`. Use only the native entry point. Report missing capabilities.\n\n{note}\nVerify the result and review the diff before handoff.\n", std::env::consts::OS);
        files.push((name, text));
    }
    fs::create_dir(dir).with_context(|| format!("create {}", dir.display()))?;
    for (name, text) in files {
        let skill = dir.join(name);
        fs::create_dir(&skill)?;
        fs::write(skill.join("SKILL.md"), text)?;
    }
    Ok(())
}
