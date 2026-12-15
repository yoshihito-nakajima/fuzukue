use std::fmt::Write as _;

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

/// Build a bounded tree from the existing YAML parser without expanding aliases.
pub(super) fn parse_yaml(text: &str) -> Result<Value> {
    let mut stack = Vec::new();
    let mut root = None;
    let mut nodes = 0;
    yaml::visit(text, |event, _| {
        nodes += 1;
        ensure!(nodes <= 200_000, "too many YAML events (limit 200000)");
        let value = match event {
            Event::Alias => bail!("unsupported YAML alias"),
            Event::Mapping { has_properties, .. } | Event::Sequence { has_properties } => {
                ensure!(!has_properties, "unsupported YAML anchor or explicit tag");
                ensure!(stack.len() < 64, "YAML nesting exceeds 64 levels");
                ensure!(
                    !matches!(stack.last(), Some(Collection::Map(_, None))),
                    "unsupported non-string YAML mapping key"
                );
                let node = match event {
                    Event::Mapping { .. } => Collection::Map(Mapping::new(), None),
                    _ => Collection::List(Vec::new()),
                };
                stack.push(node);
                return Ok(());
            }
            Event::End => match stack.pop().context("unexpected YAML collection end")? {
                Collection::Map(map, None) => Value::Mapping(map),
                Collection::Map(_, Some(_)) => bail!("missing YAML mapping value"),
                Collection::List(list) => Value::Sequence(list),
            },
            Event::Scalar(scalar) => {
                let key = matches!(stack.last(), Some(Collection::Map(_, None)));
                scalar_value(scalar, key)?
            }
        };
        match stack.last_mut() {
            Some(Collection::List(list)) => list.push(value),
            Some(Collection::Map(map, key)) => {
                if let Some(name) = key.take() {
                    ensure!(
                        !map.contains_key(name.as_str()),
                        "duplicate YAML key {name:?}"
                    );
                    map.insert(Value::String(name), value);
                } else {
                    let Value::String(name) = value else {
                        bail!("unsupported non-string YAML mapping key")
                    };
                    *key = Some(name);
                }
            }
            None => {
                ensure!(root.is_none(), "multiple YAML documents");
                root = Some(value);
            }
        }
        Ok(())
    })?;
    root.context("empty YAML document")
}

fn scalar_value(scalar: Scalar<'_>, key: bool) -> Result<Value> {
    ensure!(
        scalar.anchor.is_none() && scalar.tag.is_none(),
        "unsupported YAML anchor or explicit tag"
    );
    let text = scalar.value;
    if !scalar.plain || (key && text == "null") {
        return Ok(text.into());
    }
    if key {
        ensure!(text != "<<", "unsupported YAML merge key");
        ensure!(
            implicit_type(text) == "str",
            "unsupported non-string YAML mapping key {text:?}"
        );
    }
    Ok(match implicit_type(text) {
        "null" => Value::Null,
        "bool" => Value::Bool(matches!(
            text.to_ascii_lowercase().as_str(),
            "true" | "yes" | "on"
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
                tagged("integer", &number)
            }
        }
        "float" => Value::Number(float_value(text)?.into()),
        // Keep the raw timestamp available in metadata. Python's default JSON
        // encoder does not serialize dates or datetimes.
        "timestamp" => tagged("timestamp", text),
        _ => text.into(),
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
    fn numeric_json_matches_python_spacing_and_float_spelling() {
        let data = parse_yaml(
            "[-0.0, 1.0e-04, 1.0e-05, 1.0e+16, 1000000000000000.25, .nan, .inf, -.inf, 18446744073709551616]",
        ).unwrap();
        let mut out = String::new();
        python_json(&data, false, &mut out).unwrap();
        assert_eq!(
            out,
            "[-0.0, 0.0001, 1e-05, 1e+16, 1000000000000000.2, NaN, Infinity, -Infinity, 18446744073709551616]"
        );
    }
}
