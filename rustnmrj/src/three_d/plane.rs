// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Plane {
    F1F2,
    F2F3,
    F1F3,
}

impl Plane {
    pub(crate) const ALL: [Self; 3] = [Self::F1F2, Self::F2F3, Self::F1F3];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "f1f2" | "f2f1" => Some(Self::F1F2),
            "f2f3" | "f3f2" => Some(Self::F2F3),
            "f1f3" | "f3f1" => Some(Self::F1F3),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::F1F2 => "f1f2",
            Self::F2F3 => "f2f3",
            Self::F1F3 => "f1f3",
        }
    }

    pub(crate) fn axes(self) -> [usize; 3] {
        match self {
            Self::F1F2 => [0, 1, 2],
            Self::F2F3 => [1, 2, 0],
            Self::F1F3 => [0, 2, 1],
        }
    }

    fn status(self) -> (u16, u16) {
        // Plane dimensions in dfilehead and matching per-axis phase modes in
        // dblockhead, as written by plextract.c:createDATAheader.
        match self {
            Self::F1F2 => (0x670b, 0x900),
            Self::F2F3 => (0x4f0b, 0x801),
            Self::F1F3 => (0x2f0b, 0x101),
        }
    }
}

fn open_regular(path: &Path) -> Result<File> {
    let metadata =
        fs::metadata(path).with_context(|| format!("Read metadata for {}", path.display()))?;
    ensure!(
        metadata.is_file(),
        "{} is not a regular VNMR file",
        path.display()
    );
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("Open VNMR file {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular VNMR file",
        path.display()
    );
    Ok(file)
}

pub(crate) struct SelectedPlane {
    pub(crate) parameters: crate::fid::Parameters,
    pub(crate) parameter_bytes: Vec<u8>,
    pub(crate) samples: Vec<f32>,
    pub(crate) dimensions: [usize; 2],
}

pub(crate) fn select_plane(root: &Path, plane: Plane, index: usize) -> Result<SelectedPlane> {
    let directory = root.join("extr");
    let (parameters, parameter_bytes) = read_sidecar(&directory.join("procpar3d"))?;
    let [first, second, fixed] = plane.axes().map(|axis| ["fn1", "fn2", "fn"][axis]);
    let points = |name: &str| {
        parameters
            .number(name)
            .filter(|&value| (32.0..=4096.0).contains(&value) && (value / 2.0).fract() == 0.0)
            .map(|value| value as usize / 2)
            .with_context(|| format!("Invalid 3D plane size {name}"))
    };
    let [across, down, layers] = [points(first)?, points(second)?, points(fixed)?];
    ensure!(
        index <= layers,
        "Plane number {index} exceeds the saved maximum {layers}"
    );
    let suffix = if index == 0 {
        "proj".to_owned()
    } else {
        index.to_string()
    };
    let path = directory.join(format!("data{}.{suffix}", plane.name()));
    let mut file = open_regular(&path)?;
    let mut header = [0; 60];
    file.read_exact(&mut header)
        .context("Read the extracted VNMR plane header")?;
    let word = |offset| u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap());
    let status = u16::from_be_bytes(header[26..28].try_into().unwrap());
    let layout = [
        word(0),
        word(4),
        word(8),
        word(12),
        word(16),
        word(20),
        word(28),
    ];
    ensure!(
        layout
            == [
                1,
                down as u32,
                across as u32,
                4,
                (across * 4) as u32,
                (across * down * 4 + 28) as u32,
                1
            ]
            && status == plane.status().0
            && file.metadata()?.len() == 60 + (across * down * 4) as u64,
        "The extracted VNMR plane header disagrees with its sidecar or data length"
    );
    let mut raw = vec![0; across * down * 4];
    file.read_exact(&mut raw)
        .context("Read extracted VNMR plane samples")?;
    let samples = raw
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_be_bytes)
        .collect::<Vec<_>>();
    ensure!(
        samples.iter().all(|point| point.is_finite()),
        "The extracted VNMR plane contains an invalid sample"
    );
    Ok(SelectedPlane {
        parameters,
        parameter_bytes,
        dimensions: [across, down],
        samples,
    })
}

struct ReducedVolume {
    sizes: [usize; 3],
    points: Vec<f32>,
    mode: u16,
    first_phase: [u32; 2],
}

