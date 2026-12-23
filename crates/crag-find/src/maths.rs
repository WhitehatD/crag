//! What finding needs beyond adding, multiplying, dividing and the square
//! root, which every processor rounds alike. A system's own `exp` or `ln`
//! differs in the last bit from one machine to the next; these do not.

/// The nearest whole number, halves to the even one, for |x| below 2^22: up
/// there a float has no room for a fraction, so adding rounds it off.
#[inline(always)]
pub fn round(x: f32) -> f32 {
    const UP: f32 = 12_582_912.0;
    (x + UP) - UP
}

/// e^x, within a few parts in ten million.
#[inline(always)]
pub fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0);
    let n = round(x * std::f32::consts::LOG2_E);
    let r = x - n * 0.693_359_4 - n * -2.121_944_4e-4;
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (0.166_666_67
                    + r * (0.041_666_67 + r * (0.008_333_334 + r * 0.001_388_889)))));
    p * f32::from_bits(((n as i32 + 127) << 23) as u32)
}

/// ln(1 + x) for x of nought or more.
#[inline(always)]
pub fn ln_1p(x: f32) -> f32 {
    let bits = (1.0 + x).to_bits();
    let mut e = (bits >> 23) as i32 - 127;
    let mut m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    if m > std::f32::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let z = s * s;
    2.0 * s * (1.0 + z * (0.333_333_34 + z * (0.2 + z * (0.142_857_15 + z * 0.111_111_11))))
        + e as f32 * std::f32::consts::LN_2
}

/// The Gaussian error linear unit, its `erf` by Abramowitz and Stegun 7.1.26.
#[inline(always)]
pub fn gelu(x: f32) -> f32 {
    let a = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * a);
    let p = t
        * (0.254_829_6
            + t * (-0.284_496_72 + t * (1.421_413_8 + t * (-1.453_152 + t * 1.061_405_4))));
    let erf = 1.0 - p * exp(-a * a);
    0.5 * x * (1.0 + if x < 0.0 { -erf } else { erf })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods)] // held against the system's own
    fn they_are_the_functions_they_are_named_for() {
        for i in -8000..=8000 {
            let x = i as f32 * 0.01;
            assert_eq!(round(x * 7.25), (x * 7.25).round_ties_even());
            assert!((exp(x) / x.exp() - 1.0).abs() < 1e-6, "e^{x}");
            let y = x.abs() * 40.0;
            assert!(
                (ln_1p(y) - y.ln_1p()).abs() < 1e-6 * (1.0 + y.ln_1p()),
                "ln(1 + {y})"
            );
        }
        assert_eq!([round(0.5), round(1.5), round(-2.5)], [0.0, 2.0, -2.0]);
        // Three values of x/2 · (1 + erf(x/√2)) from a table of erf.
        for (x, want) in [(0.0, 0.0), (1.0, 0.841_345), (-1.0, -0.158_655)] {
            assert!((gelu(x) - want).abs() < 1e-5, "gelu({x})");
        }
    }
}
