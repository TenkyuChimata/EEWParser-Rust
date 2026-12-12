use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use time::{Date, Month, Time};

use crate::error::AppError;
use crate::model::{IntensityValue, NcnConvention, TelegramCodes};

/// Legacy display fields. Use `parse_telegram` for the shared EEW model.
#[allow(non_snake_case)]
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Telegram {
    pub CodeType: String,
    pub Section: String,
    pub MsgType: String,
    pub WarnTime: String,
    pub CommandCode: String,
    pub EqTime: String,
    pub EqID: String,
    pub WarnType: String,
    pub WarnCode: String,
    pub WarnNum: String,
    pub Shinou: String,
    pub ShinouLat: Option<f64>,
    pub ShinouLng: Option<f64>,
    pub ShinouDpth: Option<i64>,
    pub Magnitude: Option<f64>,
    pub Shindo: String,
    pub Rk1: String,
    pub Rk2: String,
    pub Rk3: String,
    pub Rk4: String,
    pub Rk5: String,
    pub Rt1: String,
    pub Rt2: String,
    pub Rt3: String,
    pub Rc1: String,
    pub Rc2: String,
    pub Ebis: Vec<Ebi>,
    pub Telegram: String,
    #[serde(default)]
    pub raw_codes: TelegramCodes,
    #[serde(default)]
    pub reduced_epicenter: Option<String>,
    #[serde(default)]
    pub eip: Vec<(String, String)>,
    #[serde(default)]
    pub text: Option<String>,
}

/// Legacy display of a forecast region and its arrival information.
#[allow(non_snake_case)]
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Ebi {
    pub Chiiki: String,
    pub Shindo1: String,
    pub Shindo2: String,
    pub Time: String,
    pub Type: String,
    pub Arrive: String,
}

impl Telegram {
    /// The raw JMA event identifier carried by ND.
    pub fn event_id(&self) -> &str {
        &self.EqID
    }

    /// The raw NCN/NCPN serial token. An empty token means the Telegram type
    /// does not carry an event serial.
    pub fn serial_token(&self) -> Option<&str> {
        (!self.WarnNum.is_empty()).then_some(self.WarnNum.as_str())
    }

    /// Converts the official 01..99/A0..Z9 serial representation without
    /// interpreting localized display strings or inventing a fallback value.
    pub fn serial(&self) -> Option<u32> {
        decode_serial(self.serial_token()?).ok().flatten()
    }

    pub fn is_final(&self) -> bool {
        is_final(&self.raw_codes)
    }
}

pub(crate) fn is_final(codes: &TelegramCodes) -> bool {
    !matches!(codes.code_type.as_str(), "47" | "48" | "38")
        && codes
            .ncn
            .as_deref()
            .is_some_and(|n| n.starts_with(['8', '9']))
}

// Parse the wire format once. Only the explicit legacy decoder constructs
// localized Telegram/Ebi values. The semantic decoder consumes these fields
// directly, retaining raw codes alongside their interpretation.
#[derive(Default)]
pub(crate) struct Message<'a> {
    pub codes: TelegramCodes,
    pub sent_at: &'a str,
    pub event_id: Option<&'a str>,
    pub serial: Option<u32>,
    pub reduced: Option<&'a str>,
    pub location: Location,
    pub forecast: Option<Forecast<'a>>,
    pub text: Option<&'a str>,
}

#[derive(Default, PartialEq)]
pub(crate) struct Location {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub depth: Option<i64>,
}

pub(crate) struct Forecast<'a> {
    pub epicenter: &'a str,
    pub magnitude: Option<f64>,
    pub assumed: bool,
    pub maximum: Option<IntensityValue>,
    pub rk: &'a str,
    pub rt: &'a str,
    pub rc: &'a str,
    pub areas: Vec<Area<'a>>,
}

pub(crate) struct Area<'a> {
    pub code: &'a str,
    pub upper: IntensityValue,
    pub lower: Option<IntensityValue>,
    pub time: &'a str,
    pub flags: &'a str,
}

// The text after 9999 is not a list of code fields. Leave it untouched and
// bound work on large EIP blocks without allocating a vector of all tokens.
struct Fields<'a> {
    rest: &'a str,
    count: usize,
}

