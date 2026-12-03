use super::{Arg, CellError, Ctx, R, Value, num_val, num_without_bool};

fn poly(x: f64, coefficients: &[f64]) -> f64 {
    coefficients.iter().rev().fold(0.0, |p, &c| p * x + c)
}

// Hart et al., Computer Approximations, §6.8: rational fits for J and the regular
// part of Y below 8, and amplitude/phase fits above it (Numerical Recipes §6.5).
const TWO_OVER_PI: f64 = 636_619_772.0 / 1e9;

fn ordinary_seed(x: f64, order_one: bool, second_kind: bool) -> f64 {
    if x >= 8.0 {
        let z = 8.0 / x;
        let t = z * z;
        let (phase, p, q) = if order_one {
            (
                x - 2.356_194_491,
                poly(t, &[1.0, 0.001_831_05, -0.000_035_163_964_96, 0.000_002_457_520_174, -0.000_000_240_337_019]),
                poly(t, &[0.046_874_999_95, -0.000_200_269_087_3, 0.000_008_449_199_096, -0.000_000_882_289_87, 0.000_000_105_787_412]),
            )
        } else {
            (
                x - 785_398_164.0 / 1e9,
                poly(t, &[1.0, -0.001_098_628_627, 0.000_027_345_104_07, -0.000_002_073_370_639, 0.000_000_209_388_721_1]),
                // Numerical Recipes prints the last Q₀ term as 0.934945152e-7 for Y₀ but
                // 0.934935152e-7 for J₀; Excel's cached BESSELY(10,0) matches the Y₀ value exactly.
                poly(t, &[-0.015_624_999_95, 0.000_143_048_876_5, -0.000_006_911_147_651, 0.000_000_762_109_516_1, -0.000_000_093_494_515_2]),
            )
        };
        let (sin, cos) = phase.sin_cos();
        return (TWO_OVER_PI / x).sqrt() * if second_kind { p * sin + z * q * cos } else { p * cos - z * q * sin };
    }
    let t = x * x;
    if order_one {
        let j = x * poly(t, &[72_362_614_232.0, -7_895_059_235.0, 242_396_853.1, -2_972_611.439, 15_704.482_60, -30.160_366_06])
            / poly(t, &[144_725_228_442.0, 2_300_535_178.0, 18_583_304.74, 99_447.433_94, 376.999_139_7, 1.0]);
        if !second_kind {
            return j;
        }
        let regular = x * poly(t, &[-4_900_604_943_000.0, 1_275_274_390_000.0, -51_534_381_390.0, 734_926_455.1, -4_237_922.726, 8_511.937_935])
            / poly(t, &[24_995_805_700_000.0, 424_441_966_400.0, 3_733_650_367.0, 22_459_040.02, 102_042.605_0, 354.963_288_5, 1.0]);
        regular + TWO_OVER_PI * (j * x.ln() - x.recip())
    } else {
        let j = poly(t, &[57_568_490_574.0, -13_362_590_354.0, 651_619_640.7, -11_214_424.18, 77_392.330_17, -184.905_245_6])
            / poly(t, &[57_568_490_411.0, 1_029_532_985.0, 9_494_680.718, 59_272.648_53, 267.853_271_2, 1.0]);
        if !second_kind {
            return j;
        }
        let regular = poly(t, &[-2_957_821_389.0, 7_062_834_065.0, -512_359_803.6, 10_879_881.29, -86_327.927_57, 228.462_273_3])
            / poly(t, &[40_076_544_269.0, 745_249_964.8, 7_189_466.438, 47_447.264_70, 226.103_024_4, 1.0]);
        regular + TWO_OVER_PI * j * x.ln()
    }
}

