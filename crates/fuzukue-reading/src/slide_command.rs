//! File and argument boundary for the in-memory slide APIs.
mod files;
mod patch;

use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use fuzukue_reading::{deck, deck::Deck, deck_export};

pub const USAGE: &str = r#"reading-companion slides import INPUT.tex [--images DIR] --out NEW.slides.json
reading-companion slides import INPUT.study.md [--evidence SPEC.json [--images DIR]] --out NEW.slides.json
reading-companion slides enrich DECK.slides.json --study INPUT.study.md --map MAP.json [--images DIR] --out NEW.slides.json
reading-companion slides compose CONTENT.json --study INPUT.study.md --view VIEW.json --layout LAYOUT.json [--images DIR] [--base BASE.slides.json --edited EDIT.slides.json] --out NEW.slides.json
reading-companion slides check CONTENT.json --study INPUT.study.md --view VIEW.json --layout LAYOUT.json [--images DIR] [--base BASE.slides.json [--edited EDIT.slides.json]]
reading-companion slides edit DECK.slides.json --patch PATCH.json --out NEW.slides.json
reading-companion slides validate DECK.slides.json
reading-companion slides export DECK.slides.json --out NEW.pdf|NEW.pptx|NEW.tex

--evidence selects one section by ID, e.g. {"version":1,"section":"pier","purpose":"潮位を比べる"}.
enrich adds private references, e.g. {"version":1,"items":[{"slide":"s1","item":"i1","sections":["pier","peak"]}]}.
Private files only. No overwrite, network access or TeX execution.
Only --images enables local PNG/JPEG reads beneath DIR. TeX writes sibling images.
Patch v1 example (absolute points, top left, one edit per slide/item pair):
{"version":1,"edits":[{"slide":"s1","item":"i1","x":40,"y":80,"w":300,"h":200},{"slide":"s1","item":"i2","text":"説明"}]}
See docs/slides-cli.md for crop, group, rotate and format limits."#;

pub fn run<'a>(
    command: &str,
    input: &Path,
    option: impl Fn(&str) -> Option<&'a Path>,
) -> Result<bool> {
    let (out, patch, images, evidence) = (
        option("out"),
        option("patch"),
        option("images"),
        option("evidence"),
    );
    let (study, map) = (option("study"), option("map"));
    if matches!(command, "compose" | "check") {
        ensure!(
            patch.is_none() && evidence.is_none() && map.is_none(),
            "compose/check take no --patch, --evidence or --map"
        );
        return compose(command, input, option);
    }
    for key in ["view", "layout", "base", "edited"] {
        ensure!(option(key).is_none(), "--{key} requires compose or check");
    }
    ensure!(
        command == "enrich" || (study.is_none() && map.is_none()),
        "--study and --map require enrich"
    );
    ensure!(
        patch.is_none() || command == "edit",
        "--patch requires edit"
    );
    ensure!(
        evidence.is_none() || (command == "import" && suffix(input, ".study.md")),
        "--evidence requires import INPUT.study.md"
    );
    ensure!(
        images.is_none()
            || evidence.is_some()
            || command == "enrich"
            || (command == "import" && suffix(input, ".tex")),
        "--images requires TeX import, --evidence or enrich"
    );
    if command == "validate" {
        ensure!(out.is_none(), "validate takes no --out");
        let deck = load(input)?;
        warnings(&deck);
        println!("valid slides v1: {} slides", deck.slides.len());
        return Ok(true);
    }
    let out = out.context("--out is required")?;
    if matches!(command, "import" | "enrich" | "edit") {
        ensure!(
            suffix(out, ".slides.json"),
            "expected --out NEW.slides.json"
        );
    }
    let deck = match command {
        "import" => import(input, images, evidence)?,
        "enrich" => {
            let study = study.context("--study is required")?;
            let map = map.context("--map is required")?;
            ensure!(suffix(study, ".study.md"), "expected INPUT.study.md");
            ensure!(suffix(map, ".json"), "expected MAP.json");
            deck::enrich(
                load(input)?,
                &files::text(study, 1024 * 1024)?,
                &files::text(map, deck::MAX_EVIDENCE_SPEC)?,
                |name| {
                    files::figure(
                        images.context("a local figure requires --images DIR")?,
                        name,
                    )
                },
            )?
        }
        "edit" => {
            let path = patch.context("--patch is required")?;
            ensure!(suffix(path, ".json"), "expected PATCH.json");
            patch::apply(load(input)?, &files::text(path, 1024 * 1024)?)?
        }
        "export" => load(input)?,
        _ => bail!("unknown slides command {command:?}\n{USAGE}"),
    };
    warnings(&deck);
    if command == "export" {
        export(&deck, out)?;
    } else {
        let json = deck::to_json(&deck)?;
        if evidence.is_some() {
            deck_export::validate(&json)?;
        }
        files::write(out, json.as_bytes())?;
    }
    println!("wrote private slides to {}", out.display());
    Ok(true)
}