impl<'a> Fields<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.rest.split_whitespace().next()
    }

    fn take(&mut self, field: &str) -> Result<&'a str, AppError> {
        if self.count == 65_536 {
            return Err(invalid("Telegram exceeds 65536 code tokens"));
        }
        if self.rest.is_empty() {
            return Err(invalid(format!("missing {field}")));
        }
        self.count += 1;
        let (token, rest) = self
            .rest
            .split_once(char::is_whitespace)
            .unwrap_or((self.rest, ""));
        self.rest = rest.trim_start();
        Ok(token)
    }

    fn expect(&mut self, marker: &str) -> Result<(), AppError> {
        if self.take(marker)? != marker {
            return Err(invalid(format!("expected {marker}")));
        }
        Ok(())
    }

    fn fixed(&mut self, field: &str, width: usize) -> Result<&'a str, AppError> {
        let token = self.take(field)?;
        if token.len() != width || !token.is_ascii() {
            return Err(invalid(format!(
                "{field} must be exactly {width} ASCII bytes"
            )));
        }
        Ok(token)
    }

    fn prefixed(&mut self, prefix: &str, width: usize) -> Result<&'a str, AppError> {
        self.fixed(prefix, prefix.len() + width)?
            .strip_prefix(prefix)
            .ok_or_else(|| invalid(format!("expected {prefix}")))
    }

    fn flags(&mut self, prefix: &str) -> Result<&'a str, AppError> {
        let flags = self.prefixed(prefix, 5)?;
        validate_digits_or_slashes(flags, prefix)?;
        Ok(flags)
    }

    fn datetime(&mut self, name: &str) -> Result<&'a str, AppError> {
        let raw = self.fixed(name, 12)?;
        validate_digits(raw, name)?;
        // Keep the original JST digits for both projections. The two-digit
        // year belongs to 2000..2099, with no moving century pivot.
        let year = 2000 + i32::from(pair(&raw[..2]));
        Month::try_from(pair(&raw[2..4]))
            .and_then(|month| Date::from_calendar_date(year, month, pair(&raw[4..6])))
            .map_err(|_| invalid(format!("invalid {name} date (YYMMDD)")))?;
        check_hms(&raw[6..], name)?;
        Ok(raw)
    }

    fn location(&mut self) -> Result<Location, AppError> {
        let latitude = parse_coordinate(self.fixed("latitude", 4)?, 'N', 'S', 90.0)?;
        let longitude = parse_coordinate(self.fixed("longitude", 5)?, 'E', 'W', 180.0)?;
        let depth = numeric(self.fixed("depth", 3)?, "depth")?;
        if depth.is_some_and(|km| km > 700) {
            return Err(invalid("depth must be 0..700 km or ///"));
        }
        Ok(Location {
            latitude,
            longitude,
            depth,
        })
    }

    fn list(&mut self, marker: &str, width: usize, next: &str) -> Result<Vec<String>, AppError> {
        self.expect(marker)?;
        let mut values = Vec::new();
        let mut seen = HashSet::new();
        while self.peek() != Some(next) {
            let token = self.fixed(marker, width)?;
            validate_numeric_code(token, marker)?;
            if !seen.insert(token) {
                return Err(invalid(format!("duplicate {marker} area")));
            }
            values.push(token.to_owned());
        }
        if values.is_empty() {
            return Err(invalid(format!("empty {marker} list")));
        }
        Ok(values)
    }
}

