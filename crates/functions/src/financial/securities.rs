use super::day_count::{
    basis_arg, coup_daybs, coup_days, coup_daysnc, coupons, date, date_no_logical, day_count, freq_arg, shift_months, year_frac, ymd,
};
use super::{Arg, CellError, Ctx, DateSystem, R, Value, days_in_month, has, num, num_val, num_without_bool, opt_bool};

// ---------------------------------------------------------------------------------------------
// Securities
// ---------------------------------------------------------------------------------------------

/// ACCRINT. Microsoft documents `par × rate / frequency × Σ Ai / NLi` over the quasi-coupon
/// periods of the odd period. It describes calc_method only for settlement after first_interest:
/// TRUE accrues from issue, FALSE from first_interest. Excel's cached results in a public test
/// workbook (400 rows covering every basis, frequencies 1/2/4, month ends, on- and off-coupon
/// issue, and settlement before, on and after first_interest) follow this instead, in coupon
/// periods. Here `q1` is the coupon date one period before first_interest and `nl1` is the
/// normal length of `[q1, first_interest]`:
///
/// - issue side: when issue is on or before `q1`, each whole quasi-coupon period between issue and
///   `q1` counts 1 (whatever its day count), and the partial period holding issue counts its days
///   from issue over its own normal length. When issue is after `q1` it counts minus the days from
///   `q1` to issue over `nl1`.
/// - settlement side: the signed days from `q1` to settlement over `nl1`, so a settlement more than
///   one period before first_interest gives a negative term. With calc_method TRUE and settlement
///   after first_interest the regular periods after `q1` count 1 each and only the period holding
///   settlement (start < settlement <= end) counts its days over `nl1`.
/// - calc_method FALSE drops the whole periods of the issue side.
///
/// See `docs/parity/INTEGRATION_NOTES.md` (empirical).
pub(super) fn accrint(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let sys = c.date_system();
    let (issue, first, settle, rate) = (date(a, 0)?, date(a, 1)?, date(a, 2)?, num(a, 3)?);
    let par = if has(a, 4) { num(a, 4)? } else { 1000.0 };
    let freq = freq_arg(a, 5)?;
    let basis = basis_arg(a, 6)?;
    let calc_method = opt_bool(a, 7, true)?;
    if issue >= settle || rate <= 0.0 || par <= 0.0 {
        return Err(CellError::Num);
    }
    let anchor = ymd(sys, first)?;
    let eom = anchor.2 == days_in_month(anchor.0, anchor.1);
    let step = (12.0 / freq) as i64;
    let cd = |j: i64| shift_months(sys, anchor, j * step, eom);
    let q1 = cd(-1)?;
    let nl1 = normal_length(q1, first, freq, basis);
    // Issue side: (partial period holding issue, whole periods from there to q1).
    let (stub, whole) = if issue <= q1 {
        let (mut whole, mut end) = (0, q1);
        let stub = loop {
            if end <= issue {
                break 0.0;
            }
            let start = cd(-2 - whole)?;
            if start < issue {
                break day_count(sys, issue, end, basis)? / normal_length(start, end, freq, basis);
            }
            whole += 1;
            if whole >= MAX_QUASI {
                return Err(CellError::Num);
            }
            end = start;
        };
        (stub, whole as f64)
    } else {
        (-day_count(sys, q1, issue, basis)? / nl1, 0.0)
    };
    let sum = if !calc_method {
        stub + day_count(sys, q1, settle, basis)? / nl1
    } else if settle <= first {
        stub + whole + day_count(sys, q1, settle, basis)? / nl1
    } else {
        // One for [q1, first], one per regular period ending before settlement, then the rest.
        let mut after = 1.0;
        let mut j = 0;
        loop {
            let (p0, p1) = (cd(j)?, cd(j + 1)?);
            if settle <= p1 {
                after += day_count(sys, p0, settle, basis)? / nl1;
                break;
            }
            after += 1.0;
            j += 1;
            if j >= MAX_QUASI {
                return Err(CellError::Num);
            }
        }
        stub + whole + after
    };
    num_val(par * rate / freq * sum)
}

