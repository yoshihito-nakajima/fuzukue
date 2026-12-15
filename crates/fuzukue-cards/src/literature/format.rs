use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

use anyhow::{bail, ensure, Context, Result};
use serde_yaml::value::{Tag, TaggedValue};
use serde_yaml::{Mapping, Value};
use sha2::{Digest, Sha256};

use crate::translation::python_yaml::{float_value, implicit_type, integer};
use crate::translation::yaml::{self, Event, Scalar};

pub(super) fn sha8(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..8].to_owned()
}

pub(super) fn space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

enum Collection {
    Map(Mapping, Option<String>),
    List(Vec<Value>),
}

const EVENT_LIMIT: usize = 200_000;
const DEPTH_LIMIT: usize = 64;
const DOCUMENT_BYTES: usize = 128 * 1024 * 1024;
const CORPUS_BYTES: usize = 512 * 1024 * 1024;
// Allow for tree slots, collection growth, and anchor entries. Decoded
// strings are charged separately for every owned copy.
const EVENT_BYTES: usize = 512;

#[derive(Clone, Copy)]
struct Cost {
    events: usize,
    bytes: usize,
    depth: usize,
}

impl Cost {
    fn new(collection: bool) -> Self {
        let events = if collection { 2 } else { 1 };
        Self {
            events,
            bytes: events * EVENT_BYTES,
            depth: usize::from(collection),
        }
    }

    fn add_child(&mut self, child: Self) {
        self.events += child.events;
        self.bytes += child.bytes;
        self.depth = self.depth.max(child.depth + 1);
    }
}

struct Budget<'a> {
    events: usize,
    bytes: usize,
    corpus_bytes: &'a mut usize,
}

impl Budget<'_> {
    fn charge(&mut self, cost: Cost, nesting: usize) -> Result<()> {
        ensure!(
            nesting + cost.depth <= DEPTH_LIMIT,
            "expanded YAML nesting exceeds {DEPTH_LIMIT} levels"
        );
        self.events += cost.events;
        ensure!(
            self.events <= EVENT_LIMIT,
            "too many expanded YAML events (limit {EVENT_LIMIT})"
        );
        self.allocate(cost.bytes)
    }

    fn allocate(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes;
        *self.corpus_bytes += bytes;
        ensure!(
            self.bytes <= DOCUMENT_BYTES,
            "YAML allocation budget exceeded (128 MiB per document)"
        );
        ensure!(
            *self.corpus_bytes <= CORPUS_BYTES,
            "YAML allocation budget exceeded (512 MiB per corpus)"
        );
        Ok(())
    }
}

struct Frame {
    collection: Collection,
    cost: Cost,
    anchor: Option<Rc<str>>,
}

struct Anchor {
    value: Value,
    cost: Cost,
    plain_merge: bool,
}

type Anchors = HashMap<Rc<str>, Option<Anchor>>;

fn reserve_anchor(
    anchors: &mut Anchors,
    budget: &mut Budget<'_>,
    name: Option<&str>,
) -> Result<Option<Rc<str>>> {
    let Some(name) = name else { return Ok(None) };
    ensure!(!anchors.contains_key(name), "duplicate YAML anchor &{name}");
    budget.allocate(EVENT_BYTES + name.len())?;
    let name: Rc<str> = name.into();
    anchors.insert(Rc::clone(&name), None);
    Ok(Some(name))
}

