// SPDX-License-Identifier: Apache-2.0

use crate::{fid::Dataset, magic::Value};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File},
    io::{self, Write},
    os::unix::{ffi::OsStrExt, fs::symlink},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    Fid,
    Parameters,
}

impl Kind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Fid => "fid",
            Self::Parameters => "par",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fid => "VNMR FID",
            Self::Parameters => "VNMR Parameters",
        }
    }

    fn files(self) -> &'static [&'static str] {
        match self {
            Self::Fid => &["fid", "procpar", "text", "log", "sampling.sch"],
            Self::Parameters => &["procpar", "text"],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Existing {
    #[default]
    Refuse,
    Force,
    Replace,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Save {
    pub path: Option<PathBuf>,
    pub existing: Existing,
    pub omit_log: bool,
}

pub(crate) struct Source {
    pub procpar: PathBuf,
    pub parameter_bytes: Option<std::sync::Arc<[u8]>>,
    pub fid: Option<(PathBuf, crate::fid::DataIdentity)>,
    pub current: Option<(PathBuf, std::sync::Arc<[u8]>)>,
}

impl Dataset {
    pub fn fid_archive_source(&self) -> Result<Source> {
        ensure!(
            !self.header.is_spectrum(),
            "Open an acquired FID before using svf"
        );
        Ok(Source {
            procpar: self.directory.join("procpar"),
            parameter_bytes: self.parameter_bytes.clone(),
            fid: Some((self.data_path.clone(), self.data_identity)),
            current: None,
        })
    }
}

impl Source {
    pub fn save(
        &self,
        path: &Path,
        options: &Save,
        edits: &BTreeMap<String, Value>,
        active: &BTreeMap<String, bool>,
    ) -> Result<PathBuf> {
        let kind = self.fid.as_ref().map_or(Kind::Parameters, |_| Kind::Fid);
        let source_directory = self
            .procpar
            .parent()
            .context("Missing source experiment directory")?;
        let archive = destination(path, kind)?;
        let parent = archive.parent().context("Missing VNMR archive directory")?;
        let exists = match fs::symlink_metadata(&archive) {
            Ok(metadata) => {
                ensure!(
                    metadata.is_dir() && options.existing != Existing::Refuse,
                    "Archive already exists at {}",
                    archive.display()
                );
                ensure!(
                    !self.procpar.canonicalize()?.starts_with(&archive)
                        && !source_directory.canonicalize()?.starts_with(&archive),
                    "Choose an archive outside the currently opened experiment"
                );
                if let Some((fid, _)) = &self.fid {
                    ensure!(
                        !fid.canonicalize()?.starts_with(&archive),
                        "Choose an archive outside the currently opened experiment"
                    );
                }
                if let Some((current, _)) = &self.current {
                    let directory = current
                        .parent()
                        .context("Missing recalled parameter directory")?;
                    ensure!(
                        !current.canonicalize()?.starts_with(&archive)
                            && !directory.canonicalize()?.starts_with(&archive),
                        "Choose an archive outside the currently recalled parameter set"
                    );
                }
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error).context("Inspect VNMR archive destination"),
        };
        let staging = tempfile::Builder::new()
            .prefix(".vnmr-save-")
            .tempdir_in(parent)?;
        let staging_path = staging.path();
        if exists && options.existing == Existing::Replace {
            for entry in fs::read_dir(&archive)? {
                let entry = entry?;
                if !kind.files().iter().any(|name| entry.file_name() == *name)
                    || options.omit_log && entry.file_name() == "log"
                {
                    preserve(&entry.path(), &staging_path.join(entry.file_name()))?;
                }
            }
        }
        if let Some((fid, identity)) = &self.fid {
            let mut source = File::open(fid).with_context(|| format!("Open {}", fid.display()))?;
            identity.verify(&source, fid)?;
            let mut copy = File::create(staging_path.join("fid"))?;
            io::copy(&mut source, &mut copy)?;
            identity.verify(&source, fid)?;
            copy.set_permissions(source.metadata()?.permissions())?;
            copy.sync_all()?;
        }
        for name in kind
            .files()
            .iter()
            .copied()
            .filter(|name| matches!(*name, "text" | "log" | "sampling.sch"))
        {
            let directory = if name == "text" {
                self.current
                    .as_ref()
                    .and_then(|(path, _)| path.parent())
                    .unwrap_or(source_directory)
            } else {
                source_directory
            };
            let source = directory.join(name);
            let source = if name == "text" && directory.ends_with("acqfil") && !source.is_file() {
                directory
                    .parent()
                    .map_or(source, |parent| parent.join(name))
            } else {
                source
            };
            if source.is_file() && !(options.omit_log && name == "log") {
                copy_file(&source, &staging_path.join(name))?;
            }
        }
        let base_parameters = || {
            self.parameter_bytes.as_ref().map_or_else(
                || crate::fid::Parameters::read_bytes(&self.procpar),
                |bytes| Ok(bytes.to_vec()),
            )
        };
        let original = match (&self.current, kind) {
            (Some((_, current)), Kind::Parameters) => current.to_vec(),
            (Some((_, current)), Kind::Fid) => crate::fid::overlay_archive_parameters(
                &base_parameters()?,
                current,
                crate::fid::processing_group,
            )?,
            (None, _) => base_parameters()?,
        };
        let procpar =
            crate::fid::edit_archive_parameters(original, edits, active, kind == Kind::Fid)?;
        let mut file = File::create(staging_path.join("procpar"))?;
        file.write_all(&procpar)?;
        file.sync_all()?;
        if let Some((fid, identity)) = &self.fid {
            identity.verify(&File::open(fid)?, fid)?;
        }
        File::open(staging_path)?.sync_all()?;
        publish(staging_path, &archive, exists)
            .with_context(|| format!("Publish VNMR data to {}", archive.display()))?;
        File::open(parent)?.sync_all()?;
        if !exists {
            let _ = staging.keep();
        }
        Ok(archive)
    }
}

pub(crate) fn destination(path: &Path, kind: Kind) -> Result<PathBuf> {
    let mut basename = path
        .file_name()
        .context("Enter a VNMR archive name")?
        .to_owned();
    if path
        .extension()
        .is_none_or(|suffix| suffix != kind.extension())
    {
        basename.push(".");
        basename.push(kind.extension());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = parent
        .canonicalize()
        .with_context(|| format!("Open archive directory {}", parent.display()))?;
    Ok(parent.join(basename))
}

pub(crate) fn locate(current: Option<&Path>, path: &Path, kind: Kind) -> Result<Option<PathBuf>> {
    let nearby = current
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|_| path.is_relative())
        .map(|directory| directory.join(path));
    let explicit = path
        .extension()
        .is_some_and(|ext| matches!(ext.to_str(), Some("fid" | "par" | "vfs" | "REC" | "rec")));
    let extensions = match kind {
        Kind::Fid => ["fid", "par", "vfs"],
        Kind::Parameters => ["par", "fid", "vfs"],
    };
    for base in std::iter::once(path.to_owned()).chain(nearby) {
        if base.try_exists()? {
            return Ok(Some(base));
        }
        if explicit {
            continue;
        }
        for extension in extensions {
            let mut name = base.as_os_str().to_owned();
            name.push(".");
            name.push(extension);
            let candidate = PathBuf::from(name);
            if candidate.try_exists()? {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

pub(crate) fn requires_record_restore(path: &Path) -> Result<bool> {
    fn special_path(path: &Path) -> bool {
        path.ancestors().any(|ancestor| {
            ancestor
                .extension()
                .is_some_and(|ext| matches!(ext.to_str(), Some("vfs" | "REC" | "rec")))
        })
    }
    Ok(special_path(path) || special_path(&path.canonicalize()?))
}

pub(crate) fn read_parameter_file(path: &Path) -> Result<Vec<u8>> {
    if path.try_exists()? {
        let file = if path.is_dir() {
            path.join("procpar")
        } else {
            path.to_owned()
        };
        return crate::fid::Parameters::read_bytes(&file);
    }
    for suffix in [
        ".REC/acqfil/procpar",
        ".rec/acqfil/procpar",
        ".vfs/procpar",
        ".fid/procpar",
        ".par/procpar",
    ] {
        let mut candidate = path.as_os_str().to_owned();
        candidate.push(suffix);
        let file = PathBuf::from(candidate);
        if file.is_file() && crate::appdirs::readable(&file) {
            match crate::fid::Parameters::read_bytes(&file) {
                Ok(bytes) => return Ok(bytes),
                Err(error)
                    if error.downcast_ref::<io::Error>().is_some_and(|error| {
                        matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                        )
                    }) => {}
                Err(error) => return Err(error),
            }
        }
    }
    anyhow::bail!("fread: file {} does not exist", path.display())
}

pub(crate) fn locked_template(path: &Path) -> Result<Vec<u8>> {
    // find_param_file checks the parameter file at each candidate, so a
    // directory without [acqfil/]procpar cannot shadow the next candidate.
    for suffix in [
        "",
        "/procpar",
        ".par/procpar",
        ".fid/procpar",
        "/acqfil/procpar",
        ".REC/acqfil/procpar",
        ".rec/acqfil/procpar",
    ] {
        let mut candidate = path.as_os_str().to_owned();
        candidate.push(suffix);
        let candidate = PathBuf::from(candidate);
        if candidate.is_file() {
            match crate::fid::Parameters::read_bytes(&candidate) {
                Ok(bytes) => return Ok(bytes),
                Err(error)
                    if error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                        error.kind() == std::io::ErrorKind::PermissionDenied
                    }) => {}
                Err(error) => return Err(error),
            }
        }
    }
    anyhow::bail!("Cannot find parameters from {}", path.display())
}

pub(crate) fn copy_parameters(
    current: Option<&Path>,
    arguments: &[Value],
) -> Result<(Vec<u8>, Vec<String>, Option<String>)> {
    let Some((archive, mut keys)) = arguments.split_first() else {
        anyhow::bail!("Use rtv('archive','parameter')");
    };
    ensure!(!keys.is_empty(), "Provide a parameter name to rtv");
    let requested = Path::new(archive.text()?);
    ensure!(
        !requested.as_os_str().is_empty(),
        "Provide a VNMR parameter archive path"
    );
    let path = locate(current, requested, Kind::Parameters)?
        .with_context(|| format!("VNMR archive {} does not exist", requested.display()))?;
    let path = if path.is_dir() {
        path.join("procpar")
    } else {
        path
    };
    let bytes =
        fs::read(&path).with_context(|| format!("Read VNMR parameters at {}", path.display()))?;
    let params = crate::fid::Parameters::load_bytes(&bytes)?;
    let mut selected = Vec::new();
    let mut missing = None;
    while let Some((key, rest)) = keys.split_first() {
        let name = key.display();
        if params.values(&name).is_none() {
            missing = Some(name);
            break;
        }
        selected.push(name);
        keys = if rest.first().is_some_and(|index| rtv_index(index).is_some()) {
            &rest[1..]
        } else {
            rest
        };
    }
    Ok((bytes, selected, missing))
}

pub(crate) fn read_saved_array(
    current: Option<&Path>,
    file: &str,
    parameter: &str,
    noabort: bool,
) -> Result<crate::magic::SavedArray> {
    use crate::magic::SavedArray;
    let requested = Path::new(file);
    ensure!(!file.is_empty(), "Provide a VNMR parameter archive path");
    let Some(archive) = locate(current, requested, Kind::Parameters)? else {
        ensure!(
            noabort,
            "VNMR archive {} does not exist",
            requested.display()
        );
        return Ok(SavedArray::MissingArchive);
    };
    let path = if archive.is_dir() {
        archive.join("procpar")
    } else {
        archive
    };
    let params = crate::fid::Parameters::open(&path)?;
    let Some(values) = params.values(parameter) else {
        ensure!(noabort, "rtv: parameter {parameter} does not exist");
        return Ok(SavedArray::MissingParameter);
    };
    let values = values
        .iter()
        .map(|value| saved_parameter_value(&params, parameter, value))
        .collect::<Result<Vec<_>>>()?;
    Ok(SavedArray::Values(values))
}

fn saved_parameter_value(params: &crate::fid::Parameters, key: &str, value: &str) -> Result<Value> {
    if params.is_string(key) {
        return Ok(Value::Text(value.to_owned()));
    }
    let value: f64 = value
        .parse()
        .with_context(|| format!("Invalid numeric parameter {key}"))?;
    ensure!(value.is_finite(), "Non-finite saved parameter {key}");
    Ok(Value::Real(value))
}

fn rtv_index(value: &Value) -> Option<usize> {
    match value {
        Value::Real(index) => index.is_finite().then(|| (*index as usize).max(1)),
        Value::Text(index) => {
            let index = index.trim_ascii();
            let number = index.parse::<f64>().ok()?;
            if !number.is_finite() {
                return None;
            }
            // The original recognises real text, then passes it to atoi.
            // The integral prefix of "2e1" therefore selects index 2.
            let prefix = index.split(['.', 'e', 'E']).next().unwrap_or_default();
            Some(prefix.parse::<i64>().unwrap_or_default().max(1) as usize)
        }
    }
}

pub(crate) fn read_values(
    current: Option<&Path>,
    arguments: &[Value],
    wanted: usize,
) -> Result<Vec<Value>> {
    let Some((name, mut keys)) = arguments.split_first() else {
        anyhow::bail!("Use rtv('archive','parameter'):$value");
    };
    ensure!(!keys.is_empty(), "Provide a parameter name to rtv");
    ensure!(
        wanted != 0,
        "Use rtv return variables to read saved parameters"
    );
    let noabort = wanted == 1 && matches!(&keys[0], Value::Text(option) if option == "noabort");
    if noabort {
        keys = &keys[1..];
        ensure!(
            matches!(keys, [Value::Text(_)])
                || matches!(keys, [Value::Text(_), index] if rtv_index(index).is_some()),
            "Specify one parameter and an optional index with rtv's noabort option"
        );
    }
    let name = name.text()?;
    ensure!(!name.is_empty(), "Provide a VNMR parameter archive path");
    let path = Path::new(name);
    let Some(archive) = locate(current, path, Kind::Parameters)? else {
        ensure!(noabort, "VNMR archive {} does not exist", path.display());
        return Ok(Vec::new());
    };
    let procpar = if archive.is_dir() {
        archive.join("procpar")
    } else {
        archive
    };
    let params = crate::fid::Parameters::open(&procpar)?;
    let mut values = Vec::with_capacity(wanted);
    while !keys.is_empty() && values.len() < wanted {
        let key = keys[0].text()?;
        keys = &keys[1..];
        let index = if let Some(index) = keys.first().and_then(rtv_index) {
            keys = &keys[1..];
            index
        } else {
            1
        };
        let Some(value) = params.values(key).and_then(|items| items.get(index - 1)) else {
            ensure!(noabort, "No {key}[{index}] in {}", procpar.display());
            return Ok(Vec::new());
        };
        values.push(saved_parameter_value(&params, key, value)?);
    }
    Ok(values)
}

fn copy_file(source: &Path, destination: &Path) -> Result<()> {
    fs::copy(source, destination).with_context(|| format!("Copy {}", source.display()))?;
    File::open(destination)?.sync_all()?;
    Ok(())
}

fn preserve(source: &Path, destination: &Path) -> Result<()> {
    let kind = fs::symlink_metadata(source)?.file_type();
    if kind.is_symlink() {
        symlink(fs::read_link(source)?, destination)?;
    } else if kind.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            preserve(&entry.path(), &destination.join(entry.file_name()))?;
        }
        fs::set_permissions(destination, fs::metadata(source)?.permissions())?;
        File::open(destination)?.sync_all()?;
    } else {
        ensure!(kind.is_file(), "Cannot preserve {}", source.display());
        if fs::hard_link(source, destination).is_err() {
            copy_file(source, destination)?;
        }
    }
    Ok(())
}

pub(crate) fn publish(from: &Path, to: &Path, swap: bool) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Publish only the complete directory. A normal save may not replace a
    // concurrent archive, and an explicit overwrite uses one atomic swap.
    #[cfg(target_os = "macos")]
    let result = unsafe {
        let flags = if swap {
            libc::RENAME_SWAP
        } else {
            libc::RENAME_EXCL
        };
        libc::renamex_np(from.as_ptr(), to.as_ptr(), flags)
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        let flags = if swap {
            libc::RENAME_EXCHANGE
        } else {
            libc::RENAME_NOREPLACE
        };
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            flags,
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let result = return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Atomic VNMR archive publication",
    ));
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(root: &Path) -> Dataset {
        let folder = root.join("experiment.fid");
        fs::create_dir(&folder).unwrap();
        let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid/fid");
        fs::copy(raw, folder.join("fid")).unwrap();
        fs::write(folder.join("text"), "Sample note\n").unwrap();
        fs::write(folder.join("log"), "Acquisition log\n").unwrap();
        fs::write(folder.join("sampling.sch"), "0\n3\n7\n").unwrap();
        fs::write(
            folder.join("procpar"),
            b"rp 1 1 3600 -3600 0.1 4 1 0 1 64\n1 0\n0\n\
              phase 7 1 8 0 1 3 1 0 1 64\n2 1 2\n0\n\
              nt 7 1 1024 1 1 2 1 0 1 64\n1 8\n0\n\
              proc1 2 2 10 0 0 3 2 1 1 64\n1 \"ft\"\n2 \"ft\" \"lp\"\n\
              legacy 2 2 8 0 0 3 1 0 1 64\n1 \"r\xe9f\"\n0\n",
        )
        .unwrap();
        Dataset::open(&folder).unwrap()
    }

    #[test]
    fn retrieval_prefers_the_requested_kind_and_appends_to_nonarchive_suffixes() {
        let root = tempfile::tempdir().unwrap();
        let fid = root.path().join("sample.1.fid");
        let par = root.path().join("sample.1.par");
        fs::create_dir(&fid).unwrap();
        fs::create_dir(&par).unwrap();
        let base = root.path().join("sample.1");
        assert_eq!(locate(None, &base, Kind::Fid).unwrap(), Some(fid.clone()));
        assert_eq!(
            locate(None, &base, Kind::Parameters).unwrap(),
            Some(par.clone())
        );
        assert_eq!(
            locate(None, &fid, Kind::Parameters).unwrap(),
            Some(fid.clone())
        );
        assert_eq!(locate(None, &par, Kind::Fid).unwrap(), Some(par.clone()));
        fs::remove_dir(&fid).unwrap();
        assert_eq!(locate(None, &base, Kind::Fid).unwrap(), Some(par));
        assert_eq!(locate(None, &fid, Kind::Parameters).unwrap(), None);
    }

    #[test]
    fn svf_round_trip_saves_the_fid_settings_and_associated_files() {
        let root = tempfile::tempdir().unwrap();
        let data = source(root.path());
        let edits = BTreeMap::from([
            ("rp".into(), Value::Real(-17.25)),
            ("lsfid1".into(), Value::Real(-3.0)),
            ("proc1".into(), Value::Text("lp".into())),
            ("nt".into(), Value::Real(64.0)),
        ]);
        let active = BTreeMap::from([("phase".into(), false), ("nt".into(), false)]);
        let saved = data
            .fid_archive_source()
            .unwrap()
            .save(
                &root.path().join("saved.copy"),
                &Save::default(),
                &edits,
                &active,
            )
            .unwrap();
        assert!(saved.ends_with("saved.copy.fid"));
        let copy = Dataset::open(&saved).unwrap();
        assert_eq!(copy.trace(0).unwrap().points, data.trace(0).unwrap().points);
        assert_eq!(copy.params.number("rp"), Some(-17.25));
        assert_eq!(copy.params.number("nt"), Some(8.0));
        assert!(copy.params.is_active("nt"));
        assert_eq!(copy.params.number("lsfid1"), Some(-3.0));
        assert!(copy.params.is_active("lsfid1"));
        assert_eq!(copy.params.text("proc1"), Some("lp"));
        assert_eq!(copy.params.values("phase").unwrap(), ["1", "2"]);
        assert!(!copy.params.is_active("phase"));
        assert_eq!(copy.params.text("legacy"), Some("réf"));
        let procpar = fs::read(saved.join("procpar")).unwrap();
        for original in [&b"2 \"ft\" \"lp\""[..], &b"r\xe9f"[..]] {
            assert!(
                procpar
                    .windows(original.len())
                    .any(|entry| entry == original)
            );
        }
        for name in ["text", "log", "sampling.sch"] {
            assert_eq!(
                fs::read(saved.join(name)).unwrap(),
                fs::read(data.directory.join(name)).unwrap()
            );
        }
        assert_eq!(
            Dataset::open(&data.directory).unwrap().params.number("rp"),
            Some(0.0)
        );
    }

    #[test]
    fn svp_preserves_current_acquisition_parameters_in_a_reusable_template() {
        let root = tempfile::tempdir().unwrap();
        let data = source(root.path());
        let params = Source {
            procpar: data.directory.join("procpar"),
            parameter_bytes: data.parameter_bytes.clone(),
            fid: None,
            current: None,
        };
        let edits = BTreeMap::from([("nt".into(), Value::Real(32.0))]);
        let active = BTreeMap::from([("phase".into(), false)]);
        let saved = params
            .save(
                &root.path().join("settings"),
                &Save::default(),
                &edits,
                &active,
            )
            .unwrap();
        assert!(saved.ends_with("settings.par"));
        let procpar = crate::fid::Parameters::open(&saved.join("procpar")).unwrap();
        assert_eq!(procpar.number("nt"), Some(32.0));
        assert!(!procpar.is_active("phase"));
        assert_eq!(procpar.values("phase").unwrap(), ["1", "2"]);
        assert_eq!(fs::read(saved.join("text")).unwrap(), b"Sample note\n");
        for name in ["fid", "log", "sampling.sch"] {
            assert!(!saved.join(name).exists());
        }
        let template = Source {
            procpar: saved.join("procpar"),
            parameter_bytes: None,
            fid: None,
            current: None,
        };
        let copy = template
            .save(
                &root.path().join("reused.par"),
                &Save::default(),
                &edits,
                &active,
            )
            .unwrap();
        assert_eq!(
            fs::read(copy.join("procpar")).unwrap(),
            fs::read(saved.join("procpar")).unwrap()
        );
        assert!(
            template
                .save(
                    &saved,
                    &Save {
                        existing: Existing::Force,
                        ..Save::default()
                    },
                    &edits,
                    &active
                )
                .is_err()
        );
    }

    #[test]
    fn rtv_reads_typed_and_indexed_values_from_saved_parameters() {
        let root = tempfile::tempdir().unwrap();
        let data = source(root.path());
        let current = data.directory.join("procpar");
        let text = |value: &str| Value::Text(value.to_owned());
        let values = read_values(
            Some(&current),
            &[
                text("experiment"),
                text("phase"),
                Value::Real(2.0),
                text("proc1"),
            ],
            2,
        )
        .unwrap();
        assert_eq!(values, [Value::Real(2.0), text("ft")]);
        let values = read_values(
            None,
            &[
                text(current.to_str().unwrap()),
                text("noabort"),
                text("absent"),
            ],
            1,
        )
        .unwrap();
        assert!(values.is_empty());
        assert!(
            read_values(
                None,
                &[
                    text(current.to_str().unwrap()),
                    text("phase"),
                    Value::Real(7.0)
                ],
                1,
            )
            .is_err()
        );
    }

    #[test]
    fn svf_refuses_existing_names_and_honors_explicit_replace_and_force() {
        let root = tempfile::tempdir().unwrap();
        let data = source(root.path());
        let archive = root.path().join("saved.fid");
        fs::create_dir_all(archive.join("notes")).unwrap();
        fs::write(archive.join("notes/my notes"), "keep me").unwrap();
        fs::write(archive.join("log"), "earlier log").unwrap();
        symlink("my notes", archive.join("notes/link")).unwrap();
        let save = |existing, omit_log| {
            data.fid_archive_source().unwrap().save(
                &archive,
                &Save {
                    existing,
                    omit_log,
                    ..Save::default()
                },
                &BTreeMap::new(),
                &BTreeMap::new(),
            )
        };
        assert!(save(Existing::Refuse, false).is_err());
        assert!(!archive.join("fid").exists());
        save(Existing::Replace, true).unwrap();
        assert_eq!(fs::read(archive.join("notes/link")).unwrap(), b"keep me");
        assert_eq!(
            fs::read_link(archive.join("notes/link")).unwrap(),
            Path::new("my notes")
        );
        assert_eq!(fs::read(archive.join("log")).unwrap(), b"earlier log");
        save(Existing::Force, true).unwrap();
        assert!(!archive.join("notes").exists());
        assert!(!archive.join("log").exists());
        assert!(archive.join("sampling.sch").is_file());
        assert!(
            data.fid_archive_source()
                .unwrap()
                .save(
                    &data.directory,
                    &Save {
                        existing: Existing::Force,
                        ..Save::default()
                    },
                    &BTreeMap::new(),
                    &BTreeMap::new()
                )
                .is_err()
        );
    }

    #[test]
    fn svf_concurrent_saves_publish_one_complete_archive() {
        let root = tempfile::tempdir().unwrap();
        let data = source(root.path());
        let archive = root.path().join("concurrent");
        std::thread::scope(|scope| {
            let attempt = || {
                data.fid_archive_source().unwrap().save(
                    &archive,
                    &Save::default(),
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                )
            };
            let left = scope.spawn(attempt);
            let right = scope.spawn(attempt);
            let (left, right) = (left.join().unwrap(), right.join().unwrap());
            assert_ne!(left.is_ok(), right.is_ok());
            let saved = Dataset::open(&left.or(right).unwrap()).unwrap();
            assert_eq!(
                saved.trace(0).unwrap().points,
                data.trace(0).unwrap().points
            );
        });
    }
}
