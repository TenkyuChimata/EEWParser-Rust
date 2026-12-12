//! JMA EEW XML decoding shared by the public parser and Telegram encoder.
use crate::{EewError, model::*};
use roxmltree::{Document, Node, ParsingOptions};
use std::{borrow::Cow, collections::HashSet};

const JMX: &str = "http://xml.kishou.go.jp/jmaxml1/";
const IB: &str = "http://xml.kishou.go.jp/jmaxml1/informationBasis1/";
const SEIS: &str = "http://xml.kishou.go.jp/jmaxml1/body/seismology1/";
const EB: &str = "http://xml.kishou.go.jp/jmaxml1/elementBasis1/";

pub(crate) fn parse(raw: &str) -> Result<EewInformation, EewError> {
    let mut message = decode(raw)?;
    // Release the DOM before copying the input. Code conversion only needs
    // the decoded fields and can skip the copy entirely.
    message.source = Some(Source {
        format: SourceFormat::Xml,
        raw: raw.to_owned(),
        final_report: message.body.next_advisory.is_some(),
        sent_at: None,
        code_table_version: None,
        telegram: None,
    });
    Ok(message)
}

pub(crate) fn decode(raw: &str) -> Result<EewInformation, EewError> {
    let xml = crate::input::message_start(raw);
    crate::input::check_xml_limits(xml)?;
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 250_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|e| EewError::InvalidXml(e.to_string()))?;
    let root = doc.root_element();
    if !root.has_tag_name((JMX, "Report")) {
        return Err(EewError::UnsupportedXml(
            "expected JMA Report namespace".into(),
        ));
    }
    let control = required(root, JMX, "Control")?;
    let head = required(root, IB, "Head")?;
    let body_node = required(root, SEIS, "Body")?;
    let control_title = text(control, JMX, "Title")?;
    let product = Product::from_control_title(&control_title);
    if product == Product::Unknown {
        return Err(EewError::UnsupportedXml(format!(
            "unknown Control/Title {control_title:?}"
        )));
    }
    let info_kind = text(head, IB, "InfoKind")?;
    if info_kind != "緊急地震速報" {
        return Err(EewError::UnsupportedXml(format!(
            "unknown InfoKind {info_kind:?}"
        )));
    }
    let version = text(head, IB, "InfoKindVersion")?;
    if !matches!(version.as_ref(), "1.0_0" | "1.1_0" | "1.2_0") {
        return Err(EewError::UnsupportedXml(format!(
            "unsupported InfoKindVersion {version:?}"
        )));
    }
    let status = Status::from_text(&text(control, JMX, "Status")?);
    let info_type = InfoType::from_text(&text(head, IB, "InfoType")?);
    if let InfoType::Other(value) = &info_type {
        return Err(EewError::UnsupportedXml(format!(
            "unknown InfoType {value:?}: lifecycle cannot be determined"
        )));
    }
    // JMA XML common appendix 03 expressly excludes operational test cancellations.
    if product == Product::Test && info_type == InfoType::Cancellation {
        return Err(EewError::UnsupportedXml(
            "VXSE42 has no cancellation operation".into(),
        ));
    }
    let event_id = trimmed_text(required(head, IB, "EventID")?)?;
    if !(event_id.is_empty() && product == Product::Test)
        && (event_id.len() != 14 || !event_id.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid("Head/EventID must be 14 digits"));
    }
    let serial = trimmed_text(required(head, IB, "Serial")?)?;
    if !(serial.is_empty() && product == Product::Test)
        && (serial.starts_with('+') || !serial.parse::<u32>().is_ok_and(|v| v > 0))
    {
        return Err(invalid("Head/Serial must be a positive integer"));
    }
    let headline = required(head, IB, "Headline")?;
    let headline_text = checked_scalar_text(required(headline, IB, "Text")?)?;
    let body = decode_body(body_node, headline, product, &info_type)?;
    let header = Header {
        information_type: Some(control_title.into()),
        title: Some(text(head, IB, "Title")?.into()),
        status: Some(status),
        info_type: Some(info_type),
        editorial_office: Some(text(control, JMX, "EditorialOffice")?.into()),
        publishing_office: Some(word_list(&text(control, JMX, "PublishingOffice")?)?),
        press_date_time: Some(time(&text(control, JMX, "DateTime")?, "Control/DateTime")?),
        report_date_time: Some(time(
            &text(head, IB, "ReportDateTime")?,
            "Head/ReportDateTime",
        )?),
        target_date_time: Some(time(
            &text(head, IB, "TargetDateTime")?,
            "Head/TargetDateTime",
        )?),
        event_id: (!event_id.is_empty()).then(|| event_id.into_owned()),
        serial_no: (!serial.is_empty()).then(|| serial.into_owned()),
        info_kind: Some(info_kind.into()),
        info_kind_version: Some(version.into()),
        headline: (!headline_text.trim().is_empty()).then(|| headline_text.into_owned()),
        target_date_time_dubious: optional_text(head, IB, "TargetDTDubious")?,
        target_duration: optional_text(head, IB, "TargetDuration")?,
        valid_date_time: optional_time(head, IB, "ValidDateTime")?,
    };
    Ok(EewInformation {
        header,
        product,
        body,
        source: None,
    })
}

