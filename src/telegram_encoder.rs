//! Projection of a validated JMA XML message into one unfragmented code Telegram.
//! XML rules live in xml.rs. This module checks the narrower wire representation.
use crate::{EewError, model::*};
use std::fmt::Write;
use time::{OffsetDateTime, UtcOffset};

pub(crate) fn encode(message: &EewInformation) -> Result<String, EewError> {
    let product = match message.product {
        Product::Warning => "VXSE43",
        Product::Forecast => "VXSE44",
        Product::GroundMotionForecast => "VXSE45",
        other => {
            return Err(EewError::UnsupportedXml(format!(
                "no Telegram projection for {other:?}"
            )));
        }
    };
    project(message).map_err(|error| match error {
        EewError::Unsupported { field, reason, .. } => EewError::Unsupported {
            event_id: message.header.event_id.clone(),
            xml_type: Some(product.into()),
            info_type: message.header.info_type.as_ref().map(|t| t.as_str().into()),
            field,
            reason,
        },
        other => other,
    })
}

fn project(message: &EewInformation) -> Result<String, EewError> {
    let header = &message.header;
    let body = &message.body;
    match header.info_type {
        Some(InfoType::Publication) => {}
        Some(InfoType::Cancellation) => {
            return Err(unavailable(
                "Body/Earthquake",
                "cancellation XML omits the occurrence/detection time required by codes 39 and 48",
            ));
        }
        _ => {
            return Err(unavailable(
                "Head/InfoType",
                "only publication has an unambiguous current Telegram mapping",
            ));
        }
    }
    let nn = match header.status {
        Some(Status::Normal) => "00",
        Some(Status::Training) => "01",
        _ => {
            return Err(unavailable(
                "Control/Status",
                "no unique Telegram message type for this status",
            ));
        }
    };
    let section = match header.editorial_office.as_deref() {
        Some("札幌管区気象台") => "01",
        Some("仙台管区気象台") => "02",
        Some("気象庁本庁" | "気象庁") => "03",
        Some("大阪管区気象台") => "04",
        Some("福岡管区気象台") => "05",
        _ => {
            return Err(unavailable(
                "Control/EditorialOffice",
                "no JMA Telegram section code",
            ));
        }
    };
    let event_id = required(message.event_id(), "Head/EventID")?;
    let serial = match message.serial() {
        Some(n @ 1..=99) => format!("{n:02}"),
        Some(n @ 100..=359) => format!("{}{}", char::from(b'A' + ((n - 100) / 10) as u8), n % 10),
        _ => return Err(unavailable("Head/Serial", "serial must fit 01..Z9")),
    };
    let eq = required(body.earthquake.as_ref(), "Earthquake")?;
    let hypo = &eq.hypocenter;
    let rk = accuracy_code(required(hypo.accuracy.as_ref(), "Accuracy")?)?;
    let assumed = eq.condition.is_some();
    let warning = message.product == Product::Warning;
    let pattern = match eq.origin_time.as_deref() {
        None => "35",
        Some(_) => match rk.as_bytes()[0] {
            b'1' | b'2' => "36",
            b'3'..=b'8' => "37",
            _ => {
                return Err(unavailable(
                    "Accuracy/Epicenter/@rank",
                    "unknown rank cannot determine forecast pattern",
                ));
            }
        },
    };
    let code = if warning { "47" } else { pattern };
    let sent = telegram_time(required(
        header.press_date_time.as_deref(),
        "Control/DateTime",
    )?)?;
    let event = telegram_time(required(
        eq.origin_time.as_deref().or(eq.arrival_time.as_deref()),
        "Earthquake time",
    )?)?;
    let position = position_code(hypo)?;
    let mut output = format!("{code} {section} {nn} {sent} C11\n{event}\n");
    let forecast = body.intensity.as_ref();
    if warning {
        required(forecast, "warning Intensity/Forecast")?;
        let reduced = required(hypo.reduce.as_ref(), "ReduceCode")?;
        check_width(&reduced.code, 4, "ReduceCode")?;
        writeln!(
            output,
            "ND{event_id} NCPN{serial}\n{} {position}",
            reduced.code
        )
        .unwrap();
        warning_lists(&mut output, body, serial == "01", assumed)?;
        output.push_str("NCP\n");
    }

    // NCP starts directly at ND. The XML warning serial belongs to NCPN only.
    let ncn = if warning { "//" } else { &serial };
    let state = if body.next_advisory.is_some() {
        '9'
    } else {
        '0'
    };
    writeln!(
        output,
        "ND{event_id} NCN{state}{ncn} JD////////////// JN///"
    )
    .unwrap();

    let epicenter = &hypo.area.code;
    check_width(epicenter, 3, "Hypocenter/Area/Code")?;
    let magnitude = magnitude_code(required(eq.magnitude.as_ref(), "Magnitude")?)?;
    let maximum = maximum_code(forecast.and_then(|f| f.forecast_max_int.as_ref()), pattern)?;
    let land = match hypo.land_or_sea.as_deref() {
        Some("内陸") => '0',
        Some("海域") => '1',
        None => '/',
        _ => return Err(missing("Hypocenter/Area/LandOrSea")),
    };
    let method = if assumed { '9' } else { '/' };
    let issued = u8::from(required(body.is_warning, "unknown warning category")?);
    let rc = change_code(forecast.and_then(|f| f.appendix.as_ref()))?;
    write!(
        output,
        "{epicenter} {position} {magnitude} {maximum} RK{rk} RT{land}{issued}{method}// RC{rc}///"
    )
    .unwrap();
    if let Some(forecast) = forecast {
        check_lg(forecast.forecast_max_lg_int.as_ref())?;
        write_regions(
            &mut output,
            forecast.regions.as_deref().unwrap_or_default(),
            maximum,
        )?;
    }
    output.push_str("\n9999=");
    if output.len() > 3800 {
        return Err(unavailable(
            "Cnf",
            "more than 3800 bytes requires fragmentation",
        ));
    }
    Ok(output)
}

