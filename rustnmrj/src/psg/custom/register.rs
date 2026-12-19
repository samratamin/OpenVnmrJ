/// Bounds follow the signed integer operators in nvacq/A32Interp.c.
#[derive(Clone, Copy)]
pub(super) struct Bounds(pub i32, pub i32);

impl Bounds {
    pub const ALL: Self = Self(i32::MIN, i32::MAX);

    pub fn exact(value: i32) -> Self {
        Self(value, value)
    }

    pub fn arithmetic(self, operation: i32, other: Self) -> Option<Self> {
        let Self(lo, hi) = self;
        let Self(other_lo, other_hi) = other;
        Some(match operation {
            2 => Self(lo.checked_add(1)?, hi.checked_add(1)?),
            3 => Self(lo.checked_sub(1)?, hi.checked_sub(1)?),
            20 => self,
            21 => self.remainder(2),
            22 => self.remainder(4),
            23 => Self(lo / 2, hi / 2),
            24 => Self(lo.checked_mul(2)?, hi.checked_mul(2)?),
            30 => Self(lo.checked_add(other_lo)?, hi.checked_add(other_hi)?),
            31 => Self(lo.checked_sub(other_hi)?, hi.checked_sub(other_lo)?),
            32 => {
                let values = [
                    lo.checked_mul(other_lo)?,
                    lo.checked_mul(other_hi)?,
                    hi.checked_mul(other_lo)?,
                    hi.checked_mul(other_hi)?,
                ];
                Self(*values.iter().min()?, *values.iter().max()?)
            }
            33 if other_lo == other_hi => {
                let a = lo.checked_div(other_lo)?;
                let b = hi.checked_div(other_lo)?;
                Self(a.min(b), a.max(b))
            }
            34 if other_lo == other_hi && other_lo > 0 => self.remainder(other_hi),
            34 if other_lo > 0 => Self(lo.min(0).max(1 - other_hi), hi.max(0).min(other_hi - 1)),
            _ => return None,
        })
    }

    fn remainder(self, divisor: i32) -> Self {
        let Self(lo, hi) = self;
        if lo / divisor == hi / divisor {
            return Self(lo % divisor, hi % divisor);
        }
        Self(
            if lo < 0 { lo.max(1 - divisor) } else { 0 },
            if hi > 0 { hi.min(divisor - 1) } else { 0 },
        )
    }
}
