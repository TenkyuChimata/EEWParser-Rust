//! Offset-bearing JMA timestamps. The public message keeps the input string.
use std::borrow::Cow;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(crate) const MAX_BYTES: usize = 64;

/// Return the instant and any significant digits finer than a nanosecond.
/// These compare lexically after removing trailing zeros. Bound the text
/// retained per series even when fed externally deserialized JSON.
pub(crate) fn parse(raw: &str) -> Option<(OffsetDateTime, &str)> {
    // The RFC parser accepts any separator and maps :60 to the preceding
    // nanosecond. JSON may use t, z or a space, XML is stricter.
    if raw.len() > MAX_BYTES
        || !matches!(raw.as_bytes().get(10), Some(b'T' | b't' | b' '))
        || raw.as_bytes().get(17..19) == Some(b"60")
    {
        return None;
    }

    // XSD permits 24:00:00 only at the exact end of a calendar day.
    let end_of_day = raw.get(11..19) == Some("24:00:00");
    let mut input = Cow::Borrowed(raw);
    if end_of_day {
        input.to_mut().replace_range(11..13, "00");
    }
    let mut time = OffsetDateTime::parse(&input, &Rfc3339).ok()?;
    if time.offset().whole_seconds().unsigned_abs() > 14 * 3600 {
        return None;
    }
    let tail = if raw.as_bytes()[19] == b'.' {
        let fraction = raw[20..].split(['Z', 'z', '+', '-']).next()?;
        fraction.get(9..).unwrap_or_default().trim_end_matches('0')
    } else {
        ""
    };
    if end_of_day {
        if time.nanosecond() != 0 || !tail.is_empty() {
            return None;
        }
        time = time.replace_date(time.date().next_day()?);
        if time.year() > 9999 {
            return None;
        }
    }
    Some((time, tail))
}