/// Materialize a tree, accounting for each alias and anchor copy before cloning.
pub(super) fn parse_yaml(text: &str, corpus_bytes: &mut usize) -> Result<Value> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut root = None;
    let mut anchors = Anchors::new();
    let mut budget = Budget {
        events: 0,
        bytes: 0,
        corpus_bytes,
    };
    let mut document_started = false;
    yaml::visit(text, |event, _| {
        let key = matches!(
            stack.last().map(|frame| &frame.collection),
            Some(Collection::Map(_, None))
        );
        let (value, cost, anchor, plain_merge) = match event {
            Event::DocumentStart => {
                ensure!(!document_started, "multiple YAML documents");
                document_started = true;
                return Ok(());
            }
            Event::Alias(name) => {
                let anchor = anchors
                    .get(name)
                    .with_context(|| format!("unknown YAML alias *{name}"))?
                    .as_ref()
                    .with_context(|| format!("cyclic YAML alias *{name}"))?;
                if key {
                    validate_key(&anchor.value, anchor.plain_merge)?;
                }
                budget.charge(anchor.cost, stack.len())?;
                (anchor.value.clone(), anchor.cost, None, anchor.plain_merge)
            }
            Event::Mapping { anchor, tagged, .. } | Event::Sequence { anchor, tagged } => {
                ensure!(!tagged, "unsupported explicit YAML tag");
                ensure!(!key, "unsupported non-string YAML mapping key");
                let cost = Cost::new(true);
                budget.charge(cost, stack.len())?;
                let anchor = reserve_anchor(&mut anchors, &mut budget, anchor)?;
                let collection = match event {
                    Event::Mapping { .. } => Collection::Map(Mapping::new(), None),
                    _ => Collection::List(Vec::new()),
                };
                stack.push(Frame {
                    collection,
                    cost,
                    anchor,
                });
                return Ok(());
            }
            Event::End => {
                let Frame {
                    collection,
                    cost,
                    anchor,
                } = stack.pop().context("unexpected YAML collection end")?;
                let value = match collection {
                    Collection::Map(map, None) => Value::Mapping(map),
                    Collection::Map(_, Some(_)) => bail!("missing YAML mapping value"),
                    Collection::List(list) => Value::Sequence(list),
                };
                (value, cost, anchor, false)
            }
            Event::Scalar(scalar) => {
                ensure!(scalar.tag.is_none(), "unsupported explicit YAML tag");
                let mut cost = Cost::new(false);
                budget.charge(cost, stack.len())?;
                let anchor = reserve_anchor(&mut anchors, &mut budget, scalar.anchor)?;
                let plain_merge = scalar.plain && scalar.value == "<<";
                let value = scalar_value(scalar, key, &mut budget, &mut cost)?;
                (value, cost, anchor, plain_merge)
            }
        };
        if let Some(name) = anchor {
            budget.allocate(cost.bytes)?;
            *anchors.get_mut(&name).expect("reserved anchor") = Some(Anchor {
                value: value.clone(),
                cost,
                plain_merge,
            });
        }
        match stack.last_mut() {
            Some(frame) => {
                frame.cost.add_child(cost);
                match &mut frame.collection {
                    Collection::List(list) => list.push(value),
                    Collection::Map(map, pending) => {
                        if let Some(name) = pending.take() {
                            map.insert(Value::String(name), value);
                        } else {
                            validate_key(&value, plain_merge)?;
                            let Value::String(name) = value else {
                                unreachable!()
                            };
                            ensure!(
                                !map.contains_key(name.as_str()),
                                "duplicate YAML key {name:?}"
                            );
                            *pending = Some(name);
                        }
                    }
                }
            }
            None => root = Some(value),
        }
        Ok(())
    })?;
    root.context("empty YAML document")
}

fn validate_key(value: &Value, plain_merge: bool) -> Result<()> {
    ensure!(!plain_merge, "unsupported YAML merge key");
    ensure!(value.is_string(), "unsupported non-string YAML mapping key");
    Ok(())
}

fn scalar_value(
    scalar: Scalar<'_>,
    key: bool,
    budget: &mut Budget<'_>,
    cost: &mut Cost,
) -> Result<Value> {
    let text = scalar.value;
    let kind = if !scalar.plain || (key && text == "null") {
        "str"
    } else {
        implicit_type(text)
    };
    if key {
        ensure!(!scalar.plain || text != "<<", "unsupported YAML merge key");
        ensure!(kind == "str", "unsupported non-string YAML mapping key");
    }
    let mut charge_string = |len| {
        cost.bytes += len;
        budget.allocate(len)
    };
    Ok(match kind {
        "null" => Value::Null,
        "bool" => Value::Bool(matches!(
            text,
            "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "on" | "On" | "ON"
        )),
        "int" => {
            ensure!(text.len() <= 4300, "YAML integer exceeds 4300 input bytes");
            let number = integer(text)?.to_string();
            if let Ok(number) = number.parse::<i64>() {
                Value::Number(number.into())
            } else if let Ok(number) = number.parse::<u64>() {
                Value::Number(number.into())
            } else {
                ensure!(
                    number.trim_start_matches('-').len() <= 4300,
                    "YAML integer exceeds 4300 decimal digits"
                );
                charge_string(number.len())?;
                tagged("integer", &number)
            }
        }
        "float" => {
            // Normalization strips underscores and lowercases into owned strings.
            budget.allocate(2 * text.len())?;
            Value::Number(float_value(text)?.into())
        }
        // Keep the raw timestamp available in metadata. Python's default JSON
        // encoder does not serialize dates or datetimes.
        "timestamp" => {
            charge_string(text.len())?;
            tagged("timestamp", text)
        }
        _ => {
            charge_string(text.len())?;
            text.into()
        }
    })
}