pub(crate) fn reader(
    raw: &str,
    convention: Option<NcnConvention>,
) -> Result<Message<'_>, AppError> {
    let mut fields = Fields {
        rest: raw
            .trim()
            .strip_suffix('=')
            .ok_or_else(|| invalid("missing terminal '='"))?,
        count: 0,
    };
    let code = fields.fixed("code type", 2)?;
    if !matches!(code, "35" | "36" | "37" | "38" | "39" | "47" | "48" | "61") {
        return Err(invalid(format!("unsupported code type {code:?}")));
    }
    let section = fields.fixed("section", 2)?;
    validate_digits(section, "section")?;
    let kind = fields.fixed("message type", 2)?;
    match kind {
        "00" | "01" if matches!(code, "39" | "48") => {
            return Err(invalid("cancellation code with a publication message type"));
        }
        "10" | "11" if !matches!(code, "39" | "48" | "61") => {
            return Err(invalid("cancellation requires code 39, 48 or 61"));
        }
        "00" | "01" | "10" | "11" | "20" | "30" => {}
        _ => return Err(invalid("unsupported message type")),
    }
    let sent_at = fields.datetime("warning time")?;
    if fields.take("command code")? != "C11" {
        return Err(invalid(
            "expected C11 for a complete, unfragmented Telegram",
        ));
    }

    let mut msg = Message {
        sent_at,
        codes: TelegramCodes {
            code_type: code.to_owned(),
            section: section.to_owned(),
            message_type: kind.to_owned(),
            command: "11".into(),
            ncn_convention: convention.unwrap_or_default(),
            ..TelegramCodes::default()
        },
        ..Message::default()
    };

    if code != "38" {
        msg.codes.event_time = Some(fields.datetime("earthquake time")?.to_owned());
        let id = fields.prefixed("ND", 14)?;
        validate_digits(id, "ND")?;
        msg.event_id = Some(id);
        if matches!(code, "47" | "48") {
            parse_warning(&mut fields, &mut msg, convention)?;
            if code == "47" {
                fields.expect("NCP")?;
                if fields.prefixed("ND", 14)? != id {
                    return Err(invalid(
                        "outer warning and NCP have different ND identifiers",
                    ));
                }
            }
        }
        if code != "48" {
            msg.forecast = Some(parse_forecast(&mut fields, &mut msg, convention)?);
        }
    }

    fields.expect("9999")?;
    let text = fields.rest.trim_end();
    msg.text = (!text.is_empty()).then_some(text);
    Ok(msg)
}

fn serial(raw: &str, convention: Option<NcnConvention>) -> Result<Option<u32>, AppError> {
    let number = decode_serial(raw)?;
    if convention == Some(NcnConvention::Legacy2013) && number.is_some_and(|n| n > 99) {
        return Err(invalid("2013 NCN convention supports serials 01..99 only"));
    }
    Ok(number)
}

