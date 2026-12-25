// SPDX-License-Identifier: Apache-2.0
// Behavior adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::magic::Value;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

pub(crate) struct AppDirs(Vec<PathBuf>);

impl AppDirs {
    pub fn for_workspace(
        system: &Path,
        user: Option<&Path>,
        archive: Option<&Path>,
    ) -> Result<Self> {
        let login = std::env::var("USER").unwrap_or_default();
        let mut roots = Self::read(system, user, &login).unwrap_or_else(|error| {
            eprintln!("Unable to load saved application directories: {error:#}");
            user.filter(|directory| *directory != system)
                .into_iter()
                .chain(std::iter::once(system))
                .map(Path::to_path_buf)
                .collect()
        });
        if let Some(directory) = archive {
            roots.push(directory.to_owned());
        }
        let packaged = crate::desktop_assets();
        if !roots.contains(&packaged) {
            roots.push(packaged);
        }
        Ok(Self(roots))
    }

    fn read(system: &Path, user: Option<&Path>, login: &str) -> Result<Vec<PathBuf>> {
        let mut roots = Vec::new();
        if let Some(user) = user {
            let persistence = user.join("persistence");
            let mut candidates = vec![persistence.join("appdir")];
            if !login.is_empty()
                && Path::new(login)
                    .file_name()
                    .is_some_and(|name| name == login)
            {
                candidates.insert(0, persistence.join(format!("appdir_{login}")));
            }
            if let Some(settings) = candidates
                .into_iter()
                .find(|path| path.is_file() && readable(path))
            {
                const LIMIT: u64 = 128 * 1024;
                let mut source = String::new();
                fs::File::open(&settings)?
                    .take(LIMIT + 1)
                    .read_to_string(&mut source)
                    .with_context(|| {
                        format!("Read application directories from {}", settings.display())
                    })?;
                ensure!(
                    source.len() as u64 <= LIMIT,
                    "Application-directory list is too large"
                );
                for line in source.lines() {
                    let Some(("1", entry)) = line.split_once(';') else {
                        continue;
                    };
                    let path = entry.split(';').next().unwrap_or_default();
                    ensure!(
                        !path.is_empty(),
                        "Missing enabled application directory in {}",
                        settings.display()
                    );
                    if let Some(suffix) = path.strip_prefix("USERDIR") {
                        let mut expanded = user.as_os_str().to_owned();
                        expanded.push(suffix);
                        roots.push(expanded.into());
                    } else {
                        roots.push(PathBuf::from(path));
                    }
                }
            } else {
                roots.push(user.to_owned());
            }
        }
        if !roots.iter().any(|root| root == system) {
            roots.push(system.to_owned());
        }
        Ok(roots)
    }

    pub fn macro_directories(&self) -> Vec<PathBuf> {
        self.0.iter().map(|root| root.join("maclib")).collect()
    }

    fn find(&self, library: &str, name: &str, suffix: &str) -> Option<(usize, PathBuf)> {
        for (index, root) in self.0.iter().enumerate() {
            let path = root
                .join(library.trim_start_matches('/'))
                .join(name.trim_start_matches('/'));
            if readable(&path) {
                return Some((index + 1, path));
            }
            if !suffix.is_empty() {
                let mut name = path.into_os_string();
                name.push(suffix);
                let path = PathBuf::from(name);
                if readable(&path) {
                    return Some((index + 1, path));
                }
            }
        }
        None
    }

    pub fn exists(&self, name: &str, kind: &str, mode: Option<&str>) -> Vec<Value> {
        let path = Path::new(name);
        let entry_type = match kind {
            "file" if permitted(path, mode.map_or(libc::F_OK, permissions)) => {
                fs::symlink_metadata(path).map_or(1, |metadata| {
                    if metadata.is_symlink() {
                        2
                    } else if metadata.is_dir() {
                        4
                    } else if metadata.nlink() > 1 {
                        3
                    } else {
                        1
                    }
                })
            }
            "directory" if path.is_dir() => {
                if path.is_symlink() {
                    2
                } else {
                    1
                }
            }
            "file" | "directory" => 0,
            library => {
                let suffix = match library {
                    "parlib" => ".par",
                    "psglib" => ".c",
                    _ => "",
                };
                return self.find(library, name, suffix).map_or_else(
                    || vec![Value::Real(0.0)],
                    |(rank, found)| {
                        vec![
                            Value::Real(rank as f64),
                            Value::Text(found.to_string_lossy().into_owned()),
                        ]
                    },
                );
            }
        };
        vec![
            Value::Real(f64::from(entry_type != 0)),
            Value::Real(f64::from(entry_type)),
        ]
    }
}

