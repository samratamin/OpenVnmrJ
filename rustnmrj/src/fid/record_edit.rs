// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{Parameters, Tokens, decode_archive_records, parameter_records_for_edit};
use crate::magic::Value;
use anyhow::{Context, Result, bail, ensure};
use std::ops::Range;

pub(crate) enum RecordEdit<'a> {
    Create {
        kind: &'a str,
        initial: Option<&'a Value>,
    },
    SetGroup(u8),
    SetType(i16),
    SetAcquisitionChannel(&'a str),
    SetAcquisitionTime(f64),
    SetLimits {
        values: [f64; 3],
        indexed: bool,
    },
    SetEnumerals {
        values: &'a [Value],
        append: bool,
    },
    SetValue {
        index: usize,
        value: &'a Value,
    },
    Destroy {
        index: usize,
    },
}

pub(crate) enum EditedRecord {
    Changed(Vec<u8>),
    Exists,
    Missing,
    InvalidIndex,
}

const PARAMETER_SUBTYPES: [&str; 8] = [
    "undefined",
    "real",
    "string",
    "delay",
    "flag",
    "frequency",
    "pulse",
    "integer",
];

pub(crate) fn parameter_subtype_name(subtype: i16) -> &'static str {
    PARAMETER_SUBTYPES
        .get(subtype as usize)
        .copied()
        .unwrap_or("unknown")
}

pub(crate) fn parse_parameter_subtype(name: &str) -> Result<i16> {
    PARAMETER_SUBTYPES
        .iter()
        .skip(1)
        .position(|kind| *kind == name)
        .map(|index| index as i16 + 1)
        .with_context(|| format!("Unknown VNMR parameter type {name:?}"))
}

struct Record {
    header: Vec<String>,
    values: Vec<String>,
    enums: Vec<String>,
}

impl Record {
    fn read(source: &str) -> Result<Self> {
        fn read_tokens(source: &str, tokens: &mut Tokens<'_>, count: usize) -> Result<Vec<String>> {
            (0..count)
                .map(|_| {
                    tokens.next()?.context("Incomplete VNMR parameter record")?;
                    Ok(source[tokens.range.clone()].to_owned())
                })
                .collect()
        }
        let mut tokens = Tokens::new(source);
        tokens.next()?.context("Missing VNMR parameter name")?;
        let header = read_tokens(source, &mut tokens, 10)?;
        let count = tokens.count("value")?;
        let values = read_tokens(source, &mut tokens, count)?;
        let count = tokens.count("enumeration")?;
        let enums = read_tokens(source, &mut tokens, count)?;
        Ok(Self {
            header,
            values,
            enums,
        })
    }

    fn write(&self, name: &str) -> String {
        format!(
            "{name} {}\n{} {}\n{} {}",
            self.header.join(" "),
            self.values.len(),
            self.values.join(" "),
            self.enums.len(),
            self.enums.join(" ")
        )
    }

    fn new(kind: &str) -> Result<Self> {
        let subtype = parse_parameter_subtype(kind)?;
        let (basic, limits, mask) = match subtype {
            1 => ("1", "9.99999984307e+17 -9.99999984307e+17 0", "0"),
            2 => ("2", "8 0 0", "0"),
            3 => ("1", "14 14 14", "8192"),
            4 => ("2", "4 0 0", "0"),
            5 => ("1", "1000000000 -1000000000 0", "0"),
            6 => ("1", "13 13 13", "8192"),
            7 => ("1", "32767 0 0", "0"),
            _ => unreachable!("Validated VNMR parameter subtype"),
        };
        let header = format!("{subtype} {basic} {limits} 2 1 {mask} 1 64")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let value = if basic == "2" {
            "\"\"".to_owned()
        } else {
            "0".to_owned()
        };
        Ok(Self {
            header,
            values: vec![value],
            enums: Vec::new(),
        })
    }
}

