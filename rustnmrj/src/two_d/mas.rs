// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// VNMR solidspack's MQMAS shear and STMAS shear/reference commands.
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MasReference {
    Mqmas(u8),
    Stmas,
}

impl MasReference {
    pub(crate) fn parameters(self, params: &Parameters) -> Result<Vec<(&'static str, f64)>> {
        let sw = positive(params, "sw")?;
        let sw1 = positive(params, "sw1")?;
        let spin = params.number("ival").unwrap_or(0.5);
        if let Self::Mqmas(order) = self {
            let slope = match (order, spin) {
                (3, 1.5) => -7.0 / 9.0,
                (3, 2.5) => 19.0 / 12.0,
                (3, 3.5) => 101.0 / 45.0,
                (3, 4.5) => 91.0 / 36.0,
                (5, 2.5) => -25.0 / 12.0,
                (5, 3.5) => 11.0 / 9.0,
                (5, 4.5) => 95.0 / 36.0,
                (7, 3.5) => -161.0 / 45.0,
                (7, 4.5) => 7.0 / 18.0,
                (9, 3.5) => -31.0 / 6.0,
                (9, 4.5) => return Ok(Vec::new()),
                (3 | 5 | 7 | 9, 0.5) | (5 | 7 | 9, 1.5) | (7 | 9, 2.5) => 0.0,
                _ => anyhow::bail!("The saved spin is outside the VNMR MQMAS shear table"),
            };
            return Ok(vec![("daslp", (slope * 360.0) * (sw / sw1))]);
        }

        let transition = params.number("mval").context("Missing STMAS mval")?;
        let (scale, reference, slope) = match (spin, transition) {
            (1.5, 1.5) => (9.0 / 17.0, 17.0 / 9.0, -8.0 / 9.0),
            (2.5, 1.5) => (24.0 / 31.0, 17.0 / 24.0, 7.0 / 24.0),
            (2.5, 2.5) => (6.0 / 17.0, 17.0 / 6.0, -11.0 / 6.0),
            (3.5, 1.5) => (45.0 / 73.0, 17.0 / 45.0, 28.0 / 45.0),
            (3.5, 2.5) => (45.0 / 68.0, 68.0 / 45.0, -23.0 / 45.0),
            (3.5, 3.5) => (5.0 / 17.0, 17.0 / 5.0, -12.0 / 5.0),
            (4.5, 1.5) => (72.0 / 127.0, 17.0 / 72.0, 55.0 / 72.0),
            (4.5, 2.5) => (18.0 / 19.0, 17.0 / 18.0, 1.0 / 18.0),
            (4.5, 3.5) => (8.0 / 17.0, 17.0 / 8.0, -9.0 / 8.0),
            (4.5, 4.5) => (9.0 / 34.0, 34.0 / 9.0, -25.0 / 9.0),
            _ => anyhow::bail!("Invalid STMAS spin and transition {spin}/{transition}"),
        };
        let rfl =
            params.number("rfl").unwrap_or(sw / 2.0) - params.number("rfp").unwrap_or_default();
        let delta = rfl - sw / 2.0;
        let mut result = vec![
            ("daslp", (slope * 360.0) * (sw / sw1)),
            ("scalesw1", scale),
            ("rfl", rfl),
            ("rfp", 0.0),
            (
                "rfl1",
                delta * reference + sw1 / 2.0 + params.number("lsfrq1").unwrap_or_default(),
            ),
            ("rfp1", 0.0),
        ];
        if params.values("refpos").is_some() {
            result.extend([
                ("reffrq", positive(params, "sfrq")? + delta / 1e6),
                ("refpos", 0.0),
            ]);
        }
        Ok(result)
    }
}

fn positive(params: &Parameters, name: &str) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing {name}"))?;
    ensure!(value > 0.0, "{name} must be positive");
    Ok(value)
}