fn parse_forecast<'a>(
    fields: &mut Fields<'a>,
    msg: &mut Message<'a>,
    convention: Option<NcnConvention>,
) -> Result<Forecast<'a>, AppError> {
    let codes = &mut msg.codes;
    let code = codes.code_type.as_str();
    let ncn = fields.prefixed("NCN", 3)?;
    match &ncn[..1] {
        "0" | "9" | "/" => {}
        "6" | "7" | "8" if convention == Some(NcnConvention::Current) => {
            return Err(invalid(
                "NCN 6/7/8 require explicit NcnConvention::Legacy2013",
            ));
        }
        "6" | "7" | "8" => {}
        _ => return Err(invalid("invalid NCN status")),
    }
    let number = serial(&ncn[1..], convention)?;
    if code != "47" {
        msg.serial = number;
    }
    codes.ncn = Some(ncn.to_owned());
    // Opaque JMA-internal identifiers, not another event ID or serial.
    let jd = fields.prefixed("JD", 14)?;
    let jn = fields.prefixed("JN", 3)?;
    if !jd
        .bytes()
        .chain(jn.bytes())
        .all(|b| b.is_ascii_alphanumeric() || b == b'/')
    {
        return Err(invalid("invalid JD or JN code"));
    }
    codes.jd = Some(jd.to_owned());
    codes.jn = Some(jn.to_owned());

    let epicenter = fields.fixed("epicenter code", 3)?;
    validate_numeric_code(epicenter, "epicenter code")?;
    let location = fields.location()?;
    if code == "47" && msg.location != location {
        return Err(invalid(
            "outer warning and NCP have different coordinates or depths",
        ));
    }
    msg.location = location;
    let magnitude = numeric(fields.fixed("magnitude", 2)?, "magnitude")?.map(|n| n as f64 / 10.0);
    let intensity = fields.fixed("maximum intensity", 2)?;
    let maximum = intensity_value(intensity)?;
    codes.maximum_intensity = Some(intensity.to_owned());

    let rk = fields.flags("RK")?;
    let rt = fields.flags("RT")?;
    let rc = fields.flags("RC")?;
    codes.rk = Some(rk.to_owned());
    codes.rt = Some(rt.to_owned());
    codes.rc = Some(rc.to_owned());

    let canceled = code == "39" || matches!(codes.message_type.as_str(), "10" | "11");
    if canceled {
        if epicenter != "///"
            || msg.location != Location::default()
            || magnitude.is_some()
            || maximum.is_some()
            || [rk, rt, rc] != ["/////"; 3]
        {
            return Err(invalid(
                "canceled forecast must have unset earthquake and forecast fields",
            ));
        }
    } else if epicenter == "///"
        || msg.location.latitude.is_none()
        || msg.location.longitude.is_none()
    {
        return Err(invalid(
            "only cancellation permits an unset epicenter or coordinates",
        ));
    }
    if code == "35" && (magnitude.is_some() || intensity != "5-") {
        return Err(invalid(
            "code 35 requires unknown magnitude and fixed maximum 5-",
        ));
    }
    // The outer PRC method and the nested forecast's RT may independently
    // signal a PLUM-only prediction. RT method 0..8 is undefined.
    let method = codes.prc.as_deref().and_then(|p| p.as_bytes().last());
    let assumed = &rt[2..3] == "9" || method == Some(&b'9');
    if code == "47" && (&rt[1..2] == "0" || assumed && method == Some(&b'0')) {
        return Err(invalid("nested RT contradicts the warning header"));
    }
    if assumed && (msg.location.depth != Some(10) || magnitude != Some(1.0) || !rt.starts_with('/'))
    {
        return Err(invalid(
            "a PLUM assumed hypocenter requires depth 010, magnitude 10 and unset land/sea",
        ));
    }
    let mut areas = Vec::new();
    match fields.peek() {
        Some("EBI") => {
            if !matches!(code, "36" | "37" | "47") || maximum.is_none() {
                return Err(invalid(
                    "EBI requires a maximum intensity in pattern 2/3 or NCP",
                ));
            }
            fields.expect("EBI")?;
            let warned = (code == "47")
                .then(|| codes.pbi.iter().map(String::as_str).collect::<HashSet<_>>());
            // For depths beyond 150 km only PLUM predictions are defined.
            let plum_only = assumed || msg.location.depth.is_some_and(|km| km > 150);
            let mut seen = HashSet::new();
            while fields.peek() != Some("9999") {
                let area = parse_ebi(fields)?;
                if !seen.insert(area.code) {
                    return Err(invalid("duplicate EBI area"));
                }
                if let Some(warned) = &warned
                    && area.flags.starts_with(['0', '1'])
                    && area.flags.starts_with('1') != warned.contains(area.code)
                {
                    return Err(invalid("EBI warning flag contradicts PBI"));
                }
                if &rt[1..2] == "0" && area.flags.starts_with('1') {
                    return Err(invalid("EBI warning contradicts the forecast-only RT flag"));
                }
                if plum_only && area.flags.ends_with(['0', '1']) {
                    return Err(invalid("conventional arrival in PLUM-only prediction"));
                }
                areas.push(area);
            }
            if areas.is_empty() {
                return Err(invalid("empty EBI block must be omitted"));
            }
        }
        Some("EIP") => {
            if code != "61" || canceled {
                return Err(invalid("EIP requires a real-time intensity publication"));
            }
            fields.expect("EIP")?;
            let mut stations = HashSet::new();
            while fields.peek() != Some("9999") {
                let station = fields.take("EIP station code")?;
                // The manual specifies seven bytes but its example contains 431201B0.
                if !(7..=8).contains(&station.len())
                    || !station.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    return Err(invalid("invalid EIP station code"));
                }
                if !stations.insert(station) {
                    return Err(invalid("duplicate EIP station"));
                }
                let value = fields.prefixed("P", 2)?;
                if !valid_eip(value) {
                    return Err(invalid("invalid EIP intensity or station annotation"));
                }
                codes.eip.push((station.to_owned(), value.to_owned()));
            }
            if codes.eip.is_empty() {
                return Err(invalid("empty EIP block must be omitted"));
            }
        }
        _ => {}
    }
    Ok(Forecast {
        epicenter,
        magnitude,
        assumed,
        maximum,
        rk,
        rt,
        rc,
        areas,
    })
}