fn tagged(tag: &str, value: &str) -> Value {
    Value::Tagged(Box::new(TaggedValue {
        tag: Tag::new(tag),
        value: value.into(),
    }))
}

pub(super) fn python_json(value: &Value, ascii: bool, output: &mut String) -> Result<()> {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(v) => output.push_str(if *v { "true" } else { "false" }),
        Value::Number(n) if n.is_f64() => {
            let n = n.as_f64().context("invalid YAML float")?;
            if n.is_nan() {
                output.push_str("NaN");
            } else if n.is_infinite() {
                output.push_str(if n.is_sign_negative() {
                    "-Infinity"
                } else {
                    "Infinity"
                });
            } else {
                json_float(n, output)?;
            }
        }
        Value::Number(n) => write!(output, "{n}")?,
        Value::String(s) => json_string(s, ascii, output)?,
        Value::Sequence(values) => {
            output.push('[');
            for (i, value) in values.iter().enumerate() {
                if i != 0 {
                    output.push_str(", ");
                }
                python_json(value, ascii, output)?;
            }
            output.push(']');
        }
        Value::Mapping(values) => {
            let mut sorted = values
                .iter()
                .map(|(key, value)| {
                    Ok((key.as_str().context("expected string mapping key")?, value))
                })
                .collect::<Result<Vec<_>>>()?;
            sorted.sort_unstable_by_key(|(key, _)| *key);
            output.push('{');
            for (i, (key, value)) in sorted.into_iter().enumerate() {
                if i != 0 {
                    output.push_str(", ");
                }
                json_string(key, ascii, output)?;
                output.push_str(": ");
                python_json(value, ascii, output)?;
            }
            output.push('}');
        }
        Value::Tagged(tag) if tag.tag == "integer" => {
            output.push_str(tag.value.as_str().context("invalid YAML integer")?);
        }
        Value::Tagged(tag) => bail!(
            "unsupported YAML {} in fingerprint input; quote dates as strings",
            tag.tag
        ),
    }
    Ok(())
}

fn json_float(number: f64, output: &mut String) -> Result<()> {
    // Debug gives the shortest round-trip precision and the Python display
    // range. Explicit precision rounds decimal ties to even as Python does.
    let shortest = format!("{number:?}");
    let (mantissa, exponent) = shortest
        .split_once('e')
        .map_or((shortest.as_str(), None), |(m, e)| (m, Some(e)));
    let precision = mantissa
        .split_once('.')
        .map_or(0, |(_, digits)| digits.len());
    let rounded = if exponent.is_some() {
        format!("{number:.precision$e}")
    } else {
        format!("{number:.precision$}")
    };
    // At asymmetric rounding boundaries, retain a shortest representation
    // when the nearest decimal at that precision fails to round-trip.
    let value = if rounded.parse::<f64>() == Ok(number) {
        &rounded
    } else {
        &shortest
    };
    if let Some((mantissa, exponent)) = value.split_once('e') {
        write!(output, "{mantissa}e{:+03}", exponent.parse::<i32>()?)?;
    } else {
        output.push_str(value);
    }
    Ok(())
}