fn render_value(basic: &str, value: &Value) -> Result<String> {
    if basic == "2" {
        let text = value.display();
        ensure!(
            !text.contains(['\\', '\0', '\r', '\n']),
            "Cannot encode this VNMR parameter text"
        );
        return Ok(format!("\"{}\"", text.replace('"', r#"\""#)));
    }
    ensure!(basic == "1", "Unsupported VNMR parameter basic type");
    let value = value
        .display()
        .trim_ascii()
        .parse::<f64>()
        .context("Cannot assign a string to a numeric VNMR parameter")?;
    ensure!(value.is_finite(), "A VNMR parameter value must be finite");
    Ok(value.to_string())
}

pub(crate) fn edit_record(bytes: &[u8], name: &str, edit: RecordEdit<'_>) -> Result<EditedRecord> {
    let (source, legacy) = decode_archive_records(bytes);
    let range = parameter_records_for_edit(&source, Some(name))?
        .remove(name)
        .map(|(_, range)| range);
    let old = range
        .clone()
        .map(|range| Record::read(&source[range]))
        .transpose()?;
    let write = |target: Option<Range<usize>>, record: Option<Record>| -> Result<EditedRecord> {
        let mut text = source.to_string();
        let replacement = record.map_or_else(String::new, |record| record.write(name));
        if let Some(target) = target {
            text.replace_range(target, &replacement);
        } else {
            text.push('\n');
            text.push_str(&replacement);
            text.push('\n');
        }
        if legacy {
            ensure!(
                text.chars().all(|ch| u32::from(ch) <= 255),
                "The parameter text does not fit the archive character encoding"
            );
            Ok(EditedRecord::Changed(
                text.chars().map(|ch| ch as u8).collect(),
            ))
        } else {
            Ok(EditedRecord::Changed(text.into_bytes()))
        }
    };

    if let RecordEdit::Create { kind, initial } = edit {
        let valid = |byte: u8| byte.is_ascii_alphabetic() || b"_$#/".contains(&byte);
        ensure!(
            name.as_bytes().first().is_some_and(|&byte| valid(byte))
                && name
                    .bytes()
                    .all(|byte| valid(byte) || byte.is_ascii_digit()),
            "Invalid VNMR parameter name {name:?}"
        );
        let mut record = Record::new(kind)?;
        if old.is_some_and(|old| initial.is_none() || old.header[0] == record.header[0]) {
            return Ok(EditedRecord::Exists);
        }
        if let Some(initial) = initial {
            record.values[0] = render_value(&record.header[1], initial)?;
        }
        return write(range, Some(record));
    }
    let Some(mut record) = old else {
        return Ok(EditedRecord::Missing);
    };
    match edit {
        RecordEdit::Create { .. } => {
            unreachable!("Creation handled before the existing record edits")
        }
        RecordEdit::SetGroup(group) => record.header[5] = group.to_string(),
        RecordEdit::SetAcquisitionChannel(channel) => {
            // Assignment in legacy exec.c rejects P_VAL and may dispatch
            // P_MAC or P_IPA. This archive-only operation cannot run macros.
            let protection = record.header[7]
                .parse::<i32>()
                .context("Invalid VNMR protection")?;
            ensure!(
                record.header[0] == "2"
                    && record.header[1] == "2"
                    && record.header[5] == "2"
                    && record.header[8] == "1"
                    && record.values.len() == 1
                    && protection & (4 | 8 | 4096) == 0,
                "PSG channel assignment requires an editable scalar acquisition string for {name}"
            );
            let stored = render_value("2", &Value::Text(channel.to_owned()))?;
            ensure!(
                record.enums.is_empty() || record.enums.contains(&stored),
                "PSG channel value {channel} is outside the enumerals for {name}"
            );
            record.values[0] = stored;
        }

        RecordEdit::SetAcquisitionTime(seconds) => {
            let protection = record.header[7]
                .parse::<i32>()
                .context("Invalid VNMR protection")?;
            ensure!(
                matches!(name, "d2acqret" | "d2dwret")
                    && record.header[0] == "3"
                    && record.header[1] == "1"
                    && record.header[5] == "2"
                    && record.header[8] == "1"
                    && record.values.len() == 1
                    && record.enums.is_empty()
                    && protection & (4 | 8 | 4096) == 0,
                "PSG timing assignment requires an editable scalar acquisition delay for {name}"
            );
            ensure!(
                (0.0..=8190.0).contains(&seconds),
                "Invalid PSG acquisition delay for {name}"
            );
            // The original P_save writes twelve significant decimal digits.
            record.values[0] = format!("{seconds:.11e}");
        }
        RecordEdit::SetType(subtype) => {
            let is_text = record.header[1] == "2";
            ensure!(
                is_text == matches!(subtype, 2 | 4),
                "VNMR settype cannot change the basic type of {name}"
            );
            record.header[0] = subtype.to_string();
        }
        RecordEdit::SetLimits { values, indexed } => {
            let mut protection = record.header[7]
                .parse::<i32>()
                .context("Invalid VNMR protection mask")?;
            if indexed {
                protection |= 8192;
            } else {
                protection &= !8192;
            }
            record.header[7] = protection.to_string();
            for (field, value) in record.header[2..5].iter_mut().zip(values) {
                ensure!(value.is_finite(), "VNMR parameter limits must be finite");
                *field = value.to_string();
            }
        }
        RecordEdit::SetEnumerals { values, append } => {
            let protection = record.header[7]
                .parse::<i32>()
                .context("Invalid VNMR protection mask")?;
            ensure!(
                protection & 512 == 0,
                "Enumeral setting for {name} is disallowed"
            );
            ensure!(
                record.header[1] == "2",
                "Only string variables support VNMR enumerals"
            );
            let enumerals = values
                .iter()
                .map(|value| {
                    let text = value.display();
                    let bytes = if legacy {
                        text.chars().count()
                    } else {
                        text.len()
                    };
                    ensure!(
                        bytes <= 1022,
                        "VNMR enumeral text exceeds the archive reader limit"
                    );
                    ensure!(
                        record.header[0] != "4" || text.len() == 1,
                        "VNMR flag enumerals must be single characters"
                    );
                    render_value("2", value)
                })
                .collect::<Result<Vec<_>>>()?;
            if append {
                for enumeral in enumerals {
                    if !record.enums.contains(&enumeral) {
                        record.enums.push(enumeral);
                    }
                }
            } else {
                record.enums = enumerals;
            }
        }
        RecordEdit::SetValue { index, value } => {
            let value = render_value(&record.header[1], value)?;
            match index {
                0 => record.values = vec![value],
                index if index <= record.values.len() => record.values[index - 1] = value,
                index if index == record.values.len() + 1 => record.values.push(value),
                _ => return Ok(EditedRecord::InvalidIndex),
            }
        }
        RecordEdit::Destroy { index } => {
            if index > record.values.len() {
                return Ok(EditedRecord::InvalidIndex);
            }
            if index == 0 || record.values.len() == 1 {
                return write(range, None);
            }
            record.values.remove(index - 1);
        }
    }
    write(range, Some(record))
}

// Fully deleting a CURRENT parameter removes it from the acquisition array.
// Keep the original groupings and recalculate the three common dimension values
// from the remaining saved values before installing the edited parameter tree.
pub(crate) fn remove_array_member(
    bytes: &[u8],
    removed: &str,
    receiver_limit: usize,
) -> Result<Option<Vec<u8>>> {
    let parameters = Parameters::load_bytes(bytes)?;
    let array = parameters.text("array").unwrap_or_default();
    if !array.split([',', '(', ')']).any(|name| name == removed) {
        return Ok(None);
    }
    let mut axes = Vec::<Vec<&str>>::new();
    let mut group = None::<Vec<&str>>;
    for item in array.split(',') {
        let (opened, item) = item
            .strip_prefix('(')
            .map_or((false, item), |item| (true, item));
        let (closed, item) = item
            .strip_suffix(')')
            .map_or((false, item), |item| (true, item));
        ensure!(
            !item.is_empty()
                && item
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "Invalid saved VNMR array member"
        );
        if opened {
            ensure!(group.is_none(), "Invalid nested VNMR array group");
            group = Some(Vec::new());
        }
        if let Some(members) = &mut group {
            members.push(item);
        } else {
            ensure!(!closed, "Unexpected close of VNMR array group");
            axes.push(vec![item]);
        }
        if closed {
            axes.push(
                group
                    .take()
                    .context("Unexpected close of VNMR array group")?,
            );
        }
    }
    ensure!(group.is_none(), "Unclosed VNMR array group");
    for axis in &mut axes {
        axis.retain(|&name| name != removed);
    }
    axes.retain(|axis| !axis.is_empty());
    let mut cycles = 1.0_f64;
    let mut dimensions = axes.len();
    for axis in &axes {
        let mut sizes = axis.iter().map(|name| {
            ensure!(
                !matches!(*name, "d2" | "d3" | "d4" | "d5"),
                "Array dimension recalculation for explicit indirect arrays is pending"
            );
            parameters
                .values(name)
                .map(<[_]>::len)
                .with_context(|| format!("Missing saved array member {name}"))
        });
        let width = sizes.next().expect("An axis has at least one member")?;
        for size in sizes {
            ensure!(
                size? == width,
                "Joint VNMR array members have different lengths"
            );
        }
        cycles *= width as f64;
    }
    for name in ["ni", "ni2", "ni3"] {
        if let Some(increments) = parameters.number(name).filter(|value| *value > 1.5) {
            cycles *= increments;
            dimensions += 1;
        }
    }
    let receivers = parameters
        .text("rcvrs")
        .unwrap_or_default()
        .bytes()
        .filter(|flag| matches!(flag, b'y' | b'Y'))
        .count()
        .min(receiver_limit)
        .max(1);
    let array = axes
        .into_iter()
        .map(|axis| {
            let names = axis.join(",");
            if axis.len() > 1 {
                format!("({names})")
            } else {
                names
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut updated = bytes.to_vec();
    for (name, value) in [
        ("array", Value::Text(array)),
        ("arraydim", Value::Real(cycles * receivers as f64)),
        ("arrayelemts", Value::Real(dimensions as f64)),
        ("acqcycles", Value::Real(cycles)),
    ] {
        updated = match edit_record(
            &updated,
            name,
            RecordEdit::SetValue {
                index: 1,
                value: &value,
            },
        )? {
            EditedRecord::Changed(bytes) => bytes,
            EditedRecord::Missing => match edit_record(
                &updated,
                name,
                RecordEdit::Create {
                    kind: "real",
                    initial: Some(&value),
                },
            )? {
                EditedRecord::Changed(bytes) => bytes,
                _ => bail!("Cannot create VNMR dimension parameter {name}"),
            },
            _ => bail!("Cannot set VNMR dimension parameter {name}"),
        };
    }
    Ok(Some(updated))
}
