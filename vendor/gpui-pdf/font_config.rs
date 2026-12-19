use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MINCHO: &str = "HaranoAjiMincho-Regular.otf";
pub const GOTHIC: &str = "HaranoAjiGothic-Medium.otf";
const HARANOAJI: &str = "texmf-dist/fonts/opentype/public/haranoaji";

// Match the unmodified 20250811 files in scripts/release/fetch-pdf-fonts.sh.
// Never run a program from the TeX installation or the caller's PATH.
fn verified(dir: &Path) -> bool {
    if !dir.join(MINCHO).is_file() || !dir.join(GOTHIC).is_file() {
        return false;
    }
    let Ok(output) = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(dir.join(MINCHO))
        .arg(dir.join(GOTHIC))
        .output()
    else {
        return false;
    };
    output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .eq([
                "66ef3270e68690612e8bf982acfad0e8b40212ce64661cce2bb6d3a98ac84717",
                "dfde7017fee3063b7148cce0d79b2083be4587f22cf7743f9f097424af39f5b2",
            ])
}

fn tex_roots(active: &Path, texlive: &Path) -> impl Iterator<Item = PathBuf> {
    let mut years = Vec::new();
    if let Ok(entries) = texlive.read_dir() {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.len() == 4 && name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
                years.push(entry.path());
            }
        }
    }
    years.sort_unstable();
    std::iter::once(active.to_owned()).chain(years.into_iter().rev())
}

pub fn select(
    explicit: Option<PathBuf>,
    target_os: &str,
    profile: &str,
    active: &Path,
    texlive: &Path,
) -> Result<Option<PathBuf>, String> {
    if let Some(dir) = explicit {
        let dir = std::path::absolute(dir)
            .map_err(|err| format!("invalid FUZUKUE_PDF_FONT_DIR: {err}"))?;
        // Explicit sources are chosen by the builder (packaging verifies its
        // own checksums). Reject missing or obviously invalid OpenType files.
        for name in [MINCHO, GOTHIC] {
            let path = dir.join(name);
            let mut tag = [0; 4];
            if !path.is_file()
                || std::fs::File::open(&path)
                    .and_then(|mut font| font.read_exact(&mut tag))
                    .is_err()
                || &tag != b"OTTO"
            {
                return Err(format!(
                    "FUZUKUE_PDF_FONT_DIR requires a readable OpenType font at {}",
                    path.display()
                ));
            }
        }
        return Ok(Some(dir));
    }
    if !cfg!(target_os = "macos") || target_os != "macos" || !matches!(profile, "debug" | "mac-dev") {
        return Ok(None);
    }
    for root in tex_roots(active, texlive) {
        let dir = root.join(HARANOAJI);
        if dir.is_dir() {
            if verified(&dir) {
                return Ok(Some(dir));
            }
            // Recheck incomplete or unrecognized installations on updates.
            println!("cargo:rerun-if-changed={}", dir.display());
        }
    }
    println!("cargo:warning=No verified Harano Aji PDF fonts found. Set FUZUKUE_PDF_FONT_DIR to supply them explicitly.");
    Ok(None)
}
