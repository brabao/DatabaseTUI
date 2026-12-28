//! The values written in a `SELECT`: numbers, texts, dates, ids and
//! intervals. Each one is read and checked here, and never copied: what comes
//! out is the value, or nothing when the text is not one.

use jiff::civil::{Date, Time};
use jiff::tz::Offset;

use super::ast::{ExprKind, Unit};
use super::moment::Moment;
use super::words;

/// Why a text is not a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NumberFault {
    /// It has another form (`5n`, `0x1F`, `1_000`).
    Form,
    /// It does not fit in 64 bits.
    Size,
}

/// The digits that start `text`, and the rest.
fn digits(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !c.is_ascii_digit());
    text.split_at(end.unwrap_or(text.len()))
}

/// The number `text`, below zero when `negative`: digits, with an optional dot
/// and an optional exponent. JavaScript reads some numbers in another way
/// (`010` is 8 there), so only the value goes on.
pub(super) fn number(text: &str, negative: bool) -> Result<ExprKind, NumberFault> {
    let (whole, rest) = digits(text);
    let (fraction, rest) = match rest.strip_prefix('.') {
        Some(after) => digits(after),
        None => ("", rest),
    };
    if whole.is_empty() && fraction.is_empty() {
        return Err(NumberFault::Form);
    }
    if !rest.is_empty() {
        let exponent = rest.strip_prefix(['e', 'E']).ok_or(NumberFault::Form)?;
        let (power, after) = digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent));
        if power.is_empty() || !after.is_empty() {
            return Err(NumberFault::Form);
        }
    }
    if whole.len() == text.len() {
        let sign = if negative { "-" } else { "" };
        let n = format!("{sign}{whole}").parse();
        return n.map(ExprKind::Int).map_err(|_| NumberFault::Size);
    }
    let n: f64 = text.parse().map_err(|_| NumberFault::Form)?;
    let is_zero = [whole, fraction]
        .iter()
        .all(|d| d.bytes().all(|b| b == b'0'));
    if !n.is_finite() || (n == 0.0 && !is_zero) {
        return Err(NumberFault::Size);
    }
    Ok(ExprKind::Double(if negative { -n } else { n }))
}

/// What is between the quotes of `token`, a text or a name as the lexer gives
/// it, with each doubled quote as one. `None` when the closing quote is
/// missing: the token then goes to the end of the statement.
pub(super) fn unquote(token: &str) -> Option<String> {
    let quote = token.chars().next()?;
    let mut rest = &token[quote.len_utf8()..];
    let mut out = String::with_capacity(rest.len());
    loop {
        let at = rest.find(quote)?;
        out.push_str(&rest[..at]);
        rest = &rest[at + quote.len_utf8()..];
        match rest.strip_prefix(quote) {
            Some(after) => {
                out.push(quote);
                rest = after;
            }
            None => return rest.is_empty().then_some(out),
        }
    }
}

/// A number of exactly `len` digits at the start of `text`, and the rest.
fn field(text: &str, len: usize) -> Option<(i16, &str)> {
    let (number, rest) = text.split_at_checked(len)?;
    let all_digits = number.bytes().all(|b| b.is_ascii_digit());
    Some((number.parse().ok().filter(|_| all_digits)?, rest))
}

/// `2026-01-31` at the start of `text`, and the rest.
fn day(text: &str) -> Option<(Date, &str)> {
    let (year, rest) = field(text, 4)?;
    let (month, rest) = field(rest.strip_prefix('-')?, 2)?;
    let (day, rest) = field(rest.strip_prefix('-')?, 2)?;
    Some((Date::new(year, month as i8, day as i8).ok()?, rest))
}

/// Why a text is not a date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DateFault {
    /// It has another form, or is a day or an hour that does not exist.
    Form,
    /// It is of a year with a sign or with more than four digits.
    Year,
    /// It has a part smaller than a millisecond, which a date of MongoDB does
    /// not hold.
    Precision,
}

/// `10:30`, `10:30:00` or `10:30:00.123` at the start of `text`, whether it is
/// more than whole milliseconds, and the rest.
fn time(text: &str) -> Option<(Time, bool, &str)> {
    let (hour, rest) = field(text, 2)?;
    let (minute, mut rest) = field(rest.strip_prefix(':')?, 2)?;
    let (mut second, mut millis, mut is_finer) = (0, 0, false);
    if let Some(after) = rest.strip_prefix(':') {
        (second, rest) = field(after, 2)?;
        if let Some(after) = rest.strip_prefix('.') {
            let (fraction, after) = digits(after);
            if fraction.is_empty() {
                return None;
            }
            let (kept, finer) = fraction.split_at(fraction.len().min(3));
            millis = format!("{kept:0<3}").parse::<i32>().ok()?;
            is_finer = finer.bytes().any(|b| b != b'0');
            rest = after;
        }
    }
    let time = Time::new(hour as i8, minute as i8, second as i8, millis * 1_000_000).ok()?;
    Some((time, is_finer, rest))
}