fn bessel_j(n: u32, x: f64) -> f64 {
    let ax = x.abs();
    let j = if n == 0 {
        ordinary_seed(ax, false, false)
    } else if n == 1 {
        ordinary_seed(ax, true, false)
    } else if ax > f64::from(n) {
        ordinary_upward(n, ax, false)
    } else if ax == 0.0 {
        0.0
    } else if ax < 1e-4 {
        let leading = small_bessel_leading(n, ax);
        leading * (1.0 - ax * ax / (4.0 * (f64::from(n) + 1.0)))
    } else {
        // In the region |x| ≤ n, upward recurrence amplifies errors. Miller's backward
        // recurrence uses J0 + 2 J2 + 2 J4 + ... = 1 to normalize without a seed fit.
        let top = (n + (40.0 * f64::from(n)).sqrt() as u32) & !1;
        let (mut next, mut curr, mut selected, mut even_sum) = (0.0, 1.0, 0.0, 1.0);
        for k in (1..=top).rev() {
            let prev = (2.0 * f64::from(k) / ax) * curr - next;
            (next, curr) = (curr, prev);
            if curr.abs() > 1e100 {
                curr *= 1e-100;
                next *= 1e-100;
                even_sum *= 1e-100;
                selected *= 1e-100;
            }
            if k == n {
                selected = next;
            }
            if k % 2 == 1 && k != 1 {
                even_sum += curr;
            }
        }
        selected / (curr + 2.0 * even_sum)
    };
    if x < 0.0 && n % 2 == 1 { -j } else { j }
}

// First term of the defining series; at small x this also avoids overflow in 2k/x.
fn small_bessel_leading(n: u32, x: f64) -> f64 {
    let order = f64::from(n);
    (order * (x.ln() - std::f64::consts::LN_2) - crate::special::ln_gamma(order + 1.0)).exp()
}

fn ordinary_upward(n: u32, x: f64, second_kind: bool) -> f64 {
    let mut lo = ordinary_seed(x, false, second_kind);
    if n == 0 {
        return lo;
    }
    let mut hi = ordinary_seed(x, true, second_kind);
    for k in 1..n {
        (lo, hi) = (hi, (2.0 * f64::from(k) / x) * hi - lo);
        if !hi.is_finite() {
            break;
        }
    }
    hi
}

// Abramowitz & Stegun, Handbook of Mathematical Functions, 9.8.1–9.8.4.
fn modified_i_seed(x: f64, order_one: bool) -> f64 {
    if x < 3.75 {
        let t = (x / 3.75).powi(2);
        if order_one {
            x * poly(t, &[0.5, 0.878_905_94, 0.514_988_69, 0.150_849_34, 0.026_587_33, 0.003_015_32, 0.000_324_11])
        } else {
            poly(t, &[1.0, 3.515_622_9, 3.089_942_4, 1.206_749_2, 0.265_973_2, 0.036_076_8, 0.004_581_3])
        }
    } else {
        let t = 3.75 / x;
        let coefficients: &[f64] = if order_one {
            &[0.398_942_28, -0.039_880_24, -0.003_620_18, 0.001_638_01, -0.010_315_55, 0.022_829_67, -0.028_953_12, 0.017_876_54, -0.004_200_59]
        } else {
            &[0.398_942_28, 0.013_285_92, 0.002_253_19, -0.001_575_65, 0.009_162_81, -0.020_577_06, 0.026_355_37, -0.016_476_33, 0.003_923_77]
        };
        let exp_half = (0.5 * x).exp();
        (poly(t, coefficients) / x.sqrt() * exp_half) * exp_half
    }
}

fn bessel_i(n: u32, x: f64) -> f64 {
    let ax = x.abs();
    let result = if n <= 1 {
        modified_i_seed(ax, n == 1)
    } else if ax == 0.0 {
        0.0
    } else if ax < 1e-4 {
        let leading = small_bessel_leading(n, ax);
        leading * (1.0 + ax * ax / (4.0 * (f64::from(n) + 1.0)))
    } else if ax > 716.0 {
        // Preserve the log-scaled defining series for large x, where I₀ can overflow
        // even though Iₙ is finite and its ratio to I₀ underflows.
        modified_i_series(n, ax)
    } else {
        // Evaluate I_n/I_0 by backward recurrence, then normalize with the fitted I_0.
        // Extending past both x and n gives the decreasing solution time to dominate.
        let top = (ax as u32).max(n) + 32 + (40.0 * (ax + f64::from(n))).sqrt() as u32;
        let (mut next, mut curr, mut selected) = (0.0, 1.0, 0.0);
        for k in (1..=top).rev() {
            let prev = (2.0 * f64::from(k) / ax) * curr + next;
            (next, curr) = (curr, prev);
            if curr > 1e100 {
                curr *= 1e-100;
                next *= 1e-100;
                selected *= 1e-100;
            }
            if k == n {
                selected = next;
            }
        }
        selected / curr * modified_i_seed(ax, false)
    };
    if x < 0.0 && n % 2 == 1 { -result } else { result }
}