fn decode_body(
    node: Node<'_, '_>,
    headline: Node<'_, '_>,
    product: Product,
    info_type: &InfoType,
) -> Result<Body, EewError> {
    let canceled = *info_type == InfoType::Cancellation;
    if canceled || product == Product::Test {
        if node
            .children()
            .any(|n| n.tag_name().namespace() == Some(SEIS) && n.tag_name().name() != "Text")
            || children(headline, IB, "Information").next().is_some()
        {
            return Err(EewError::InvalidXml(
                "cancellation/test may only contain Body/Text and no Headline/Information".into(),
            ));
        }
        return Ok(Body {
            is_canceled: canceled,
            is_last_info: canceled,
            text: Some(preserved_text(node, SEIS, "Text")?),
            ..Body::default()
        });
    }
    let Some(eq) = child(node, SEIS, "Earthquake")? else {
        if *info_type == InfoType::Correction {
            return Err(EewError::UnsupportedXml(
                "text-only correction requires the original report".into(),
            ));
        }
        return Err(invalid("Body/Earthquake"));
    };
    let earthquake = earthquake(eq)?;
    let intensity = child(node, SEIS, "Intensity")?
        .map(|n| intensity(n, product))
        .transpose()?;
    let text = optional_text(node, SEIS, "Text")?;
    let regions = intensity
        .as_ref()
        .and_then(|i| i.regions.as_deref())
        .unwrap_or_default();
    let depth = earthquake
        .hypocenter
        .depth
        .as_ref()
        .and_then(|d| d.value.as_deref());
    let deep = depth.is_some_and(|d| !coordinate_within_bound(d, 150));
    if deep && intensity.as_ref().is_some_and(has_long_period) {
        return Err(invalid(
            "ForecastLgInt is not defined for hypocenters deeper than 150 km",
        ));
    }
    // II.21 §2 permits PLUM for deep earthquakes. Region count is not station count.
    if (deep || earthquake.condition.is_some()) && regions.iter().any(|r| r.is_plum == Some(false))
    {
        return Err(invalid(
            "conventional forecast region in a PLUM-only prediction",
        ));
    }
    // II.21 §§1-1, 1-4, 2-1-5 and 3. The 100-gal report gives a
    // detection time and a maximum only. Missing OriginTime elsewhere
    // would turn an incomplete forecast into a different product.
    if earthquake.origin_time.is_none()
        && (!product.is_forecast()
            || text.is_none()
            || depth != Some("10")
            || earthquake.hypocenter.land_or_sea.is_some()
            || earthquake
                .magnitude
                .as_ref()
                .is_some_and(|m| m.value.is_some())
            || !regions.is_empty()
            || intensity.as_ref().is_some_and(has_long_period)
            || !matches!(
                intensity.as_ref().and_then(|i| i.forecast_max_int.as_ref()),
                Some(ForecastRange {
                    from: IntensityValue::FiveLower,
                    to: IntensityValue::Over
                })
            ))
    {
        return Err(invalid(
            "missing OriginTime outside a 100-gal maximum-intensity-only forecast",
        ));
    }
    let next_advisory = child(node, SEIS, "NextAdvisory")?
        .map(|node| nonempty_text(node).map(Cow::into_owned))
        .transpose()?;
    if next_advisory
        .as_deref()
        .is_some_and(|s| s != "この情報をもって、緊急地震速報：最終報とします。")
    {
        return Err(EewError::UnsupportedXml(
            "unrecognized EEW NextAdvisory".into(),
        ));
    }
    let mut body = Body {
        is_last_info: product != Product::Warning && next_advisory.is_some(),
        text,
        comments: child(node, SEIS, "Comments")?.map(comments).transpose()?,
        next_advisory,
        ..Body::default()
    };
    warning_areas(headline, product, regions, &mut body)?;
    if product == Product::Warning {
        body.is_warning = Some(true);
    } else if product != Product::RealTimeIntensity {
        // A known warning wins. Unknown kinds cannot establish an all-clear.
        let warnings = [&body.zones, &body.prefectures, &body.regions]
            .into_iter()
            .flatten()
            .flatten()
            .map(|a| (a.kind.current.code == "31").then_some(true))
            .chain(regions.iter().map(|r| r.is_warning));
        body.is_warning = Some(false);
        for warning in warnings {
            if warning == Some(true) {
                body.is_warning = Some(true);
                break;
            }
            if warning.is_none() {
                body.is_warning = None;
            }
        }
    }
    body.earthquake = Some(earthquake);
    body.intensity = intensity;
    Ok(body)
}