/// The offset `text` is: nothing or `Z` (UTC), `-03`, `-03:00` or `-0300`.
fn offset(text: &str) -> Option<Offset> {
    if text.is_empty() || text.eq_ignore_ascii_case("z") {
        return Some(Offset::UTC);
    }
    let sign = match text.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let (hours, rest) = field(&text[1..], 2)?;
    let minutes = match rest {
        "" => 0,
        _ => {
            let (minutes, end) = field(rest.strip_prefix(':').unwrap_or(rest), 2)?;
            end.is_empty().then_some(minutes)?
        }
    };
    if hours > 23 || minutes > 59 {
        return None;
    }
    let seconds = (i32::from(hours) * 60 + i32::from(minutes)) * 60;
    Offset::from_seconds(sign * seconds).ok()
}

/// The date of `DATE 'text'`: a day alone, at midnight UTC.
pub(super) fn date(text: &str) -> Result<Moment, DateFault> {
    let whole = day(text).filter(|(_, rest)| rest.is_empty());
    let (day, _) = whole.ok_or_else(|| no_date(text))?;
    Ok(Moment::new(day.into(), Offset::UTC))
}

/// Why `text` is not a date: its year, when only that is odd.
fn no_date(text: &str) -> DateFault {
    let unsigned = text.strip_prefix(['+', '-']);
    let (year, rest) = digits(unsigned.unwrap_or(text));
    let is_far = year.len() > 4 || (year.len() == 4 && unsigned.is_some());
    // Any year that is read, for the rest to be looked at.
    match day(&format!("2024{rest}")) {
        Some(_) if is_far => DateFault::Year,
        _ => DateFault::Form,
    }
}

/// The date of `TIMESTAMP 'text'` and `ISODate('text')`: a day, with a time
/// after a `T` or a blank and an offset after it, both optional.
pub(super) fn timestamp(text: &str) -> Result<Moment, DateFault> {
    let day_alone = date(text);
    if day_alone.is_ok() {
        return day_alone;
    }
    match moment(text) {
        Some((_, true)) => Err(DateFault::Precision),
        Some((moment, false)) => Ok(moment),
        None => Err(no_date(text)),
    }
}

/// The date `text` is, a day and a time, and whether it is more than whole
/// milliseconds.
fn moment(text: &str) -> Option<(Moment, bool)> {
    let (day, rest) = day(text)?;
    let (time, is_finer, rest) = time(rest.strip_prefix(['T', 't', ' '])?)?;
    let offset = offset(rest.strip_prefix(' ').unwrap_or(rest))?;
    Some((Moment::new(day.to_datetime(time), offset), is_finer))
}

/// The id `text` is, in lowercase: 24 hexadecimal digits.
pub(super) fn object_id(text: &str) -> Option<String> {
    let valid = text.len() == 24 && text.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| text.to_ascii_lowercase())
}

/// The UUID `text` is, in lowercase: five groups of hexadecimal digits.
pub(super) fn uuid(text: &str) -> Option<String> {
    let mut groups = text.split('-');
    let valid = [8, 4, 4, 4, 12].iter().all(|&len| {
        let group = groups.next().unwrap_or("");
        group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit())
    });
    (valid && groups.next().is_none()).then(|| text.to_ascii_lowercase())
}

/// The interval of `INTERVAL '7 days'`: a whole number and a unit.
pub(super) fn interval(text: &str) -> Option<(u32, Unit)> {
    let mut words = text.split_ascii_whitespace();
    let found = (count(words.next()?)?, unit(words.next()?)?);
    words.next().is_none().then_some(found)
}

/// How many units an interval has.
pub(super) fn count(text: &str) -> Option<u32> {
    let (number, rest) = digits(text);
    number.parse().ok().filter(|_| rest.is_empty())
}

