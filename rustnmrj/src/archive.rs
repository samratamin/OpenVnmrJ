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
    pub fid: Option<PathBuf>,
}

impl Dataset {
    pub fn fid_archive_source(&self) -> Result<Source> {
        ensure!(
            !self.header.is_spectrum(),
            "Open an acquired FID before using svf"
        );
        Ok(Source {
            procpar: self.directory.join("procpar"),
            fid: Some(self.data_path.clone()),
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
                if let Some(fid) = &self.fid {
                    ensure!(
                        !fid.canonicalize()?.starts_with(&archive),
                        "Choose an archive outside the currently opened experiment"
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
        if let Some(fid) = &self.fid {
            copy_file(fid, &staging_path.join("fid"))?;
        }
        for name in kind
            .files()
            .iter()
            .copied()
            .filter(|name| matches!(*name, "text" | "log" | "sampling.sch"))
        {
            let source = source_directory.join(name);
            let alternate = source_directory.parent().map(|parent| parent.join(name));
            let source =
                if name == "text" && source_directory.ends_with("acqfil") && !source.is_file() {
                    alternate.unwrap_or(source)
                } else {
                    source
                };
            if source.is_file() && !(options.omit_log && name == "log") {
                copy_file(&source, &staging_path.join(name))?;
            }
        }
        let original =
            fs::read(&self.procpar).with_context(|| format!("Read {}", self.procpar.display()))?;
        let procpar =
            crate::fid::edit_archive_parameters(original, edits, active, kind == Kind::Fid)?;
        let mut file = File::create(staging_path.join("procpar"))?;
        file.write_all(&procpar)?;
        file.sync_all()?;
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
            matches!(keys, [Value::Text(_)] | [Value::Text(_), Value::Real(_)]),
            "Specify one parameter and an optional index with rtv's noabort option"
        );
    }
    let name = name.text()?;
    ensure!(!name.is_empty(), "Provide a VNMR parameter archive path");
    let path = Path::new(name);
    let local_path = current
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|_| path.is_relative())
        .map(|directory| directory.join(path));
    let candidates = std::iter::once(path.to_path_buf())
        .chain(local_path)
        .flat_map(|path| {
            let suffixed = ["par", "fid", "vfs"]
                .into_iter()
                .filter(|_| path.extension().is_none())
                .map(|extension| path.with_extension(extension))
                .collect::<Vec<_>>();
            std::iter::once(path).chain(suffixed)
        });
    let mut archive = None;
    for candidate in candidates {
        if candidate.try_exists()? {
            archive = Some(candidate);
            break;
        }
    }
    let Some(archive) = archive else {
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
        let index = if let Some(Value::Real(index)) = keys.first() {
            ensure!(index.is_finite(), "Use a finite rtv parameter index");
            let index = (*index as usize).max(1);
            keys = &keys[1..];
            index
        } else {
            1
        };
        let Some(items) = params.values(key) else {
            ensure!(noabort, "No {key} in {}", procpar.display());
            return Ok(Vec::new());
        };
        let value = items
            .get(index - 1)
            .with_context(|| format!("No {key}[{index}] in {}", procpar.display()))?;
        let value = if params.is_string(key) {
            Value::Text(value.clone())
        } else {
            let value: f64 = value
                .parse()
                .with_context(|| format!("Invalid numeric parameter {key}"))?;
            ensure!(value.is_finite(), "Non-finite saved parameter {key}");
            Value::Real(value)
        };
        values.push(value);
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

fn publish(from: &Path, to: &Path, swap: bool) -> io::Result<()> {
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
            fid: None,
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
            fid: None,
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
