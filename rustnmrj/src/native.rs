// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::{
    archive::{Existing, Kind, Save},
    magic::Value,
    two_d::{Dimension, MasReference, Options},
};
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;

pub const HELP: &str = "VNMR commands: rt('path'), rtp('path'), rtv('path','name'):$value, svf('path'), svp('path'), df, ft, wft, ds, ft2d, wft2d, ft2da, wft2da, rotate(theta), foldj, dc, cdc, dc2d('f1'), dconi, f, full, select(n), go, aa, echo, getdim, parameter?, clear";

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Help,
    Go(Option<PathBuf>),
    Abort,
    Clear,
    Retrieve {
        path: PathBuf,
        kind: Kind,
        show_parameters: bool,
    },
    SaveArchive(Kind),
    Fid,
    Fourier {
        weighted: bool,
        dc: Option<bool>,
    },
    Spectrum,
    Full,
    Contour,
    TwoD(Options),
    MasReference(MasReference),
    Rotate(f64),
    FoldJ,
    Drift(Dimension),
    FitBaseline(Option<usize>),
    CancelBaseline,
    Query(String),
    Set {
        parameter: String,
        value: f64,
    },
}

pub fn parse(line: &str) -> Result<Command> {
    let line = line.trim();
    match line {
        "help" => Ok(Command::Help),
        "clear" => Ok(Command::Clear),
        "svf" | "SVF" => Ok(Command::SaveArchive(Kind::Fid)),
        "svp" | "SVP" => Ok(Command::SaveArchive(Kind::Parameters)),
        "go" | "go()" => Ok(Command::Go(None)),
        "aa" | "aa()" => Ok(Command::Abort),
        "df" => Ok(Command::Fid),
        "ft" | "wft" => fourier(line, &[]),
        "ds" => Ok(Command::Spectrum),
        "dc" | "dc()" => Ok(Command::FitBaseline(None)),
        "cdc" | "cdc()" => Ok(Command::CancelBaseline),
        "f" | "full" => Ok(Command::Full),
        "foldj" | "foldj()" => Ok(Command::FoldJ),
        "rotate" | "rotate()" => rotation(None),
        "dconi" => Ok(Command::Contour),
        "mqf1shear" => Ok(Command::MasReference(MasReference::Mqmas(3))),
        "mqf1shear5" => Ok(Command::MasReference(MasReference::Mqmas(5))),
        "mqf1shear7" => Ok(Command::MasReference(MasReference::Mqmas(7))),
        "mqf1shear9" => Ok(Command::MasReference(MasReference::Mqmas(9))),
        "stf1ref" => Ok(Command::MasReference(MasReference::Stmas)),
        "ft2d" | "wft2d" | "ft2da" | "wft2da" => two_d(line, &[]),
        _ => {
            if let Some(angle) = line
                .strip_prefix("rotate(")
                .and_then(|s| s.strip_suffix(')'))
            {
                return rotation(Some(
                    angle
                        .trim()
                        .parse()
                        .context("Use rotate(theta) in degrees")?,
                ));
            }
            if let Some((name, argument)) = line.split_once('(')
                && matches!(name, "rt" | "RT" | "rtp" | "RTP")
                && let Some(argument) = argument.strip_suffix(')').map(str::trim)
                && let Some(quote) = argument
                    .chars()
                    .next()
                    .filter(|ch| matches!(ch, '\'' | '"'))
                && let Some(path) = argument
                    .strip_prefix(quote)
                    .and_then(|s| s.strip_suffix(quote))
                && !path.contains([quote, '\\'])
            {
                return retrieve(name, &[Value::Text(path.to_owned())]);
            }
            if let Some(parameter) = line.strip_suffix('?') {
                let parameter = parameter.trim();
                ensure!(
                    is_parameter_name(parameter),
                    "Enter a VNMR parameter name before ?"
                );
                return Ok(Command::Query(parameter.to_owned()));
            }
            if let Some((parameter, value)) = line.split_once('=') {
                let parameter = parameter.trim();
                ensure!(
                    matches!(parameter, "rp" | "lp" | "lb" | "fn"),
                    "Assignment for {parameter} is not implemented in the native engine yet"
                );
                let value = value
                    .trim()
                    .parse::<f64>()
                    .context("Enter a numerical parameter value")?;
                ensure!(value.is_finite(), "Use a finite numerical parameter value");
                match parameter {
                    "fn" => {
                        ensure!(
                            value >= 0.0 && value.fract() == 0.0 && value <= 1_048_576.0,
                            "fn must be zero or an integral real-point count up to 1048576"
                        );
                        ensure!(
                            value == 0.0 || (value as usize).is_power_of_two(),
                            "fn must be a power of two (or zero for automatic)"
                        );
                    }
                    "lb" => ensure!(value >= 0.0, "Native exponential weighting supports lb ≥ 0"),
                    _ => {}
                }
                return Ok(Command::Set {
                    parameter: parameter.to_owned(),
                    value,
                });
            }
            bail!(
                "'{line}' is not implemented in the native engine yet. Type help for the current command list."
            );
        }
    }
}

pub(crate) fn retrieve(name: &str, arguments: &[Value]) -> Result<Command> {
    let (path, show_parameters) = match arguments {
        [path] => (path.text()?, true),
        [path, Value::Text(flag)] if flag == "nomenu" => (path.text()?, false),
        _ => bail!("Use {name}('path') or {name}('path','nomenu')"),
    };
    ensure!(!path.is_empty(), "Enter an experiment path");
    Ok(Command::Retrieve {
        path: PathBuf::from(path),
        kind: if matches!(name, "rt" | "RT") {
            Kind::Fid
        } else {
            Kind::Parameters
        },
        show_parameters,
    })
}

