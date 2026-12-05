use super::{Arg, CellError, Ctx, MAX_CELLS, R, Value, array_val, as_array, check_size, num, num_val, to_sig_digits};

// ---------------------------------------------------------------------------------------------
// Matrices

/// A numeric matrix (every element must be a number, else `#VALUE!`).
fn matrix(v: &Value) -> R<(usize, usize, Vec<f64>)> {
    let arr = as_array(v);
    let mut out = Vec::with_capacity(arr.data.len());
    for x in arr.iter() {
        match x {
            Value::Number(n) => out.push(*n),
            Value::Error(e) => return Err(*e),
            _ => return Err(CellError::Value),
        }
    }
    Ok((arr.rows, arr.cols, out))
}

fn to_value_array(rows: usize, cols: usize, data: Vec<f64>) -> R<Value> {
    let vals = data.into_iter().map(|x| if x.is_finite() { Value::Number(x) } else { Value::Error(CellError::Num) }).collect();
    array_val(rows, cols, vals)
}

pub(super) fn mmult(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (ar, ac, ad) = matrix(&crate::util::arg(a, 0)?.value)?;
    let (br, bc, bd) = matrix(&crate::util::arg(a, 1)?.value)?;
    if ac != br {
        return Err(CellError::Value);
    }
    if ar.saturating_mul(bc) > MAX_CELLS || ar.saturating_mul(bc).saturating_mul(ac) > 2_000_000_000 {
        return Err(CellError::Num);
    }
    let mut out = vec![0.0; ar * bc];
    for i in 0..ar {
        for k in 0..ac {
            let x = ad.get(i * ac + k).copied().unwrap_or(0.0);
            if x == 0.0 {
                continue;
            }
            for j in 0..bc {
                if let (Some(o), Some(y)) = (out.get_mut(i * bc + j), bd.get(k * bc + j)) {
                    *o += x * y;
                }
            }
        }
    }
    to_value_array(ar, bc, out)
}

/// A square numeric matrix within the matrix functions' size limit.
fn square(a: &[Arg]) -> R<(usize, Vec<f64>)> {
    let (r, c, d) = matrix(&crate::util::arg(a, 0)?.value)?;
    if r != c {
        return Err(CellError::Value);
    }
    if r > 2000 {
        return Err(CellError::Num);
    }
    Ok((r, d))
}

fn determinant(n: usize, mut m: Vec<f64>) -> f64 {
    let mut det = 1.0;
    for col in 0..n {
        let mut piv = col;
        let mut best = 0.0;
        for row in col..n {
            let v = m.get(row * n + col).copied().unwrap_or(0.0).abs();
            if v > best {
                best = v;
                piv = row;
            }
        }
        if best == 0.0 {
            return 0.0;
        }
        if piv != col {
            for k in 0..n {
                m.swap(piv * n + k, col * n + k);
            }
            det = -det;
        }
        let p = m.get(col * n + col).copied().unwrap_or(0.0);
        det *= p;
        for row in col + 1..n {
            let f = m.get(row * n + col).copied().unwrap_or(0.0) / p;
            if f == 0.0 {
                continue;
            }
            for k in col..n {
                let v = m.get(col * n + k).copied().unwrap_or(0.0);
                if let Some(x) = m.get_mut(row * n + k) {
                    *x -= f * v;
                }
            }
        }
    }
    det
}

pub(super) fn mdeterm(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (n, m) = square(a)?;
    let d = determinant(n, m);
    // Tidy results that should be integers (e.g. 0.9999999999999998 → 1).
    num_val(if d.abs() > 1e-300 { to_sig_digits(d, 15) } else { d })
}

/// The inverse by LU decomposition with partial pivoting (the first row holding the largest
/// magnitude in the column), then forward and back substitution for each column of the identity.
///
/// Microsoft documents `#NUM!` for a singular matrix and an accuracy of "approximately 16 digits".
/// Which finite pivots count as singular is empirical: only one that is exactly 0. A numerically
/// singular matrix whose pivots round to tiny non-zero values can invert to very large numbers,
/// as Excel's cached results in public test workbooks show: `MINVERSE` of `{1,1,3;2,3,-1;5,7,1}`
/// is 2251799813685247.2 in its first cell, and an ill-conditioned 3×3 cross-product block of a
/// regression (in a 6×6 matrix) inverts bit for bit as this elimination order computes it.
pub(super) fn minverse(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let (n, mut m) = square(a)?;
    let at = |m: &[f64], r: usize, c: usize| m.get(r * n + c).copied().unwrap_or(0.0);
    // perm[i]: the input row now at row i.
    let mut perm: Vec<usize> = (0..n).collect();
    for col in 0..n {
        let mut piv = col;
        let mut best = at(&m, col, col).abs();
        for row in col + 1..n {
            let v = at(&m, row, col).abs();
            if v > best {
                best = v;
                piv = row;
            }
        }
        if best == 0.0 || !best.is_finite() {
            return Err(CellError::Num);
        }
        if piv != col {
            for k in 0..n {
                m.swap(piv * n + k, col * n + k);
            }
            perm.swap(piv, col);
        }
        let p = at(&m, col, col);
        for row in col + 1..n {
            let f = at(&m, row, col) / p;
            if let Some(x) = m.get_mut(row * n + col) {
                *x = f;
            }
            for k in col + 1..n {
                let u = at(&m, col, k);
                if let Some(x) = m.get_mut(row * n + k) {
                    *x -= f * u;
                }
            }
        }
    }
    let mut inv = vec![0.0; n * n];
    let mut x = vec![0.0; n];
    for col in 0..n {
        // L y = P e_col (unit lower triangle), then U x = y.
        for i in 0..n {
            let mut s = if perm.get(i) == Some(&col) { 1.0 } else { 0.0 };
            for j in 0..i {
                s -= at(&m, i, j) * x.get(j).copied().unwrap_or(0.0);
            }
            if let Some(v) = x.get_mut(i) {
                *v = s;
            }
        }
        for i in (0..n).rev() {
            let mut s = x.get(i).copied().unwrap_or(0.0);
            for j in i + 1..n {
                let u = at(&m, i, j);
                // A structural zero does not couple this entry to an overflowing solution entry
                // (0 · ∞ would be NaN); Excel's result for an overflowing inverse is unmeasured.
                if u != 0.0 {
                    s -= u * x.get(j).copied().unwrap_or(0.0);
                }
            }
            if let Some(v) = x.get_mut(i) {
                *v = s / at(&m, i, i);
            }
        }
        for (i, v) in x.iter().enumerate() {
            if let Some(cell) = inv.get_mut(i * n + col) {
                *cell = *v;
            }
        }
    }
    to_value_array(n, n, inv)
}

pub(super) fn munit(a: &[Arg], _c: &mut dyn Ctx) -> R<Value> {
    let n = num(a, 0)?.trunc();
    let (r, _) = check_size(n, n)?;
    let mut data = vec![Value::Number(0.0); r * r];
    for i in 0..r {
        if let Some(x) = data.get_mut(i * r + i) {
            *x = Value::Number(1.0);
        }
    }
    array_val(r, r, data)
}