fn json_string(value: &str, ascii: bool, output: &mut String) -> Result<()> {
    let escaped = serde_json::to_string(value)?;
    if !ascii {
        output.push_str(&escaped);
    } else {
        for unit in escaped.encode_utf16() {
            if unit >= 0x7f {
                write!(output, "\\u{unit:04x}")?;
            } else {
                output.push(char::from(unit as u8));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_aliases_preserve_key_types() {
        let anchored =
            "[&name system, &quoted '<<', {*name : 42, *quoted : yes}, &nothing null, *nothing]";
        let expanded = "[system, '<<', {system: 42, '<<': yes}, null, null]";
        assert_eq!(
            parse_yaml(anchored, &mut 0).unwrap(),
            parse_yaml(expanded, &mut 0).unwrap()
        );
    }

    #[test]
    fn reject_invalid_aliases_properties_and_keys() {
        for (yaml, expected) in [
            ("[*missing]", "unknown YAML alias"),
            ("[*later, &later []]", "unknown YAML alias"),
            ("&open {child: [*open]}", "cyclic YAML alias"),
            ("[&same {child: &same []}]", "duplicate YAML anchor"),
            ("[&same [], &same x]", "duplicate YAML anchor"),
            ("--- &local []\n--- *local", "multiple YAML documents"),
            ("! {key: value}", "explicit YAML tag"),
            ("!!seq []", "explicit YAML tag"),
            ("&text !!str hello", "explicit YAML tag"),
            ("[&row {}, {<<: *row}]", "YAML merge key"),
            ("[&merge <<, {*merge : {}}]", "YAML merge key"),
            ("[&list [], {*list : value}]", "non-string YAML mapping key"),
            ("[&num 42, {*num : value}]", "non-string YAML mapping key"),
            ("{[key]: value}", "non-string YAML mapping key"),
            (
                "[&key name, {name: first, *key : second}]",
                "duplicate YAML key",
            ),
        ] {
            let error = parse_yaml(yaml, &mut 0).unwrap_err();
            assert!(error.to_string().contains(expected), "{yaml}: {error}");
        }
    }

    #[test]
    fn reject_expanded_event_and_depth_overruns() {
        let mut fanout = String::from("- &a0 [0]\n");
        for n in 1..=12 {
            writeln!(fanout, "- &a{n} [*a{}, *a{}]", n - 1, n - 1).unwrap();
        }
        fanout.push_str(&"- *a12\n".repeat(8));
        let error = parse_yaml(&fanout, &mut 0).unwrap_err();
        assert!(error.to_string().contains("expanded YAML events"), "{error}");

        let deep = format!(
            "[&level {}0{}, {}*level{}]",
            "[".repeat(32),
            "]".repeat(32),
            "[".repeat(32),
            "]".repeat(32)
        );
        assert!(parse_yaml(&deep, &mut 0)
            .unwrap_err()
            .to_string()
            .contains("expanded YAML nesting"));
    }

    #[test]
    fn budget_charges_anchor_storage_and_each_alias_string_copy() {
        let long = "x".repeat(16 * 1024);
        let one = format!("[&text '{long}', *text]");
        let two = format!("[&text '{long}', *text, *text]");
        // Room for three copies of the string and structural overhead.
        let used = CORPUS_BYTES - (3 * long.len() + 8 * EVENT_BYTES);
        parse_yaml(&one, &mut { used }).unwrap();
        assert!(parse_yaml(&two, &mut { used })
            .unwrap_err()
            .to_string()
            .contains("512 MiB per corpus"));
        // The original fits, but saving a second owned copy as an anchor fails.
        let mut used = CORPUS_BYTES - (long.len() + 3 * EVENT_BYTES);
        assert!(parse_yaml(&format!("&text '{long}'"), &mut used)
            .unwrap_err()
            .to_string()
            .contains("512 MiB per corpus"));
    }

    #[test]
    fn numeric_json_matches_python_spacing_and_float_spelling() {
        let data = parse_yaml(
            "[-0.0, 1.0e-04, 1.0e-05, 1.0e+16, 1000000000000000.25, .nan, .inf, -.inf, 18446744073709551616]",
            &mut 0,
        ).unwrap();
        let mut out = String::new();
        python_json(&data, false, &mut out).unwrap();
        assert_eq!(
            out,
            "[-0.0, 0.0001, 1e-05, 1e+16, 1000000000000000.2, NaN, Infinity, -Infinity, 18446744073709551616]"
        );
    }
}