fn earthquake(node: Node<'_, '_>) -> Result<Earthquake, EewError> {
    let hyp = required(node, SEIS, "Hypocenter")?;
    let area = required(hyp, SEIS, "Area")?;
    let (coordinate, depth) = coordinate(required(area, EB, "Coordinate")?)?;
    let magnitude = magnitude(required(node, EB, "Magnitude")?)?;
    let accuracy = accuracy(required(hyp, SEIS, "Accuracy")?)?;
    let origin_time = optional_time(node, SEIS, "OriginTime")?;
    let condition = child(node, SEIS, "Condition")?
        .map(nonempty_text)
        .transpose()?;
    let land_or_sea = child(area, SEIS, "LandOrSea")?
        .map(nonempty_text)
        .transpose()?;
    if !matches!(land_or_sea.as_deref(), None | Some("内陸" | "海域")) {
        return Err(invalid("Hypocenter/Area/LandOrSea must be 内陸 or 海域"));
    }
    if let Some(condition) = condition.as_deref() {
        if condition != "仮定震源要素" {
            return Err(invalid("Earthquake/Condition must be 仮定震源要素"));
        }
        // II.21 §§1-4/1-5. NumberOfMagnitudeCalculation = 0 is
        // unknown and occurs in real PLUM messages. It is not a count of zero.
        let rank = |s: &Option<String>| s.as_deref().and_then(|v| v.parse::<u32>().ok());
        if origin_time.is_none()
            || land_or_sea.is_some()
            || depth.value.as_deref() != Some("10")
            || magnitude.value_f64() != Some(1.0)
            || rank(&accuracy.epicenters[0]) != Some(1)
            || !matches!(rank(&accuracy.epicenters[1]), Some(1 | 9))
            || rank(&accuracy.depth) != Some(1)
            || rank(&accuracy.magnitude_calculation) != Some(8)
            || !matches!(rank(&accuracy.number_of_magnitude_calculation), Some(0 | 1))
        {
            return Err(invalid("inconsistent assumed hypocenter"));
        }
    }
    let code = required(area, SEIS, "Code")?;
    let reduce_code = required(area, SEIS, "ReduceCode")?;
    code_system(code, "type", "震央地名")?;
    code_system(reduce_code, "type", "短縮用震央地名")?;
    Ok(Earthquake {
        origin_time,
        arrival_time: Some(time(
            &text(node, SEIS, "ArrivalTime")?,
            "Earthquake/ArrivalTime",
        )?),
        condition: condition.map(Cow::into_owned),
        hypocenter: Hypocenter {
            area: CodeName {
                code: numeric_code(code)?,
                name: Some(preserved_text(area, SEIS, "Name")?),
            },
            coordinate,
            depth: Some(depth),
            reduce: Some(CodeName {
                code: numeric_code(reduce_code)?,
                name: Some(preserved_text(area, SEIS, "ReduceName")?),
            }),
            land_or_sea: land_or_sea.map(Cow::into_owned),
            accuracy: Some(accuracy),
        },
        magnitude: Some(magnitude),
    })
}

fn magnitude(node: Node<'_, '_>) -> Result<Quantity, EewError> {
    let raw = nonempty_text(node)?;
    let condition = attribute(node, "condition");
    let value = if raw == "NaN" {
        if condition != Some("不明") {
            return Err(invalid("unknown Magnitude/@condition must be 不明"));
        }
        None
    } else {
        number(&raw, "Magnitude")?;
        if condition.is_some() {
            return Err(invalid("numeric Magnitude cannot have a condition"));
        }
        Some(raw.into_owned())
    };
    Ok(Quantity {
        kind: "マグニチュード".into(),
        unit: attribute(node, "type")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("Earthquake/Magnitude/@type"))?
            .into(),
        bound: None,
        condition: condition.map(|s| attribute(node, "description").unwrap_or(s).into()),
        value,
    })
}

