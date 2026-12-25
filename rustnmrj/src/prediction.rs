// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use rustfft::num_complex::{Complex32, Complex64};

const RELATIVE_EIGENVALUE_CUTOFF: f64 = 5.0e-14;
const MAX_ORDER: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    LeastSquares,
    Autoregressive,
}

#[derive(Debug)]
pub(crate) struct Prediction {
    method: Method,
    direction: Direction,
    order: usize,
    fit: std::ops::Range<usize>,
    extension: std::ops::Range<usize>,
}

impl Prediction {
    pub(crate) fn f1(
        params: &Parameters,
        acquired: usize,
        transformed: usize,
    ) -> Result<Option<Self>> {
        match params.text("proc1") {
            None | Some("ft") => return Ok(None),
            Some("lp") => (),
            Some(method) => anyhow::bail!("Unsupported F1 processing method {method}"),
        }
        Self::read(params, "1", acquired, transformed).map(Some)
    }

    pub(crate) fn direct(
        params: &Parameters,
        acquired: usize,
        transformed: usize,
    ) -> Result<Option<Self>> {
        match params.text("proc") {
            None | Some("ft") => Ok(None),
            Some("lp") => Self::read(params, "", acquired, transformed).map(Some),
            Some(method) => {
                anyhow::bail!("Unsupported direct-dimension processing method {method}")
            }
        }
    }

    pub(crate) fn extent(&self, acquired: usize) -> usize {
        acquired.max(self.extension.end)
    }

    fn read(
        params: &Parameters,
        suffix: &str,
        acquired: usize,
        transformed: usize,
    ) -> Result<Self> {
        // OpenVnmrJ findLPsize returns one pass when P_getsize returns a
        // nonzero count. Both transforms therefore read the first saved value.
        let value = |name: &str| params.text(&format!("{name}{suffix}"));
        let integer = |name: &str| -> Result<usize> {
            let raw =
                value(name).with_context(|| format!("Missing LP parameter {name}{suffix}"))?;
            let number = raw
                .parse::<f64>()
                .with_context(|| format!("Invalid LP parameter {name}{suffix}"))?;
            let rounded = (number + 0.5).floor();
            ensure!(
                rounded >= 1.0 && rounded <= transformed as f64,
                "LP parameter {name}{suffix} is out of range"
            );
            Ok(rounded as usize)
        };
        let method = match value("lpalg") {
            Some("lpfft") => Method::LeastSquares,
            Some("lparfft") => Method::Autoregressive,
            _ => anyhow::bail!("LP method lpalg{suffix} must be lpfft or lparfft"),
        };
        let direction = match value("lpopt") {
            Some("f") => Direction::Forward,
            Some("b") => Direction::Backward,
            _ => anyhow::bail!("LP direction lpopt{suffix} must be f or b"),
        };
        let order = integer("lpfilt")?;
        ensure!(
            order <= MAX_ORDER && order < acquired / 2,
            "LP filter length must be at most {MAX_ORDER} and less than half the acquired points"
        );
        let fit_count = if value("lpnupts").is_some() {
            integer("lpnupts")?
        } else {
            order * 2
        };
        ensure!(
            fit_count >= order * 2,
            "LP fit window must contain twice the filter length"
        );
        let fit_at = integer("strtlp")?;
        let extension_at = integer("strtext")?;
        let extension_count = integer("lpext")?;
        let (fit, extension) = match direction {
            Direction::Forward => {
                let end = extension_at - 1 + extension_count;
                ensure!(
                    fit_count <= fit_at
                        && fit_at <= acquired
                        && extension_at > order
                        && extension_at - 1 <= acquired
                        && end <= transformed,
                    "Inconsistent forward LP training window or extension range"
                );
                (fit_at - fit_count..fit_at, extension_at - 1..end)
            }
            Direction::Backward => {
                let end = fit_at - 1 + fit_count;
                ensure!(
                    end <= acquired
                        && extension_count <= extension_at
                        && extension_at + order <= acquired,
                    "Inconsistent backward LP training window or extension range"
                );
                (
                    fit_at - 1..end,
                    extension_at - extension_count..extension_at,
                )
            }
        };
        Ok(Self {
            method,
            direction,
            order,
            fit,
            extension,
        })
    }

