//! Aggregates of the grid's selection (sum, average, minimum, maximum and
//! count), shown in the status bar while several cells are selected.
//!
//! Integers and exact decimals add up exactly (an `i128` at a common
//! scale), so money totals keep their cents. A float in the selection makes
//! the whole computation `f64`; an exact sum too big for `i128` falls back
//! to `f64` too, and is then marked approximate. Only the loaded rows count:
//! a selection that reaches the last loaded row of a result with more rows
//! in the database is marked partial.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::ops::Range;

use crate::db::types::Value;
use crate::result::{clamp_range, CellRange, ResultSet};

/// Digits after the data's own scale kept in an exact average.
const AVG_EXTRA: u32 = 4;
/// Largest scale kept exact; past it the computation goes `f64`.
const MAX_SCALE: u32 = 30;
/// Decimal places of an `f64` figure (trailing zeros dropped).
const FLOAT_PLACES: usize = 10;

/// What the selection adds up to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aggregates {
    /// Cells holding something other than `NULL`.
    pub values: usize,
    /// The figures of the numeric cells, when there is at least one.
    pub numbers: Option<Numbers>,
    /// Whether rows that the selection would cover are still in the
    /// database (not loaded yet).
    pub partial: bool,
}

/// Figures of the numeric cells of a selection, formatted as the grid shows
/// numbers (a dot before the decimals, no thousands separator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbers {
    /// How many cells are numbers.
    pub count: usize,
    /// Their sum.
    pub sum: String,
    /// Their average.
    pub avg: String,
    /// The smallest.
    pub min: String,
    /// The largest.
    pub max: String,
    /// Whether the sum and the average are approximations of exact values
    /// (an exact sum outgrew `i128`).
    pub approx: bool,
}

/// What one cell is, as a number.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Num {
    /// An exact value: `mantissa / 10^scale`.
    Exact(i128, u32),
    /// A float, or a decimal too long to be exact.
    Float(f64, bool),
}

/// Reads a decimal written as the databases send `DECIMAL`/`NUMERIC`
/// (`-12.50`, `+3`, `.5`); `None` for anything else (`NaN`, exponents,
/// text). A decimal with too many digits comes back as a float, marked
/// approximate.
fn parse_decimal(s: &str) -> Option<Num> {
    let t = s.trim();
    let (neg, body) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !digits(int) || !digits(frac) {
        return None;
    }
    let exact = || {
        let scale = u32::try_from(frac.len()).ok().filter(|&s| s <= MAX_SCALE)?;
        let mut m: i128 = 0;
        for b in int.bytes().chain(frac.bytes()) {
            m = m.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
        }
        Some(Num::Exact(if neg { -m } else { m }, scale))
    };
    exact().or_else(|| t.parse::<f64>().ok().map(|f| Num::Float(f, true)))
}

/// The number in a cell, if it holds one.
fn number(v: &Value) -> Option<Num> {
    match v {
        Value::Int(i) => Some(Num::Exact(i128::from(*i), 0)),
        Value::Float(f) if f.is_finite() => Some(Num::Float(*f, false)),
        Value::Decimal(s) => parse_decimal(s),
        _ => None,
    }
}

/// `10^n`, if it fits.
fn pow10(n: u32) -> Option<i128> {
    10i128.checked_pow(n)
}

/// `m` (at `from` decimals) at `to` decimals, `to >= from`.
fn rescale(m: i128, from: u32, to: u32) -> Option<i128> {
    m.checked_mul(pow10(to - from)?)
}

/// `m / 10^scale` as a float.
fn to_f64(m: i128, scale: u32) -> f64 {
    // Precision loss is the point here: this is the fallback.
    #[allow(clippy::cast_precision_loss)]
    let f = m as f64;
    f / 10f64.powi(i32::try_from(scale).unwrap_or(i32::MAX))
}