fn parse_warning<'a>(
    fields: &mut Fields<'a>,
    msg: &mut Message<'a>,
    convention: Option<NcnConvention>,
) -> Result<(), AppError> {
    let ncpn = fields.prefixed("NCPN", 2)?;
    let number =
        serial(ncpn, convention)?.ok_or_else(|| invalid("NCPN requires a warning serial"))?;
    msg.serial = Some(number);
    let codes = &mut msg.codes;
    codes.ncpn = Some(ncpn.to_owned());
    let reduced = fields.fixed("reduced epicenter code", 4)?;
    validate_numeric_code(reduced, "reduced epicenter code")?;
    msg.reduced = Some(reduced);
    msg.location = fields.location()?;
    let canceled = codes.code_type == "48";
    let prc = fields.flags("PRC")?;
    codes.prc = Some(prc.to_owned());
    codes.cai = fields.list("CAI", 4, "CPI")?;
    codes.cpi = fields.list("CPI", 4, "CBI")?;
    codes.cbi = fields.list("CBI", 3, "PAI")?;
    codes.pai = fields.list("PAI", 4, "PPI")?;
    codes.ppi = fields.list("PPI", 4, "PBI")?;
    codes.pbi = fields.list("PBI", 3, if canceled { "9999" } else { "NCP" })?;

    // No.40202, earthquake-25/26. Placeholders are whole lists, never
    // additional areas. A first warning has no changes to a previous one.
    if canceled && prc != "/////" || !canceled && number == 1 && !prc.starts_with("0000") {
        return Err(invalid("PRC contradicts warning type or serial"));
    }
    for (flag, (added, current)) in prc.bytes().zip([
        (&codes.cai, &codes.pai),
        (&codes.cpi, &codes.ppi),
        (&codes.cbi, &codes.pbi),
    ]) {
        if canceled {
            if [added, current]
                .iter()
                .any(|list| list.len() != 1 || !list[0].starts_with('/'))
            {
                return Err(invalid("warning cancellation requires unset area lists"));
            }
            continue;
        }
        let zero = |s: &String| s.bytes().all(|b| b == b'0');
        if current.iter().any(|c| zero(c) || c.starts_with('/')) {
            return Err(invalid("current warning areas cannot be placeholders"));
        }
        let changed = !zero(&added[0]);
        if !matches!(flag, b'0' | b'1' | b'/') || (flag != b'/' && (flag == b'1') != changed) {
            return Err(invalid("PRC contradicts added warning areas"));
        }
        if changed {
            let all: HashSet<_> = current.iter().collect();
            if !added.iter().all(|c| all.contains(c)) {
                return Err(invalid("new warning areas must be current warning areas"));
            }
        } else if added.len() != 1 {
            return Err(invalid("no-additions placeholder must be the only code"));
        }
    }
    Ok(())
}

fn parse_ebi<'a>(fields: &mut Fields<'a>) -> Result<Area<'a>, AppError> {
    let code = fields.fixed("EBI area", 3)?;
    validate_digits(code, "EBI area")?;
    let intensity = fields.prefixed("S", 4)?;
    let upper =
        intensity_value(&intensity[..2])?.ok_or_else(|| invalid("missing EBI upper intensity"))?;
    let lower = intensity_value(&intensity[2..])?;
    if matches!((lower.as_ref().and_then(IntensityValue::rank), upper.rank()), (Some(a), Some(b)) if a > b)
    {
        return Err(invalid("EBI lower bound exceeds upper bound"));
    }
    let time = fields.fixed("EBI time", 6)?;
    if time != "//////" {
        validate_digits(time, "EBI time")?;
        check_hms(time, "EBI")?;
    }
    let flags = fields.fixed("EBI flags", 2)?;
    validate_digits_or_slashes(flags, "EBI flags")?;
    Ok(Area {
        code,
        upper,
        lower,
        time,
        flags,
    })
}

// Callers have checked width and ASCII digits before slicing the wire fields.
fn pair(digits: &str) -> u8 {
    let bytes = digits.as_bytes();
    (bytes[0] - b'0') * 10 + (bytes[1] - b'0')
}