pub(crate) fn drift(argument: &str) -> Result<Command> {
    let axis = match argument {
        "f1" => Dimension::F1,
        "f2" => Dimension::F2,
        _ => bail!("Use dc2d('f1') or dc2d('f2')"),
    };
    Ok(Command::Drift(axis))
}

pub(crate) fn rotation(angle: Option<f64>) -> Result<Command> {
    let angle = angle.unwrap_or(45.0);
    ensure!(
        angle.abs() < 89.9,
        "The VNMR rotation angle must have a magnitude below 89.9 degrees"
    );
    Ok(Command::Rotate(angle))
}

pub(crate) fn save(name: &str, args: &[Value]) -> Result<Save> {
    let mut options = Save::default();
    let Some((path, flags)) = args.split_first() else {
        return Ok(options);
    };
    let path = path.text()?;
    ensure!(!path.is_empty(), "Provide a VNMR archive name");
    options.path = Some(PathBuf::from(path));
    for flag in flags {
        match flag.text()? {
            "nolog" => options.omit_log = true,
            "nodb" => {}
            "force" => options.existing = Existing::Force,
            "replace" if options.existing != Existing::Force => {
                options.existing = Existing::Replace
            }
            "replace" => {}
            other => bail!("Unsupported {name} option {other}"),
        }
    }
    Ok(options)
}

pub(crate) fn fourier(name: &str, arguments: &[Value]) -> Result<Command> {
    let dc = match arguments {
        [] => None,
        [Value::Text(flag)] if flag == "dodc" => Some(true),
        [Value::Text(flag)] if flag == "nodc" => Some(false),
        _ => bail!("Use {name}, {name}('dodc'), or {name}('nodc')"),
    };
    Ok(Command::Fourier {
        weighted: name == "wft",
        dc,
    })
}

pub(crate) fn two_d(name: &str, arguments: &[Value]) -> Result<Command> {
    let wrapper = name.ends_with('a');
    let mut options = Options {
        weighted: name.starts_with('w'),
        archive_coefficients: wrapper,
        ..Options::default()
    };
    let mut coefficients = Vec::new();
    let mut wrapper_sign = None;
    let mut quoted_coefficients = false;
    for argument in arguments {
        match argument {
            Value::Text(mode) if mode == "ptype" => {
                options.positive = Some(true);
                wrapper_sign = Some(false);
            }
            Value::Text(mode) if mode == "ntype" => {
                options.positive = Some(false);
                wrapper_sign = Some(true);
            }
            Value::Text(mode) if mode == "t2dc" => options.direct_dc = Some(true),
            Value::Text(mode) if mode == "not2dc" => options.direct_dc = Some(false),
            Value::Text(mode) if mode == "t1dc" => options.indirect_dc = true,
            Value::Text(mode) if mode == "nopars" && !wrapper => {
                options.skip_parameter_copy = true;
            }
            Value::Text(matrix) if wrapper && matrix.split_whitespace().count() > 1 => {
                ensure!(
                    coefficients.is_empty(),
                    "Use one coefficient string with {name}"
                );
                coefficients = crate::two_d::parse_coefficient_string(matrix)?;
                quoted_coefficients = true;
            }
            Value::Text(mode) => bail!("Unsupported 2D processing option {mode}"),
            Value::Real(value) => {
                ensure!(
                    !quoted_coefficients,
                    "Use one coefficient string with {name}"
                );
                ensure!((*value as f32).is_finite(), "2D coefficient out of range");
                coefficients.push(*value as f32);
            }
        }
    }
    match coefficients.len() {
        0 => {}
        4 => options.whole_echo_coefficients = Some(coefficients.try_into().unwrap()),
        8 => options.coefficients = Some(coefficients.try_into().unwrap()),
        16 if !wrapper || quoted_coefficients => {
            options.four_trace_coefficients = Some(coefficients.try_into().unwrap());
        }
        16 => bail!("Pass sixteen coefficients to {name} as one quoted string"),
        _ => bail!("Expected four, eight, or sixteen 2D coefficients"),
    }
    if wrapper {
        options.four_trace_wrapper_sign = wrapper_sign;
    }
    Ok(Command::TwoD(options))
}

fn is_parameter_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_vnmr_spellings_without_shell_interpretation() {
        assert_eq!(
            parse("rt('/data/series (first).fid')").unwrap(),
            Command::Retrieve {
                path: "/data/series (first).fid".into(),
                kind: Kind::Fid,
                show_parameters: true,
            }
        );
        assert_eq!(
            parse("RTP('pulse.1')").unwrap(),
            Command::Retrieve {
                path: "pulse.1".into(),
                kind: Kind::Parameters,
                show_parameters: true,
            }
        );
        assert!(parse("rt('pulse.1','nomenu')").is_err()); // MAGICAL parses the whole call.
        assert_eq!(parse("sw?").unwrap(), Command::Query("sw".into()));
        assert_eq!(
            parse("rp = -30").unwrap(),
            Command::Set {
                parameter: "rp".into(),
                value: -30.0
            }
        );
        assert_eq!(
            parse("wft").unwrap(),
            Command::Fourier {
                weighted: true,
                dc: None
            }
        );
        assert_eq!(parse("go").unwrap(), Command::Go(None));
        assert_eq!(parse("aa").unwrap(), Command::Abort);
        assert_eq!(parse("rotate").unwrap(), Command::Rotate(45.0));
        assert_eq!(parse("rotate(-30)").unwrap(), Command::Rotate(-30.0));
        assert_eq!(parse("foldj").unwrap(), Command::FoldJ);
        assert!(parse("rotate(90)").is_err());
        assert!(parse("fn=1000").is_err());
        assert!(parse("lb=nan").is_err());
    }
}
