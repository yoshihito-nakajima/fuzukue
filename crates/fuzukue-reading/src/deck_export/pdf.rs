//! PDF 1.7, classic cross-reference table, byte-counted binary streams.
//! User strings are always hex strings or escaped URI literals.
use super::{advance, picture::Picture, Input, Item, Slide};
use anyhow::Result;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;

struct Pdf {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}

impl Pdf {
    fn reserve(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    fn start(&mut self, id: usize) {
        self.offsets[id - 1] = self.bytes.len();
        writeln!(self.bytes, "{id} 0 obj").unwrap();
    }

    fn put(&mut self, id: usize, body: &str) {
        self.start(id);
        writeln!(self.bytes, "{body}\nendobj").unwrap();
    }

    fn object(&mut self, body: &str) -> usize {
        let id = self.reserve();
        self.put(id, body);
        id
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let id = self.reserve();
        self.start(id);
        writeln!(self.bytes, "<< {dict} /Length {} >>\nstream", data.len()).unwrap();
        self.bytes.extend(data);
        self.bytes.extend(b"\nendstream\nendobj\n");
        id
    }

    fn finish(mut self, root: usize, info: usize) -> Result<Vec<u8>> {
        let start = self.bytes.len();
        let size = self.offsets.len() + 1;
        writeln!(self.bytes, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets {
            debug_assert!(offset > 0);
            writeln!(self.bytes, "{offset:010} 00000 n ")?;
        }
        writeln!(self.bytes,"trailer\n<< /Size {size} /Root {root} 0 R /Info {info} 0 R >>\nstartxref\n{start}\n%%EOF")?;
        Ok(self.bytes)
    }

    fn font(&mut self, input: &Input) -> usize {
        // Source codes match UniJIS-UTF16-H, including surrogate pairs. Explicit
        // ToUnicode keeps copy/search independent of the substitute font's cmap.
        let chars: BTreeSet<char> = input
            .slides
            .iter()
            .flat_map(|s| &s.items)
            .filter(|i| i.picture.is_none())
            .flat_map(|i| &i.lines)
            .flat_map(|l| l.chars())
            .collect();
        let mut map=String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Slides-UCS def\n/CMapType 2 def\n3 begincodespacerange\n<0000> <D7FF>\n<D800DC00> <DBFFDFFF>\n<E000> <FFFF>\nendcodespacerange\n");
        for chunk in chars.into_iter().collect::<Vec<_>>().chunks(100) {
            writeln!(map, "{} beginbfchar", chunk.len()).unwrap();
            for ch in chunk {
                let code = hex(&ch.to_string());
                writeln!(map, "<{code}> <{code}>").unwrap();
            }
            map.push_str("endbfchar\n");
        }
        map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        let cmap = self.stream("", map.as_bytes());
        let descriptor=self.object("<< /Type /FontDescriptor /FontName /HeiseiKakuGo-W5 /Flags 4 /FontBBox [-92 -250 1010 922] /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 114 >>");
        let cid=self.object(&format!("<< /Type /Font /Subtype /CIDFontType0 /BaseFont /HeiseiKakuGo-W5 /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 6 >> /FontDescriptor {descriptor} 0 R /DW 1000 /W [1 95 500 97 98 500 327 389 500] >>"));
        self.object(&format!("<< /Type /Font /Subtype /Type0 /BaseFont /HeiseiKakuGo-W5-UniJIS-UTF16-H /Encoding /UniJIS-UTF16-H /DescendantFonts [{cid} 0 R] /ToUnicode {cmap} 0 R >>"))
    }

    fn image(&mut self, pic: &Picture) -> usize {
        let mut dict = format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /BitsPerComponent 8",
            pic.width, pic.height
        );
        if !pic.alpha.is_empty() {
            let mask = self.stream(&format!("{dict} /ColorSpace /DeviceGray"), &pic.alpha);
            write!(dict, " /SMask {mask} 0 R").unwrap();
        }
        self.stream(&format!("{dict} /ColorSpace /DeviceRGB"), &pic.rgb)
    }

    fn page(&mut self, slide: &Slide, parent: usize, font: usize) -> Result<usize> {
        let mut content = format!("{} rg 0 0 960 540 re f\n", rgb(&slide.background));
        let mut images = String::new();
        let mut annots = String::new();
        for (n, item) in slide.items.iter().enumerate() {
            let (w, h) = (item.w, item.h);
            let cx = item.x + w / 2.;
            let cy = 540. - item.y - h / 2.;
            let (sin, cos) = item.rotate.to_radians().sin_cos();
            // Rotate clockwise about the center. Local origin is bottom left.
            let x = cx - (cos * w + sin * h) / 2.;
            let y = cy - (-sin * w + cos * h) / 2.;
            writeln!(
                content,
                "q {cos:.8} {:.8} {sin:.8} {cos:.8} {x:.5} {y:.5} cm",
                -sin
            )?;
            let desc = item.description();
            if !desc.is_empty() {
                writeln!(content, "/Span << /Alt <FEFF{}> >> BDC", hex(&desc))?;
            }
            draw_shape(&mut content, item)?;
            if let Some(pic) = &item.picture {
                let id = self.image(pic);
                write!(images, " /Im{n} {id} 0 R")?;
                let [l, t, r, b] = item.crop.unwrap_or_default();
                let iw = w / (1. - l - r);
                let ih = h / (1. - t - b);
                writeln!(
                    content,
                    "0 0 {w:.5} {h:.5} re W n {iw:.5} 0 0 {ih:.5} {:.5} {:.5} cm /Im{n} Do",
                    -l * iw,
                    -b * ih
                )?;
            } else {
                draw_text(&mut content, item)?;
            }
            if !desc.is_empty() {
                content.push_str("EMC\n");
            }
            content.push_str("Q\n");
            if !item.link.is_empty() {
                let dx = (cos.abs() * w + sin.abs() * h) / 2.;
                let dy = (sin.abs() * w + cos.abs() * h) / 2.;
                let uri = item.link.replace('(', "\\(").replace(')', "\\)");
                let id=self.object(&format!("<< /Type /Annot /Subtype /Link /Rect [{:.5} {:.5} {:.5} {:.5}] /Border [0 0 0] /Contents <FEFF{}> /A << /S /URI /URI ({uri}) >> >>",cx-dx,cy-dy,cx+dx,cy+dy,hex(&desc)));
                write!(annots, " {id} 0 R")?;
            }
        }
        let stream = self.stream("", content.as_bytes());
        Ok(self.object(&format!("<< /Type /Page /Parent {parent} 0 R /MediaBox [0 0 960 540] /Contents {stream} 0 R /Resources << /Font << /F1 {font} 0 R >> /ExtGState << /Highlight << /Type /ExtGState /ca 0.4 >> >> /XObject <<{images} >> >> /Annots [{annots}] >>")))
    }
}

fn hex(text: &str) -> String {
    let mut s = String::new();
    for c in text.encode_utf16() {
        write!(s, "{c:04X}").unwrap();
    }
    s
}

fn rgb(color: &str) -> String {
    // Validated ASCII #RRGGBB.
    let ch = |i: usize| f64::from(u8::from_str_radix(&color[i..i + 2], 16).unwrap()) / 255.;
    format!("{:.5} {:.5} {:.5}", ch(1), ch(3), ch(5))
}

fn draw_shape(out: &mut String, item: &Item) -> Result<()> {
    let (w, h) = (item.w, item.h);
    let op = if item.outline() {
        write!(out, "q {} RG 1 w ", rgb(&item.color))?;
        "S"
    } else if item.fill != "none" {
        write!(out, "q {} rg ", rgb(&item.fill))?;
        if item.kind == "highlight" {
            out.push_str("/Highlight gs ");
        }
        "f"
    } else {
        return Ok(());
    };
    if item.kind == "arrow" {
        // DrawingML rightArrow default adj1=adj2=50000.
        let stem = w - w.min(h) / 2.;
        let (a, b) = (h / 4., 3. * h / 4.);
        writeln!(out,"0 {a:.5} m {stem:.5} {a:.5} l {stem:.5} 0 l {w:.5} {:.5} l {stem:.5} {h:.5} l {stem:.5} {b:.5} l 0 {b:.5} l h {op} Q",h/2.)?;
    } else {
        writeln!(out, "0 0 {w:.5} {h:.5} re {op} Q")?;
    }
    Ok(())
}

fn draw_text(out: &mut String, item: &Item) -> Result<()> {
    if item.lines.is_empty() {
        return Ok(());
    }
    let color = rgb(&item.color);
    let size = item.font_size;
    writeln!(out, "BT /F1 {size:.4} Tf {color} rg")?;
    if item.bold {
        writeln!(out, "{color} RG {:.5} w 2 Tr", size * 0.025)?;
    }
    for (i, line) in item.lines.iter().enumerate() {
        let span = line.chars().map(advance).sum::<f64>() * size;
        let x = match item.align.as_str() {
            "center" => (item.w - span) / 2.,
            "right" => item.w - span,
            _ => 0.,
        };
        let y = item.h - size * (1. + 1.2 * i as f64);
        writeln!(out, "1 0 0 1 {x:.5} {y:.5} Tm <{}> Tj", hex(line))?;
    }
    out.push_str("ET\n");
    Ok(())
}

pub(super) fn write(input: &Input) -> Result<Vec<u8>> {
    let mut pdf = Pdf {
        bytes: b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec(),
        offsets: vec![],
    };
    let pages = pdf.reserve();
    let font = pdf.font(input);
    let mut kids = String::new();
    let outlines = pdf.reserve();
    let titles: Vec<_> = input.slides.iter().map(|_| pdf.reserve()).collect();
    for (i, slide) in input.slides.iter().enumerate() {
        let page = pdf.page(slide, pages, font)?;
        write!(kids, " {page} 0 R")?;
        let mut links = String::new();
        if i > 0 {
            write!(links, " /Prev {} 0 R", titles[i - 1])?;
        }
        if let Some(next) = titles.get(i + 1) {
            write!(links, " /Next {next} 0 R")?;
        }
        let title = if slide.title.is_empty() {
            &slide.id
        } else {
            &slide.title
        };
        pdf.put(
            titles[i],
            &format!(
                "<< /Title <FEFF{}> /Parent {outlines} 0 R /Dest [{page} 0 R /Fit]{links} >>",
                hex(title)
            ),
        );
    }
    let count = titles.len();
    pdf.put(
        outlines,
        &format!(
            "<< /Type /Outlines /Count {count} /First {} 0 R /Last {} 0 R >>",
            titles[0],
            titles[count - 1]
        ),
    );
    pdf.put(
        pages,
        &format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"),
    );
    let root = pdf.object(&format!(
        "<< /Type /Catalog /Pages {pages} 0 R /Outlines {outlines} 0 R /Lang (ja-JP) >>"
    ));
    let info = pdf.object(&format!("<< /Title <FEFF{}> >>", hex(&input.title)));
    pdf.finish(root, info)
}
