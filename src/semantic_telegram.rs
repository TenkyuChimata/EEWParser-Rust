//! Semantic projection of a validated code Telegram.
use std::collections::HashSet;

use crate::{
    EewError, codes,
    model::*,
    parser::{self, Area, Forecast, Location},
};

// The reader validated this fixed-width YYMMDDHHMMSS field in JST.
fn jst_timestamp(raw: &str) -> String {
    format!(
        "20{}-{}-{}T{}:{}:{}+09:00",
        &raw[..2],
        &raw[2..4],
        &raw[4..6],
        &raw[6..8],
        &raw[8..10],
        &raw[10..]
    )
}

pub fn parse_with_convention(
    raw: &str,
    convention: NcnConvention,
) -> Result<EewInformation, EewError> {
    let msg = parser::reader(raw, Some(convention))?;
    let mut codes = msg.codes;
    let code = codes.code_type.as_str();
    let product = match code {
        "35" | "36" | "37" | "39" => Product::TelegramForecast,
        "47" | "48" => Product::Warning,
        "38" => Product::Test,
        "61" => Product::RealTimeIntensity,
        _ => unreachable!(),
    };
    let final_report = parser::is_final(&codes);
    let canceled =
        matches!(code, "39" | "48") || matches!(codes.message_type.as_str(), "10" | "11");
    // NCN inside a warning describes the embedded forecast. It is never
    // the warning's serial, final marker, or correction status.
    let correction = product != Product::Warning
        && codes
            .ncn
            .as_deref()
            .is_some_and(|n| n.starts_with(['6', '7', '8']));
    let header = Header {
        event_id: msg.event_id.map(str::to_owned),
        serial_no: msg.serial.map(|n| n.to_string()),
        status: match codes.message_type.as_str() {
            "00" | "10" => Some(Status::Normal),
            "01" | "11" => Some(Status::Training),
            "20" if product != Product::Test => None,
            "20" | "30" => Some(Status::Test),
            _ => unreachable!(),
        },
        info_type: Some(if canceled {
            InfoType::Cancellation
        } else if correction {
            InfoType::Correction
        } else {
            InfoType::Publication
        }),
        ..Header::default()
    };
    let mut body = Body {
        is_last_info: canceled || final_report,
        is_canceled: canceled,
        text: msg.text.map(str::to_owned),
        ..Body::default()
    };
    if let Some(forecast) = msg.forecast
        && !canceled
    {
        body.is_warning = match product {
            Product::Warning => Some(true),
            Product::RealTimeIntensity => None,
            _ => warning_flag(forecast.rt.as_bytes()[1]),
        };
        let lower_bound =
            code == "36" || (product == Product::Warning && forecast.rk.starts_with(['1', '2']));
        let assumed = forecast.assumed;
        // Code 35 gives the detection time. Code 61 repeats a forecast
        // without identifying its pattern, so the type of time is unknown.
        let event_time = || codes.event_time.as_deref().map(jst_timestamp);
        let (origin_time, arrival_time) = match code {
            "35" => (None, event_time()),
            "61" => (None, None),
            _ => (event_time(), None),
        };
        body.earthquake = Some(Earthquake {
            origin_time,
            arrival_time,
            condition: assumed.then(|| "仮定震源要素".into()),
            hypocenter: hypocenter(&forecast, msg.location, msg.reduced),
            magnitude: Some(Quantity {
                kind: "マグニチュード".into(),
                unit: "M".into(),
                bound: (lower_bound && !assumed && forecast.magnitude.is_some())
                    .then_some(QuantityBound::Lower),
                value: forecast.magnitude.map(|v| format!("{v:.1}")),
                condition: forecast.magnitude.is_none().then(|| "Ｍ不明".into()),
            }),
        });
        if product == Product::Warning {
            let first = msg.serial == Some(1);
            body.zones = Some(warning_areas(&codes.pai, &codes.cai, first, codes::zone));
            body.prefectures = Some(warning_areas(
                &codes.ppi,
                &codes.cpi,
                first,
                codes::prefecture,
            ));
            body.regions = Some(warning_areas(&codes.pbi, &codes.cbi, first, codes::region));
        }
        body.intensity = if product == Product::RealTimeIntensity {
            realtime_intensity(&codes.eip)
        } else {
            codes.ebi_times = forecast.areas.iter().map(|a| a.time.to_owned()).collect();
            forecast_intensity(forecast, code == "35" || lower_bound || assumed)
        };
    }
    Ok(EewInformation {
        header,
        product,
        body,
        source: Some(Source {
            format: SourceFormat::Telegram,
            raw: raw.to_owned(),
            final_report,
            sent_at: Some(jst_timestamp(msg.sent_at)),
            code_table_version: Some("2026-11-04".into()),
            telegram: Some(codes),
        }),
    })
}

