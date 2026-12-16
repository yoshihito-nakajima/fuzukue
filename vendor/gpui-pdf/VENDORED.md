# gpui-pdf 0.7.0

This copy of [zorite's gpui-pdf](https://github.com/packetThrower/zorite)
is based on the gpui-pdf 0.7.0 source package on crates.io.
See [LICENSE](LICENSE) for the original copyright and MIT terms.

The manifest uses gpui-pre 0.3.12, and the viewer passes the GPUI app context
to the modifier check. Local viewer changes include click and text selection
events for the host, optional outline visibility, viewport-sized keyboard
scrolling, preserving the viewport when replacing the PDF, and displaying page
rasterization errors instead of silently retrying them. The Adobe-Japan1 fallback
uses unmodified Harano Aji fonts. The macOS release build and source installer
verify the upstream font checksums and embed the fonts in the desktop binary.

The Files reader can borrow a shared handle to the loaded document for
single-page rasterization without UI selections or local highlight overlays.

## Japanese PDF fonts in development

The slide writer references HeiseiKakuGo-W5 without embedding it. The viewer
substitutes Harano Aji Gothic Medium for that Gothic face and uses Mincho
Regular for Mincho. A PDF can parse successfully and still fail when Hayro
first requests the font during page rasterization.

* An explicit `FUZUKUE_PDF_FONT_DIR` takes precedence on every platform and
  profile. Supply trusted `HaranoAjiMincho-Regular.otf` and
  `HaranoAjiGothic-Medium.otf` together. Missing files or invalid OpenType
  signatures fail the build. The caller is responsible for the font source.
* With the variable unset, native macOS development and test builds check
  `/Library/TeX/Root`, then four-digit years under `/usr/local/texlive` in
  descending order. Under each root the directory is
  `texmf-dist/fonts/opentype/public/haranoaji`. Both SHA-256 digests must
  match the 20250811 release pins in `scripts/release/fetch-pdf-fonts.sh`.
  Verification uses the local `/usr/bin/shasum`. The build downloads nothing.
* Release builds and other platforms skip discovery. Without a usable pair,
  pages that require the Adobe-Japan1 fallback still return the Japanese
  font error. Use a system viewer or rebuild with an explicit directory.
  Existing binaries retain their build-time font selection.

Keep the unmodified fonts' [SIL OFL 1.1](LICENSE-HARANOAJI) and copyright
notices in [THIRD_PARTY_NOTICES](../../THIRD_PARTY_NOTICES) with redistributed
binaries. The automatic path uses the same files covered by these notices.

Run the client regression from the repository root with
`cargo test --offline --locked --manifest-path crates/fuzukue/Cargo.toml --bin fuzukue-client pdf_render`.
It exports a text-only synthetic slide, parses it with `gpui_pdf`, and
checks the rasterized glyphs for 日本語 or the precise missing-font error
on builds without the pair. No private PDFs or running desktop app are needed.