/// The running figures.
#[derive(Debug, Clone, Copy)]
enum Acc {
    /// Every number so far is exact: sum, minimum and maximum at `scale`.
    Exact {
        sum: i128,
        min: i128,
        max: i128,
        scale: u32,
    },
    /// Some number was a float, or the exact sum overflowed.
    Float { sum: f64, min: f64, max: f64 },
}

impl Acc {
    /// Starts with one number.
    fn first(n: Num) -> Acc {
        match n {
            Num::Exact(m, scale) => Acc::Exact {
                sum: m,
                min: m,
                max: m,
                scale,
            },
            Num::Float(f, _) => Acc::Float {
                sum: f,
                min: f,
                max: f,
            },
        }
    }

    /// The same figures as floats.
    fn floated(self) -> Acc {
        match self {
            Acc::Exact {
                sum,
                min,
                max,
                scale,
            } => Acc::Float {
                sum: to_f64(sum, scale),
                min: to_f64(min, scale),
                max: to_f64(max, scale),
            },
            f @ Acc::Float { .. } => f,
        }
    }

    /// Adds `n`; `None` when the exact figures overflow (the caller goes
    /// float and adds it again).
    fn add(self, n: Num) -> Option<Acc> {
        match (self, n) {
            (
                Acc::Exact {
                    sum,
                    min,
                    max,
                    scale,
                },
                Num::Exact(m, s),
            ) => {
                let to = scale.max(s);
                let (sum, min, max) = (
                    rescale(sum, scale, to)?,
                    rescale(min, scale, to)?,
                    rescale(max, scale, to)?,
                );
                let m = rescale(m, s, to)?;
                Some(Acc::Exact {
                    sum: sum.checked_add(m)?,
                    min: min.min(m),
                    max: max.max(m),
                    scale: to,
                })
            }
            (Acc::Float { sum, min, max }, n) => {
                let f = match n {
                    Num::Exact(m, s) => to_f64(m, s),
                    Num::Float(f, _) => f,
                };
                Some(Acc::Float {
                    sum: sum + f,
                    min: if f.partial_cmp(&min) == Some(Ordering::Less) {
                        f
                    } else {
                        min
                    },
                    max: if f.partial_cmp(&max) == Some(Ordering::Greater) {
                        f
                    } else {
                        max
                    },
                })
            }
            (exact, n @ Num::Float(..)) => exact.floated().add(n),
        }
    }
}

/// `m / 10^scale` written out (`-0.05`, `12`).
fn fmt_exact(m: i128, scale: u32) -> String {
    let digits = m.unsigned_abs().to_string();
    let scale = scale as usize;
    let sign = if m < 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = padded.split_at(padded.len() - scale);
    format!("{sign}{int}.{frac}")
}