    pub(crate) fn extend(&self, data: &mut [Complex32]) -> Result<()> {
        let mut fit: Vec<_> = data[self.fit.clone()]
            .iter()
            .map(|z| Complex64::new(f64::from(z.re), f64::from(z.im)))
            .collect();
        let mut coefficients = match self.method {
            Method::LeastSquares => {
                if self.direction == Direction::Backward {
                    fit.reverse();
                }
                least_squares(&fit, self.order)?
            }
            Method::Autoregressive => autoregressive(&fit, self.order, self.direction)?,
        };
        if self.method == Method::LeastSquares && self.direction == Direction::Forward {
            coefficients = stabilize(&coefficients)?;
        }
        let coefficients: Vec<_> = coefficients
            .into_iter()
            .map(|coef| Complex32::new(coef.re as f32, coef.im as f32))
            .collect();
        for offset in 0..self.extension.len() {
            let (point, predicted) = match self.direction {
                Direction::Forward => {
                    let point = self.extension.start + offset;
                    let samples = data[point - self.order..point].iter().rev();
                    (
                        point,
                        coefficients
                            .iter()
                            .zip(samples)
                            .map(|(coef, sample)| coef * sample)
                            .sum::<Complex32>(),
                    )
                }
                Direction::Backward => {
                    let point = self.extension.end - 1 - offset;
                    let samples = &data[point + 1..=point + self.order];
                    (
                        point,
                        coefficients
                            .iter()
                            .zip(samples)
                            .map(|(coef, sample)| coef * sample)
                            .sum::<Complex32>(),
                    )
                }
            };
            ensure!(predicted.is_finite(), "Linear prediction overflow");
            data[point] = predicted;
        }
        Ok(())
    }
}

fn least_squares(data: &[Complex64], order: usize) -> Result<Vec<Complex64>> {
    let width = order * 2;
    let mut gram = vec![Complex64::default(); order * order];
    let mut rhs = vec![Complex64::default(); order];
    for window in data.windows(order + 1) {
        for row in 0..order {
            let a = window[order - 1 - row].conj();
            rhs[row] += a * window[order];
            for col in row..order {
                gram[row * order + col] += a * window[order - 1 - col];
            }
        }
    }
    let trace: f64 = (0..order).map(|i| gram[i * (order + 1)].re).sum();
    if trace == 0.0 {
        return Ok(rhs);
    }
    ensure!(trace.is_finite(), "LP fitting data overflow");
    // The real block form of the Hermitian system retains both complex
    // quadratures, including when the fitted model has deficient rank.
    let mut real = vec![0.0; width * width];
    let mut right = vec![0.0; width];
    for row in 0..order {
        right[row] = rhs[row].re;
        right[row + order] = rhs[row].im;
        for col in 0..order {
            let value = if col >= row {
                gram[row * order + col]
            } else {
                gram[col * order + row].conj()
            };
            real[row * width + col] = value.re;
            real[(row + order) * width + col + order] = value.re;
            real[row * width + col + order] = -value.im;
            real[(row + order) * width + col] = value.im;
        }
    }
    let solution = solve_symmetric(real, right, trace)?;
    Ok((0..order)
        .map(|i| Complex64::new(solution[i], solution[i + order]))
        .collect())
}

