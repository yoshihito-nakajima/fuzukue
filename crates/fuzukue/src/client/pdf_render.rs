use std::{fs, path::Path, sync::Arc};

// The client test target exercises the patched dependency, including its
// build policy, without adding a runtime switch to the viewer.
#[path = "../../../../vendor/gpui-pdf/font_config.rs"]
mod font_config;

const ACTIVE: &str = "/Library/TeX/Root";
const TEXLIVE: &str = "/usr/local/texlive";
const FONTS: &str = "texmf-dist/fonts/opentype/public/haranoaji";

#[test]
fn pdf_font_directory_policy() {
    use font_config::{select, GOTHIC, MINCHO};
    let tmp = tempfile::tempdir().unwrap();
    let active = tmp.path().join("Root");
    let releases = tmp.path().join("texlive");
    let dir = active.join(FONTS);
    let choose = |explicit, os, profile| select(explicit, os, profile, &active, &releases);
    assert_eq!(choose(None, "macos", "debug").unwrap(), None);

    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(MINCHO), b"OTTOsynthetic").unwrap();
    assert_eq!(choose(None, "macos", "debug").unwrap(), None);
    let error = choose(Some(dir.clone()), "macos", "debug").unwrap_err();
    assert!(error.contains("FUZUKUE_PDF_FONT_DIR") && error.contains(GOTHIC));
    fs::write(dir.join(GOTHIC), b"synthetic").unwrap();
    assert!(choose(Some(dir.clone()), "macos", "release").is_err());
    fs::write(dir.join(GOTHIC), b"OTTOsynthetic").unwrap();
    assert_eq!(choose(None, "macos", "debug").unwrap(), None);
    assert_eq!(
        choose(Some(dir.clone()), "macos", "release").unwrap(),
        Some(dir)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn pdf_mactex_build_profiles() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let active = Path::new(ACTIVE);
    let choose = |explicit, os, profile, root| {
        font_config::select(explicit, os, profile, root, tmp.path())
    };
    assert_eq!(choose(None, "macos", "release", active).unwrap(), None);
    assert_eq!(choose(None, "macos", "mac-dev", active).unwrap(), choose(None, "macos", "debug", active).unwrap());
    assert_eq!(choose(None, "linux", "debug", active).unwrap(), None);
    assert!(choose(Some(tmp.path().into()), "macos", "debug", active).is_err());

    // Check the installed pair independently against the packaging pins.
    // A broken build-time verifier must not turn this into an absence test.
    let pins = include_str!("../../../../scripts/release/fetch-pdf-fonts.sh");
    let installed = [font_config::MINCHO, font_config::GOTHIC].iter().all(|name| {
        fs::read(active.join(FONTS).join(name)).is_ok_and(|bytes| {
            pins.contains(&format!("{:x}  {name}", Sha256::digest(bytes)))
        })
    });
    if installed {
        let year = tmp.path().join("2026");
        symlink(active, &year).unwrap();
        let missing = tmp.path().join("missing");
        assert_eq!(
            choose(None, "macos", "debug", &missing).unwrap(),
            Some(year.join(FONTS))
        );
        assert_eq!(
            choose(None, "macos", "debug", active).unwrap(),
            Some(active.join(FONTS))
        );
        assert_eq!(
            choose(Some(year.join(FONTS)), "macos", "debug", active).unwrap(),
            Some(year.join(FONTS))
        );
    }
}

#[test]
fn pdf_renders_japanese_slide() {
    let bytes = fuzukue_reading::deck_export::pdf(
        r#"{"version":1,"slides":[{"id":"s","items":[
            {"id":"t","kind":"text","text":"日本語","font_size":64,"x":32,"y":32,"w":300,"h":100}
        ]}]}"#,
    )
    .unwrap();
    let pdf = String::from_utf8_lossy(&bytes);
    assert!(pdf.contains("/HeiseiKakuGo-W5") && pdf.contains("/Ordering (Japan1)"));
    assert!(!pdf.contains("/FontFile"));
    let doc = gpui_pdf::parse(Arc::new(bytes.clone())).unwrap();
    assert_eq!(gpui_pdf::page_dims(&doc), [(960., 540.)]);
    let page = gpui_pdf::render_page(&doc, 0, 1.);
    let expect_fonts = option_env!("FUZUKUE_PDF_FONT_DIR").is_some()
        || (cfg!(all(target_os = "macos", debug_assertions))
            && font_config::select(None, "macos", "debug", Path::new(ACTIVE), Path::new(TEXLIVE))
                .unwrap()
                .is_some());
    if !expect_fonts {
        assert_eq!(
            page.unwrap_err(),
            "This build lacks the Japanese PDF fonts required by this page. Open the file in a system PDF viewer."
        );
        return;
    }
    let page = page.unwrap();
    let pixels = page.as_bytes(0).unwrap();
    assert_eq!(pixels.len(), 960 * 540 * 4);

    // Compare the three full-width glyphs at the same baseline. Blank pages
    // and repeated missing-glyph boxes must both fail.
    let glyphs = [32, 96, 160].map(|x| {
        let mask: Vec<_> = pixels
            .chunks_exact(960 * 4)
            .skip(32)
            .take(80)
            .flat_map(|row| row[x * 4..(x + 64) * 4].chunks_exact(4))
            .map(|pixel| pixel[0] < 128)
            .collect();
        assert!(mask.iter().filter(|&&ink| ink).count() > 100);
        mask
    });
    assert!(glyphs[0] != glyphs[1] && glyphs[1] != glyphs[2] && glyphs[0] != glyphs[2]);

    // Same-length aliases preserve every xref offset in the synthetic PDF.
    let render_as = |name: &[u8; 15]| {
        let mut copy = bytes.clone();
        for (i, chunk) in bytes.windows(name.len()).enumerate() {
            if chunk == b"HeiseiKakuGo-W5" {
                copy[i..i + name.len()].copy_from_slice(name);
            }
        }
        let doc = gpui_pdf::parse(Arc::new(copy)).unwrap();
        gpui_pdf::render_page(&doc, 0, 1.).unwrap()
    };
    assert!(render_as(b"HeiseiGothic-W5").as_bytes(0).unwrap() == pixels);
    assert!(render_as(b"HeiseiMincho-W3").as_bytes(0).unwrap() != pixels);
}