fn accuracy(a: Node<'_, '_>) -> Result<Accuracy, EewError> {
    let quantity = |name| {
        let node = required(a, SEIS, name)?;
        if checked_scalar_text(node)?.trim() != "NaN" {
            return Err(invalid(format!("Accuracy/{name} must contain NaN")));
        }
        Ok(node)
    };
    let rank = |node: Node<'_, '_>, attr| -> Result<Option<String>, EewError> {
        let value = attribute(node, attr)
            .ok_or_else(|| invalid(format!("Accuracy/{}/@{attr}", node.tag_name().name())))?
            .trim();
        integer(value, attr)?;
        Ok(Some(value.to_owned()))
    };
    let epicenter = quantity("Epicenter")?;
    Ok(Accuracy {
        epicenters: [rank(epicenter, "rank")?, rank(epicenter, "rank2")?],
        depth: rank(quantity("Depth")?, "rank")?,
        magnitude_calculation: rank(quantity("MagnitudeCalculation")?, "rank")?,
        number_of_magnitude_calculation: Some(integer_text(required(
            a,
            SEIS,
            "NumberOfMagnitudeCalculation",
        )?)?),
    })
}

fn coordinate(node: Node<'_, '_>) -> Result<(Coordinate, Quantity), EewError> {
    let content = checked_scalar_text(node)?;
    let raw = content.trim();
    let mut result = Coordinate {
        geodetic_system: attribute(node, "datum").map(str::to_owned),
        condition: attribute(node, "condition").map(str::to_owned),
        ..Coordinate::default()
    };
    if raw.is_empty() || raw == "/" {
        result.condition = Some("不明".into());
        return Ok((result, Quantity::depth(None)));
    }
    let raw = raw
        .strip_suffix('/')
        .ok_or_else(|| invalid("Coordinate requires ISO6709 terminal /"))?;
    let mut signs = raw.match_indices(['+', '-']);
    let (Some((0, _)), Some((second, _))) = (signs.next(), signs.next()) else {
        return Err(invalid("Coordinate requires signed latitude and longitude"));
    };
    let third = signs.next().map(|(offset, _)| offset);
    let lat_raw = &raw[..second];
    let lon_raw = &raw[second..third.unwrap_or(raw.len())];
    coordinate_number(lat_raw, "latitude")?;
    coordinate_number(lon_raw, "longitude")?;
    if !coordinate_within_bound(lat_raw, 90) || !coordinate_within_bound(lon_raw, 180) {
        return Err(invalid("Coordinate latitude/longitude out of range"));
    }
    result.latitude = Some(CoordinateAxis::new(lat_raw, true));
    result.longitude = Some(CoordinateAxis::new(lon_raw, false));
    let depth = if let Some(third) = third {
        let height_raw = &raw[third..];
        coordinate_number(height_raw, "height")?;
        let bound = if height_raw.starts_with('+') {
            0
        } else {
            700_000
        };
        if !coordinate_within_bound(height_raw, bound) {
            return Err(invalid(
                "hypocenter height must be -700000..0 metres; 700 km is the lower-bound special value",
            ));
        }
        result.height = Some(Quantity {
            kind: "高さ".into(),
            unit: "m".into(),
            bound: None,
            value: Some(height_raw.trim_prefix('+').to_owned()),
            condition: None,
        });
        Some(depth_kilometres(height_raw))
    } else {
        None
    };
    Ok((result, Quantity::depth(depth)))
}
fn intensity(node: Node<'_, '_>, product: Product) -> Result<Intensity, EewError> {
    if product == Product::RealTimeIntensity {
        if child(node, SEIS, "Forecast")?.is_some() {
            return Err(invalid("VXSE47 cannot contain Forecast"));
        }
        return observation(required(node, SEIS, "Observation")?);
    }
    if child(node, SEIS, "Observation")?.is_some() {
        return Err(invalid("Observation requires VXSE47"));
    }
    let f = required(node, SEIS, "Forecast")?;
    validate_code_definitions(f, false)?;
    let forecast_max_int = Some(int_range(required(f, SEIS, "ForecastInt")?)?);
    let forecast_max_lg_int = child(f, SEIS, "ForecastLgInt")?.map(lg_range).transpose()?;
    let appendix = child(f, SEIS, "Appendix")?
        .map(|a| {
            let max_lg_int_change = child(a, SEIS, "MaxLgIntChange")?
                .map(integer_text)
                .transpose()?;
            if forecast_max_lg_int.is_some() != max_lg_int_change.is_some() {
                return Err(invalid(
                    "Appendix/MaxLgIntChange must accompany ForecastLgInt",
                ));
            }
            Ok(Appendix {
                max_int_change: Some(integer_text(required(a, SEIS, "MaxIntChange")?)?),
                max_lg_int_change,
                max_int_change_reason: Some(integer_text(required(
                    a,
                    SEIS,
                    "MaxIntChangeReason",
                )?)?),
            })
        })
        .transpose()?;
    let mut regions = Vec::new();
    for pref in children(f, SEIS, "Pref") {
        for a in required_children(pref, SEIS, "Area")? {
            let kind = code_name(
                required(required(a, SEIS, "Category")?, SEIS, "Kind")?,
                SEIS,
            )?;
            let (is_warning, is_plum) = kind_flags(&kind.code);
            let area = code_name(a, SEIS)?;
            let condition = child(a, SEIS, "Condition")?
                .map(nonempty_text)
                .transpose()?
                .map(Cow::into_owned);
            let arrival_time = optional_time(a, SEIS, "ArrivalTime")?;
            match kind.code.as_str() {
                "01" | "11"
                    if arrival_time.is_some()
                        || condition.as_deref() != Some("既に主要動到達と推測") =>
                {
                    return Err(invalid(
                        "arrived area requires Condition and no ArrivalTime",
                    ));
                }
                "00" | "10" | "09" | "19" if arrival_time.is_none() || condition.is_some() => {
                    return Err(invalid(
                        "unarrived/PLUM area requires ArrivalTime and no Condition",
                    ));
                }
                _ => {}
            }
            regions.push(ForecastRegion {
                area,
                kind,
                is_warning,
                is_plum,
                forecast_max_int: Some(int_range(required(a, SEIS, "ForecastInt")?)?),
                forecast_max_lg_int: child(a, SEIS, "ForecastLgInt")?.map(lg_range).transpose()?,
                arrival_time_of_day: None,
                plum_prediction_time_of_day: None,
                condition,
                arrival_time,
            });
        }
    }
    unique_codes(regions.iter().map(|r| &r.area), "Forecast")?;
    let result = Intensity {
        forecast_max_int,
        forecast_max_lg_int,
        appendix,
        regions: Some(regions),
        stations: None,
    };
    if product == Product::Forecast && has_long_period(&result) {
        return Err(invalid("ForecastLgInt is only defined for VXSE43/VXSE45"));
    }
    Ok(result)
}