// Use the lag convention and common fitting window from lpz.c. Toeplitz
// recursion solves the complex normal equations without squaring them.
fn autoregressive(
    data: &[Complex64],
    order: usize,
    direction: Direction,
) -> Result<Vec<Complex64>> {
    let samples = data.len() - order;
    let correlation: Vec<_> = (0..=order)
        .map(|lag| {
            data[order..]
                .iter()
                .zip(&data[order - lag..])
                .map(|(present, prior)| present * prior.conj())
                .sum::<Complex64>()
                / samples as f64
        })
        .collect();
    let mut variance = correlation[0].re;
    let mut model = Vec::<Complex64>::with_capacity(order);
    let mut solution = Vec::<Complex64>::with_capacity(order);
    for m in 0..order {
        ensure!(
            variance.abs() >= 1e-15,
            "Singular F1 LP autocorrelation matrix"
        );
        let row = &correlation[1..][..m];
        let residual = |vector: &[Complex64], target| {
            row.iter()
                .rev()
                .zip(vector)
                .fold(target, |sum, (lag, coeff)| sum - lag * coeff)
        };
        let target = match direction {
            Direction::Forward => correlation[m + 1],
            // The legacy backward RHS starts at R(-(M - 1)) and leaves its
            // final slot uninitialized. Use zero for that slot deterministically.
            Direction::Backward if m + 1 < order => correlation[order - m - 1].conj(),
            Direction::Backward => Complex64::default(),
        };
        let coefficient = residual(&solution, target) / variance;
        for (term, reflection) in solution.iter_mut().zip(model.iter().rev()) {
            *term -= coefficient * reflection.conj();
        }
        solution.push(coefficient);
        let reflection = residual(&model, correlation[m + 1]) / variance;
        let next_model: Vec<_> = model
            .iter()
            .zip(model.iter().rev())
            .map(|(term, reverse)| term - reflection * reverse.conj())
            .chain(std::iter::once(reflection))
            .collect();
        model = next_model;
        variance *= 1.0 - reflection.norm_sqr();
    }
    solution.reverse();
    Ok(solution)
}

fn solve_symmetric(mut matrix: Vec<f64>, rhs: Vec<f64>, trace: f64) -> Result<Vec<f64>> {
    let width = rhs.len();
    let mut vectors = vec![0.0; width * width];
    let mut tolerance = trace * f64::EPSILON;
    if tolerance == 0.0 {
        tolerance = f64::MIN_POSITIVE;
    }
    for row in 0..width {
        vectors[row * (width + 1)] = 1.0;
    }
    for _ in 0..80 {
        let mut changed = false;
        for p in 0..width {
            for q in p + 1..width {
                let pq = matrix[p * width + q];
                if pq.abs() <= tolerance {
                    continue;
                }
                changed = true;
                let pp = matrix[p * (width + 1)];
                let qq = matrix[q * (width + 1)];
                let diff = (qq - pp) / (2.0 * pq);
                let tangent = diff.signum() / (diff.abs() + diff.hypot(1.0));
                let cosine = 1.0 / tangent.hypot(1.0);
                let sine = tangent * cosine;
                matrix[p * (width + 1)] = pp - tangent * pq;
                matrix[q * (width + 1)] = qq + tangent * pq;
                matrix[p * width + q] = 0.0;
                matrix[q * width + p] = 0.0;
                for row in 0..width {
                    if row != p && row != q {
                        let a = matrix[row * width + p];
                        let b = matrix[row * width + q];
                        let a2 = cosine * a - sine * b;
                        let b2 = sine * a + cosine * b;
                        matrix[row * width + p] = a2;
                        matrix[p * width + row] = a2;
                        matrix[row * width + q] = b2;
                        matrix[q * width + row] = b2;
                    }
                    let a = vectors[row * width + p];
                    let b = vectors[row * width + q];
                    vectors[row * width + p] = cosine * a - sine * b;
                    vectors[row * width + q] = sine * a + cosine * b;
                }
            }
        }
        if !changed {
            let cutoff = trace * RELATIVE_EIGENVALUE_CUTOFF;
            let projection = (0..width)
                .map(|col| {
                    let eigen = matrix[col * (width + 1)];
                    if eigen.abs() <= cutoff {
                        return 0.0;
                    }
                    rhs.iter()
                        .enumerate()
                        .map(|(row, &value)| vectors[row * width + col] * value)
                        .sum::<f64>()
                        / eigen
                })
                .collect::<Vec<_>>();
            return Ok(vectors
                .chunks_exact(width)
                .map(|row| {
                    row.iter()
                        .zip(&projection)
                        .map(|(eigenvector, projected)| eigenvector * projected)
                        .sum()
                })
                .collect());
        }
    }
    anyhow::bail!("F1 LP eigensystem failed to converge")
}

