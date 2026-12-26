// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use anyhow::{Context, Result, bail, ensure};
mod record_edit;
pub(crate) use record_edit::{
    EditedRecord, RecordEdit, edit_record, parameter_subtype_name, parse_parameter_subtype,
    remove_array_member,
};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const DATA: u16 = 0x01;
const SPECTRUM: u16 = 0x02;
const FLOAT: u16 = 0x08;
const COMPLEX: u16 = 0x10;
const HYPERCOMPLEX: u16 = 0x20;
const FILE_HEADER_BYTES: u64 = 32;
const BLOCK_HEADER_BYTES: u64 = 28;
const MAX_ELEMENTS: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct Dataset {
    pub directory: PathBuf,
    pub data_path: PathBuf,
    pub params: Parameters,
    pub parameter_bytes: Option<std::sync::Arc<[u8]>>,
    pub metadata_error: Option<String>,
    pub header: Header,
    pub(crate) data_identity: DataIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DataIdentity {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl DataIdentity {
    fn from_file(file: &File) -> Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    pub(crate) fn verify(self, file: &File, path: &Path) -> Result<()> {
        ensure!(
            self == Self::from_file(file)?,
            "VNMR data changed since opening {}. Reopen the experiment.",
            path.display()
        );
        Ok(())
    }
}

#[derive(Debug)]
pub struct Header {
    pub blocks: u64,
    pub traces_per_block: u64,
    pub(crate) elements: u64,
    element_bytes: u64,
    pub(crate) trace_bytes: u64,
    block_bytes: u64,
    pub(crate) headers_per_block: u64,
    pub status: u16,
}

pub struct Trace {
    pub points: Vec<Complex32>,
    pub complex: bool,
    pub transients: i32,
    pub scale: i16,
    pub(crate) acquired_lp: f32,
}

impl Trace {
    pub(crate) fn vnmr_fft_scale(&self, params: &Parameters) -> f32 {
        const VNMR_FT_SCALE: f32 = 5.0e-7;
        let transients = if params.text("wtfile") == Some("noCtScaling") {
            1.0
        } else {
            self.transients.max(1) as f32
        };
        2_f32.powi(i32::from(self.scale)) * VNMR_FT_SCALE / transients
    }
}

#[derive(Clone, Default, Debug)]
pub struct Parameters {
    values: BTreeMap<String, Vec<String>>,
    active: BTreeSet<String>,
    strings: BTreeSet<String>,
    subtypes: BTreeMap<String, i16>,
    limits: BTreeMap<String, (f64, f64, Option<f64>, bool)>,
    groups: BTreeMap<String, u8>,
}

fn i32_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

impl Header {
    fn read(file: &mut File) -> Result<Self> {
        let mut bytes = [0; FILE_HEADER_BYTES as usize];
        file.read_exact(&mut bytes)
            .context("Reading the VNMR file header")?;
        let positive = |offset| -> Result<u64> {
            let value = i32_at(&bytes, offset);
            ensure!(
                value > 0,
                "Invalid VNMR header value {value} at byte {offset}"
            );
            Ok(value as u64)
        };
        let header = Self {
            blocks: positive(0)?,
            traces_per_block: positive(4)?,
            elements: positive(8)?,
            element_bytes: positive(12)?,
            trace_bytes: positive(16)?,
            block_bytes: positive(20)?,
            status: u16_at(&bytes, 26),
            headers_per_block: (i32_at(&bytes, 28) as u32 & 0x0f) as u64,
        };
        ensure!(header.headers_per_block > 0, "Missing VNMR block headers");
        ensure!(
            matches!(header.element_bytes, 2 | 4),
            "Unsupported element width"
        );
        ensure!(
            header.elements <= MAX_ELEMENTS,
            "The trace is too large to display"
        );
        ensure!(
            header.elements * header.element_bytes == header.trace_bytes,
            "Trace size disagrees with the VNMR header"
        );
        ensure!(
            header.headers_per_block * BLOCK_HEADER_BYTES
                + header.traces_per_block * header.trace_bytes
                <= header.block_bytes,
            "Block size disagrees with the VNMR header"
        );
        ensure!(
            FILE_HEADER_BYTES + header.blocks * header.block_bytes <= file.metadata()?.len(),
            "VNMR data file is incomplete"
        );
        Ok(header)
    }

    pub fn trace_count(&self) -> u64 {
        self.blocks * self.traces_per_block
    }

    pub fn is_spectrum(&self) -> bool {
        self.status & SPECTRUM != 0
    }
}

impl Dataset {
    pub fn open(path: &Path) -> Result<Self> {
        let (directory, data_path) = if path.is_dir() {
            (path.to_owned(), path.join("fid"))
        } else {
            (
                path.parent()
                    .context("Expected an experiment folder or a VNMR data file")?
                    .to_owned(),
                path.to_owned(),
            )
        };
        let mut file =
            File::open(&data_path).with_context(|| format!("Opening {}", data_path.display()))?;
        let data_identity = DataIdentity::from_file(&file)?;
        let header = Header::read(&mut file)?;
        let parameter_root = if directory.file_name().is_some_and(|name| name == "datdir") {
            directory.parent().unwrap_or(&directory)
        } else {
            &directory
        };
        let parameter_path = parameter_root.join("procpar");
        let metadata = Parameters::read_bytes(&parameter_path).and_then(|bytes| {
            let params = Parameters::load_bytes(&bytes)
                .with_context(|| format!("Reading {}", parameter_path.display()))?;
            Ok((params, bytes))
        });
        let (params, parameter_bytes, metadata_error) = match metadata {
            Ok((params, bytes)) => (params, Some(bytes.into()), None),
            Err(error) => (Parameters::default(), None, Some(format!("{error:#}"))),
        };
        data_identity.verify(&file, &data_path)?;
        Ok(Self {
            directory,
            data_path,
            params,
            parameter_bytes,
            metadata_error,
            header,
            data_identity,
        })
    }

    pub fn trace(&self, index: u64) -> Result<Trace> {
        let info = &self.header;
        ensure!(index < info.trace_count(), "Trace number is out of range");
        let mut file = File::open(&self.data_path)?;
        self.data_identity.verify(&file, &self.data_path)?;
        let block_offset = FILE_HEADER_BYTES + index / info.traces_per_block * info.block_bytes;
        file.seek(SeekFrom::Start(block_offset))?;
        let mut block = [0; BLOCK_HEADER_BYTES as usize];
        file.read_exact(&mut block)?;
        let status = u16_at(&block, 2);
        ensure!(status & DATA != 0, "This VNMR block contains no data");
        ensure!(
            (info.status | status) & HYPERCOMPLEX == 0,
            "Hypercomplex traces require multidimensional processing"
        );
        // Raw VNMR FIDs store real/imaginary pairs even when legacy writers omit S_COMPLEX.
        let complex = !info.is_spectrum() || (status | info.status) & COMPLEX != 0;
        ensure!(
            !complex || info.elements.is_multiple_of(2),
            "A complex trace has an odd element count"
        );
        let transients = i32_at(&block, 8);
        let scale = i16::from_be_bytes(block[..2].try_into().unwrap());
        let trace_offset = block_offset
            + info.headers_per_block * BLOCK_HEADER_BYTES
            + index % info.traces_per_block * info.trace_bytes;
        file.seek(SeekFrom::Start(trace_offset))?;
        let mut bytes = vec![0; info.trace_bytes as usize];
        file.read_exact(&mut bytes)?;
        self.data_identity.verify(&file, &self.data_path)?;
        let mut values = bytes.chunks_exact(info.element_bytes as usize).map(|part| {
            match (info.element_bytes, status & FLOAT != 0) {
                (4, true) => f32::from_be_bytes(part.try_into().unwrap()),
                (4, false) => i32::from_be_bytes(part.try_into().unwrap()) as f32,
                (2, false) => f32::from(i16::from_be_bytes(part.try_into().unwrap())),
                _ => f32::NAN,
            }
        });
        let mut points = Vec::with_capacity(info.elements as usize / if complex { 2 } else { 1 });
        while let Some(re) = values.next() {
            let im = if complex { values.next().unwrap() } else { 0.0 };
            ensure!(
                re.is_finite() && im.is_finite(),
                "Trace contains an invalid sample"
            );
            points.push(Complex32::new(re, im));
        }
        Ok(Trace {
            points,
            complex,
            transients,
            scale,
            acquired_lp: f32::from_be_bytes(block[12..16].try_into().unwrap()),
        })
    }
}

impl Parameters {
    pub fn open(path: &Path) -> Result<Self> {
        let text = Self::read_bytes(path)?;
        Self::load_bytes(&text).with_context(|| format!("Reading {}", path.display()))
    }

    pub(crate) fn open_with_unique_numeric_record(path: &Path, name: &str) -> Result<Self> {
        let bytes = Self::read_bytes(path)?;
        let (text, _) = decode_archive_records(&bytes);
        let mut records = parameter_records_for_edit(&text, Some(name))
            .with_context(|| format!("Validate the {name} record in {}", path.display()))?;
        if let Some((_, range)) = records.remove(name) {
            let mut header = Tokens::new(&text[range]);
            header.next()?;
            header.next()?;
            ensure!(
                header.next()?.as_deref() == Some("1"),
                "The {name} value in {} must be numeric",
                path.display()
            );
        }
        Self::parse(&text).with_context(|| format!("Reading {}", path.display()))
    }

    pub(crate) fn read_bytes(path: &Path) -> Result<Vec<u8>> {
        use std::io::Read;
        const LIMIT: u64 = 8 * 1024 * 1024;
        let file = fs::File::open(path).with_context(|| format!("Opening {}", path.display()))?;
        let mut text = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut text)?;
        ensure!(text.len() as u64 <= LIMIT, "Parameter file is too large");
        Ok(text)
    }

    pub(crate) fn load_bytes(text: &[u8]) -> Result<Self> {
        match std::str::from_utf8(text) {
            Ok(text) => Self::parse(text),
            Err(_) => Self::parse(&text.iter().copied().map(char::from).collect::<String>()),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let mut tokens = Tokens::new(text);
        let mut values_by_name = BTreeMap::new();
        let mut active = BTreeSet::new();
        let mut strings = BTreeSet::new();
        let mut subtypes = BTreeMap::new();
        let mut limits = BTreeMap::new();
        let mut groups = BTreeMap::new();
        while let Some(name) = tokens.next()? {
            let (mut min, mut max, mut step, mut indexed) = (None, None, None, false);
            for index in 0..10 {
                let value = tokens
                    .next()?
                    .with_context(|| format!("Incomplete procpar header for {name}"))?;
                if index == 0
                    && let Ok(subtype) = value.parse()
                {
                    subtypes.insert(name.clone(), subtype);
                }
                if index == 1 && value == "2" {
                    strings.insert(name.clone());
                }
                match index {
                    2 => max = value.parse::<f64>().ok(),
                    3 => min = value.parse::<f64>().ok(),
                    4 => step = value.parse::<f64>().ok(),
                    5 => {
                        if let Ok(group) = value.parse() {
                            groups.insert(name.clone(), group);
                        }
                    }
                    7 => indexed = value.parse::<i32>().is_ok_and(|bits| bits & 8192 != 0),
                    _ => {}
                }
                if index == 8 && value == "1" {
                    active.insert(name.clone());
                }
            }
            if let Some((min, max)) = min.zip(max) {
                limits.insert(name.clone(), (min, max, step, indexed));
            }
            let count = tokens.count(&name)?;
            let mut values = Vec::new();
            for _ in 0..count {
                values.push(
                    tokens
                        .next()?
                        .with_context(|| format!("Missing value for {name}"))?,
                );
            }
            let enumeration_count = tokens.count(&name)?;
            for _ in 0..enumeration_count {
                ensure!(tokens.next()?.is_some(), "Missing enumeration for {name}");
            }
            values_by_name.insert(name, values);
        }
        Ok(Self {
            values: values_by_name,
            active,
            strings,
            subtypes,
            limits,
            groups,
        })
    }

    pub(crate) fn limit_report(&self, name: &str, system: Option<&Self>) -> Option<[f64; 4]> {
        let &(min, max, step, indexed) = self.limits.get(name)?;
        let step = step.unwrap_or_default();
        if !indexed {
            return Some([max, min, step, 0.0]);
        }
        let lookup = |key, index: f64| {
            system.and_then(|table| table.indexed_value(key, (index + 0.1).trunc()))
        };
        Some([
            lookup("parmax", max).unwrap_or(1.0e30),
            lookup("parmin", min).unwrap_or(-1.0e30),
            lookup("parstep", step).unwrap_or_default(),
            max,
        ])
    }

    pub(crate) fn bounds(&self, name: &str, system: &Self) -> Option<(f64, f64)> {
        let &(min, max, _, indexed) = self.limits.get(name)?;
        let (min, max) = if indexed {
            (
                system.indexed_value("parmin", min)?,
                system.indexed_value("parmax", max)?,
            )
        } else {
            (min, max)
        };
        (min.is_finite() && max.is_finite() && min <= max).then_some((min, max))
    }

    pub(crate) fn step(&self, name: &str, system: &Self) -> Option<f64> {
        let &(_, _, step, indexed) = self.limits.get(name)?;
        let step = step?;
        let value = if indexed {
            system.indexed_value("parstep", step)?
        } else {
            step
        };
        value.is_finite().then_some(value)
    }

    fn indexed_value(&self, name: &str, index: f64) -> Option<f64> {
        if index < 1.0 || index.fract() != 0.0 {
            return None;
        }
        self.values(name)?.get(index as usize - 1)?.parse().ok()
    }

    pub fn values(&self, key: &str) -> Option<&[String]> {
        self.values.get(key).map(Vec::as_slice)
    }

    pub fn set(&mut self, key: &str, value: String) {
        self.values.insert(key.to_owned(), vec![value]);
        self.active.insert(key.to_owned());
    }

    pub fn set_active(&mut self, key: &str, enabled: bool) {
        if enabled {
            self.active.insert(key.to_owned());
        } else {
            self.active.remove(key);
        }
    }

    pub(crate) fn subtype(&self, name: &str) -> Option<i16> {
        self.subtypes.get(name).copied()
    }

    pub(crate) fn is_pulse(&self, name: &str) -> bool {
        self.subtype(name) == Some(6)
    }

    pub fn is_string(&self, key: &str) -> bool {
        self.strings.contains(key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.values.get(key)?.first().map(String::as_str)
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.text(key)?
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
    }

    pub fn is_active(&self, key: &str) -> bool {
        self.active.contains(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.values
            .iter()
            .map(|(name, values)| (name.as_str(), values.as_slice()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub(crate) fn group(&self, name: &str) -> Option<u8> {
        self.groups.get(name).copied()
    }

    pub(crate) fn overlay_processing(&mut self, current: &Self) {
        self.overlay_groups(current, processing_group);
    }

    pub(crate) fn overlay_groups(&mut self, current: &Self, accepts: impl Fn(u8) -> bool) {
        self.overlay_records(current, |_, group| accepts(group));
    }

    pub(crate) fn overlay_records(&mut self, current: &Self, accepts: impl Fn(&str, u8) -> bool) {
        for (name, group) in current
            .groups
            .iter()
            .filter(|(name, group)| accepts(name, **group))
        {
            self.values
                .insert(name.clone(), current.values[name].clone());
            self.groups.insert(name.clone(), *group);
            self.set_active(name, current.is_active(name));
            self.strings.remove(name);
            if current.is_string(name) {
                self.strings.insert(name.clone());
            }
            self.subtypes.remove(name);
            if let Some(subtype) = current.subtype(name) {
                self.subtypes.insert(name.clone(), subtype);
            }
            self.limits.remove(name);
            if let Some(limits) = current.limits.get(name) {
                self.limits.insert(name.clone(), *limits);
            }
        }
    }
}

pub(crate) fn processing_group(group: u8) -> bool {
    matches!(group, 3 | 4)
}

pub(crate) fn overlay_archive_parameters(
    base: &[u8],
    overlay: &[u8],
    accepts: impl Fn(u8) -> bool,
) -> Result<Vec<u8>> {
    overlay_archive_records(base, overlay, |_, group| accepts(group))
}
pub(crate) fn overlay_archive_records(
    base: &[u8],
    overlay: &[u8],
    accepts: impl Fn(&str, u8) -> bool,
) -> Result<Vec<u8>> {
    let (acquired, legacy_encoding) = decode_archive_records(base);
    let (current, _) = decode_archive_records(overlay);
    let mut acquired = acquired.into_owned();
    let mut records = parameter_records(&current)?;
    records.retain(|name, (group, _)| accepts(name, *group));
    let mut replacements = parameter_records(&acquired)?
        .into_iter()
        .filter_map(|(name, (_, acquired))| {
            let (_, current) = records.remove(&name)?;
            Some((acquired, current))
        })
        .collect::<Vec<_>>();
    replacements.sort_by_key(|(acquired, _)| acquired.start);
    for (destination, source) in replacements.into_iter().rev() {
        acquired.replace_range(destination, &current[source]);
    }
    for (_, source) in records.into_values() {
        acquired.push('\n');
        acquired.push_str(&current[source]);
        acquired.push('\n');
    }
    if legacy_encoding
        && acquired
            .chars()
            .all(|character| u32::from(character) <= 255)
    {
        Ok(acquired.chars().map(|character| character as u8).collect())
    } else {
        Ok(acquired.into_bytes())
    }
}

fn decode_archive_records(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.into(), false),
        Err(_) => (
            bytes
                .iter()
                .copied()
                .map(char::from)
                .collect::<String>()
                .into(),
            true,
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportMode {
    Merge,
    Reset,
    Values,
    NewOnly,
}

pub(crate) fn import_archive_records(
    base: &[u8],
    incoming: &[u8],
    mode: ImportMode,
    group: Option<u8>,
) -> Result<(Vec<u8>, Vec<String>)> {
    let old = Parameters::load_bytes(base)?;
    let new = Parameters::load_bytes(incoming)?;
    let selected = new
        .iter()
        .filter(|(name, values)| {
            group.is_none_or(|group| new.group(name) == Some(group))
                && match mode {
                    ImportMode::Values => {
                        !values.is_empty()
                            && old.values(name).is_some()
                            && old.is_string(name) == new.is_string(name)
                    }
                    ImportMode::NewOnly => old.values(name).is_none(),
                    ImportMode::Merge | ImportMode::Reset => true,
                }
        })
        .map(|(name, _)| name.to_owned())
        .collect::<BTreeSet<_>>();
    let updated = match mode {
        ImportMode::Values => replace_archive_values(base, incoming, &selected)?,
        ImportMode::Reset => {
            overlay_archive_records(&[], incoming, |name, _| selected.contains(name))?
        }
        _ => overlay_archive_records(base, incoming, |name, _| selected.contains(name))?,
    };
    let mut changed = selected;
    if mode == ImportMode::Reset {
        changed.extend(old.iter().map(|(name, _)| name.to_owned()));
    }
    Ok((updated, changed.into_iter().collect()))
}

pub(crate) fn copy_archive_record(
    base: &[u8],
    incoming: &[u8],
    from: &str,
    to: &str,
) -> Result<Option<Vec<u8>>> {
    let mut name = to.bytes();
    ensure!(
        name.next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
            && name.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        "Invalid VNMR destination parameter name {to:?}"
    );
    let (source, source_legacy) = decode_archive_records(incoming);
    let Some((_, range)) = parameter_records_for_edit(&source, Some(from))?.remove(from) else {
        return Ok(None);
    };
    let recorded = &source[range];
    let remainder = recorded
        .strip_prefix(from)
        .context("Invalid VNMR source parameter name")?;
    let renamed = format!("{to}{remainder}\n");
    let (destination, _) = decode_archive_records(base);
    parameter_records_for_edit(&destination, Some(to))?;
    let copied = overlay_archive_records(base, renamed.as_bytes(), |name, _| name == to)?;
    let copied = if source_legacy && base.is_ascii() {
        let text = std::str::from_utf8(&copied)?;
        text.chars().map(|character| character as u8).collect()
    } else {
        copied
    };
    Ok(Some(copied))
}

fn replace_archive_values(
    base: &[u8],
    incoming: &[u8],
    selected: &BTreeSet<String>,
) -> Result<Vec<u8>> {
    fn value_range(record: &str) -> Result<std::ops::Range<usize>> {
        let mut tokens = Tokens::new(record);
        for _ in 0..11 {
            ensure!(tokens.next()?.is_some(), "Incomplete procpar record");
        }
        let start = tokens.range.end;
        for _ in 0..tokens.count("parameter")? {
            ensure!(tokens.next()?.is_some(), "Incomplete procpar values");
        }
        Ok(start..tokens.range.end)
    }

    let (base, legacy) = decode_archive_records(base);
    let (incoming, _) = decode_archive_records(incoming);
    let additions = parameter_records(&incoming)?;
    let mut replacements = Vec::new();
    for (name, (_, record)) in parameter_records(&base)? {
        if selected.contains(&name) {
            let values = value_range(&base[record.clone()])?;
            let new = &incoming[additions[&name].1.clone()];
            replacements.push((
                record.start + values.start..record.start + values.end,
                &new[value_range(new)?],
            ));
        }
    }
    replacements.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut updated = base.into_owned();
    for (range, values) in replacements {
        updated.replace_range(range, values);
    }
    if legacy && updated.chars().all(|c| u32::from(c) <= 255) {
        Ok(updated.chars().map(|c| c as u8).collect())
    } else {
        Ok(updated.into_bytes())
    }
}

fn protection_records(text: &str) -> Result<BTreeMap<String, (i32, std::ops::Range<usize>)>> {
    parameter_records(text)?
        .into_iter()
        .map(|(name, (_, record))| {
            let mut tokens = Tokens::new(&text[record.clone()]);
            let value = (0..9)
                .try_fold(None, |_, _| tokens.next())?
                .context("Missing protection mask")?;
            let mask = value
                .parse()
                .with_context(|| format!("Invalid protection mask for {name}"))?;
            let offset = record.start;
            Ok((
                name,
                (mask, offset + tokens.range.start..offset + tokens.range.end),
            ))
        })
        .collect()
}

pub(crate) fn archive_protection_masks(bytes: &[u8]) -> Result<BTreeMap<String, i32>> {
    let (text, _) = decode_archive_records(bytes);
    Ok(protection_records(&text)?
        .into_iter()
        .map(|(name, (mask, _))| (name, mask))
        .collect())
}

pub(crate) fn edit_archive_protection_masks(
    bytes: &[u8],
    changes: &BTreeMap<String, i32>,
) -> Result<Vec<u8>> {
    let (text, legacy) = decode_archive_records(bytes);
    let mut edits = protection_records(&text)?
        .into_iter()
        .filter_map(|(name, (_, range))| changes.get(&name).map(|mask| (range, mask)))
        .collect::<Vec<_>>();
    edits.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = text.into_owned();
    for (range, mask) in edits {
        text.replace_range(range, &mask.to_string());
    }
    if legacy {
        Ok(text.chars().map(|character| character as u8).collect())
    } else {
        Ok(text.into_bytes())
    }
}

// The source and destination protection masks both govern which records rtx
// imports. Other protection flags and record attributes pass through intact.
pub(crate) fn merge_locked_archive_records(
    base: &[u8],
    incoming: &[u8],
    replace_unlocked: bool,
    clear_lock: bool,
) -> Result<(Vec<u8>, Vec<String>)> {
    const PARAMETER_LOCK: i32 = 16_384;
    let (destination, _) = decode_archive_records(base);
    let (source, _) = decode_archive_records(incoming);
    let destination = protection_records(&destination)?;
    let mut selected = BTreeSet::new();
    let mut mask_edits = Vec::new();
    for (name, (mask, range)) in protection_records(&source)? {
        if destination
            .get(&name)
            .is_some_and(|(mask, _)| mask & PARAMETER_LOCK != 0)
            || !replace_unlocked && mask & PARAMETER_LOCK == 0
        {
            continue;
        }
        selected.insert(name);
        if clear_lock && mask & PARAMETER_LOCK != 0 {
            mask_edits.push((range, mask & !PARAMETER_LOCK));
        }
    }
    if selected.is_empty() {
        return Ok((base.to_vec(), Vec::new()));
    }
    let mut source = source.into_owned();
    mask_edits.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, mask) in mask_edits {
        source.replace_range(range, &mask.to_string());
    }
    let merged =
        overlay_archive_records(base, source.as_bytes(), |name, _| selected.contains(name))?;
    Ok((merged, selected.into_iter().collect()))
}

fn parameter_records(text: &str) -> Result<BTreeMap<String, (u8, std::ops::Range<usize>)>> {
    parameter_records_for_edit(text, None)
}

fn parameter_records_for_edit(
    text: &str,
    edited: Option<&str>,
) -> Result<BTreeMap<String, (u8, std::ops::Range<usize>)>> {
    let mut tokens = Tokens::new(text);
    let mut records = BTreeMap::new();
    while let Some(name) = tokens.next()? {
        let start = tokens.range.start;
        let mut group = 0;
        for index in 0..10 {
            let value = tokens
                .next()?
                .with_context(|| format!("Incomplete procpar header for {name}"))?;
            if index == 5 {
                group = value.parse().unwrap_or_default();
            }
        }
        for section in ["value", "enumeration"] {
            for _ in 0..tokens.count(&name)? {
                ensure!(tokens.next()?.is_some(), "Missing {section} for {name}");
            }
        }
        ensure!(
            edited != Some(name.as_str()) || !records.contains_key(&name),
            "Cannot edit duplicated VNMR parameter {name:?}"
        );
        records.insert(name, (group, start..tokens.range.end));
    }
    Ok(records)
}

pub(crate) fn apply_numeric_overrides(
    source: Vec<u8>,
    changes: &BTreeMap<String, f64>,
) -> Result<Vec<u8>> {
    apply_scalar_overrides(source, changes, None)
}

pub(crate) fn apply_scalar_overrides(
    source: Vec<u8>,
    changes: &BTreeMap<String, f64>,
    text_change: Option<(&str, &str)>,
) -> Result<Vec<u8>> {
    if changes.is_empty() && text_change.is_none() {
        return Ok(source);
    }
    let (mut text, legacy_encoding) = match String::from_utf8(source) {
        Ok(text) => (text, false),
        Err(error) => (
            error.into_bytes().into_iter().map(char::from).collect(),
            true,
        ),
    };
    let mut tokens = Tokens::new(&text);
    let mut edits = Vec::new();
    while let Some(name) = tokens.next()? {
        tokens.next()?;
        let kind = tokens.next()?;
        for _ in 0..8 {
            tokens.next()?;
        }
        let count = tokens.count(&name)?;
        let replacement = if let Some(value) = changes.get(&name) {
            Some(("1", value.to_string()))
        } else if let Some((key, value)) = text_change.filter(|(key, _)| *key == name) {
            ensure!(
                value.bytes().all(|byte| byte.is_ascii_alphanumeric()),
                "Invalid text value for {key}"
            );
            Some(("2", format!("\"{value}\"")))
        } else {
            None
        };
        if let Some((expected_kind, value)) = replacement {
            ensure!(
                kind.as_deref() == Some(expected_kind) && count == 1,
                "{name} must be a scalar parameter of the requested type"
            );
            tokens
                .next()?
                .with_context(|| format!("Missing current value of {name}"))?;
            edits.push((tokens.range.clone(), value));
        } else {
            for _ in 0..count {
                tokens.next()?;
            }
        }
        let enumerated = tokens.count(&name)?;
        for _ in 0..enumerated {
            tokens.next()?;
        }
    }
    ensure!(
        edits.len() == changes.len() + usize::from(text_change.is_some()),
        "The experiment's acquisition parameters changed after it was opened"
    );
    for (range, value) in edits.into_iter().rev() {
        text.replace_range(range, &value);
    }
    Ok(if legacy_encoding {
        text.chars().map(|ch| ch as u8).collect()
    } else {
        text.into_bytes()
    })
}

pub(crate) fn edit_archive_parameters(
    input: Vec<u8>,
    changes: &BTreeMap<String, crate::magic::Value>,
    activation: &BTreeMap<String, bool>,
    acquired: bool,
) -> Result<Vec<u8>> {
    use crate::magic::Value;
    if changes.is_empty() && activation.is_empty() {
        return Ok(input);
    }
    let (mut text, legacy) = match String::from_utf8(input) {
        Ok(text) => (text, false),
        Err(error) => (
            error.into_bytes().into_iter().map(char::from).collect(),
            true,
        ),
    };
    let format_value = |value: &Value| -> Result<(&str, String)> {
        match value {
            Value::Real(number) => {
                ensure!(
                    number.is_finite(),
                    "Use a finite VNMR archive parameter value"
                );
                Ok(("1", number.to_string()))
            }
            Value::Text(text) => {
                ensure!(
                    text.chars()
                        .all(|ch| !matches!(ch, '\\' | '\0' | '\r' | '\n')
                            && (!legacy || u32::from(ch) <= 255)),
                    "Cannot encode the edited VNMR archive parameter"
                );
                Ok(("2", format!("\"{}\"", text.replace('"', r#"\""#))))
            }
        }
    };
    let mut tokens = Tokens::new(&text);
    let mut seen = BTreeSet::new();
    let mut patches = Vec::new();
    while let Some(name) = tokens.next()? {
        tokens.next()?;
        let kind = tokens.next()?;
        for _ in 0..3 {
            tokens.next()?;
        }
        let group = tokens.next()?;
        tokens.next()?;
        tokens.next()?;
        // Preserve acquired settings in svf. VNMR overlays only the current
        // processing and display groups on the acquired parameter tree.
        let editable = !acquired || matches!(group.as_deref(), Some("3" | "4"));
        let replacement = changes.get(&name).filter(|_| editable);
        tokens
            .next()?
            .context("Missing saved VNMR parameter activation")?;
        if let Some(on) = activation
            .get(&name)
            .copied()
            .filter(|_| editable)
            .or_else(|| replacement.is_some().then_some(true))
        {
            patches.push((tokens.range.clone(), usize::from(on).to_string()));
        }
        tokens.next()?;
        let count = tokens.count(&name)?;
        if let Some(replacement) = replacement {
            let (new_kind, value) = format_value(replacement)?;
            ensure!(
                kind.as_deref() == Some(new_kind) && count > 0,
                "Cannot save edited type of {name}"
            );
            tokens
                .next()?
                .context("Missing value in saved VNMR parameter")?;
            patches.push((tokens.range.clone(), value));
            for _ in 1..count {
                tokens.next()?;
            }
        } else {
            for _ in 0..count {
                tokens.next()?;
            }
        }
        let enums = tokens.count(&name)?;
        for _ in 0..enums {
            tokens.next()?;
        }
        seen.insert(name);
    }
    for (range, replacement) in patches.into_iter().rev() {
        text.replace_range(range, &replacement);
    }
    for (name, value) in changes.iter().filter(|(name, _)| !seen.contains(*name)) {
        ensure!(
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "Invalid new VNMR archive parameter name"
        );
        let (kind, value) = format_value(value)?;
        let active = usize::from(activation.get(name).copied().unwrap_or(true));
        let numeric_range = if kind == "1" {
            "1e30 -1e30 0"
        } else {
            "256 0 0"
        };
        text.push_str(&format!(
            "\n{name} {kind} {kind} {numeric_range} 3 1 0 {active} 64\n1 {value}\n0\n"
        ));
    }
    Ok(if legacy {
        text.chars().map(|ch| ch as u8).collect()
    } else {
        text.into_bytes()
    })
}

struct Tokens<'a> {
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    range: std::ops::Range<usize>,
    length: usize,
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            chars: text.char_indices().peekable(),
            range: 0..0,
            length: text.len(),
        }
    }

    fn next(&mut self) -> Result<Option<String>> {
        while self.chars.peek().is_some_and(|(_, ch)| ch.is_whitespace()) {
            self.chars.next();
        }
        let Some((start, first)) = self.chars.next() else {
            return Ok(None);
        };
        let mut token = String::new();
        if first == '"' {
            while let Some((position, ch)) = self.chars.next() {
                match ch {
                    '"' => {
                        self.range = start..position + 1;
                        return Ok(Some(token));
                    }
                    '\\' if self.chars.peek().is_some_and(|(_, ch)| *ch == '"') => {
                        token.push(self.chars.next().unwrap().1)
                    }
                    _ => token.push(ch),
                }
            }
            bail!("Unterminated quoted procpar value");
        }
        token.push(first);
        while self.chars.peek().is_some_and(|(_, ch)| !ch.is_whitespace()) {
            token.push(self.chars.next().unwrap().1);
        }
        self.range = start..self.chars.peek().map_or(self.length, |(index, _)| *index);
        Ok(Some(token))
    }

    fn count(&mut self, name: &str) -> Result<usize> {
        let count = self
            .next()?
            .with_context(|| format!("Missing value count for {name}"))?
            .parse::<usize>()
            .with_context(|| format!("Invalid value count for {name}"))?;
        ensure!(count <= 1_000_000, "Parameter {name} has too many values");
        Ok(count)
    }
}

pub fn transform(trace: &Trace) -> Result<Vec<Complex32>> {
    transform_with(trace, None, None)
}

pub fn transform_with(
    trace: &Trace,
    complex_size: Option<usize>,
    weighting: Option<Vec<f32>>,
) -> Result<Vec<Complex32>> {
    let size = fft_size(trace, complex_size)?;
    ensure!(
        size >= trace.points.len(),
        "fn is smaller than np for this trace"
    );
    let mut spectrum = trace.points.clone();
    if let Some(weights) = weighting {
        ensure!(
            weights.len() == spectrum.len(),
            "Weighting and FID sample counts differ"
        );
        for (sample, weight) in spectrum.iter_mut().zip(weights) {
            *sample *= weight;
        }
    }
    Ok(fft(spectrum, size))
}

pub(crate) struct Processing {
    pub params: Parameters,
    pub weighted: bool,
    pub dc: Option<bool>,
}

impl Processing {
    pub fn transform(
        &self,
        trace: &Trace,
        points: Option<usize>,
        ddr: bool,
    ) -> Result<Vec<Complex32>> {
        let size = fft_size(trace, points)?;
        let params = &self.params;
        let frequency =
            params.is_active("lsfrq") && params.number("lsfrq").is_some_and(|hz| hz.abs() >= 0.01);
        let sweep = params.number("sw").filter(|value| *value > 0.0);
        ensure!(
            sweep.is_some() || !(self.weighted || frequency),
            "Weighting and frequency shifts require a positive sweep width"
        );
        let sweep = sweep.unwrap_or(1.0);
        let dc = self.dc.unwrap_or_else(|| {
            params
                .text("dc1d")
                .map_or(!ddr, |mode| mode.starts_with('y'))
        });
        let correction = crate::time_domain::TimeDomain::new(
            params,
            "",
            trace.points.len(),
            size,
            sweep,
            true,
            dc,
        )?;
        let mut spectrum = trace.points.clone();
        let scale = trace.vnmr_fft_scale(params);
        for point in &mut spectrum {
            *point *= scale;
        }
        spectrum.resize(spectrum.len().max(size), Complex32::default());
        correction.apply(&mut spectrum);
        let mut extent = correction.used();
        if let Some(prediction) = crate::prediction::Prediction::direct(params, extent, size)? {
            prediction.extend(&mut spectrum)?;
            extent = prediction.extent(extent);
        }
        if self.weighted || params.is_active("fpmult") || ddr {
            let weights = crate::two_d::weights(
                params,
                "",
                extent,
                sweep,
                self.weighted,
                if ddr { 0.5 } else { 1.0 },
            )?;
            for (sample, weight) in spectrum.iter_mut().zip(weights) {
                *sample *= weight;
            }
        }
        Ok(fft(spectrum, size))
    }
}

fn fft_size(trace: &Trace, requested: Option<usize>) -> Result<usize> {
    let size = requested.unwrap_or_else(|| trace.points.len().next_power_of_two());
    ensure!(
        size >= 2 && size.is_power_of_two() && trace.complex,
        "A complex, power-of-two transform is required"
    );
    ensure!(
        size <= MAX_ELEMENTS as usize,
        "The requested FFT exceeds the native processing limit"
    );
    Ok(size)
}

fn fft(mut spectrum: Vec<Complex32>, size: usize) -> Vec<Complex32> {
    spectrum.resize(size, Complex32::default());
    FftPlanner::new()
        .plan_fft_forward(size)
        .process(&mut spectrum);
    spectrum.rotate_left(size / 2);
    spectrum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_checked_in_archives_and_selects_individual_traces() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
        let sample = Dataset::open(&fixtures.join("common/fidlib/fid1d.fid")).unwrap();
        let trace = sample.trace(0).unwrap();
        assert_eq!(trace.points.len(), 16_384);
        assert_eq!(trace.transients, 8);
        assert!(sample.params.number("sw").unwrap() > 0.0);
        assert!(sample.metadata_error.is_none());
        assert_eq!(transform(&trace).unwrap().len(), 16_384);
        let multidimensional =
            Dataset::open(&fixtures.join("vjqa/vjtest/testinfo/dssltest.fid")).unwrap();
        assert_eq!(multidimensional.header.trace_count(), 256);
        assert_ne!(
            multidimensional.trace(0).unwrap().points,
            multidimensional.trace(255).unwrap().points
        );
        assert!(multidimensional.trace(256).is_err());
    }

    #[test]
    fn reproduces_the_reference_ft_peak_for_fid1d() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let dataset = Dataset::open(&fixture).unwrap();
        let trace = dataset.trace(0).unwrap();
        let bins = transform_with(&trace, Some(131_072), None).unwrap();
        let peak = bins
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.norm_sqr().total_cmp(&b.norm_sqr()))
            .unwrap()
            .0;
        // Measured with OpenVnmrJ ft on the same archive and fn = 262144.
        assert_eq!(peak, 106_229);
    }

    #[test]
    fn direct_fid_preprocessing_matches_openvnmrj() {
        let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let data = Dataset::open(&archive).unwrap();
        let trace = data.trace(0).unwrap();
        let mut params = data.params;
        for (name, value) in [("lsfid", "4"), ("phfid", "27"), ("lsfrq", "31.5")] {
            params.set(name, value.into());
        }
        let spectrum = Processing {
            params,
            weighted: false,
            dc: Some(true),
        }
        .transform(&trace, Some(1024), true)
        .unwrap();
        for (bin, expected) in [
            (0, [-0.0013328306, 0.00071220566]),
            (125, [-0.0018061233, 0.00037909858]),
            (511, [0.0030257744, 0.0022198204]),
            (931, [-0.0011167545, 0.00028103217]),
        ] {
            let [re, im] = expected;
            assert!((spectrum[bin] - Complex32::new(re, im)).norm() < 1e-7);
        }
        if let Some(directory) = std::env::var_os("RUSTNMRJ_REFERENCE_2D") {
            let spectrum_file = Path::new(&directory).join("direct-preprocess.dat");
            if spectrum_file.exists() {
                let original = Dataset::open(&spectrum_file).unwrap().trace(0).unwrap();
                let mut total = 0.0_f64;
                let mut error = 0.0_f64;
                assert_eq!(original.points.len(), spectrum.len());
                for (actual, expected) in spectrum.iter().zip(original.points) {
                    total += f64::from(expected.norm_sqr());
                    error += f64::from((*actual - expected).norm_sqr());
                }
                let relative = (error / total).sqrt();
                eprintln!("1D preprocessing relative RMS error {relative:.3e} across 1024 points");
                assert!(relative < 5e-6);
            }
        }
    }

    #[test]
    fn direct_linear_prediction_matches_openvnmrj() {
        let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let data = Dataset::open(&archive).unwrap();
        let trace = data.trace(0).unwrap();
        for (name, algorithm, forward, weighted, expected) in [
            (
                "lpar-forward",
                "lparfft",
                true,
                true,
                [0.04309064, -0.0032295058],
            ),
            (
                "ls-forward",
                "lpfft",
                true,
                false,
                [0.043296613, -0.000601728],
            ),
            (
                "ls-back",
                "lpfft",
                false,
                false,
                [0.042531703, -0.0009300129],
            ),
            (
                "lp-combined",
                "lpfft",
                false,
                false,
                [0.042531703, -0.0009300129],
            ),
        ] {
            let mut params = data.params.clone();
            let (first_fit, first_extension, count) = if forward {
                ("16384", "16385", "512")
            } else {
                ("9", "8", "8")
            };
            for (key, value) in [
                ("proc", "lp"),
                ("lpalg", algorithm),
                ("lpopt", if forward { "f" } else { "b" }),
                ("strtlp", first_fit),
                ("strtext", first_extension),
                ("lpext", count),
                ("lpfilt", "8"),
                ("lpnupts", "256"),
                ("lb", "2"),
            ] {
                params.set(key, value.into());
            }
            if name == "lp-combined" {
                for (key, value) in [
                    ("lpalg", "lparfft"),
                    ("lpopt", "f"),
                    ("strtlp", "16384"),
                    ("strtext", "16385"),
                    ("lpext", "512"),
                ] {
                    params.values.get_mut(key).unwrap().push(value.into());
                }
            }
            let spectrum = Processing {
                params,
                weighted,
                dc: Some(false),
            }
            .transform(&trace, Some(32_768), true)
            .unwrap();
            assert!(
                (spectrum[13054] - Complex32::new(expected[0], expected[1])).norm() < 2e-6,
                "{name}: {:?}",
                spectrum[13054]
            );
            if let Some(directory) = std::env::var_os("RUSTNMRJ_REFERENCE_2D") {
                let path = Path::new(&directory).join(format!("{name}.dat"));
                if path.is_file() {
                    let original = Dataset::open(&path).unwrap().trace(0).unwrap();
                    let mut total = 0.0_f64;
                    let mut error = 0.0_f64;
                    assert_eq!(original.points.len(), spectrum.len());
                    for (actual, expected) in spectrum.iter().zip(original.points) {
                        total += f64::from(expected.norm_sqr());
                        error += f64::from((*actual - expected).norm_sqr());
                    }
                    let relative = (error / total).sqrt();
                    eprintln!(
                        "{name} relative RMS error {relative:.3e} across {} points",
                        spectrum.len()
                    );
                    assert!(relative < 1e-5, "{name}: {relative}");
                }
            }
        }
    }

    #[test]
    fn detects_the_frequency_of_a_synthetic_signal() {
        let trace = Trace {
            points: (0..32)
                .map(|n| Complex32::from_polar(1.0, n as f32 * std::f32::consts::TAU * 3.0 / 32.0))
                .collect(),
            complex: true,
            transients: 1,
            scale: 0,
            acquired_lp: 0.0,
        };
        let bins = transform(&trace).unwrap();
        let peak = bins
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.norm().total_cmp(&b.norm()))
            .unwrap();
        assert_eq!(peak.0, 19);
    }

    #[test]
    fn rejects_truncated_archive_and_parses_quoted_array() {
        let mut file = tempfile::tempfile().unwrap();
        use std::io::Write;
        file.write_all(&[0; 24]).unwrap();
        file.rewind().unwrap();
        assert!(Header::read(&mut file).is_err());
        let params =
            Parameters::parse("tn 2 2 0 0 0 0 0 0 0 0\n2 \"H 1\" \"C 13\"\n2 \"H 1\" \"C 13\"")
                .unwrap();
        assert_eq!(params.text("tn"), Some("H 1"));
    }
}