fn check_hms(raw: &str, field: &str) -> Result<(), AppError> {
    Time::from_hms(pair(&raw[..2]), pair(&raw[2..4]), pair(&raw[4..]))
        .map_err(|_| invalid(format!("invalid {field} time (HHMMSS)")))?;
    Ok(())
}

fn parse_coordinate(
    token: &str,
    positive: char,
    negative: char,
    limit: f64,
) -> Result<Option<f64>, AppError> {
    let Some(value) = numeric(&token[1..], "coordinate")? else {
        return if token.starts_with([positive, negative, '/']) {
            Ok(None)
        } else {
            Err(invalid("invalid unknown coordinate hemisphere"))
        };
    };
    let sign = match token.as_bytes()[0] as char {
        value if value == positive => 1.0,
        value if value == negative => -1.0,
        _ => return Err(invalid("invalid coordinate hemisphere")),
    };
    let degrees = sign * value as f64 / 10.0;
    if degrees.abs() > limit {
        return Err(invalid("coordinate out of range"));
    }
    Ok(Some(degrees))
}

fn numeric(token: &str, field: &str) -> Result<Option<i64>, AppError> {
    if token.bytes().all(|b| b == b'/') {
        return Ok(None);
    }
    validate_digits(token, field)?;
    token
        .parse()
        .map(Some)
        .map_err(|_| invalid(format!("invalid {field}")))
}

fn intensity_value(token: &str) -> Result<Option<IntensityValue>, AppError> {
    // 05/06 occur in official historical examples. Do not invent a
    // strong/weak subdivision.
    match token {
        "//" => Ok(None),
        "01" | "02" | "03" | "04" | "05" | "06" | "07" => {
            Ok(Some(IntensityValue::from_text(&token[1..])))
        }
        "5-" | "5+" | "6-" | "6+" => Ok(Some(IntensityValue::from_text(token))),
        _ => Err(invalid(format!("undefined Telegram intensity {token:?}"))),
    }
}

fn valid_eip(value: &str) -> bool {
    // // and station annotations (including letters) are not measurements.
    match value.as_bytes() {
        [b'H', b'1'..=b'9'] => false,
        [b'-', b'0'..=b'9'] | b"//" => true,
        _ => value.bytes().all(|b| b.is_ascii_alphanumeric()),
    }
}

fn validate_digits(token: &str, field: &str) -> Result<(), AppError> {
    if token.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(invalid(format!("{field} requires ASCII digits")))
    }
}

fn validate_numeric_code(token: &str, field: &str) -> Result<(), AppError> {
    if token.bytes().all(|b| b == b'/') {
        Ok(())
    } else {
        validate_digits(token, field)
    }
}

/// Official NCN and NCPN serial encoding. Unset is not zero.
pub fn decode_serial(raw: &str) -> Result<Option<u32>, AppError> {
    if raw.is_empty() || raw == "//" {
        return Ok(None);
    }
    let &[high, low @ b'0'..=b'9'] = raw.as_bytes() else {
        return Err(invalid("invalid NCN/NCPN serial"));
    };
    let tens = match high {
        b'0'..=b'9' => high - b'0',
        b'A'..=b'Z' => high - b'A' + 10,
        _ => return Err(invalid("invalid serial")),
    };
    let number = u32::from(tens) * 10 + u32::from(low - b'0');
    if number == 0 {
        return Err(invalid("serial 00 is not an information number"));
    }
    Ok(Some(number))
}

fn validate_digits_or_slashes(token: &str, field: &str) -> Result<(), AppError> {
    if token.bytes().all(|b| b.is_ascii_digit() || b == b'/') {
        Ok(())
    } else {
        Err(invalid(format!("invalid {field}")))
    }
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::InvalidTelegram(message.into())
}