fn accuracy_code(a: &Accuracy) -> Result<String, EewError> {
    let mut rk = String::with_capacity(5);
    for (value, allowed) in [
        (&a.epicenters[0], "012345678"),
        (&a.depth, "012345678"),
        (&a.magnitude_calculation, "0234568"),
        (&a.number_of_magnitude_calculation, "012345"),
        (&a.epicenters[1], "012349"),
    ] {
        let d = digit(value.as_deref(), allowed, "Hypocenter/Accuracy")?;
        rk.push(if d == '0' { '/' } else { d });
    }
    Ok(rk)
}

fn change_code(appendix: Option<&Appendix>) -> Result<String, EewError> {
    let Some(a) = appendix else {
        return Ok("//".into());
    };
    let change = digit(a.max_int_change.as_deref(), "012", "MaxIntChange")?;
    let reason = digit(
        a.max_int_change_reason.as_deref(),
        "012349",
        "MaxIntChangeReason",
    )?;
    if let Some(lg) = a.max_lg_int_change.as_deref() {
        digit(Some(lg), "012", "MaxLgIntChange")?;
    }
    Ok(format!("{change}{reason}"))
}

fn digit(raw: Option<&str>, allowed: &str, field: &str) -> Result<char, EewError> {
    raw.and_then(|s| s.parse::<u8>().ok())
        .and_then(|d| char::from_digit(d.into(), 10))
        .filter(|&d| allowed.contains(d))
        .ok_or_else(|| missing(field))
}

fn check_width(raw: &str, width: usize, field: &str) -> Result<(), EewError> {
    if raw.len() != width {
        return Err(missing(field));
    }
    Ok(())
}

// Only the first four PRC slots are fixed to zero in the first warning.
// MaxIntChangeReason describes a change in the maximum prediction (including
// LPGM). It does not establish why new warning areas were added.
fn warning_lists(
    output: &mut String,
    body: &Body,
    first: bool,
    assumed: bool,
) -> Result<(), EewError> {
    let lists = [
        (&body.zones, "CAI", "PAI", "0000"),
        (&body.prefectures, "CPI", "PPI", "0000"),
        (&body.regions, "CBI", "PBI", "000"),
    ];
    let mut flags = String::new();
    let mut added = String::new();
    let mut current = String::new();
    for (areas, c, p, empty) in lists {
        let areas = required(
            areas.as_ref().filter(|v| !v.is_empty()),
            "warning Headline/Areas",
        )?;
        let mut new = Vec::new();
        for area in areas {
            check_width(&area.area.code, empty.len(), "Headline/Area/Code")?;
            if area.area.code == empty || area.kind.current.code != "31" {
                return Err(missing("Headline/Area or Kind"));
            }
            match area.kind.last_kind.as_ref().map(|k| k.code.as_str()) {
                Some("00") if !first => new.push(area.area.code.as_str()),
                Some("00") => {}
                Some("31") if !first => {}
                _ => return Err(missing("Headline/LastKind")),
            }
        }
        flags.push(if new.is_empty() { '0' } else { '1' });
        if new.is_empty() {
            new.push(empty);
        }
        write_list(&mut added, c, new.into_iter());
        write_list(&mut current, p, areas.iter().map(|a| a.area.code.as_str()));
    }
    let reason = if flags == "000" { '0' } else { '/' };
    let method = if assumed {
        '9'
    } else if first {
        '/'
    } else {
        '0'
    };
    writeln!(output, "PRC{flags}{reason}{method}").unwrap();
    output.push_str(&added);
    output.push_str(&current);
    Ok(())
}

