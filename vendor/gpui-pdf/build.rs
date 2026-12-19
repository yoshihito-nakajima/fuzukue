mod font_config;

use std::{env, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=font_config.rs");
    println!("cargo:rerun-if-env-changed=FUZUKUE_PDF_FONT_DIR");
    println!("cargo:rustc-check-cfg=cfg(pdf_japanese_fonts)");
    println!("cargo:rerun-if-env-changed=FUZUKUE_DEV_VERIFIED_FONTS");
    // The Mac Dev supervisor also builds with --release. Use the same
    // verified TeX sources there without changing distributable releases.
    let profile = env::var("PROFILE").unwrap();
    let dev = env::var("FUZUKUE_DEV_VERIFIED_FONTS").as_deref() == Ok("1");
    let dir = font_config::select(
        env::var_os("FUZUKUE_PDF_FONT_DIR").map(Into::into),
        &env::var("CARGO_CFG_TARGET_OS").unwrap(),
        if dev { "mac-dev" } else { &profile },
        Path::new("/Library/TeX/Root"),
        Path::new("/usr/local/texlive"),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    if let Some(dir) = dir {
        for name in [font_config::MINCHO, font_config::GOTHIC] {
            println!("cargo:rerun-if-changed={}", dir.join(name).display());
        }
        println!("cargo:rustc-env=FUZUKUE_PDF_FONT_DIR={}", dir.display());
        println!("cargo:rustc-cfg=pdf_japanese_fonts");
    }
}