fn observation(o: Node<'_, '_>) -> Result<Intensity, EewError> {
    validate_code_definitions(o, true)?;
    let mut stations = Vec::new();
    for p in required_children(o, SEIS, "Pref")? {
        for a in required_children(p, SEIS, "Area")? {
            for c in required_children(a, SEIS, "City")? {
                for s in required_children(c, SEIS, "IntensityStation")? {
                    // JMA's 2017 real-time-intensity supplement and the
                    // current XSD permit K to be absent. Int remains independent.
                    let int = IntensityValue::from_text(&text(s, SEIS, "Int")?);
                    if int == IntensityValue::Over {
                        return Err(invalid("station intensity cannot be over"));
                    }
                    let k = child(s, SEIS, "K")?
                        .map(|n| {
                            let value = nonempty_text(n)?;
                            let measured = number(&value, "IntensityStation/K")?;
                            if int.rank().is_some()
                                && int != IntensityValue::from_measured(measured)
                            {
                                return Err(invalid("IntensityStation/K contradicts Int"));
                            }
                            Ok::<_, EewError>(value.into_owned())
                        })
                        .transpose()?;
                    let code = text(s, SEIS, "Code")?;
                    if !code
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
                    {
                        return Err(invalid("invalid IntensityStation code"));
                    }
                    let station = CodeName {
                        code: code.into_owned(),
                        name: Some(preserved_text(s, SEIS, "Name")?),
                    };
                    stations.push(Station { station, int, k });
                }
            }
        }
    }
    unique_codes(stations.iter().map(|s| &s.station), "Observation")?;
    Ok(Intensity {
        stations: Some(stations),
        ..Intensity::default()
    })
}
// The code-system declaration determines the meaning of a Code. Check
// explicit declarations for paths whose values we actually interpret. Missing
// declarations and additional extension paths are not synthesized or renamed.
fn validate_code_definitions(node: Node<'_, '_>, observation: bool) -> Result<(), EewError> {
    let Some(definitions) = child(node, SEIS, "CodeDefine")? else {
        return Ok(());
    };
    let expected: &[(&str, &str)] = if observation {
        &[
            ("Pref/Code", "地震情報／都道府県等"),
            ("Pref/Area/Code", "地震情報／細分区域"),
            ("Pref/Area/City/Code", "気象・地震・火山情報／市町村等"),
            (
                "Pref/Area/City/IntensityStation/Code",
                "リアルタイム震度観測点",
            ),
        ]
    } else {
        &[
            ("Pref/Code", "緊急地震速報／府県予報区"),
            ("Pref/Area/Code", "地震情報／細分区域"),
            ("Pref/Area/Category/Kind/Code", "緊急地震速報"),
        ]
    };
    for definition in children(definitions, SEIS, "Type") {
        let path = attribute(definition, "xpath")
            .ok_or_else(|| invalid("CodeDefine/Type/@xpath"))?
            .trim();
        if let Some((_, table)) = expected.iter().find(|(known, _)| *known == path)
            && nonempty_text(definition)? != *table
        {
            return Err(EewError::UnsupportedXml(format!(
                "CodeDefine {path:?} requires {table:?}"
            )));
        }
    }
    Ok(())
}
fn has_long_period(intensity: &Intensity) -> bool {
    intensity.forecast_max_lg_int.is_some()
        || intensity
            .regions
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| r.forecast_max_lg_int.is_some()))
}
fn int_range(n: Node<'_, '_>) -> Result<ForecastRange<IntensityValue>, EewError> {
    let from = IntensityValue::from_text(&text(n, SEIS, "From")?);
    let to = IntensityValue::from_text(&text(n, SEIS, "To")?);
    if from == IntensityValue::Over {
        return Err(invalid("ForecastInt/From cannot be over"));
    }
    if matches!((from.rank(), to.rank()), (Some(a), Some(b)) if a > b) {
        return Err(invalid("forecast lower bound exceeds upper bound"));
    }
    Ok(ForecastRange { from, to })
}
fn lg_range(n: Node<'_, '_>) -> Result<ForecastRange<LgIntensityValue>, EewError> {
    let from = LgIntensityValue::from_text(&text(n, SEIS, "From")?);
    let to = LgIntensityValue::from_text(&text(n, SEIS, "To")?);
    if from == LgIntensityValue::Over {
        return Err(invalid("ForecastLgInt/From cannot be over"));
    }
    if matches!((from.rank(), to.rank()), (Some(a), Some(b)) if a > b) {
        return Err(invalid("forecast lower bound exceeds upper bound"));
    }
    Ok(ForecastRange { from, to })
}
fn kind_flags(code: &str) -> (Option<bool>, Option<bool>) {
    match code {
        "00" | "01" => (Some(false), Some(false)),
        "09" => (Some(false), Some(true)),
        "10" | "11" => (Some(true), Some(false)),
        "19" => (Some(true), Some(true)),
        _ => (None, None),
    }
}
fn warning_areas(
    h: Node<'_, '_>,
    product: Product,
    regions: &[ForecastRegion],
    body: &mut Body,
) -> Result<(), EewError> {
    // One Item can contain many Areas but the public model owns a copy of
    // Kind and LastKind for each. Bound the sum before allocating each copy.
    let mut kind_budget = crate::MAX_INPUT_BYTES;
    for info in children(h, IB, "Information") {
        let (target, table) = match attribute(info, "type") {
            Some("緊急地震速報（地方予報区）") => {
                (&mut body.zones, "緊急地震速報／地方予報区")
            }
            Some("緊急地震速報（府県予報区）") => {
                (&mut body.prefectures, "緊急地震速報／府県予報区")
            }
            Some("緊急地震速報（細分区域）") => {
                (&mut body.regions, "地震情報／細分区域")
            }
            _ => continue,
        };
        if !matches!(product, Product::Warning | Product::GroundMotionForecast) {
            return Err(invalid(
                "warning Headline/Information requires VXSE43 or VXSE45",
            ));
        }
        if target.is_some() {
            return Err(invalid("duplicate Headline/Information type"));
        }
        for item in required_children(info, IB, "Item")? {
            let kind = code_name(required(item, IB, "Kind")?, IB)?;
            if kind.code == "00" {
                return Err(invalid("Headline code 00 is only valid in LastKind"));
            }
            let last_kind = code_name(required(item, IB, "LastKind")?, IB)?;
            let areas = required(item, IB, "Areas")?;
            code_system(areas, "codeType", table)?;
            let kind_bytes = [&kind, &last_kind]
                .iter()
                .map(|k| k.code.len() + k.name.as_ref().map_or(0, String::len))
                .sum();
            for a in required_children(areas, IB, "Area")? {
                kind_budget = kind_budget.checked_sub(kind_bytes).ok_or_else(|| {
                    EewError::InvalidXml(
                        "expanded Headline kind text exceeds the input size limit".into(),
                    )
                })?;
                let area = code_name(a, IB)?;
                let target = target.get_or_insert_with(Vec::new);
                target.push(WarningArea {
                    area,
                    kind: WarningKind {
                        current: kind.clone(),
                        last_kind: Some(last_kind.clone()),
                    },
                });
            }
        }
    }
    // JMA I §11-2(2) specifies all three geographic levels together.
    match (&body.zones, &body.prefectures, &body.regions) {
        (None, None, None) => Ok(()),
        (Some(zones), Some(prefs), Some(areas)) => {
            for list in [zones, prefs] {
                unique_codes(list.iter().map(|a| &a.area), "Headline")?;
            }
            let warned = unique_codes(areas.iter().map(|a| &a.area), "Headline")?;
            // A headline can cover more areas than the current forecast.
            if areas.iter().all(|a| a.kind.current.code == "31")
                && regions.iter().any(|r| {
                    r.is_warning
                        .is_some_and(|flag| flag != warned.contains(r.area.code.as_str()))
                })
            {
                return Err(invalid(
                    "forecast warning category contradicts Headline regions",
                ));
            }
            Ok(())
        }
        _ => Err(invalid("incomplete warning Headline/Information")),
    }
}
fn comments(n: Node<'_, '_>) -> Result<Comments, EewError> {
    let warning = child(n, SEIS, "WarningComment")?
        .map(|w| {
            code_system(w, "codeType", "固定付加文")?;
            Ok::<_, EewError>(WarningComment {
                text: preserved_text(w, SEIS, "Text")?,
                codes: word_list(&text(w, SEIS, "Code")?)?,
            })
        })
        .transpose()?;
    Ok(Comments {
        free: optional_text(n, SEIS, "FreeFormComment")?,
        warning,
    })
}
fn code_system(n: Node<'_, '_>, attr: &str, expected: &str) -> Result<(), EewError> {
    if let Some(actual) = attribute(n, attr)
        && actual != expected
    {
        return Err(EewError::UnsupportedXml(format!(
            "{}/@{attr} must identify {expected}",
            n.tag_name().name()
        )));
    }
    Ok(())
}
fn unique_codes<'a>(
    codes: impl ExactSizeIterator<Item = &'a CodeName>,
    field: &str,
) -> Result<HashSet<&'a str>, EewError> {
    let mut seen = HashSet::with_capacity(codes.len());
    for value in codes {
        if !seen.insert(value.code.as_str()) {
            return Err(invalid(format!("{field} contains duplicate codes")));
        }
    }
    Ok(seen)
}
fn numeric_code(node: Node<'_, '_>) -> Result<String, EewError> {
    let value = nonempty_text(node)?;
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(format!(
            "{} requires ASCII digits",
            node.tag_name().name()
        )));
    }
    Ok(value.into_owned())
}
fn code_name(n: Node<'_, '_>, ns: &str) -> Result<CodeName, EewError> {
    Ok(CodeName {
        code: numeric_code(required(n, ns, "Code")?)?,
        name: Some(preserved_text(n, ns, "Name")?),
    })
}
fn time(raw: &str, field: &str) -> Result<String, EewError> {
    let raw = raw.trim();
    if raw.as_bytes().get(10) != Some(&b'T')
        || raw.ends_with('z')
        || crate::timestamp::parse(raw).is_none()
    {
        return Err(invalid(format!(
            "{field} requires an XML dateTime with offset (max {} bytes)",
            crate::timestamp::MAX_BYTES
        )));
    }
    Ok(raw.to_owned())
}
fn optional_time(n: Node<'_, '_>, ns: &str, name: &str) -> Result<Option<String>, EewError> {
    child(n, ns, name)?
        .map(|node| time(&checked_scalar_text(node)?, name))
        .transpose()
}
// Check decimal bounds before f64 rounding can hide out-of-range trailing digits.
fn coordinate_within_bound(raw: &str, bound: u32) -> bool {
    let unsigned = raw.trim_start_matches(['+', '-']);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    whole
        .parse::<u32>()
        .is_ok_and(|n| n < bound || (n == bound && fraction.bytes().all(|b| b == b'0')))
}
fn depth_kilometres(height: &str) -> String {
    let unsigned = height.trim_start_matches(['+', '-']);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let padded = format!("{whole:0>4}");
    let (integer, remainder) = padded.split_at(padded.len() - 3);
    let integer = integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = format!("{remainder}{fraction}");
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        integer.to_owned()
    } else {
        format!("{integer}.{fraction}")
    }
}
fn coordinate_number(raw: &str, field: &str) -> Result<(), EewError> {
    let unsigned = raw
        .strip_prefix(['+', '-'])
        .ok_or_else(|| invalid(format!("{field} requires a sign")))?;
    if unsigned
        .splitn(2, '.')
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid(format!(
            "{field} requires ISO6709 decimal notation"
        )));
    }
    Ok(())
}
fn integer(raw: &str, field: &str) -> Result<(), EewError> {
    if !raw.parse::<i32>().is_ok_and(|value| value >= 0) {
        return Err(invalid(format!(
            "{field} requires a nonnegative XML xs:int"
        )));
    }
    Ok(())
}
fn integer_text(node: Node<'_, '_>) -> Result<String, EewError> {
    let value = nonempty_text(node)?;
    integer(&value, node.tag_name().name())?;
    Ok(value.into())
}
fn number(raw: &str, field: &str) -> Result<f64, EewError> {
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| invalid(format!("{field} requires a finite number")))
}
// Attributes that drive JMA semantics are unqualified. roxmltree 0.21's
// string lookup matches local names in every namespace; never let a foreign
// attribute shadow a protocol attribute (or supply a missing one).
fn attribute<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace().is_none() && a.name() == name)
        .map(|a| a.value())
}
fn child<'a, 'i>(n: Node<'a, 'i>, ns: &str, name: &str) -> Result<Option<Node<'a, 'i>>, EewError> {
    let mut nodes = children(n, ns, name);
    let first = nodes.next();
    if nodes.next().is_some() {
        return Err(EewError::InvalidXml(format!("duplicate {name} element")));
    }
    Ok(first)
}
fn children<'a, 'i>(n: Node<'a, 'i>, ns: &str, name: &str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |n| n.has_tag_name((ns, name)))
}
fn required<'a, 'i>(n: Node<'a, 'i>, ns: &str, name: &str) -> Result<Node<'a, 'i>, EewError> {
    child(n, ns, name)?.ok_or_else(|| invalid(name))
}
fn required_children<'a, 'i>(
    n: Node<'a, 'i>,
    ns: &str,
    name: &str,
) -> Result<impl Iterator<Item = Node<'a, 'i>>, EewError> {
    let mut matching = children(n, ns, name).peekable();
    matching.peek().ok_or_else(|| invalid(name))?;
    Ok(matching)
}
fn optional_text(n: Node<'_, '_>, ns: &str, name: &str) -> Result<Option<String>, EewError> {
    child(n, ns, name)?
        .map(|n| checked_scalar_text(n).map(Cow::into_owned))
        .transpose()
        .map(|s| s.filter(|s| !s.trim().is_empty()))
}
fn preserved_text(n: Node<'_, '_>, ns: &str, name: &str) -> Result<String, EewError> {
    optional_text(n, ns, name)?.ok_or_else(|| invalid(name))
}
fn text<'a>(n: Node<'a, '_>, ns: &str, name: &str) -> Result<Cow<'a, str>, EewError> {
    nonempty_text(required(n, ns, name)?)
}
fn nonempty_text<'a>(node: Node<'a, '_>) -> Result<Cow<'a, str>, EewError> {
    let value = trimmed_text(node)?;
    if value.is_empty() {
        return Err(invalid(node.tag_name().name()));
    }
    Ok(value)
}
fn trimmed_text<'a>(node: Node<'a, '_>) -> Result<Cow<'a, str>, EewError> {
    Ok(match checked_scalar_text(node)? {
        Cow::Borrowed(s) => Cow::Borrowed(s.trim()),
        Cow::Owned(s) if s.trim().len() == s.len() => Cow::Owned(s),
        Cow::Owned(s) => Cow::Owned(s.trim().to_owned()),
    })
}
/// XML comments and CDATA boundaries do not split a simple-content value.
/// The usual single text node is borrowed directly from the existing DOM.
fn checked_scalar_text<'a>(node: Node<'a, '_>) -> Result<Cow<'a, str>, EewError> {
    let mut value = Cow::Borrowed("");
    for child in node.children() {
        if child.is_element() {
            return Err(invalid(format!(
                "{} must contain simple text",
                node.tag_name().name()
            )));
        }
        if child.is_text() {
            value += child.text().unwrap_or_default();
        }
    }
    Ok(value)
}
// Each token becomes a separately allocated String in our public model.
fn word_list(text: &str) -> Result<Vec<String>, EewError> {
    const MAX_WORDS: usize = 4_096;
    let mut words = Vec::new();
    for word in text.split_whitespace() {
        if words.len() == MAX_WORDS {
            return Err(EewError::InvalidXml("XML list exceeds 4096 items".into()));
        }
        words.push(word.to_owned());
    }
    Ok(words)
}
fn invalid(field: impl Into<String>) -> EewError {
    EewError::MissingXmlField(field.into())
}