pub(super) fn accrintm(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (issue, settle, rate) = (date(a, 0)?, date(a, 1)?, num(a, 2)?);
    let par = if has(a, 3) { num(a, 3)? } else { 1000.0 };
    let basis = basis_arg(a, 4)?;
    // Excel accepts equal (whole-day) dates and accrues nothing; only issue after settlement is #NUM!.
    if issue > settle || rate <= 0.0 || par <= 0.0 {
        return Err(CellError::Num);
    }
    num_val(par * rate * year_frac(c.date_system(), issue, settle, basis)?)
}

/// settlement, maturity, value, value, [basis] for discount securities.
fn disc_args(a: &[Arg]) -> R<(f64, f64, f64, f64, u32)> {
    let (s, m, x, y, b) = (date(a, 0)?, date(a, 1)?, num(a, 2)?, num(a, 3)?, basis_arg(a, 4)?);
    if s >= m || x <= 0.0 || y <= 0.0 {
        return Err(CellError::Num);
    }
    Ok((s, m, x, y, b))
}

/// DSM / B of the discount-security formulas. Under Actual/actual Excel takes B as YEARFRAC
/// does, averaging the year lengths over a span of more than a year, not the length of the
/// settlement year: its cached `DISC` of a 2,558-day bill from 2026-05-28 at basis 1 in a public
/// test workbook divides by 365.25. The other bases give the same days / 360 or 365 either way.
fn disc_frac(sys: DateSystem, s: f64, m: f64, b: u32) -> R<f64> {
    year_frac(sys, s, m, b)
}

pub(super) fn disc(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, pr, red, b) = disc_args(a)?;
    num_val((1.0 - pr / red) / disc_frac(c.date_system(), s, m, b)?)
}

pub(super) fn pricedisc(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, d, red, b) = disc_args(a)?;
    num_val(red - d * red * disc_frac(c.date_system(), s, m, b)?)
}

pub(super) fn yielddisc(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, pr, red, b) = disc_args(a)?;
    num_val((red / pr - 1.0) / disc_frac(c.date_system(), s, m, b)?)
}

pub(super) fn intrate(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, inv, red, b) = disc_args(a)?;
    num_val((red - inv) / inv / disc_frac(c.date_system(), s, m, b)?)
}

pub(super) fn received(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, inv, d, b) = disc_args(a)?;
    let denom = 1.0 - d * disc_frac(c.date_system(), s, m, b)?;
    if denom <= 0.0 {
        return Err(CellError::Num);
    }
    num_val(inv / denom)
}

fn tbill_args(a: &[Arg], sys: DateSystem) -> R<(f64, f64)> {
    let (s, m, x) = (date_no_logical(a, 0)?, date_no_logical(a, 1)?, num_without_bool(a, 2)?);
    if s >= m || x <= 0.0 {
        return Err(CellError::Num);
    }
    // At most one year after settlement.
    let (y, mo, d) = ymd(sys, s)?;
    let limit = shift_months(sys, (y, mo, d), 12, false)?;
    if m > limit {
        return Err(CellError::Num);
    }
    Ok((m - s, x))
}

pub(super) fn tbillprice(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (dsm, d) = tbill_args(a, c.date_system())?;
    let p = 100.0 * (1.0 - d * dsm / 360.0);
    if p <= 0.0 {
        return Err(CellError::Num);
    }
    num_val(p)
}

pub(super) fn tbillyield(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (dsm, pr) = tbill_args(a, c.date_system())?;
    num_val((100.0 - pr) / pr * 360.0 / dsm)
}

pub(super) fn tbilleq(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (dsm, d) = tbill_args(a, c.date_system())?;
    if dsm <= 182.0 {
        return num_val(365.0 * d / (360.0 - d * dsm));
    }
    let price = 100.0 * (1.0 - d * dsm / 360.0);
    if price <= 0.0 {
        return Err(CellError::Num);
    }
    // A full year of 366 days counts as one year, not 366/365: Excel's cached TBILLEQ for a bill
    // from 1940-01-30 to 1941-01-30 in a public test workbook; 365 days and less divide by 365.
    let t = dsm.min(365.0) / 365.0;
    let disc = t * t - (2.0 * t - 1.0) * (1.0 - 100.0 / price);
    if disc < 0.0 {
        return Err(CellError::Num);
    }
    num_val((-t + disc.sqrt()) / (t - 0.5))
}