impl ReducedVolume {
    fn open(path: &Path) -> Result<Self> {
        let mut file = open_regular(path)?;
        let mut header = [0; 104];
        file.read_exact(&mut header)
            .context("Read the 3D data header")?;
        let word = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        let half = |offset| u16::from_le_bytes(header[offset..offset + 2].try_into().unwrap());
        ensure!(
            half(24) == 0x101 && half(26) == 0x78b && word(80) == 32 && word(92) == 1,
            "Plane extraction currently requires a fully transformed single-file reduced VNMR 3D spectrum"
        );
        let sizes = [word(4) as usize, word(0) as usize, word(32) as usize];
        ensure!(
            sizes.iter().all(|&size| (16..=2048).contains(&size)),
            "Invalid 3D volume dimensions"
        );
        let count = sizes.iter().product::<usize>();
        ensure!(
            count <= 8 * 1024 * 1024,
            "3D volume exceeds the plane extraction size limit"
        );
        let header_bytes = u64::from(word(96));
        ensure!(
            header_bytes == 104 + u64::from(word(84))
                && word(8) as usize == sizes[2]
                && word(12) == 4
                && word(16) as usize == sizes[2] * 4
                && word(20) as usize == sizes[0] * sizes[2] * 4
                && file.metadata()?.len() == header_bytes + (count * 4) as u64,
            "The 3D volume header disagrees with its data size"
        );
        file.seek(SeekFrom::Start(header_bytes))?;
        let mut raw = vec![0; count * 4];
        file.read_exact(&mut raw)
            .context("Read reduced 3D spectrum")?;
        let mut points = Vec::with_capacity(count);
        for &sample in raw.as_chunks::<4>().0 {
            let sample = f32::from_le_bytes(sample);
            ensure!(
                sample.is_finite(),
                "The 3D spectrum contains an invalid sample"
            );
            points.push(sample);
        }
        let first_phase = [word(52), word(56)];
        ensure!(
            first_phase
                .iter()
                .all(|&value| f32::from_bits(value).is_finite()),
            "The 3D spectrum contains an invalid phase"
        );
        Ok(Self {
            sizes,
            points,
            mode: half(76),
            first_phase,
        })
    }

    fn dimensions(&self, plane: Plane) -> [usize; 3] {
        plane.axes().map(|axis| self.sizes[axis])
    }

    fn fill_plane(&self, plane: Plane, fixed: usize, samples: &mut [f32]) {
        let [first, second, held] = plane.axes();
        let [across, down, _] = self.dimensions(plane);
        let [n1, _, n3] = self.sizes;
        let mut positions = [0; 3];
        positions[held] = fixed;
        for index in 0..across {
            positions[first] = index;
            for (other, sample) in samples[index * down..][..down].iter_mut().enumerate() {
                positions[second] = other;
                let [f1, f2, f3] = positions;
                *sample = self.points[(f2 * n1 + f1) * n3 + f3];
            }
        }
    }

    fn write_plane(&self, plane: Plane, samples: &[f32], path: &Path) -> Result<()> {
        let [across, down, _] = self.dimensions(plane);
        let trace_bytes = across * 4;
        let (status, mode_mask) = plane.status();
        let mut bytes = Vec::with_capacity(60);
        for size in [1, down, across, 4, trace_bytes, down * trace_bytes + 28] {
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
        }
        bytes.extend_from_slice(&0xa1_u16.to_be_bytes());
        bytes.extend_from_slice(&status.to_be_bytes());
        bytes.extend_from_slice(&1_u32.to_be_bytes());
        for value in [0, 11, 0, self.mode & mode_mask] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for value in [0, self.first_phase[1], self.first_phase[0], 0, 0] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        let file =
            File::create(path).with_context(|| format!("Create plane {}", path.display()))?;
        let mut output = BufWriter::new(file);
        output.write_all(&bytes)?;
        for point in samples {
            output.write_all(&point.to_be_bytes())?;
        }
        output.flush()?;
        Ok(())
    }

    fn extract(&self, plane: Plane, directory: &Path) -> Result<()> {
        let [across, down, layers] = self.dimensions(plane);
        let mut points = vec![0.0; across * down];
        let mut projection = points.clone();
        let name = plane.name();
        for layer in 0..layers {
            self.fill_plane(plane, layer, &mut points);
            let path = directory.join(format!("data{name}.{}", layer + 1));
            self.write_plane(plane, &points, &path)?;
            if layer == 0 {
                projection.copy_from_slice(&points);
            } else {
                for (selected, signed) in projection.iter_mut().zip(&points) {
                    if signed * signed > *selected * *selected {
                        *selected = *signed;
                    }
                }
            }
        }
        self.write_plane(
            plane,
            &projection,
            &directory.join(format!("data{name}.proj")),
        )?;
        Ok(())
    }
}