fn write_list<'a>(output: &mut String, marker: &str, codes: impl Iterator<Item = &'a str>) {
    output.push_str(marker);
    let mut column = marker.len();
    for code in codes {
        if column + 1 + code.len() > 69 {
            output.push('\n');
            column = 0;
        } else {
            output.push(' ');
            column += 1;
        }
        output.push_str(code);
        column += code.len();
    }
    output.push('\n');
}

fn intensity_code(value: &IntensityValue) -> Result<&'static str, EewError> {
    use IntensityValue::*;
    match value {
        One => Ok("01"),
        Two => Ok("02"),
        Three => Ok("03"),
        Four => Ok("04"),
        FiveLower => Ok("5-"),
        FiveUpper => Ok("5+"),
        SixLower => Ok("6-"),
        SixUpper => Ok("6+"),
        Seven => Ok("07"),
        Zero | Unknown => Ok("//"),
        _ => Err(missing("ForecastInt")),
    }
}

fn maximum_code(
    range: Option<&ForecastRange<IntensityValue>>,
    pattern: &str,
) -> Result<&'static str, EewError> {
    let Some(range) = range else { return Ok("//") };
    let ss = intensity_code(&range.from)?;
    // Pattern 3 is a point value. Patterns 1 and 2 express a lower bound.
    let expected = if pattern == "37" || ss == "//" {
        &range.from
    } else {
        &IntensityValue::Over
    };
    if &range.to != expected {
        return Err(unavailable(
            "Forecast/ForecastInt",
            "range cannot be represented by this pattern's scalar ss",
        ));
    }
    Ok(ss)
}

fn check_lg(range: Option<&ForecastRange<LgIntensityValue>>) -> Result<(), EewError> {
    if range.is_some_and(|r| {
        matches!(r.from, LgIntensityValue::Other(_)) || matches!(r.to, LgIntensityValue::Other(_))
    }) {
        return Err(missing("ForecastLgInt"));
    }
    Ok(())
}

fn write_regions(
    output: &mut String,
    regions: &[ForecastRegion],
    maximum: &str,
) -> Result<(), EewError> {
    let mut count = 0_usize;
    for region in regions {
        let area = &region.area.code;
        check_width(area, 3, "Forecast/Pref/Area/Code")?;
        if region.is_plum.is_none() || region.is_warning.is_none() {
            return Err(missing("Forecast/Pref/Area/Category/Kind/Code"));
        }
        check_lg(region.forecast_max_lg_int.as_ref())?;
        let range = required(region.forecast_max_int.as_ref(), "ForecastInt")?;
        let from = intensity_code(&range.from)?;
        let to = if range.to == IntensityValue::Over {
            None
        } else {
            Some(intensity_code(&range.to)?)
        };
        // "3 or more" does not establish a prediction of intensity 4.
        // For a finite interval, the upper endpoint is the predicted maximum.
        let maximum_rank = if to.is_none() {
            range.from.rank()
        } else {
            range.to.rank()
        };
        if maximum_rank.is_some_and(|n| n < 4) || from == "//" && to == Some("//") {
            continue;
        }
        if maximum == "//" || from == "//" || to == Some("//") {
            return Err(unavailable(
                "Forecast/Pref/Area/ForecastInt",
                "EBI requires a known maximum and nonzero bounds",
            ));
        }
        let (upper, lower) = to.map_or((from, "//"), |upper| (upper, from));
        output.push_str(if count == 0 {
            "\nEBI "
        } else if count.is_multiple_of(3) {
            "\n"
        } else {
            " "
        });
        write!(output, "{area} S{upper}{lower} ").unwrap();
        if let Some(raw) = region.arrival_time.as_deref() {
            write_hms(output, jst_time(raw)?);
        } else {
            output.push_str("//////");
        }
        write!(output, " {}", region.kind.code).unwrap();
        count += 1;
    }
    Ok(())
}