pub(crate) fn decoder(raw: &str) -> Result<Telegram, AppError> {
    // This compatibility projection displays both historical and current NCN
    // tokens. Only the semantic decoder assigns a protocol convention.
    let msg = reader(raw, None)?;
    let mut codes = msg.codes;
    let (warn_type, number) = match (&codes.ncpn, &codes.ncn) {
        (Some(serial), _) => ("一般向け", serial.clone()),
        (_, Some(ncn)) => ("高度利用者向け", ncn[1..].to_owned()),
        _ => ("", String::new()),
    };
    let mut result = Telegram {
        CodeType: code_type(&codes.code_type).into(),
        Section: section(&codes.section).into(),
        MsgType: msg_type(&codes.message_type).into(),
        CommandCode: codes.command.clone(),
        WarnTime: format!("20{}", msg.sent_at),
        EqTime: codes
            .event_time
            .take()
            .map_or_default(|raw| format!("20{raw}")),
        EqID: msg.event_id.unwrap_or_default().to_owned(),
        WarnType: warn_type.into(),
        WarnCode: codes
            .ncn
            .as_ref()
            .map_or_default(|s| warn_code(&s[..1]).into()),
        WarnNum: number,
        ShinouLat: msg.location.latitude,
        ShinouLng: msg.location.longitude,
        ShinouDpth: msg.location.depth,
        reduced_epicenter: msg.reduced.map(str::to_owned),
        eip: std::mem::take(&mut codes.eip),
        text: msg.text.map(str::to_owned),
        Telegram: crate::input::telegram_for_json(raw),
        ..Telegram::default()
    };
    if let Some(f) = msg.forecast {
        result.Shinou = crate::codes::epicenter(f.epicenter)
            .unwrap_or_default()
            .into();
        result.Magnitude = f.magnitude;
        result.Shindo = shindo(f.maximum);
        result.Rk1 = location_rank(&f.rk[..1]).into();
        result.Rk2 = location_rank(&f.rk[1..2]).into();
        result.Rk3 = rk3(&f.rk[2..3], msg.sent_at).into();
        result.Rk4 = f.rk[3..4].into();
        result.Rk5 = f.rk[4..].into();
        result.Rt1 = rt1(&f.rt[..1]).into();
        result.Rt2 = rt2(&f.rt[1..2]).into();
        result.Rt3 = rt3(&f.rt[2..3]).into();
        result.Rc1 = rc1(&f.rc[..1]).into();
        result.Rc2 = rc2(&f.rc[1..2]).into();
        result.Ebis = f
            .areas
            .into_iter()
            .map(|e| Ebi {
                Chiiki: crate::codes::region(e.code).unwrap_or_default().into(),
                Shindo1: shindo(Some(e.upper)),
                Shindo2: shindo(e.lower),
                Time: e.time.to_owned(),
                Type: ebiy1(&e.flags[..1]).into(),
                Arrive: ebiy2(&e.flags[1..]).into(),
            })
            .collect();
    }
    // DecodedEew has always exposed the maximum directly in Shindo.
    codes.maximum_intensity = None;
    result.raw_codes = codes;
    Ok(result)
}

fn shindo(value: Option<IntensityValue>) -> String {
    match value {
        Some(IntensityValue::FiveLower) => "5弱".into(),
        Some(IntensityValue::FiveUpper) => "5強".into(),
        Some(IntensityValue::SixLower) => "6弱".into(),
        Some(IntensityValue::SixUpper) => "6強".into(),
        Some(other) => other.as_str().into(),
        None => "不明".into(),
    }
}

// CodeType 基本コード
fn code_type(code: &str) -> &'static str {
    match code {
        "35" => "最大予測震度のみの緊急地震速報",
        "36" | "37" => "Ｍ、最大予測震度及び主要動到達予測時刻の緊急地震速報",
        "38" => "テスト電文",
        "47" => "一般向け緊急地震速報",
        "39" | "48" => "キャンセル報",
        "61" => "リアルタイム震度（工学的基盤面の値）",
        _ => "",
    }
}

// Section 発信官署
fn section(code: &str) -> &'static str {
    match code {
        "01" => "札幌",
        "02" => "仙台",
        "03" => "東京",
        "04" => "大阪",
        "05" => "福岡",
        "06" => "沖縄",
        _ => "",
    }
}

// MsgType 訓練等の識別符
fn msg_type(code: &str) -> &'static str {
    match code {
        "00" => "通常",
        "01" => "訓練",
        "10" => "取り消し",
        "11" => "訓練取り消し",
        "20" => "参考/テスト",
        "30" => "コードのみ配信試験",
        _ => "",
    }
}