fn stabilize(coefs: &[Complex64]) -> Result<Vec<Complex64>> {
    if coefs.iter().all(|coef| coef.norm_sqr() == 0.0) {
        return Ok(coefs.to_vec());
    }
    let polynomial = std::iter::once(Complex64::new(1.0, 0.0))
        .chain(coefs.iter().map(|&value| -value))
        .collect::<Vec<_>>();
    let mut remaining = polynomial.clone();
    let mut roots = Vec::with_capacity(coefs.len());
    for degree in (2..=coefs.len()).rev() {
        let root = laguerre(&remaining[..=degree], Complex64::default())?;
        for i in 1..degree {
            let result = remaining[i - 1] * root;
            remaining[i] += result;
        }
        roots.push(root);
    }
    roots.push(-remaining[1]);
    for root in &mut roots {
        let polished = laguerre(&polynomial, *root)?;
        *root = polished / polished.norm().max(1.0);
    }
    if roots.iter().all(|root| root.norm() < 1.0 - 1e-9) {
        return Ok(coefs.to_vec());
    }
    let mut adjusted = vec![Complex64::default(); polynomial.len()];
    adjusted[0] = Complex64::new(1.0, 0.0);
    for (i, root) in roots.iter().enumerate() {
        for j in (1..=i + 1).rev() {
            let term = adjusted[j - 1] * root;
            adjusted[j] -= term;
        }
    }
    Ok(adjusted[1..].iter().map(|&value| -value).collect())
}

fn laguerre(polynomial: &[Complex64], mut root: Complex64) -> Result<Complex64> {
    let degree = (polynomial.len() - 1) as f64;
    for iteration in 0..100 {
        let mut value = polynomial[0];
        let mut derivative = Complex64::default();
        let mut half_second = Complex64::default();
        let mut error = value.norm();
        for &coefficient in &polynomial[1..] {
            half_second = root * half_second + derivative;
            derivative = root * derivative + value;
            value = root * value + coefficient;
            error = value.norm() + root.norm() * error;
        }
        if value.norm() <= error * 8.0 * f64::EPSILON {
            return Ok(root);
        }
        let g = derivative / value;
        let h = g * g - 2.0 * half_second / value;
        let radical = ((degree - 1.0) * (degree * h - g * g)).sqrt();
        let plus = g + radical;
        let minus = g - radical;
        let divisor = if plus.norm_sqr() >= minus.norm_sqr() {
            plus
        } else {
            minus
        };
        let delta = if divisor.norm_sqr() == 0.0 {
            Complex64::from_polar(1.0 + root.norm(), f64::from(iteration))
        } else {
            degree / divisor
        };
        root -= delta;
        if delta.norm() <= 1e-13 * root.norm().max(1.0) {
            return Ok(root);
        }
    }
    anyhow::bail!("F1 LP polynomial roots failed to converge")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extrapolates_a_rank_deficient_complex_tone() {
        let tone = Complex32::from_polar(0.97, 0.4);
        let mut data: Vec<_> = (0..24).map(|n| tone.powu(n)).collect();
        data.resize(48, Complex32::default());
        Prediction {
            method: Method::LeastSquares,
            direction: Direction::Forward,
            order: 4,
            fit: 0..24,
            extension: 24..48,
        }
        .extend(&mut data)
        .unwrap();
        for (n, value) in (24..48).zip(&data[24..]) {
            assert!((*value - tone.powu(n)).norm() < 2e-6);
        }
    }

    #[test]
    fn caps_unstable_poles_at_unit_magnitude() {
        let imaginary = Complex64::new(0.0, 1.2);
        let real = Complex64::new(0.8, 0.0);
        let coefficients = stabilize(&[imaginary + real, -imaginary * real]).unwrap();
        assert!((coefficients[0] - Complex64::new(0.8, 1.0)).norm() < 1e-10);
        assert!((coefficients[1] - Complex64::new(0.0, -0.8)).norm() < 1e-10);
    }
}
