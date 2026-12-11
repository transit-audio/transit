//! The fitted timeline and the small least-squares and median helpers of item 2 (ADR 0043
//! amendment 2026-12-10 (2)). Everything is in host nanoseconds as `f64`; nothing allocates.

/// Nanoseconds in a millisecond.
pub const MS: f64 = 1e6;
/// The valid tempo range of an estimate (item 2.3), in quarter notes per minute.
pub const MIN_BPM: f64 = 5.0;
pub const MAX_BPM: f64 = 1000.0;

/// One fit of the stamps against the count (item 2.3): the host time of count `c` is
/// `a + b*x + k*x^2` with `x = c - c_ref`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    /// The reference count: the newest point the seed used.
    pub c_ref: i64,
    /// The fitted host time of tick `c_ref`, in nanoseconds on the port's host origin.
    pub a: f64,
    /// The period at `c_ref`, in nanoseconds per tick.
    pub b: f64,
    /// The curvature, in nanoseconds per tick squared.
    pub k: f64,
}

impl Fit {
    /// The fitted host time of count `c`.
    #[must_use]
    pub fn predict(&self, c: f64) -> f64 {
        let x = c - self.c_ref as f64;
        self.a + self.b * x + self.k * x * x
    }

    /// The tempo at `c_ref`, `60e9 / (24*b)`.
    #[must_use]
    pub fn bpm(&self) -> f64 {
        bpm_of(self.b)
    }

    /// The fitted timeline `phi(t)` (the Terms and item 2.3): the count position, a real number, that
    /// this fit assigns to host time `t` (the caller subtracts any input delay first). `d` solves
    /// `a + b*d + k*d^2 = t` by two Newton steps from `d = (t - a)/b`.
    #[must_use]
    pub fn phi(&self, t: f64) -> f64 {
        self.c_ref as f64 + self.offset(t)
    }

    /// The rate of the timeline at host time `t`, `1/(b + 2*k*d)` ticks per nanosecond.
    #[must_use]
    pub fn rate(&self, t: f64) -> f64 {
        let d = self.offset(t);
        1.0 / (self.b + 2.0 * self.k * d)
    }

    fn offset(&self, t: f64) -> f64 {
        let mut d = (t - self.a) / self.b;
        for _ in 0..2 {
            let f = self.a + self.b * d + self.k * d * d - t;
            let slope = self.b + 2.0 * self.k * d;
            if slope != 0.0 && slope.is_finite() {
                d -= f / slope;
            }
        }
        d
    }

    /// Whether the fit is finite with a tempo inside 5 to 1000 BPM (item 2.3).
    #[must_use]
    pub fn valid(&self) -> bool {
        self.a.is_finite() && self.k.is_finite() && self.b.is_finite() && self.b > 0.0 && (MIN_BPM..=MAX_BPM).contains(&self.bpm())
    }
}

/// Quarter notes per minute of a period of `b` nanoseconds per tick (24 ticks a quarter).
#[must_use]
pub fn bpm_of(b: f64) -> f64 {
    60e9 / (24.0 * b)
}

/// The median of `values` (sorted in place; the mean of the two middle values for an even count,
/// as section 3 defines it). `None` when empty.
pub fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    let upper = values.get(n / 2).copied()?;
    if n % 2 == 1 {
        return Some(upper);
    }
    Some((values.get(n / 2 - 1).copied()? + upper) / 2.0)
}

/// The least-squares line `y = intercept + slope*x` through the points; `None` with fewer than two
/// distinct x.
pub fn line(points: impl Iterator<Item = (f64, f64)> + Clone) -> Option<(f64, f64)> {
    let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for (x, y) in points.clone() {
        n += 1.0;
        sx += x;
        sy += y;
    }
    if n < 2.0 {
        return None;
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for (x, y) in points {
        sxx += (x - mx) * (x - mx);
        sxy += (x - mx) * (y - my);
    }
    if sxx <= 0.0 {
        return None;
    }
    let slope = sxy / sxx;
    Some((slope, my - slope * mx))
}

/// The curvature of the free least-squares quadratic `y = c0 + c1*x + c2*x^2` through the points
/// (`c2`); `None` when the normal equations are singular. x is centered first, which leaves `c2`
/// unchanged and keeps the sums well conditioned.
pub fn quadratic_curvature(points: impl Iterator<Item = (f64, f64)> + Clone) -> Option<f64> {
    let (mut n, mut sx) = (0.0, 0.0);
    for (x, _) in points.clone() {
        n += 1.0;
        sx += x;
    }
    if n < 3.0 {
        return None;
    }
    let mx = sx / n;
    let mut s = [0.0f64; 5];
    let mut t = [0.0f64; 3];
    for (x, y) in points {
        let u = x - mx;
        let mut p = 1.0;
        for (i, slot) in s.iter_mut().enumerate() {
            *slot += p;
            if let Some(ti) = t.get_mut(i) {
                *ti += p * y;
            }
            p *= u;
        }
    }
    // Cramer's rule on [s0 s1 s2; s1 s2 s3; s2 s3 s4] (c0 c1 c2) = (t0 t1 t2).
    let det3 = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let a = [[s[0], s[1], s[2]], [s[1], s[2], s[3]], [s[2], s[3], s[4]]];
    let det = det3(a);
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let a2 = [[s[0], s[1], t[0]], [s[1], s[2], t[1]], [s[2], s[3], t[2]]];
    let c2 = det3(a2) / det;
    c2.is_finite().then_some(c2)
}