/// settlement, maturity, issue, rate, value, [basis].
fn mat_terms(a: &[Arg], sys: DateSystem) -> R<(f64, f64, f64, f64, f64)> {
    let (s, m, issue, rate, x, b) = (date(a, 0)?, date(a, 1)?, date(a, 2)?, num(a, 3)?, num(a, 4)?, basis_arg(a, 5)?);
    if s >= m || issue >= s || rate < 0.0 || x < 0.0 {
        return Err(CellError::Num);
    }
    let dim = year_frac(sys, issue, m, b)?;
    let dsm = year_frac(sys, s, m, b)?;
    let ai = year_frac(sys, issue, s, b)?;
    Ok((dim, dsm, ai, rate, x))
}

pub(super) fn pricemat(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let sys = c.date_system();
    let (mut dim, dsm, mut ai, rate, yld) = mat_terms(a, sys)?;
    if sys == DateSystem::D1900 && matches!(basis_arg(a, 5)?, 0 | 4) && date(a, 2)? == 0.0 {
        // For a zero issue serial, 30/360 counts from January day 0, not January 1.
        dim += 1.0 / 360.0;
        ai += 1.0 / 360.0;
    }
    num_val((100.0 + dim * rate * 100.0) / (1.0 + dsm * yld) - ai * rate * 100.0)
}

pub(super) fn yieldmat(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (dim, dsm, ai, rate, pr) = mat_terms(a, c.date_system())?;
    if pr <= 0.0 || dsm == 0.0 {
        return Err(CellError::Num);
    }
    let base = pr / 100.0 + ai * rate;
    num_val(((1.0 + dim * rate) - base) / base / dsm)
}

struct Bond {
    n: f64,
    e: f64,
    a: f64,
    dsc: f64,
    freq: f64,
}

fn bond(sys: DateSystem, settle: f64, mat: f64, freq: f64, basis: u32) -> R<Bond> {
    let c = coupons(sys, settle, mat, freq)?;
    let e = coup_days(&c, freq, basis);
    let a = coup_daybs(sys, &c, settle, basis)?;
    if e <= 0.0 {
        return Err(CellError::Num);
    }
    let dsc = if matches!(basis, 2 | 3) { coup_daysnc(sys, &c, settle, freq, basis)? } else { e - a };
    Ok(Bond { n: c.num, e, a, dsc, freq })
}

fn bond_price(b: &Bond, rate: f64, yld: f64, red: f64) -> f64 {
    let f = b.freq;
    let coupon = 100.0 * rate / f;
    let accrued = coupon * b.a / b.e;
    // Microsoft's single-coupon PRICE equation defines DSR = E - A explicitly, rather than
    // the days to redemption used by the separately documented single-coupon YIELD equation.
    let frac = (b.e - b.a) / b.e;
    if b.n == 1.0 {
        return (red + coupon) / (1.0 + frac * yld / f) - accrued;
    }
    // Excel's cached multi-coupon PRICE and YIELD results under Actual/360 and Actual/365 use
    // DSC = E - A, not Microsoft's days to the next coupon (COUPDAYSNC counts actual days while E
    // is a fixed basis length); under the other bases the two agree.
    let base = 1.0 + yld / f;
    let mut sum = red / base.powf(b.n - 1.0 + frac);
    let mut k = 1.0;
    while k <= b.n {
        sum += coupon / base.powf(k - 1.0 + frac);
        k += 1.0;
    }
    sum - accrued
}

pub(super) fn price(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, rate, yld, red) = (date(a, 0)?, date(a, 1)?, num(a, 2)?, num(a, 3)?, num(a, 4)?);
    let (f, basis) = (freq_arg(a, 5)?, basis_arg(a, 6)?);
    if rate < 0.0 || yld < 0.0 || red <= 0.0 {
        return Err(CellError::Num);
    }
    let b = bond(c.date_system(), s, m, f, basis)?;
    num_val(bond_price(&b, rate, yld, red))
}