fn hypocenter(forecast: &Forecast<'_>, location: Location, reduced: Option<&str>) -> Hypocenter {
    let coordinate = Coordinate {
        latitude: location
            .latitude
            .map(|v| CoordinateAxis::new(&v.to_string(), true)),
        longitude: location
            .longitude
            .map(|v| CoordinateAxis::new(&v.to_string(), false)),
        height: location.depth.map(|depth| Quantity {
            kind: "高さ".into(),
            unit: "m".into(),
            bound: None,
            value: Some((-depth * 1000).to_string()),
            condition: None,
        }),
        ..Coordinate::default()
    };
    let rk = forecast.rk;
    Hypocenter {
        area: named(forecast.epicenter, codes::epicenter),
        coordinate,
        depth: Some(Quantity::depth(location.depth.map(|n| n.to_string()))),
        reduce: reduced.map(|c| named(c, codes::reduced)),
        land_or_sea: match &forecast.rt[..1] {
            "0" => Some("内陸".into()),
            "1" => Some("海域".into()),
            _ => None,
        },
        accuracy: Some(Accuracy {
            epicenters: [known(&rk[..1]), known(&rk[4..])],
            depth: known(&rk[1..2]),
            magnitude_calculation: known(&rk[2..3]),
            number_of_magnitude_calculation: known(&rk[3..4]),
        }),
    }
}

fn forecast_intensity(forecast: Forecast<'_>, over: bool) -> Option<Intensity> {
    let rc = forecast.rc;
    let appendix = (!rc.starts_with("//")).then(|| Appendix {
        max_int_change: known(&rc[..1]),
        max_int_change_reason: known(&rc[1..2]),
        max_lg_int_change: None,
    });
    if forecast.maximum.is_none() && forecast.areas.is_empty() && appendix.is_none() {
        return None;
    }
    Some(Intensity {
        forecast_max_int: forecast.maximum.map(|value| ForecastRange {
            from: value.clone(),
            to: if over { IntensityValue::Over } else { value },
        }),
        regions: Some(forecast.areas.into_iter().map(region).collect()),
        appendix,
        ..Intensity::default()
    })
}

fn warning_flag(code: u8) -> Option<bool> {
    match code {
        b'0' => Some(false),
        b'1' => Some(true),
        _ => None,
    }
}

fn region(area: Area<'_>) -> ForecastRegion {
    // EBI y1 and y2 carry independent information, including unset flags.
    let is_warning = warning_flag(area.flags.as_bytes()[0]);
    let arrival = area.flags.as_bytes()[1];
    let is_plum = match arrival {
        b'0' | b'1' => Some(false),
        b'9' => Some(true),
        _ => None,
    };
    let (from, to) = match area.lower {
        Some(lower) => (lower, area.upper),
        None => (area.upper, IntensityValue::Over),
    };
    ForecastRegion {
        area: named(area.code, codes::region),
        kind: CodeName {
            code: area.flags.to_owned(),
            name: is_warning.map(|b| {
                if b {
                    "緊急地震速報（警報）".into()
                } else {
                    "緊急地震速報（予報）".into()
                }
            }),
        },
        is_warning,
        is_plum,
        forecast_max_int: Some(ForecastRange { from, to }),
        forecast_max_lg_int: None,
        condition: (arrival == b'1').then(|| "既に主要動到達と推測".into()),
        arrival_time: None,
        arrival_time_of_day: (arrival == b'0' && area.time != "//////")
            .then(|| area.time.to_owned()),
        plum_prediction_time_of_day: (arrival == b'9' && area.time != "//////")
            .then(|| area.time.to_owned()),
    }
}

fn realtime_intensity(eip: &[(String, String)]) -> Option<Intensity> {
    if eip.is_empty() {
        return None;
    }
    let stations = eip
        .iter()
        .map(|(c, raw)| {
            let k = measured_intensity(raw);
            Station {
                station: named(c, codes::station),
                int: k.map_or(IntensityValue::Unknown, IntensityValue::from_measured),
                k: k.map(|v| format!("{v:.1}")),
            }
        })
        .collect();
    Some(Intensity {
        stations: Some(stations),
        ..Intensity::default()
    })
}

fn named(code: &str, table: fn(&str) -> Option<&'static str>) -> CodeName {
    CodeName {
        code: code.to_owned(),
        name: table(code).map(str::to_owned),
    }
}

fn known(code: &str) -> Option<String> {
    (code != "/").then(|| code.to_owned())
}

fn warning_areas(
    current: &[String],
    added: &[String],
    first: bool,
    table: fn(&str) -> Option<&'static str>,
) -> Vec<WarningArea> {
    let additions: HashSet<_> = added.iter().collect();
    current
        .iter()
        .map(|c| WarningArea {
            area: named(c, table),
            kind: WarningKind {
                current: CodeName {
                    code: "31".into(),
                    name: Some("緊急地震速報（警報）".into()),
                },
                // First-warning CAI is 0000 by protocol, but all areas are new.
                last_kind: Some(if first || additions.contains(c) {
                    CodeName {
                        code: "00".into(),
                        name: Some("なし".into()),
                    }
                } else {
                    CodeName {
                        code: "31".into(),
                        name: Some("緊急地震速報（警報）".into()),
                    }
                }),
            },
        })
        .collect()
}

fn measured_intensity(raw: &str) -> Option<f64> {
    let &[whole, tenth @ b'0'..=b'9'] = raw.as_bytes() else {
        return None;
    };
    let tenth = f64::from(tenth - b'0') / 10.0;
    match whole {
        b'0'..=b'9' => Some(f64::from(whole - b'0') + tenth),
        b'-' => Some(-tenth),
        b'A'..=b'H' => Some(-f64::from(whole - b'A' + 1) - tenth),
        _ => None,
    }
}