fn read_sidecar(path: &Path) -> Result<(crate::fid::Parameters, Vec<u8>)> {
    const MAX_SIDECAR_BYTES: u64 = 8 * 1024 * 1024;
    let file = open_regular(path)?;
    ensure!(
        file.metadata()?.len() <= MAX_SIDECAR_BYTES,
        "The 3D processed parameter sidecar is too large"
    );
    let mut records = Vec::new();
    file.take(MAX_SIDECAR_BYTES + 1).read_to_end(&mut records)?;
    ensure!(
        records.len() as u64 <= MAX_SIDECAR_BYTES,
        "The 3D processed parameter sidecar is too large"
    );
    let metadata = crate::fid::Parameters::load_bytes(&records)
        .context("Read the 3D processed parameter sidecar")?;
    Ok((metadata, records))
}

pub(crate) fn extract_planes(input: &Path, output: &Path, planes: &[Plane]) -> Result<PathBuf> {
    ensure!(!planes.is_empty(), "Select at least one 3D plane type");
    let source = input.join("data");
    let volume = ReducedVolume::open(&source.join("data1"))?;
    let (metadata, records) = read_sidecar(&source.join("info/procpar3d"))?;
    for (name, points) in ["fn1", "fn2", "fn"].into_iter().zip(volume.sizes) {
        ensure!(
            metadata.number(name) == Some((points * 2) as f64),
            "The 3D sidecar's {name} disagrees with the volume header"
        );
    }
    fs::create_dir_all(output)?;
    let destination = output.join("extr");
    ensure!(
        !destination.exists(),
        "The plane directory {} already exists",
        destination.display()
    );
    let staged = tempfile::Builder::new()
        .prefix(".vnmr-planes-")
        .tempdir_in(output)?;
    let mut copy = File::create(staged.path().join("procpar3d"))?;
    copy.write_all(&records)?;
    copy.sync_all()?;
    for &plane in planes {
        volume.extract(plane, staged.path())?;
    }
    crate::archive::publish(staged.path(), &destination, false)
        .with_context(|| format!("Publish VNMR plane files to {}", destination.display()))?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reduced_plane_and_skyline_matches_original_getplane() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let reference = fixtures.join("original-planes");
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        fs::create_dir_all(data.join("info")).unwrap();
        fs::copy(
            fixtures.join("dense-states-reduced.data"),
            data.join("data1"),
        )
        .unwrap();
        fs::copy(reference.join("procpar3d"), data.join("info/procpar3d")).unwrap();
        let output = extract_planes(root.path(), root.path(), &Plane::ALL).unwrap();
        assert_eq!(
            fs::read_dir(&output).unwrap().count(),
            fs::read_dir(&reference).unwrap().count()
        );
        for entry in fs::read_dir(reference).unwrap() {
            let entry = entry.unwrap();
            assert!(
                fs::read(entry.path()).unwrap()
                    == fs::read(output.join(entry.file_name())).unwrap(),
                "original plane differs: {:?}",
                entry.file_name()
            );
        }
        assert!(extract_planes(root.path(), root.path(), &Plane::ALL).is_err());
        let invalid = root.path().join("invalid-output");
        fs::write(
            data.join("info/procpar3d"),
            b"fn1 1 1 100 0 0 3 1 0 1 64\n1 1024\n0\n",
        )
        .unwrap();
        let error = extract_planes(root.path(), &invalid, &Plane::ALL).unwrap_err();
        assert!(error.to_string().contains("fn1 disagrees"));
        assert!(!invalid.exists());

        fs::remove_file(data.join("info/procpar3d")).unwrap();
        let fifo =
            std::ffi::CString::new(data.join("info/procpar3d").as_os_str().as_encoded_bytes())
                .unwrap();
        // A valid queue path must be rejected before any potentially blocking read.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let error = extract_planes(root.path(), &invalid, &Plane::ALL).unwrap_err();
        assert!(error.to_string().contains("is not a regular VNMR file"));
        assert!(!invalid.exists());
    }
}