fn modified_i_series(n: u32, x: f64) -> f64 {
    let order = f64::from(n);
    let half_x = x * 0.5;
    let log_half_x = half_x.ln();
    // The existing series bound limits work on unrepresentably large results.
    if half_x > 1e6 {
        return f64::INFINITY;
    }
    let peak = (2.0 * half_x * half_x / (order.hypot(2.0 * half_x) + order)).floor();
    let peak_log = (2.0 * peak + order) * log_half_x - crate::special::ln_gamma(peak + 1.0) - crate::special::ln_gamma(peak + order + 1.0);
    let square = half_x * half_x;
    let (mut term, mut sum) = (1.0, 1.0);
    let mut k = peak;
    while k > 0.0 {
        term *= k * (k + order) / square;
        sum += term;
        if term <= f64::EPSILON * sum {
            break;
        }
        k -= 1.0;
    }
    (term, k) = (1.0, peak + 1.0);
    loop {
        term *= square / (k * (k + order));
        sum += term;
        if term <= f64::EPSILON * sum {
            break;
        }
        k += 1.0;
    }
    (peak_log + sum.ln()).exp()
}

// Abramowitz & Stegun 9.8.5–9.8.8. The upward recurrence for K is stable.
fn modified_k_seed(x: f64, order_one: bool) -> f64 {
    if x <= 2.0 {
        let t = (x / 2.0).powi(2);
        let l = x.ln() - std::f64::consts::LN_2;
        if order_one {
            l * modified_i_seed(x, true)
                + poly(t, &[1.0, 0.154_431_44, -0.672_785_79, -0.181_568_97, -0.019_194_02, -0.001_104_04, -0.000_046_86]) / x
        } else {
            poly(t, &[-57_721_566.0 / 1e8, 0.422_784_20, 0.230_697_56, 0.034_885_90, 0.002_626_98, 0.000_107_50, 0.000_007_40])
                - l * modified_i_seed(x, false)
        }
    } else {
        let coefficients: &[f64] = if order_one {
            &[1.253_314_14, 0.234_986_19, -0.036_556_20, 0.015_042_68, -0.007_803_53, 0.003_256_14, -0.000_682_45]
        } else {
            &[1.253_314_14, -0.078_323_58, 0.021_895_68, -0.010_624_46, 0.005_878_72, -0.002_515_40, 0.000_532_08]
        };
        (-x).exp() / x.sqrt() * poly(2.0 / x, coefficients)
    }
}

fn bessel_k(n: u32, x: f64) -> f64 {
    let mut lo = modified_k_seed(x, false);
    if n == 0 {
        return lo;
    }
    let mut hi = modified_k_seed(x, true);
    for k in 1..n {
        (lo, hi) = (hi, lo + (2.0 * f64::from(k) / x) * hi);
        if !hi.is_finite() {
            break;
        }
    }
    hi
}

fn bessel_args(a: &[Arg]) -> R<(f64, u32)> {
    let x = num_without_bool(a, 0)?;
    let n = num_without_bool(a, 1)?.trunc();
    if n < 0.0 {
        return Err(CellError::Num);
    }
    if n > 100_000.0 {
        return Err(CellError::Num);
    }
    Ok((x, n as u32))
}

pub(super) fn besselj(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (x, n) = bessel_args(a)?;
    num_val(bessel_j(n, x))
}

pub(super) fn bessely(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (x, n) = bessel_args(a)?;
    if x <= 0.0 {
        return Err(CellError::Num);
    }
    num_val(ordinary_upward(n, x, true))
}

pub(super) fn besseli(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (x, n) = bessel_args(a)?;
    num_val(bessel_i(n, x))
}

pub(super) fn besselk(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (x, n) = bessel_args(a)?;
    if x <= 0.0 {
        return Err(CellError::Num);
    }
    num_val(bessel_k(n, x))
}
