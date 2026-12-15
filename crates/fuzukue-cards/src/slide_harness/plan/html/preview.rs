//! Only re-emit recognized element names. Never copy authored tags, attributes,
//! comments, URLs or styles into the generated document.
use super::*;
use std::fmt::Write;

pub(super) const HEADER: &str = r#"<!doctype html>
<html lang="ja"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Slide review</title><style>
body{background:#e9edf0;color:#17283d;font:18px/1.65 system-ui,sans-serif;margin:0}
main{max-width:62rem;margin:auto;padding:2vw}
article{background:white;margin:1.5rem 0;padding:4%;border-radius:8px;overflow-wrap:anywhere;break-after:page}
header,footer{color:#486078;font-size:.85rem;padding:.75rem 0}
header{border-bottom:1px solid #cad2dc}footer{border-top:1px solid #cad2dc;margin-top:2rem}
img{max-width:100%;max-height:70vh}pre{white-space:pre-wrap}
td,th{padding:.4em;border:1px solid #cad2dc}table{border-collapse:collapse}
@media print{body{background:white}main{padding:0}article{margin:0}}
</style></head><body><main>
"#;

pub(super) struct Slide<'a> {
    pub out: &'a mut String,
    workspace: &'a Path,
    dir: &'a Path,
    cfg: &'a Config,
    assets: &'a BTreeMap<String, String>,
}

impl<'a> Slide<'a> {
    pub fn start(
        out: &'a mut String,
        id: &str,
        number: usize,
        workspace: &'a Path,
        dir: &'a Path,
        cfg: &'a Config,
        assets: &'a BTreeMap<String, String>,
    ) -> Self {
        // PLAN IDs are restricted to lowercase letters, digits and hyphens.
        writeln!(
            out,
            r#"<article id="{id}"><header>{number} · {id}</header>"#
        )
        .unwrap();
        Self {
            out,
            workspace,
            dir,
            cfg,
            assets,
        }
    }

    pub fn finish(self, frame: &Value) -> Result<()> {
        if let Some(sources) = frame["sources"].as_object().filter(|s| !s.is_empty()) {
            self.out.push_str("<footer>出典 ");
            for name in sources.keys() {
                write!(self.out, "<code>{}</code> ", escape(name))?;
            }
            self.out.push_str("</footer>");
        }
        self.out.push_str("</article>\n");
        Ok(())
    }

    pub fn tag(&mut self, name: &str, raw: &str, closing: bool, attr: &Regex) -> Result<()> {
        match name {
            "div" | "span" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "strong" | "b"
            | "i" | "em" | "u" | "s" | "small" | "sup" | "sub" | "ul" | "ol" | "li" | "dl"
            | "dt" | "dd" | "pre" | "code" | "blockquote" | "figure" | "figcaption" | "table"
            | "caption" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "mark" | "hr"
            | "br" => {
                write!(self.out, "<{}{name}>", if closing { "/" } else { "" })?;
                if raw.ends_with("/>") && !matches!(name, "hr" | "br") {
                    write!(self.out, "</{name}>")?;
                }
            }
            "img" if !closing => {
                let mut src = None;
                let mut alt = "";
                for field in attr.captures_iter(raw) {
                    let value = (2..=4)
                        .find_map(|n| field.get(n))
                        .map_or("", |m| m.as_str());
                    match field[1].to_ascii_lowercase().as_str() {
                        "src" => ensure!(src.replace(value).is_none(), "duplicate image source"),
                        "alt" => alt = value,
                        _ => {}
                    }
                }
                let (alias, hash) = src
                    .and_then(|s| s.strip_prefix("/html/asset/"))
                    .and_then(|s| s.split_once("?v="))
                    .context("preview needs a declared versioned image")?;
                let expected = self.assets.get(alias).context("undeclared preview image")?;
                ensure!(hash == &expected[..16], "invalid image revision");
                let path = workspace_paths::resolve(
                    self.workspace,
                    self.dir,
                    Path::new(&self.cfg.sources[alias].path),
                )?;
                ensure!(
                    path.is_file() && path.metadata()?.len() <= 16 * 1024 * 1024,
                    "invalid or oversized preview image"
                );
                let bytes = fs::read(&path)?;
                ensure!(
                    format!("{:x}", Sha256::digest(&bytes)) == *expected,
                    "image changed during preview"
                );
                let ext = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let mime = match ext.as_str() {
                    "jpg" | "jpeg" => "jpeg",
                    "png" | "gif" | "webp" => &ext,
                    "svg" => "svg+xml",
                    _ => bail!("unsupported preview image"),
                };
                // Embedded SVGs are restricted to the image context. The document
                // has no executable content, object embeds, or external resources.
                ensure!(
                    self.out.len() + bytes.len() * 3 <= 96 * 1024 * 1024,
                    "preview images exceed output limit"
                );
                write!(
                    self.out,
                    r#"<img alt="{}" src="data:image/{mime},"#,
                    escape(alt)
                )?;
                for byte in bytes {
                    write!(self.out, "%{byte:02X}")?;
                }
                self.out.push_str("\">");
            }
            _ => {}
        }
        Ok(())
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