pub(crate) fn user_directory() -> Option<PathBuf> {
    std::env::var_os("vnmruser")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|home| home.home_dir().join("vnmrsys")))
}

pub(crate) fn readable(path: &Path) -> bool {
    permitted(path, libc::R_OK)
}

fn permissions(mode: &str) -> libc::c_int {
    mode.bytes().fold(0, |mask, mode| {
        mask | match mode {
            b'r' => libc::R_OK,
            b'w' => libc::W_OK,
            b'x' => libc::X_OK,
            _ => 0,
        }
    })
}

fn permitted(path: &Path, mode: libc::c_int) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // access(2) checks the workstation user's permissions, including ACLs.
    unsafe { libc::access(path.as_ptr(), mode) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn appdirs_uses_enabled_roots_in_order_and_matches_suffixes_inside_each_root() {
        let root = tempfile::tempdir().unwrap();
        let user = root.path().join("user");
        let runtime = root.path().join("runtime");
        let disabled = root.path().join("disabled");
        for base in [&user.join("first"), &runtime, &disabled] {
            fs::create_dir_all(base.join("parlib")).unwrap();
            fs::create_dir_all(base.join("maclib")).unwrap();
        }
        fs::create_dir_all(user.join("persistence")).unwrap();
        fs::write(user.join("persistence/appdir"), "1;USERDIR;default\n").unwrap();
        fs::write(
            user.join("persistence/appdir_operator"),
            format!(
                "0;{};disabled\n1;USERDIR/first;first\n1;{};second\n",
                disabled.display(),
                runtime.display(),
            ),
        )
        .unwrap();
        fs::create_dir(user.join("first/parlib/shared.par")).unwrap();
        fs::create_dir(runtime.join("parlib/shared")).unwrap();
        fs::create_dir(runtime.join("parlib/last")).unwrap();
        fs::write(runtime.join("maclib/one"), "return(42)\n").unwrap();
        fs::write(disabled.join("maclib/absent"), "return(1)\n").unwrap();
        let roots = AppDirs(AppDirs::read(&runtime, Some(&user), "operator").unwrap());
        assert_eq!(
            roots.macro_directories(),
            [user.join("first/maclib"), runtime.join("maclib")]
        );
        assert_eq!(
            roots.find("parlib", "shared", ".par"),
            Some((1, user.join("first/parlib/shared.par")))
        );
        assert_eq!(
            roots.find("parlib", "last", ".par"),
            Some((2, runtime.join("parlib/last")))
        );
        assert_eq!(
            roots.find("maclib", "one", ""),
            Some((2, runtime.join("maclib/one")))
        );
        assert_eq!(roots.exists("absent", "maclib", None), [Value::Real(0.0)]);
        assert_eq!(
            AppDirs::read(&runtime, Some(&user), "other").unwrap(),
            [user, runtime]
        );
    }

    #[test]
    fn exists_distinguishes_links_directories_and_access_permissions() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("folder");
        let file = root.path().join("file");
        let link = root.path().join("link");
        let directory_link = root.path().join("dirlink");
        let hardlink = root.path().join("hardlink");
        fs::create_dir(&directory).unwrap();
        fs::write(&file, b"hello").unwrap();
        symlink(&file, &link).unwrap();
        symlink(&directory, &directory_link).unwrap();
        let roots = AppDirs(Vec::new());
        let info = |path: &Path, kind, mode| roots.exists(path.to_str().unwrap(), kind, mode);
        let found = |kind| {
            [
                Value::Real(f64::from(kind != 0)),
                Value::Real(f64::from(kind)),
            ]
        };
        assert_eq!(info(&file, "file", Some("rx")), found(0));
        assert_eq!(info(&file, "file", Some("r")), found(1));
        assert_eq!(info(&link, "file", None), found(2));
        assert_eq!(info(&directory, "file", None), found(4));
        assert_eq!(info(&directory, "directory", None), found(1));
        assert_eq!(info(&directory_link, "directory", None), found(2));
        fs::hard_link(&file, &hardlink).unwrap();
        assert_eq!(info(&hardlink, "file", None), found(3));
        fs::remove_file(file).unwrap();
        assert_eq!(info(&link, "file", None), found(0));
    }
}

#[cfg(test)]
#[test]
fn invalid_appdir_file_preserves_user_and_system_macros() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("user");
    let system = root.path().join("system");
    let persistence = user.join("persistence");
    fs::create_dir_all(&persistence).unwrap();
    fs::write(persistence.join("appdir"), [0xff]).unwrap();
    let dirs = AppDirs::for_workspace(&system, Some(&user), None).unwrap();
    assert_eq!(
        &dirs.macro_directories()[..2],
        &[user.join("maclib"), system.join("maclib")]
    );
}
