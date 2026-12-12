//! Reading a number from an OSC argument, judged on the number received: what
//! the address does not declare is refused with a reason that names it, never
//! bounded, masked or defaulted.

use rosc::OscType;

/// The number an argument of a value carries (a boolean is 0 or 1), within
/// `lo..=hi`; a fraction within the range is truncated. `what` names the value.
pub(crate) fn value(a: &OscType, [lo, hi]: [i64; 2], what: &str) -> Result<i64, String> {
    match a {
        OscType::Bool(b) => within(i64::from(*b), [lo, hi], what),
        OscType::Int(i) => within(i64::from(*i), [lo, hi], what),
        OscType::Long(i) => within(*i, [lo, hi], what),
        OscType::Float(f) => float(f64::from(*f), f, [lo, hi], what),
        OscType::Double(f) => float(*f, f, [lo, hi], what),
        other => Err(format!("{what}: {} is not a number", shown(other))),
    }
}

/// A channel, a note or a number (controller, program, LSB): a whole number
/// within `lo..=hi`, never a boolean.
pub(crate) fn index(a: &OscType, range: [i64; 2], what: &str) -> Result<i64, String> {
    match a {
        OscType::Bool(b) => Err(format!("{what}: {b} is not a number")),
        OscType::Float(f) if f.fract() != 0.0 && f.is_finite() => Err(format!("{what}: {f} is not a whole number")),
        OscType::Double(f) if f.fract() != 0.0 && f.is_finite() => Err(format!("{what}: {f} is not a whole number")),
        _ => value(a, range, what),
    }
}

/// A value that no boolean stands for: a number within `lo..=hi`, a fraction
/// truncated.
pub(crate) fn number(a: &OscType, range: [i64; 2], what: &str) -> Result<i64, String> {
    match a {
        OscType::Bool(b) => Err(format!("{what}: {b} is not a number")),
        _ => value(a, range, what),
    }
}

/// `n` when it is within `lo..=hi`.
pub(crate) fn within(n: i64, [lo, hi]: [i64; 2], what: &str) -> Result<i64, String> {
    if (lo..=hi).contains(&n) { Ok(n) } else { Err(outside(what, n, [lo, hi])) }
}

fn float(f: f64, received: impl std::fmt::Display, [lo, hi]: [i64; 2], what: &str) -> Result<i64, String> {
    // NaN and the infinities are within no range.
    if f.is_finite() && f >= lo as f64 && f <= hi as f64 { Ok(f as i64) } else { Err(outside(what, received, [lo, hi])) }
}

fn outside(what: &str, received: impl std::fmt::Display, [lo, hi]: [i64; 2]) -> String {
    format!("{what}: {received} is outside {lo} to {hi}")
}

fn shown(a: &OscType) -> String {
    match a {
        OscType::String(s) => format!("the text {s:?}"),
        OscType::Nil => "nil".into(),
        other => format!("{other:?}"),
    }
}
