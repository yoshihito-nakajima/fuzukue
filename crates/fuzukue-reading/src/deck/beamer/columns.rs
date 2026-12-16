//! Structural scan before importing either column. Unsupported layouts stay
//! together as one inert item, without resolving any assets in the block.
use super::*;
use std::ops::Range;

const GUTTER: f64 = 24.;

#[derive(Clone, Copy)]
pub(super) enum Align {
    Top,
    Center,
    Bottom,
}

impl Align {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "t" | "T" => Some(Self::Top),
            "c" => Some(Self::Center),
            "b" => Some(Self::Bottom),
            _ => None,
        }
    }

    pub(super) fn offset(self, spare: f64) -> f64 {
        match self {
            Self::Top => 0.,
            Self::Center => spare / 2.,
            Self::Bottom => spare,
        }
    }
}

pub(super) struct Column<T> {
    pub content: T,
    pub offset: f64,
    pub width: f64,
    pub align: Align,
}

impl<T> Column<T> {
    pub fn with_content<U>(&self, content: U) -> Column<U> {
        Column {
            content,
            offset: self.offset,
            width: self.width,
            align: self.align,
        }
    }
}

pub(super) type Block = [Column<Range<usize>>; 2];

pub(super) fn fraction(value: &str) -> Option<f64> {
    let (number, unit) = value.trim().split_once('\\')?;
    if !matches!(unit, "linewidth" | "textwidth") {
        return None;
    }
    let number = number.trim();
    if number.is_empty() {
        return Some(1.);
    }
    if number.len() > 24 || !number.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    (value > 0. && value <= 1.).then_some(value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope<'a> {
    Env(&'a str),
    Columns,
}

struct Part<'a> {
    start: &'a str,
    body: Option<&'a str>,
    width: &'a str,
    option: &'a str,
    explicit: bool,
}

fn options(s: &str) -> Option<(Align, f64)> {
    let mut align = Align::Top;
    let mut total = 1.;
    for option in s.split(',').map(str::trim) {
        if let Some(value) = option.strip_prefix("totalwidth=") {
            total = fraction(value)?;
        } else if let Some(value) = Align::parse(option) {
            align = value;
        } else if !matches!(option, "" | "onlytextwidth") {
            return None;
        }
    }
    Some((align, total))
}

pub(super) fn scan<'a>(s: &mut &'a str, environment: bool) -> Result<Option<[Column<&'a str>; 2]>> {
    let option = group(s, '[', ']')?.unwrap_or_default();
    let outer = if environment {
        Scope::Env("columns")
    } else {
        Scope::Columns
    };
    let mut scopes = vec![outer];
    let mut parts: Vec<Part<'_>> = Vec::new();
    let mut between = *s;
    let mut supported = true;
    loop {
        let at = s
            .find(['\\', '{', '%', '$'])
            .context("unclosed Beamer columns")?;
        *s = &s[at..];
        let start = *s;
        if s.starts_with('%') {
            line(s);
            continue;
        }
        if s.starts_with('{') {
            group(s, '{', '}')?;
            continue;
        }
        if s.starts_with('$') {
            let delimiter = if s.starts_with("$$") { "$$" } else { "$" };
            *s = &s[delimiter.len()..];
            until(s, delimiter)?;
            continue;
        }
        let cmd = command(s);
        if matches!(cmd, "(" | "[") {
            until(s, if cmd == "(" { r"\)" } else { r"\]" })?;
            continue;
        }
        let event = match cmd {
            "begin" | "end" => Some((cmd == "begin", Scope::Env(arg(s)?))),
            "columns" | "endcolumns" => Some((cmd == "columns", Scope::Columns)),
            _ => None,
        };
        let direct = scopes.len() == 1;
        let starts_column = event == Some((true, Scope::Env("column")));
        let ends_column = event == Some((false, Scope::Env("column")));
        if direct && (starts_column || cmd == "column") {
            if let Some(part) = parts.last_mut().filter(|p| p.body.is_none()) {
                part.body = Some(&part.start[..part.start.len() - start.len()]);
                between = start;
            }
            supported &= between[..between.len() - start.len()].trim().is_empty();
            let overlay = group(s, '<', '>')?;
            let option = group(s, '[', ']')?.unwrap_or_default();
            let width = arg(s)?;
            supported &= overlay.is_none();
            ensure!(parts.len() < 32, "more than 32 Beamer columns");
            parts.push(Part {
                start: s,
                body: None,
                width,
                option,
                explicit: starts_column,
            });
            if starts_column {
                scopes.push(Scope::Env("column"));
            }
            continue;
        }
        if (scopes.len() == 2 && ends_column && scopes[1] == Scope::Env("column"))
            || (direct && cmd == "endcolumn")
        {
            let part = parts
                .last_mut()
                .filter(|p| p.body.is_none())
                .context("unexpected Beamer column end")?;
            ensure!(part.explicit == ends_column, "mismatched Beamer column end");
            part.body = Some(&part.start[..part.start.len() - start.len()]);
            between = s;
            if ends_column {
                scopes.pop();
            }
            continue;
        }
        if let Some((opening, scope)) = event {
            if opening {
                supported &= !matches!(scope, Scope::Columns | Scope::Env("columns" | "column"));
                ensure!(scopes.len() < 64, "Beamer environment nesting exceeds 64");
                scopes.push(scope);
            } else {
                ensure!(
                    scopes.pop() == Some(scope),
                    "mismatched Beamer environment in columns"
                );
                if scopes.is_empty() {
                    if let Some(part) = parts.last_mut().filter(|p| p.body.is_none()) {
                        part.body = Some(&part.start[..part.start.len() - start.len()]);
                        between = start;
                    }
                    supported &= between[..between.len() - start.len()].trim().is_empty();
                    break;
                }
            }
        } else if cmd == "column" || cmd == "endcolumn" {
            supported = false;
        }
        // Consume options/groups of ordinary layout-neutral commands so a
        // literal marker within an argument cannot split the columns.
        if event.is_none() && cmd != "\\" {
            arguments(s)?;
        }
    }
    if !supported {
        return Ok(None);
    }
    Ok(place(option, &parts))
}