fn compose<'a>(
    command: &str,
    input: &Path,
    option: impl Fn(&str) -> Option<&'a Path>,
) -> Result<bool> {
    use deck::harness;
    let required = |key: &str| option(key).with_context(|| format!("--{key} is required"));
    let out = if command == "compose" {
        let path = required("out")?;
        ensure!(
            suffix(path, ".slides.json"),
            "expected --out NEW.slides.json"
        );
        Some(path)
    } else {
        ensure!(option("out").is_none(), "check takes no --out");
        None
    };
    let spec = |path: &Path| {
        ensure!(suffix(path, ".json"), "expected a JSON specification");
        files::local_text(path, harness::MAX_SPEC)
    };
    let load_deck = |path: &Path| {
        ensure!(suffix(path, ".slides.json"), "expected DECK.slides.json");
        deck::parse(&files::local_text(path, deck::MAX_JSON)?)
    };
    let study = required("study")?;
    ensure!(suffix(study, ".study.md"), "expected INPUT.study.md");
    let mut deck = harness::compose(
        &spec(input)?,
        &files::local_text(study, 1024 * 1024)?,
        &spec(required("view")?)?,
        &spec(required("layout")?)?,
        |name| files::figure(required("images")?, name),
    )?;
    match (option("base"), option("edited")) {
        (None, None) => (),
        (Some(base), Some(edited)) => {
            deck = harness::refresh(deck, &load_deck(base)?, &load_deck(edited)?)?;
        }
        (Some(base), None) if out.is_none() => ensure!(
            load_deck(base)? == deck,
            "stale or edited baseline; compare with a fresh composition"
        ),
        _ => bail!("refresh requires both --base and --edited"),
    }
    if let Some(out) = out {
        files::write(out, deck::to_json(&deck)?.as_bytes())?;
        println!("wrote private slides to {}", out.display());
    } else {
        println!("valid slide composition: {} slides", deck.slides.len());
    }
    Ok(true)
}

fn export(deck: &Deck, out: &Path) -> Result<()> {
    let writer = match out.extension().and_then(|s| s.to_str()) {
        Some("tex") => return files::bundle(out, deck::to_beamer_with_assets(deck)?),
        Some("pdf") => deck_export::pdf,
        Some("pptx") => deck_export::pptx,
        _ => bail!("expected --out NEW.pdf, NEW.pptx or NEW.tex"),
    };
    let bytes = writer(&deck::to_json(deck)?)?;
    files::write(out, &bytes)
}

fn load(input: &Path) -> Result<Deck> {
    ensure!(suffix(input, ".slides.json"), "expected DECK.slides.json");
    deck::parse(&files::text(input, deck::MAX_JSON)?)
}

fn import(input: &Path, images: Option<&Path>, evidence: Option<&Path>) -> Result<Deck> {
    if suffix(input, ".study.md") {
        let study = files::text(input, 1024 * 1024)?;
        if let Some(path) = evidence {
            ensure!(suffix(path, ".json"), "expected evidence SPEC.json");
            let spec = files::text(path, deck::MAX_EVIDENCE_SPEC)?;
            return deck::from_study_evidence(&study, &spec, |name| {
                files::figure(
                    images.context("a local figure requires --images DIR")?,
                    name,
                )
            });
        }
        return deck::from_study(&study);
    }
    ensure!(
        suffix(input, ".tex"),
        "expected INPUT.tex or INPUT.study.md"
    );
    let tex = files::text(input, 64 * 1024 * 1024)?;
    match images {
        Some(dir) => files::import_images(&tex, dir),
        None => deck::from_beamer(&tex),
    }
}

fn suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.ends_with(suffix) && name.len() > suffix.len())
}

fn warnings(deck: &Deck) {
    let (mut raw, mut missing, mut warnings) = (0, 0, 0);
    for slide in &deck.slides {
        if slide.extra.contains_key("warning") {
            warnings += 1;
        }
        for item in &slide.items {
            match item.kind.as_str() {
                "raw" => raw += 1,
                "image" if item.src.is_empty() => missing += 1,
                _ => (),
            }
        }
    }
    if raw + missing + warnings > 0 {
        eprintln!(
            "warning: unconverted items={raw}, missing images={missing}, slide warnings={warnings} (check rights and omissions in JSON)"
        );
    }
}