pub(super) fn yield_(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (s, m, rate, pr, red) = (date(a, 0)?, date(a, 1)?, num(a, 2)?, num(a, 3)?, num(a, 4)?);
    let (f, basis) = (freq_arg(a, 5)?, basis_arg(a, 6)?);
    if rate < 0.0 || pr <= 0.0 || red <= 0.0 {
        return Err(CellError::Num);
    }
    let b = bond(c.date_system(), s, m, f, basis)?;
    if b.n == 1.0 {
        let base = pr / 100.0 + b.a / b.e * rate / f;
        return num_val(((red / 100.0 + rate / f) - base) / base * f * b.e / b.dsc);
    }
    // Price is decreasing in yield: bisect on [0, hi].
    let g = |y: f64| bond_price(&b, rate, y, red) - pr;
    let (mut lo, mut hi) = (-0.999_999 * f, 1.0);
    let mut guard = 0;
    while g(hi) > 0.0 && guard < 60 {
        hi *= 2.0;
        guard += 1;
    }
    if !(g(lo) >= 0.0 && g(hi) <= 0.0) {
        return Err(CellError::Num);
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if g(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    num_val(0.5 * (lo + hi))
}

fn duration_calc(a: &[Arg], sys: DateSystem) -> R<(f64, f64, f64)> {
    let (s, m, coupon, yld) = (date(a, 0)?, date(a, 1)?, num(a, 2)?, num(a, 3)?);
    let (f, basis) = (freq_arg(a, 4)?, basis_arg(a, 5)?);
    if coupon < 0.0 || yld < 0.0 {
        return Err(CellError::Num);
    }
    let b = bond(sys, s, m, f, basis)?;
    let c = coupon * 100.0 / f;
    let y = 1.0 + yld / f;
    // More than one coupon: the same DSC = E - A as multi-coupon PRICE and YIELD. Excel 2000's
    // cached `MDURATION(DATE(1999,1,1),DATE(2007,1,1),0.18,0.09,2,2)` = 4.94749398222136 in a
    // public workbook needs it (actual days give 4.950152...); basis 3 shares the rule by
    // inference. One coupon keeps the days to redemption: no cache covers it.
    let frac = if b.n == 1.0 { b.dsc / b.e } else { (b.e - b.a) / b.e };
    let (mut wsum, mut psum) = (0.0, 0.0);
    let mut k = 1.0;
    while k <= b.n {
        let t = k - 1.0 + frac;
        let cf = if k == b.n { c + 100.0 } else { c };
        let pv = cf / y.powf(t);
        wsum += t * pv;
        psum += pv;
        k += 1.0;
    }
    if psum == 0.0 {
        return Err(CellError::Num);
    }
    Ok((wsum / psum / f, yld, f))
}

pub(super) fn duration(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    num_val(duration_calc(a, c.date_system())?.0)
}

pub(super) fn mduration(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (d, y, f) = duration_calc(a, c.date_system())?;
    num_val(d / (1.0 + y / f))
}

// ---------------------------------------------------------------------------------------------
// Odd first and last coupon periods
// ---------------------------------------------------------------------------------------------
//
// An odd period is split into quasi-coupon periods: the regular coupon periods the security
// would have had, counted back from the first coupon (ODDF*) or forward from the last interest
// date (ODDL*). For quasi-period i, NL is its normal length, DC the days of it inside the odd
// period, A the accrued days of it before settlement and DSC the days of it from settlement on.

/// Most quasi-coupon periods an odd period may span (the date range allows ~32,400 quarters).
const MAX_QUASI: i64 = 40_000;

/// Normal length of the coupon period `[start, end]` under a basis (COUPDAYS semantics).
fn normal_length(start: f64, end: f64, freq: f64, basis: u32) -> f64 {
    match basis {
        1 => end - start,
        3 => 365.0 / freq,
        _ => 360.0 / freq,
    }
}

/// Days of `[from, to]` under a basis, or 0 when the span is empty.
fn span(sys: DateSystem, from: f64, to: f64, basis: u32) -> R<f64> {
    if to > from { day_count(sys, from, to, basis) } else { Ok(0.0) }
}

/// The odd-first-period terms that ODDFPRICE and ODDFYIELD share.
struct OddFirst {
    /// Coupons after the first coupon up to maturity.
    n: f64,
    /// Whole quasi-coupon periods between settlement and the first coupon.
    nq: f64,
    /// DSC / NL of the quasi-period holding settlement.
    frac: f64,
    /// Σ DCi / NLi over the odd period.
    dc: f64,
    /// Σ Ai / NLi over the odd period.
    acc: f64,
    freq: f64,
}

fn odd_first(sys: DateSystem, settle: f64, mat: f64, issue: f64, first: f64, freq: f64, basis: u32) -> R<OddFirst> {
    if !(mat > first && first > settle && settle > issue) {
        return Err(CellError::Num);
    }
    let anchor = ymd(sys, first)?;
    let eom = anchor.2 == days_in_month(anchor.0, anchor.1);
    let step = (12.0 / freq) as i64;
    let quasi = |k: i64| shift_months(sys, anchor, -k * step, eom);
    let (mut dc, mut acc) = (0.0, 0.0);
    let (mut nq, mut frac) = (None, 0.0);
    // Walk back from the first coupon: period k runs from quasi(k + 1) to quasi(k).
    let mut k = 0;
    loop {
        if k >= MAX_QUASI {
            return Err(CellError::Num);
        }
        let (end, start) = (quasi(k)?, quasi(k + 1)?);
        let nl = normal_length(start, end, freq, basis);
        if nl <= 0.0 {
            return Err(CellError::Num);
        }
        let from = start.max(issue);
        // Excel's cached ODDFPRICE results (basis 2, frequencies 1 and 2, first period over a
        // year long) are consistent with counting a whole quasi-period as 1. The normalization
        // can also differ from a days/NL ratio under other fixed-denominator bases.
        dc += if from == start { 1.0 } else { span(sys, from, end, basis)? / nl };
        acc += span(sys, from, settle.min(end), basis)? / nl;
        if start <= settle && settle < end {
            nq = Some(k as f64);
            frac = span(sys, settle, end, basis)? / nl;
        }
        if start <= issue {
            break;
        }
        k += 1;
    }
    let nq = nq.ok_or(CellError::Num)?;
    let n = coupons(sys, first, mat, freq)?.num;
    Ok(OddFirst { n, nq, frac, dc, acc, freq })
}

fn odd_first_price(t: &OddFirst, rate: f64, yld: f64, red: f64) -> f64 {
    let coupon = 100.0 * rate / t.freq;
    let base = 1.0 + yld / t.freq;
    let lead = t.nq + t.frac;
    let mut p = red / base.powf(t.n + lead) + coupon * t.dc / base.powf(lead);
    let mut k = 1.0;
    while k <= t.n {
        p += coupon / base.powf(k + lead);
        k += 1.0;
    }
    p - coupon * t.acc
}

/// settlement, maturity, issue, first_coupon, rate, yld/pr, redemption, frequency, [basis].
fn odd_first_args(a: &[Arg], sys: DateSystem) -> R<(OddFirst, f64, f64, f64)> {
    let (s, m, issue, first) = (date(a, 0)?, date(a, 1)?, date(a, 2)?, date(a, 3)?);
    let (rate, x, red) = (num(a, 4)?, num(a, 5)?, num(a, 6)?);
    let (f, basis) = (freq_arg(a, 7)?, basis_arg(a, 8)?);
    if rate < 0.0 || red <= 0.0 {
        return Err(CellError::Num);
    }
    Ok((odd_first(sys, s, m, issue, first, f, basis)?, rate, x, red))
}

pub(super) fn oddfprice(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (t, rate, yld, red) = odd_first_args(a, c.date_system())?;
    if yld < 0.0 {
        return Err(CellError::Num);
    }
    num_val(odd_first_price(&t, rate, yld, red))
}

pub(super) fn oddfyield(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let (t, rate, pr, red) = odd_first_args(a, c.date_system())?;
    if pr <= 0.0 {
        return Err(CellError::Num);
    }
    // The price falls as the yield rises: bracket the root, then bisect.
    let g = |y: f64| odd_first_price(&t, rate, y, red) - pr;
    let (mut lo, mut hi) = (-0.999_999 * t.freq, 1.0);
    let mut guard = 0;
    while g(hi) > 0.0 && guard < 60 {
        hi *= 2.0;
        guard += 1;
    }
    // NaN fails both comparisons.
    if !(g(lo) >= 0.0 && g(hi) <= 0.0) {
        return Err(CellError::Num);
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if g(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    num_val(0.5 * (lo + hi))
}

/// Σ DCi/NLi, Σ Ai/NLi and Σ DSCi/NLi over an odd last period.
fn odd_last(sys: DateSystem, settle: f64, mat: f64, last: f64, freq: f64, basis: u32) -> R<(f64, f64, f64)> {
    if !(mat > settle && settle > last) {
        return Err(CellError::Num);
    }
    let anchor = ymd(sys, last)?;
    let eom = anchor.2 == days_in_month(anchor.0, anchor.1);
    let step = (12.0 / freq) as i64;
    let (mut dc, mut acc, mut dsc) = (0.0, 0.0, 0.0);
    // Walk forward from the last interest date: period k runs from quasi(k - 1) to quasi(k).
    let mut start = last;
    let mut k = 1;
    loop {
        if k > MAX_QUASI {
            return Err(CellError::Num);
        }
        let end = shift_months(sys, anchor, k * step, eom)?;
        // Excel measures ODDL* quasi-coupon periods in actual days under the Actual/360 and
        // Actual/365 bases too (its cached ODDLPRICE results in a public test workbook, bases 2 and
        // 3, frequencies 1 and 2), not as the 360/freq or 365/freq of COUPDAYS.
        let nl = match basis {
            0 | 4 => 360.0 / freq,
            _ => end - start,
        };
        if nl <= 0.0 {
            return Err(CellError::Num);
        }
        let stop = end.min(mat);
        dc += span(sys, start, stop, basis)? / nl;
        acc += span(sys, start, settle.min(stop), basis)? / nl;
        dsc += span(sys, settle.max(start), stop, basis)? / nl;
        if end >= mat {
            break;
        }
        start = end;
        k += 1;
    }
    Ok((dc, acc, dsc))
}

/// settlement, maturity, last_interest, rate, yld/pr, redemption, frequency, [basis].
/// `((dc, acc, dsc), rate, yield-or-price, redemption, frequency)` of an odd-last-period call.
type OddLastArgs = ((f64, f64, f64), f64, f64, f64, f64);

fn odd_last_args(a: &[Arg], sys: DateSystem) -> R<OddLastArgs> {
    let (s, m, last) = (date(a, 0)?, date(a, 1)?, date(a, 2)?);
    let (rate, x, red) = (num(a, 3)?, num(a, 4)?, num(a, 5)?);
    let (f, basis) = (freq_arg(a, 6)?, basis_arg(a, 7)?);
    if rate < 0.0 || red <= 0.0 {
        return Err(CellError::Num);
    }
    Ok((odd_last(sys, s, m, last, f, basis)?, rate, x, red, f))
}

pub(super) fn oddlprice(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let ((dc, acc, dsc), rate, yld, red, f) = odd_last_args(a, c.date_system())?;
    if yld < 0.0 {
        return Err(CellError::Num);
    }
    let coupon = 100.0 * rate / f;
    num_val((red + dc * coupon) / (1.0 + dsc * yld / f) - acc * coupon)
}

pub(super) fn oddlyield(a: &[Arg], c: &mut dyn Ctx) -> R<Value> {
    let ((dc, acc, dsc), rate, pr, red, f) = odd_last_args(a, c.date_system())?;
    if pr <= 0.0 {
        return Err(CellError::Num);
    }
    let coupon = 100.0 * rate / f;
    let paid = pr + acc * coupon;
    if paid <= 0.0 || dsc <= 0.0 {
        return Err(CellError::Num);
    }
    num_val((red + dc * coupon - paid) / paid * f / dsc)
}