fn place<'a>(option: &str, parts: &[Part<'a>]) -> Option<[Column<&'a str>; 2]> {
    let [left, right] = parts else { return None };
    let (align, total) = options(option)?;
    let (left_share, right_share) = (fraction(left.width)?, fraction(right.width)?);
    if left_share + right_share > 1. + 1e-9 {
        return None;
    }
    let width = BODY_WIDTH * total;
    let left_width = width * left_share;
    let right_width = width * right_share;
    // Use available whitespace first, then inset both columns if necessary.
    let gap = width - left_width - right_width;
    let inset = ((GUTTER - gap) / 2.).max(0.);
    let column = |p: &Part<'a>, offset, width| {
        Some(Column {
            content: p.body?,
            offset,
            width,
            align: if p.option.trim().is_empty() {
                align
            } else {
                Align::parse(p.option.trim())?
            },
        })
    };
    if left_width - inset < 48. || right_width - inset < 48. {
        return None;
    }
    let offset = (BODY_WIDTH - width) / 2.;
    Some([
        column(left, offset, left_width - inset)?,
        column(
            right,
            offset + width - right_width + inset,
            right_width - inset,
        )?,
    ])
}

// A column pair occupies one vertical band. Measure its two row flows
// independently before placing any subsequent content.
pub(super) fn layout(slide: &mut Slide, blocks: &[Block]) -> Result<()> {
    let (first, top) = if slide.items.first().is_some_and(|i| i.id == "heading") {
        (1, 74.)
    } else {
        (0, 24.)
    };
    let body = &mut slide.items[first..];
    let mut bands = Vec::new();
    let mut start = 0;
    for [left, right] in blocks {
        bands.push(Band::Rows(rows(body, start..left.content.start)));
        bands.push(Band::Columns([
            left.with_content(rows(body, left.content.clone())),
            right.with_content(rows(body, right.content.clone())),
        ]));
        start = right.content.end;
    }
    bands.push(Band::Rows(rows(body, start..body.len())));
    let total: f64 = bands.iter().map(Band::height).sum();
    let scale = ((HEIGHT - top - 18.) / total).min(1.);
    ensure!(scale >= 0.05, "Beamer column layout exceeds slide height");
    let mut y = top;
    for band in bands {
        let height = band.height();
        match band {
            Band::Rows(rows) => place_rows(body, rows, 0., y, scale),
            Band::Columns(columns) => {
                for column in columns {
                    let offset = column.align.offset(height - row_height(&column.content));
                    place_rows(
                        body,
                        column.content,
                        column.offset,
                        y + offset * scale,
                        scale,
                    );
                }
            }
        }
        y += height * scale;
    }
    Ok(())
}

struct Row {
    items: Range<usize>,
    height: f64,
}

enum Band {
    Rows(Vec<Row>),
    Columns([Column<Vec<Row>>; 2]),
}

impl Band {
    fn height(&self) -> f64 {
        match self {
            Self::Rows(rows) => row_height(rows),
            Self::Columns([left, right]) => {
                row_height(&left.content).max(row_height(&right.content))
            }
        }
    }
}

fn row_height(rows: &[Row]) -> f64 {
    rows.iter().map(|row| row.height).sum()
}

fn rows(items: &[Item], range: Range<usize>) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for index in range {
        let item = &items[index];
        if item.x == MARGIN || rows.is_empty() {
            rows.push(Row {
                items: index..index,
                height: 0.,
            });
        }
        let row = rows.last_mut().unwrap();
        row.items.end = index + 1;
        let height = if item.kind == "image" && !item.src.is_empty() {
            item.h
        } else {
            let math = item.kind == "math" && write::math(&item.text);
            let prefix = if matches!(item.kind.as_str(), "raw" | "image")
                || (item.kind == "math" && !math)
            {
                6.
            } else {
                0.
            };
            let lines: f64 = item
                .text
                .split('\n')
                .enumerate()
                .map(|(index, text)| {
                    let extra = if index == 0 { prefix } else { 0. };
                    ((run_width(text, math) + extra) * item.font_size / item.w).ceil()
                })
                .sum();
            lines * item.font_size * 1.24
        };
        row.height = row.height.max(height + 6.);
    }
    rows
}

fn place_rows(items: &mut [Item], rows: Vec<Row>, x: f64, mut y: f64, scale: f64) {
    for row in rows {
        for item in &mut items[row.items] {
            item.x += x;
            item.y = y;
            if item.kind == "image" && !item.src.is_empty() {
                item.w = (item.w * scale).max(0.01);
                item.h = (item.h * scale).max(0.01);
            } else {
                item.h = (row.height - 6.) * scale;
            }
            item.font_size = (item.font_size * scale).max(1.);
        }
        y += row.height * scale;
    }
}