/// A float written out: up to [`FLOAT_PLACES`] decimals without trailing
/// zeros; scientific notation for huge or tiny values.
fn fmt_float(f: f64) -> String {
    let f = if f == 0.0 { 0.0 } else { f }; // no "-0"
    let a = f.abs();
    if a >= 1e15 || (a != 0.0 && a < 1e-6) {
        return format!("{f:e}");
    }
    let s = format!("{f:.FLOAT_PLACES$}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// Exact average of `sum` (at `scale`) over `n`, at `scale +`
/// [`AVG_EXTRA`] decimals rounded half away from zero, trailing zeros
/// dropped down to `scale`. `None` on overflow.
fn exact_avg(sum: i128, scale: u32, n: usize) -> Option<String> {
    let n = i128::try_from(n).ok()?;
    let num = sum.checked_mul(pow10(AVG_EXTRA)?)?;
    let (mut q, r) = (num / n, num % n);
    if r.unsigned_abs().checked_mul(2)? >= n.unsigned_abs() {
        q += num.signum();
    }
    let s = fmt_exact(q, scale + AVG_EXTRA);
    let keep = s.len() - AVG_EXTRA as usize;
    let trimmed = format!("{}{}", &s[..keep], s[keep..].trim_end_matches('0'));
    Some(trimmed.trim_end_matches('.').to_string())
}

impl Numbers {
    /// The figures of `count` numbers summed into `acc`.
    fn from_acc(acc: Acc, count: usize, approx: bool) -> Numbers {
        let float = |sum: f64, min: f64, max: f64, approx| {
            #[allow(clippy::cast_precision_loss)]
            let avg = sum / count as f64;
            Numbers {
                count,
                sum: fmt_float(sum),
                avg: fmt_float(avg),
                min: fmt_float(min),
                max: fmt_float(max),
                approx,
            }
        };
        match acc {
            Acc::Exact {
                sum,
                min,
                max,
                scale,
            } => match exact_avg(sum, scale, count) {
                Some(avg) => Numbers {
                    count,
                    sum: fmt_exact(sum, scale),
                    avg,
                    min: fmt_exact(min, scale),
                    max: fmt_exact(max, scale),
                    approx,
                },
                None => float(
                    to_f64(sum, scale),
                    to_f64(min, scale),
                    to_f64(max, scale),
                    approx,
                ),
            },
            Acc::Float { sum, min, max } => float(sum, min, max, approx),
        }
    }
}

/// The aggregates of the cells of `range` that `rs` has loaded; `None`
/// when that is less than two cells (one cell needs no sum).
pub fn aggregate(rs: &ResultSet, range: &CellRange) -> Option<Aggregates> {
    let (rows, cols) = clamp_range(rs, range)?;
    if rows.len() * cols.len() < 2 {
        return None;
    }
    // The clamped rows end at the loaded ones only when the range reaches them.
    let partial = !rs.complete && rows.end == rs.row_count();
    let (mut values, mut count, mut approx) = (0usize, 0usize, false);
    let mut acc: Option<Acc> = None;
    for row in &rs.rows()[rows] {
        for v in row.get(cols.clone()).into_iter().flatten() {
            if matches!(v, Value::Null | Value::Missing) {
                continue;
            }
            values += 1;
            let Some(n) = number(v) else { continue };
            count += 1;
            if let Num::Float(_, true) = n {
                approx = true;
            }
            acc = Some(match acc {
                None => Acc::first(n),
                Some(a) => a.add(n).unwrap_or_else(|| {
                    approx = true;
                    a.floated().add(n).unwrap_or(a) // a float sum never fails
                }),
            });
        }
    }
    Some(Aggregates {
        values,
        numbers: acc.map(|a| Numbers::from_acc(a, count, approx)),
        partial,
    })
}

/// What a cached [`Aggregates`] was computed from.
type Key = (Range<usize>, Range<usize>, usize, usize, bool);

/// The last [`aggregate`] of a result tab, so the status bar, drawn on
/// every frame, does not walk the selection again until it changes. Always
/// equal to another cache (it is not part of a tab's value).
#[derive(Debug, Clone, Default)]
pub struct AggregateCache(RefCell<Option<(Key, Option<Aggregates>)>>);

impl PartialEq for AggregateCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl AggregateCache {
    /// [`aggregate`] of `range` in `rs`, from the cache when neither the
    /// range nor the loaded rows changed since the last call.
    pub fn get(&self, rs: &ResultSet, range: &CellRange) -> Option<Aggregates> {
        let key: Key = (
            *range.rows.start()..*range.rows.end(),
            *range.cols.start()..*range.cols.end(),
            rs.row_count(),
            rs.columns().len(),
            rs.complete,
        );
        let mut cache = self.0.borrow_mut();
        if let Some((k, a)) = cache.as_ref() {
            if *k == key {
                return a.clone();
            }
        }
        let a = aggregate(rs, range);
        *cache = Some((key, a.clone()));
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::Column;

    fn col(n: &str) -> Column {
        Column {
            name: n.into(),
            type_name: String::new(),
        }
    }

    /// A complete result with one column per entry of each row.
    fn rs(rows: Vec<Vec<Value>>, complete: bool) -> ResultSet {
        let n = rows.first().map_or(1, Vec::len);
        let mut rs = ResultSet::new((0..n).map(|i| col(&format!("c{i}"))).collect());
        rs.push_rows(rows, complete);
        rs
    }

    fn range(
        rows: std::ops::RangeInclusive<usize>,
        cols: std::ops::RangeInclusive<usize>,
    ) -> CellRange {
        CellRange { rows, cols }
    }

    fn column(vals: Vec<Value>) -> ResultSet {
        rs(vals.into_iter().map(|v| vec![v]).collect(), true)
    }

    fn dec(s: &str) -> Value {
        Value::Decimal(s.into())
    }

    fn nums(rs: &ResultSet, r: CellRange) -> Numbers {
        aggregate(rs, &r).unwrap().numbers.unwrap()
    }

    #[test]
    fn decimals_add_up_exactly() {
        let r = column(vec![dec("0.10"), dec("0.20"), dec("1234.5")]);
        let n = nums(&r, range(0..=2, 0..=0));
        assert_eq!(n.sum, "1234.80");
        assert_eq!(n.min, "0.10");
        assert_eq!(n.max, "1234.50");
        assert_eq!(n.avg, "411.60");
        assert_eq!(n.count, 3);
        assert!(!n.approx);
    }

    #[test]
    fn integers_mix_with_decimals() {
        let r = column(vec![Value::Int(1), Value::Int(2), dec("-0.5")]);
        let n = nums(&r, range(0..=2, 0..=0));
        assert_eq!(
            (n.sum.as_str(), n.min.as_str(), n.max.as_str()),
            ("2.5", "-0.5", "2.0")
        );
        assert_eq!(n.avg, "0.83333");
    }

    #[test]
    fn integer_average_keeps_only_needed_decimals() {
        let r = column(vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(nums(&r, range(0..=1, 0..=0)).avg, "1.5");
        let r = column(vec![Value::Int(2), Value::Int(4)]);
        assert_eq!(nums(&r, range(0..=1, 0..=0)).avg, "3");
        let r = column(vec![Value::Int(-1), Value::Int(-2), Value::Int(0)]);
        assert_eq!(nums(&r, range(0..=2, 0..=0)).avg, "-1");
        let r = column(vec![Value::Int(2), Value::Int(0), Value::Int(0)]);
        assert_eq!(nums(&r, range(0..=2, 0..=0)).avg, "0.6667");
    }

    #[test]
    fn sums_past_i64_stay_exact() {
        let r = column(vec![Value::Int(i64::MAX), Value::Int(i64::MAX)]);
        let n = nums(&r, range(0..=1, 0..=0));
        assert_eq!(n.sum, "18446744073709551614");
        assert!(!n.approx);
    }

    #[test]
    fn a_float_makes_the_sum_a_float() {
        let r = column(vec![Value::Float(0.1), Value::Float(0.2), Value::Int(1)]);
        let n = nums(&r, range(0..=2, 0..=0));
        assert_eq!(n.sum, "1.3");
        assert_eq!(n.min, "0.1");
        assert_eq!(n.max, "1");
        assert!(!n.approx);
    }

    #[test]
    fn overflow_falls_back_to_an_approximate_float() {
        let big = "9".repeat(38);
        let r = column(vec![dec(&big), dec(&big)]);
        let n = nums(&r, range(0..=1, 0..=0));
        assert!(n.approx);
        assert_eq!(n.sum, "2e38");
        let huge = "1".repeat(60);
        let r = column(vec![dec(&huge), Value::Int(1)]);
        assert!(nums(&r, range(0..=1, 0..=0)).approx);
    }

    #[test]
    fn nulls_and_text_are_not_numbers() {
        let r = column(vec![
            Value::Null,
            Value::Text("12".into()),
            Value::Int(5),
            dec("NaN"),
            Value::Float(f64::NAN),
            Value::Bool(true),
        ]);
        let a = aggregate(&r, &range(0..=5, 0..=0)).unwrap();
        assert_eq!(a.values, 5);
        let n = a.numbers.unwrap();
        assert_eq!((n.count, n.sum.as_str()), (1, "5"));
    }

    #[test]
    fn missing_is_ignored_like_null() {
        let r = column(vec![Value::Int(1), Value::Missing, Value::Int(3)]);
        let a = aggregate(&r, &range(0..=2, 0..=0)).unwrap();
        assert_eq!(a.values, 2);
        let n = a.numbers.unwrap();
        assert_eq!((n.count, n.sum.as_str()), (2, "4"));
    }

    #[test]
    fn no_numbers_gives_only_the_count() {
        let r = column(vec![
            Value::Text("a".into()),
            Value::Text("b".into()),
            Value::Null,
        ]);
        let a = aggregate(&r, &range(0..=2, 0..=0)).unwrap();
        assert_eq!((a.values, a.numbers), (2, None));
    }

    #[test]
    fn one_cell_has_no_aggregates() {
        let r = column(vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(aggregate(&r, &range(1..=1, 0..=0)), None);
        // A range past the loaded rows counts what exists.
        assert_eq!(aggregate(&r, &range(1..=9, 0..=0)), None);
        assert!(aggregate(&r, &range(0..=9, 0..=3)).is_some());
    }

    #[test]
    fn rectangles_cover_several_columns() {
        let r = rs(
            vec![
                vec![Value::Int(1), Value::Int(10), Value::Int(100)],
                vec![Value::Int(2), Value::Int(20), Value::Int(200)],
            ],
            true,
        );
        assert_eq!(nums(&r, range(0..=1, 1..=2)).sum, "330");
    }

    #[test]
    fn partial_only_when_the_selection_reaches_unloaded_rows() {
        let r = rs(
            vec![
                vec![Value::Int(1)],
                vec![Value::Int(2)],
                vec![Value::Int(3)],
            ],
            false,
        );
        assert!(aggregate(&r, &range(0..=2, 0..=0)).unwrap().partial);
        assert!(!aggregate(&r, &range(0..=1, 0..=0)).unwrap().partial);
        let done = rs(vec![vec![Value::Int(1)], vec![Value::Int(2)]], true);
        assert!(!aggregate(&done, &range(0..=1, 0..=0)).unwrap().partial);
    }

    #[test]
    fn parses_what_databases_send() {
        assert_eq!(parse_decimal("-12.50"), Some(Num::Exact(-1250, 2)));
        assert_eq!(parse_decimal("+3"), Some(Num::Exact(3, 0)));
        assert_eq!(parse_decimal(".5"), Some(Num::Exact(5, 1)));
        assert_eq!(parse_decimal("7."), Some(Num::Exact(7, 0)));
        for bad in ["", "-", ".", "1e5", "NaN", "Infinity", "1.2.3", "12a"] {
            assert_eq!(parse_decimal(bad), None, "{bad}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_exact(-5, 2), "-0.05");
        assert_eq!(fmt_exact(12, 0), "12");
        assert_eq!(fmt_exact(0, 3), "0.000");
        assert_eq!(fmt_float(1.0 / 3.0), "0.3333333333");
        assert_eq!(fmt_float(-0.0), "0");
        assert_eq!(fmt_float(2.5e20), "2.5e20");
        assert_eq!(fmt_float(-1e-12), "-1e-12");
    }

    #[test]
    fn the_cache_follows_the_range_and_the_rows() {
        let mut r = rs(vec![vec![Value::Int(1)], vec![Value::Int(2)]], false);
        let cache = AggregateCache::default();
        let all = range(0..=9, 0..=0);
        assert_eq!(cache.get(&r, &all).unwrap().numbers.unwrap().sum, "3");
        r.push_rows(vec![vec![Value::Int(4)]], true);
        let a = cache.get(&r, &all).unwrap();
        assert_eq!((a.numbers.unwrap().sum.as_str(), a.partial), ("7", false));
        assert_eq!(cache.get(&r, &range(0..=0, 0..=0)), None);
    }
}