fn position_code(h: &Hypocenter) -> Result<String, EewError> {
    let c = &h.coordinate;
    let (Some(lat), Some(lon)) = (&c.latitude, &c.longitude) else {
        return Err(unavailable(
            "Coordinate",
            "only cancellation permits unset latitude and longitude",
        ));
    };
    let ns = if lat.value.starts_with('-') { 'S' } else { 'N' };
    let ew = if lon.value.starts_with('-') { 'W' } else { 'E' };
    let lat = tenths(&lat.value, "latitude")?.unsigned_abs();
    let lon = tenths(&lon.value, "longitude")?.unsigned_abs();
    let depth = match h.depth.as_ref().and_then(|d| d.value.as_deref()) {
        None => "///".into(),
        Some(d) => {
            let km = d
                .parse::<u16>()
                .ok()
                .filter(|n| n.is_multiple_of(10))
                .ok_or_else(|| missing("Coordinate depth must use 10 km increments"))?;
            format!("{km:03}")
        }
    };
    Ok(format!("{ns}{lat:03} {ew}{lon:04} {depth}"))
}

fn magnitude_code(q: &Quantity) -> Result<String, EewError> {
    if q.unit != "Mj" {
        return Err(unavailable(
            "Magnitude/@type",
            "only Mj has a verified mapping",
        ));
    }
    let Some(value) = &q.value else {
        return Ok("//".into());
    };
    let n = tenths(value, "Magnitude")?;
    if !(0..=99).contains(&n) {
        return Err(unavailable("Magnitude", "value outside 0.0..9.9"));
    }
    Ok(format!("{n:02}"))
}

// XML already validated the number. Check the decimal spelling before
// converting, since an f64 would silently round away excess low digits.
fn tenths(raw: &str, field: &str) -> Result<i64, EewError> {
    let (mantissa, exponent) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let Some(zeros) = mantissa
        .bytes()
        .rev()
        .filter(u8::is_ascii_digit)
        .position(|c| c != b'0')
    else {
        return Ok(0);
    };
    if !exponent
        .parse::<i32>()
        .is_ok_and(|e| e >= fraction as i32 - zeros as i32 - 1)
    {
        return Err(unavailable(
            field,
            "value exceeds Telegram's one-decimal precision",
        ));
    }
    let value = raw.parse::<f64>().map_err(|_| missing(field))?;
    Ok((value * 10.).round() as i64)
}

fn jst_time(raw: &str) -> Result<OffsetDateTime, EewError> {
    let (time, tail) = crate::timestamp::parse(raw).ok_or_else(|| missing("DateTime"))?;
    if time.nanosecond() != 0 || !tail.is_empty() {
        return Err(unavailable("DateTime", "Telegram requires whole seconds"));
    }
    time.checked_to_offset(UtcOffset::from_hms(9, 0, 0).unwrap())
        .ok_or_else(|| unavailable("DateTime", "date outside the JST calendar range"))
}

fn write_hms(output: &mut String, time: OffsetDateTime) {
    let (h, m, s) = time.to_hms();
    write!(output, "{h:02}{m:02}{s:02}").unwrap();
}

fn telegram_time(raw: &str) -> Result<String, EewError> {
    let time = jst_time(raw)?;
    let (year, month, day) = time.to_calendar_date();
    if !(2000..=2099).contains(&year) {
        return Err(unavailable(
            "DateTime",
            "JST year must be within 2000..2099",
        ));
    }
    let mut output = String::with_capacity(12);
    write!(output, "{:02}{:02}{day:02}", year % 100, month as u8).unwrap();
    write_hms(&mut output, time);
    Ok(output)
}

fn required<T>(value: Option<T>, field: &str) -> Result<T, EewError> {
    value.ok_or_else(|| missing(field))
}

fn missing(field: &str) -> EewError {
    EewError::MissingXmlField(field.into())
}

fn unavailable(field: &str, reason: &str) -> EewError {
    EewError::Unsupported {
        event_id: None,
        xml_type: None,
        info_type: None,
        field: Some(field.into()),
        reason: reason.into(),
    }
}
