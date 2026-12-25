// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Read the saved .RF or .DEC calibration header used by Pbox_psg.c.
use super::super::super::shape_source;
use anyhow::{Result, ensure};
use std::path::Path;

pub(super) fn load(runtime: &Path, name: &str, decoupling: bool) -> Result<(i32, [f64; 7])> {
    if name.is_empty() {
        return Ok((0, [0.0; 7]));
    }
    let (_, source) = shape_source(runtime, name, if decoupling { "DEC" } else { "RF" })?;
    let Some(header) = source
        .lines()
        .next()
        .and_then(|line| line.strip_prefix('#'))
    else {
        return Ok((0, [0.0; 7]));
    };
    let mut fields = header.split_ascii_whitespace();
    if !fields.next().is_some_and(|tag| tag.starts_with("Pbox")) {
        return Ok((0, [0.0; 7]));
    }
    let mut values = [0.0; 7];
    let mut count = 0;
    for (field, value) in fields.zip(&mut values) {
        let Ok(number) = field.parse::<f64>() else {
            break;
        };
        ensure!(
            number.is_finite(),
            "Non-finite Pbox calibration for waveform {name}"
        );
        *value = number;
        count += 1;
    }
    if count < if decoupling { 5 } else { 3 } || values[1] >= 63.1 {
        return Ok((0, [0.0; 7]));
    }

    ensure!(
        (0.0..=1_000_000.0).contains(&values[0]) && (0.0..=4095.0).contains(&values[2]),
        "Invalid Pbox pulse width or fine RF power for waveform {name}"
    );
    values[0] *= 1e-6;
    Ok((count, values))
}
