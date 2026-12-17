// Forward LPFFT uses the same normal equations, eigenvalue cutoff, and
// unit-circle stabilization as OpenVnmrJ's lpqld.c and lpz.c.
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use rustfft::num_complex::{Complex32, Complex64};

const RELATIVE_EIGENVALUE_CUTOFF: f64 = 5.0e-14;
const MAX_ORDER: usize = 32;

#[derive(Debug)]
pub(crate) struct Prediction {
    order: usize,
    fit_start: usize,
    fit_end: usize,
    extension_start: usize,
    extension_end: usize,
}

impl Prediction {
    pub(crate) fn f1(
        params: &Parameters,
        acquired: usize,
        transformed: usize,
    ) -> Result<Option<Self>> {
        if params.text("proc1").is_none_or(|method| method == "ft") {
            return Ok(None);
        }
        ensure!(
            params.text("proc1") == Some("lp"),
            "Unsupported F1 processing method"
        );
        ensure!(
            params.text("lpalg1") == Some("lpfft") && params.text("lpopt1") == Some("f"),
            "F1 linear prediction currently supports forward lpfft"
        );
        let read = |name: &str| -> Result<usize> {
            let values = params
                .values(name)
                .with_context(|| format!("Missing F1 LP parameter {name}"))?;
            ensure!(
                values.len() == 1,
                "Arrayed F1 LP parameter {name} is pending"
            );
            let value = params
                .number(name)
                .with_context(|| format!("Invalid F1 LP parameter {name}"))?;
            ensure!(
                value >= 1.0 && value <= transformed as f64 && value.fract() == 0.0,
                "F1 LP parameter {name} is out of range"
            );
            Ok(value as usize)
        };
        for name in ["lpalg1", "lpopt1"] {
            ensure!(
                params.values(name).is_some_and(|values| values.len() == 1),
                "Arrayed F1 LP parameter {name} is pending"
            );
        }
        let order = read("lpfilt1")?;
        let fit_count = read("lpnupts1")?;
        let fit_end = read("strtlp1")?;
        let extension_start = read("strtext1")? - 1;
        let extension_end = extension_start + read("lpext1")?;
        ensure!(
            order <= MAX_ORDER
                && order < fit_count
                && fit_count <= fit_end
                && fit_end <= acquired
                && extension_start >= order
                && extension_start <= acquired
                && extension_end <= transformed,
            "Inconsistent F1 LP filter length, training window, or extension range"
        );
        Ok(Some(Self {
            order,
            fit_start: fit_end - fit_count,
            fit_end,
            extension_start,
            extension_end,
        }))
    }

    pub(crate) fn extent(&self, acquired: usize) -> usize {
        acquired.max(self.extension_end)
    }

    pub(crate) fn extend(&self, data: &mut [Complex32]) -> Result<()> {
        let fitted = least_squares(&data[self.fit_start..self.fit_end], self.order)?;
        let coefficients = stabilize(&fitted)?;
        for point in self.extension_start..self.extension_end {
            let samples = data[point - self.order..point].iter().rev();
            let predicted = coefficients
                .iter()
                .zip(samples)
                .fold(Complex32::default(), |sum, (coef, sample)| {
                    sum + Complex32::new(coef.re as f32, coef.im as f32) * sample
                });
            ensure!(predicted.is_finite(), "F1 linear prediction overflow");
            data[point] = predicted;
        }
        Ok(())
    }
}

fn least_squares(data: &[Complex32], order: usize) -> Result<Vec<Complex64>> {
    let data: Vec<_> = data
        .iter()
        .map(|z| Complex64::new(f64::from(z.re), f64::from(z.im)))
        .collect();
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
    ensure!(trace.is_finite(), "F1 LP fitting data overflow");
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
            order: 4,
            fit_start: 0,
            fit_end: 24,
            extension_start: 24,
            extension_end: 48,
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