// Rk1/Rk2 データの確からしさ
fn location_rank(code: &str) -> &'static str {
    match code {
        "1" => "P 波／S 波レベル超え、IPF 法（1 点）、または仮定震源要素",
        "2" => "IPF 法（2 点）",
        "3" => "IPF 法（3 点／4 点）",
        "4" => "IPF 法（5 点以上）",
        "5" => "防災科研システム（4 点以下、または精度情報なし）",
        "6" => "防災科研システム（5 点以上）",
        "7" => "EPOS（海域〔観測網外〕）",
        "8" => "EPOS（内陸〔観測網内〕）",
        "9" => "予備",
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Rk3 マグニチュードの確からしさ
fn rk3(code: &str, sent_at: &str) -> &'static str {
    match code {
        "1" => "未定義",
        "2" if sent_at >= "230926140000" => "速度マグニチュード",
        "2" => "防災科研システム（Hi-netデータ）",
        "3" => "全点P 相",
        "4" => "P 相／全相混在",
        "5" => "全点全相",
        "6" => "EPOS",
        "7" => "未定義",
        "8" => "P 波／S 波レベル超え、または仮定震源要素",
        "9" => "予備",
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Rt1 地震の発生場所
fn rt1(code: &str) -> &'static str {
    match code {
        "0" => "内陸",
        "1" => "海域",
        "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => "未定義",
        "/" => "不明、未設定時、キャンセル時、または仮定震源要素の場合",
        _ => "",
    }
}

// Rt2 警報発表対象の識別符
fn rt2(code: &str) -> &'static str {
    match code {
        "0" => "緊急地震速報（予報）",
        "1" => "緊急地震速報（警報）",
        "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => "未定義",
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Rt3 予測手法
fn rt3(code: &str) -> &'static str {
    match code {
        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" => "未定義",
        "9" => {
            "震源とマグニチュードによる震度推定手法において震源要素が推定できず、 PLUM 法による震度予測のみが有効である場合"
        }
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Rc1 最大予測震度の変化
fn rc1(code: &str) -> &'static str {
    match code {
        "0" => "ほとんど変化なし",
        "1" => "最大予測震度が1.0 以上大きくなった。",
        "2" => "最大予測震度が1.0 以上小さくなった。",
        "3" | "4" | "5" | "6" | "7" | "8" | "9" => "未定義",
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Rc2 最大予測震度の変化の理由
fn rc2(code: &str) -> &'static str {
    match code {
        "0" => "変化なし",
        "1" => "主としてＭが変化したため(1.0 以上)。",
        "2" => "主として震源位置が変化したため(10.0km 以上)。",
        "3" => "Ｍ及び震源位置が変化したため(1 と2 の複合条件)。",
        "4" => "震源の深さが変化したため(上記のいずれにもあてはまらず、30.0km 以上の 変化)。",
        "5" | "6" | "7" | "8" => "未定義",
        "9" => "PLUM 法による予測により変化したため。",
        "/" => "不明、未設定時、キャンセル時",
        _ => "",
    }
}

// Ebiy1 各地域の警報の識別符
fn ebiy1(code: &str) -> &'static str {
    match code {
        "0" => "予報",
        "1" => "警報",
        "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => "未定義",
        "/" => "不明または未設定時",
        _ => "",
    }
}

// Ebiy2 主要動の到達予測状況
fn ebiy2(code: &str) -> &'static str {
    match code {
        "0" => "未到達",
        "1" => "既に到達と予測",
        "2" | "3" | "4" | "5" | "6" | "7" | "8" => "未定義",
        "9" => "主要動到達時刻の予測なし（PLUM 法による予測）",
        "/" => "不明または未設定時",
        _ => "",
    }
}

// WarnCode 発表状況
fn warn_code(code: &str) -> &'static str {
    match code {
        "0" => "通常",
        "6" => "訂正",
        "7" => "訂正(キャンセル誤発表)",
        "8" => "訂正を含む最終",
        "9" => "最終",
        "/" => "不明、未設定時",
        _ => "",
    }
}