/// The unit of an interval called `name`, in the singular or the plural.
pub(super) fn unit(name: &str) -> Option<Unit> {
    let singular = name.strip_suffix(['s', 'S']).unwrap_or(name);
    words::unit(singular)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_and_not_copied() {
        for (text, want) in [
            ("1", ExprKind::Int(1)),
            ("010", ExprKind::Int(10)),
            ("000000000000000000000001", ExprKind::Int(1)),
            ("9223372036854775807", ExprKind::Int(i64::MAX)),
            ("1.5", ExprKind::Double(1.5)),
            ("1.", ExprKind::Double(1.0)),
            (".5", ExprKind::Double(0.5)),
            ("007.50", ExprKind::Double(7.5)),
            ("1e3", ExprKind::Double(1000.0)),
            ("1E+3", ExprKind::Double(1000.0)),
            ("2.5e-1", ExprKind::Double(0.25)),
            ("0e9", ExprKind::Double(0.0)),
        ] {
            assert_eq!(number(text, false), Ok(want), "{text}");
        }
        assert_eq!(
            number("9223372036854775808", true),
            Ok(ExprKind::Int(i64::MIN))
        );
        assert_eq!(number("1.5", true), Ok(ExprKind::Double(-1.5)));
        for text in [
            "5n", "0x1F", "0b1", "0o7", "1_000", "1..a", "1..2", "1.2.3", "1e", "1e+", "1e5.0",
            ".", "1a", "", "1e5e5",
        ] {
            assert_eq!(number(text, false), Err(NumberFault::Form), "{text}");
        }
        for text in ["9223372036854775808", "1e400", "1e-400", ".1e-999999999999"] {
            assert_eq!(number(text, false), Err(NumberFault::Size), "{text}");
        }
    }

    #[test]
    fn a_text_needs_its_closing_quote() {
        for (token, want) in [
            ("''", Some("")),
            ("'a'", Some("a")),
            ("'it''s'", Some("it's")),
            ("''''", Some("'")),
            ("\"a\"\"b'\"", Some("a\"b'")),
            ("`é`", Some("é")),
            ("'", None),
            ("'a", None),
            ("'''", None),
            ("'a''", None),
        ] {
            assert_eq!(unquote(token).as_deref(), want, "{token}");
        }
    }

    #[test]
    fn dates_have_one_form() {
        let is = |found: Result<Moment, DateFault>| found.map(|t| t.to_string()).ok();
        assert_eq!(
            is(date("2024-02-29")).as_deref(),
            Some("2024-02-29T00:00:00Z")
        );
        for text in [
            "",
            "2026-13-01",
            "2026-02-29",
            "2026-1-1",
            "26-01-01",
            "2026-01-01 ",
            "2026-01-01 10:00",
            "20260101",
            "-026-01-01",
            "+026-01-01",
            "2026-01-0é",
            "٢٠٢٦-01-01",
        ] {
            assert_eq!(date(text), Err(DateFault::Form), "{text}");
        }
        for (text, want) in [
            ("2026-01-31", "2026-01-31T00:00:00Z"),
            ("2026-01-31 10:30", "2026-01-31T10:30:00Z"),
            ("2026-01-31T10:30:15Z", "2026-01-31T10:30:15Z"),
            ("2026-01-31t10:30:15.5z", "2026-01-31T10:30:15.5Z"),
            ("2026-01-31 10:30:15.123-03", "2026-01-31T13:30:15.123Z"),
            ("2026-01-31 10:30:15.120000000Z", "2026-01-31T10:30:15.12Z"),
            ("2026-01-31 23:30:00 -03:00", "2026-02-01T02:30:00Z"),
            ("2026-01-31T10:30:00+0530", "2026-01-31T05:00:00Z"),
        ] {
            assert_eq!(is(timestamp(text)).as_deref(), Some(want), "{text}");
        }
        for text in [
            "2026-13-01",
            "2026-01-31 ",
            "2026-01-31T",
            "2026-01-31 24:00",
            "2026-01-31 10:60",
            "2026-01-31 10:30:60",
            "2026-01-31 10:30:15.",
            "2026-01-31 10:30:15.1234 BRT",
            "2026-01-31 10:30 BRT",
            "2026-01-31 10:30+3",
            "2026-01-31 10:30+24:00",
            "2026-01-31 10:30+03:00x",
            "2026-01-31[America/Sao_Paulo]",
            "2026-01-31 10:30-é",
        ] {
            assert_eq!(timestamp(text), Err(DateFault::Form), "{text}");
        }
        for text in [
            "10000-01-01",
            "-0044-03-15",
            "+2026-01-31",
            "12026-01-31 10:00",
        ] {
            assert_eq!(timestamp(text), Err(DateFault::Year), "{text}");
        }
        for text in ["2026-01-31 10:30:15.1234", "2026-01-31 10:30:15.0000001Z"] {
            assert_eq!(timestamp(text), Err(DateFault::Precision), "{text}");
        }
    }

    #[test]
    fn ids_and_intervals() {
        assert_eq!(
            object_id("65F0a1b2c3d4e5f6a7b8c9d0").as_deref(),
            Some("65f0a1b2c3d4e5f6a7b8c9d0")
        );
        for text in [
            "",
            "x",
            "65f0a1b2c3d4e5f6a7b8c9d",
            "65f0a1b2c3d4e5f6a7b8c9dg",
        ] {
            assert_eq!(object_id(text), None, "{text}");
        }
        let id = "123E4567-e89b-12d3-a456-426614174000";
        assert_eq!(uuid(id), Some(id.to_lowercase()));
        for text in [
            "",
            "123e4567",
            &id[1..],
            &format!("{id}-"),
            &id.replace('4', "g"),
        ] {
            assert_eq!(uuid(text), None, "{text}");
        }
        for (text, want) in [
            ("7 days", (7, Unit::Day)),
            (" 1  Year ", (1, Unit::Year)),
            ("3 weeks", (3, Unit::Week)),
        ] {
            assert_eq!(interval(text), Some(want), "{text}");
        }
        for text in [
            "",
            "7",
            "days",
            "-7 days",
            "7days",
            "1.5 days",
            "7 dias",
            "7 dayss",
            "7 s",
            "1 day 2 hours",
            "99999999999 days",
        ] {
            assert_eq!(interval(text), None, "{text}");
        }
    }
}
