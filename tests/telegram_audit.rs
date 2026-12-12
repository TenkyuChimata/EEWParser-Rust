//! Independent code-Telegram checks against JMA no40202, February 2023:
//! basic-2 (9999 versus '='), earthquake-4/24 (NCN/NCPN), earthquake-8
//! (independent EBI flags and PLUM time), earthquake-33/34 (EIP).
use eew_parser::{
    EewError, InfoType, NcnConvention, decode_telegram_legacy, parse_telegram,
    parse_telegram_with_convention,
};
use std::fmt::Write;

const FORECAST: &str = "37 03 00 261106235959 C11 261106235950 ND20261106235950 NCN001 JD////////////// JN/// 741 N328 E1307 010 55 5- RK44554 RT01/// RC00/// EBI 741 S5-04 000005 10 9999=";
const WARNING: &str = include_str!("fixtures/official_telegram/manual-47.telegram");
const REALTIME: &str = include_str!("fixtures/official_telegram/manual-61.telegram");

#[test]
fn code_and_message_terminators_are_separate_in_every_list_path() {
    for source in [
        FORECAST,
        WARNING,
        REALTIME,
        include_str!("fixtures/official_telegram/manual-48.telegram"),
    ] {
        let expected = parse_telegram(source.as_bytes()).unwrap();
        for suffix in ["9999\n=", "9999\n追加の解説文\n="] {
            let input = source.replace("9999=", suffix);
            let parsed = parse_telegram(input.as_bytes()).unwrap();
            assert_eq!(parsed.header, expected.header);
            assert_eq!(parsed.body.earthquake, expected.body.earthquake);
            assert_eq!(parsed.body.intensity, expected.body.intensity);
            assert_eq!(
                parsed.body.text.as_deref(),
                suffix.contains("追加").then_some("追加の解説文")
            );
            assert!(decode_telegram_legacy(input.as_bytes()).is_ok());
        }
    }
}

#[test]
fn plum_time_is_prediction_time_without_an_invented_calendar_date() {
    let input = FORECAST.replace("000005 10", "000005 19");
    let parsed = parse_telegram(input.as_bytes()).unwrap();
    let area = &parsed
        .body
        .intensity
        .as_ref()
        .unwrap()
        .regions
        .as_ref()
        .unwrap()[0];
    assert_eq!(area.is_plum, Some(true));
    assert!(area.arrival_time.is_none());
    assert!(area.arrival_time_of_day.is_none());
    assert_eq!(area.plum_prediction_time_of_day.as_deref(), Some("000005"));
    assert_eq!(
        parsed.source.unwrap().telegram.unwrap().ebi_times,
        ["000005"]
    );
}

#[test]
fn ebi_flags_preserve_independent_known_and_unknown_information() {
    for (flags, warning, plum) in [
        ("1/", Some(true), None),
        ("29", None, Some(true)),
        ("/0", None, Some(false)),
        ("/1", None, Some(false)),
        ("//", None, None),
    ] {
        let input = FORECAST.replace("000005 10", &format!("000005 {flags}"));
        let parsed = parse_telegram(input.as_bytes()).unwrap();
        let area = &parsed.body.intensity.unwrap().regions.unwrap()[0];
        assert_eq!(area.is_warning, warning, "{flags}");
        assert_eq!(area.is_plum, plum, "{flags}");
        assert_eq!(area.arrival_time_of_day.is_some(), flags.ends_with('0'));
        assert_eq!(
            area.plum_prediction_time_of_day.is_some(),
            flags.ends_with('9')
        );
    }
}

#[test]
fn invalid_numeric_lexemes_are_rejected_by_both_public_decoders() {
    for (from, to) in [
        ("37 03 00", "37 XX 00"),
        ("261106235959", "261106250000"),
        ("261106235950", "261132235950"),
        ("261106235950", "230229235950"),
        ("261106235959", "161231235960"),
        ("000005 10", "235960 10"),
        ("ND20261106235950", "ND2026110623595X"),
        ("NCN001", "NCN000"),
        ("NCN001", "NCN0a0"),
        ("741 N328", "ABC N328"),
        ("N328", "N+28"),
        ("E1307", "E+307"),
        ("010 55", "010 +5"),
        ("010 55", "701 55"),
        ("JN///", "JN!//"),
        ("37 03 00", "37 03 10"),
        ("55 5-", "55 //"),
        ("N328", "N///"),
        ("RT01///", "RT00///"),
        ("RT01///", "RT/19//"),
        ("EBI 741", "EBI ///"),
        ("S5-04", "S//04"),
        ("S5-04", "S045-"),
        ("55 5-", "55 00"),
        ("EBI 741", "EBI 7/1"),
        ("S5-04", "SXX04"),
        ("000005 10", "240005 10"),
        ("000005 10", "000005 1X"),
    ] {
        let input = FORECAST.replacen(from, to, 1);
        assert_ne!(input, FORECAST, "mutation {from}");
        assert!(
            parse_telegram(input.as_bytes()).is_err(),
            "semantic accepted {to}"
        );
        assert!(
            decode_telegram_legacy(input.as_bytes()).is_err(),
            "legacy accepted {to}"
        );
    }
}

#[test]
fn jst_years_have_a_fixed_century_and_a_valid_calendar_in_both_views() {
    for (day, expected) in [
        ("000229", "2000-02-29"),
        ("700101", "2070-01-01"),
        ("991231", "2099-12-31"),
    ] {
        let raw = FORECAST.replace("261106", day);
        let report = parse_telegram(raw.as_bytes()).unwrap();
        let legacy = decode_telegram_legacy(raw.as_bytes()).unwrap();
        assert_eq!(
            report.message_time().unwrap(),
            format!("{expected}T23:59:59+09:00")
        );
        assert_eq!(
            report.body.earthquake.unwrap().origin_time.unwrap(),
            format!("{expected}T23:59:50+09:00")
        );
        assert_eq!(legacy.WarnTime, format!("20{day}235959"));
        assert_eq!(legacy.EqTime, format!("20{day}235950"));
    }
}

#[test]
fn nested_ncn_and_outer_ncpn_are_validated_independently() {
    for bad in ["NCN000", "NCN0a0", "NCN0/1"] {
        let input = WARNING.replace("NCN001", bad);
        assert!(parse_telegram(input.as_bytes()).is_err(), "{bad}");
        assert!(decode_telegram_legacy(input.as_bytes()).is_err(), "{bad}");
    }
    let unset_warning = WARNING.replace("NCPN01", "NCPN//");
    assert!(parse_telegram(unset_warning.as_bytes()).is_err());
    let unset_nested = WARNING.replace("NCN001", "NCN0//");
    assert_eq!(
        parse_telegram(unset_nested.as_bytes()).unwrap().serial(),
        Some(1)
    );
    let expanded_nested = WARNING.replace("NCN001", "NCN0A0");
    assert!(parse_telegram(expanded_nested.as_bytes()).is_ok());
    assert!(
        parse_telegram_with_convention(expanded_nested.as_bytes(), NcnConvention::Legacy2013)
            .is_err()
    );
}

#[test]
fn nested_legacy_forecast_correction_is_not_a_warning_correction() {
    for status in ['6', '7', '8'] {
        let input = WARNING.replace("NCN001", &format!("NCN{status}01"));
        let parsed =
            parse_telegram_with_convention(input.as_bytes(), NcnConvention::Legacy2013).unwrap();
        assert_eq!(parsed.header.info_type, Some(InfoType::Publication));
        assert!(!parsed.is_final());
    }
}

#[test]
fn misplaced_empty_and_duplicate_observation_blocks_are_errors() {
    let base = FORECAST.replace("EBI 741 S5-04 000005 10 ", "");
    for input in [
        base.replace("9999=", "EBI 9999="),
        base.replace("9999=", "EIP 4310300 P56 9999="),
        FORECAST.replace("9999=", "741 S6+5+ 000010 10 9999="),
        base.replacen("37 ", "61 ", 1)
            .replace("9999=", "EBI 741 S5-04 000005 10 9999="),
        base.replacen("37 ", "61 ", 1).replace("9999=", "EIP 9999="),
        REALTIME.replace("9999=", "4310300 P57 9999="),
    ] {
        assert!(
            parse_telegram(input.as_bytes()).is_err(),
            "accepted {input}"
        );
    }
}

#[test]
fn historical_unsplit_intensity_has_no_invented_strong_weak_subdivision() {
    let sample = include_str!("fixtures/official_telegram/manual-37.telegram");
    let parsed = decode_telegram_legacy(sample.as_bytes()).unwrap();
    assert_eq!(parsed.Ebis.last().unwrap().Shindo1, "5");
}

#[test]
fn station_names_use_the_current_table_and_preserve_documented_retired_aliases() {
    // JMA jmaxml_20261104_Code.zip, earthquake workbook, sheet 25.
    let input = REALTIME.replace("4310300 P56", "3520601 P56 4420503 P56");
    let parsed = parse_telegram(input.as_bytes()).unwrap();
    let stations = parsed.body.intensity.unwrap().stations.unwrap();
    assert_eq!(stations[0].station.name.as_deref(), Some("防府市寿町"));
    assert_eq!(stations[1].station.code, "4420503");
    assert_eq!(stations[1].station.name.as_deref(), Some("佐伯蒲江"));
    assert_eq!(
        parsed.source.unwrap().code_table_version.as_deref(),
        Some("2026-11-04")
    );
}

#[test]
fn legacy_display_keeps_raw_serial_signed_coordinates_and_original_spacing() {
    let raw = FORECAST
        .replace("37 03", "37  03")
        .replace(" C11 ", " C11\n")
        .replace("N328 E1307", "S328 W1307")
        .replace("NCN001", "NCN9A1");
    let decoded = decode_telegram_legacy(raw.as_bytes()).unwrap();
    assert_eq!(decoded.ShinouLat, Some(-32.8));
    assert_eq!(decoded.ShinouLng, Some(-130.7));
    assert_eq!(decoded.WarnTime, "20261106235959");
    assert_eq!(decoded.serial_token(), Some("A1"));
    assert_eq!(decoded.serial(), Some(101));
    assert!(decoded.is_final());
    assert_eq!(decoded.Telegram, raw.replace('\n', " "));
    let cancel = decode_telegram_legacy(include_bytes!(
        "fixtures/official_telegram/manual-39.telegram"
    ))
    .unwrap();
    assert_eq!(cancel.Rk1, "不明、未設定時、キャンセル時");
    assert_eq!(cancel.Rt2, cancel.Rk1);
    assert_eq!(cancel.Rc2, cancel.Rk1);
    assert!(cancel.ShinouLat.is_none() && cancel.Magnitude.is_none());
}

#[test]
fn fixed_and_unset_values_follow_the_product_and_report_type() {
    let gal = include_str!("fixtures/official_telegram/manual-35.telegram");
    let cancel = include_str!("fixtures/official_telegram/manual-39.telegram");
    let plum = include_str!("fixtures/expected/official_plum_warning.telegram");
    for raw in [
        gal.replace("// 5-", "45 5-"),
        gal.replace("// 5-", "// 04"),
        cancel.replace("03 10", "03 00"),
        cancel.replace("RK/////", "RK44554"),
        REALTIME.replace("04 00", "04 10"),
        REALTIME.replace("P56", "P!5"),
        REALTIME.replace("P56", "PH1"),
        plum.replace("010 10", "010 20"),
        plum.replace("215811 19", "215811 10"),
        plum.replace("PRC00009", "PRC00000"),
    ] {
        assert!(parse_telegram(raw.as_bytes()).is_err(), "{raw}");
        assert!(decode_telegram_legacy(raw.as_bytes()).is_err(), "{raw}");
    }
    let station_note = REALTIME.replace("P56", "PZZ");
    let report = parse_telegram(station_note.as_bytes()).unwrap();
    assert_eq!(report.source.unwrap().telegram.unwrap().eip[0].1, "ZZ");
    assert_eq!(report.body.intensity.unwrap().stations.unwrap()[0].k, None);
    let outer_only = plum.replace("RT/19//", "RT/1///");
    let report = parse_telegram(outer_only.as_bytes()).unwrap();
    assert_eq!(
        report.body.earthquake.unwrap().condition.as_deref(),
        Some("仮定震源要素")
    );
}

#[test]
fn warning_changes_must_agree_with_the_current_lists_and_embedded_forecast() {
    let update = WARNING
        .replace("NCPN01", "NCPN02")
        .replace("PRC0000/", "PRC0119/")
        .replace("CPI 0000", "CPI 9240")
        .replace("CBI 000", "CBI 462");
    let report = parse_telegram(update.as_bytes()).unwrap();
    let areas = report.body.regions.unwrap();
    assert_eq!(areas[0].kind.last_kind.as_ref().unwrap().code, "00");
    assert_eq!(areas[1].kind.last_kind.as_ref().unwrap().code, "31");
    for bad in [
        update.replace("NCPN02", "NCPN01"),
        update.replace("CPI 9240", "CPI 0000"),
        update.replace("CBI 462", "CBI 999"),
        update.replace("PAI 9936", "PAI ////"),
        update.replace("PPI 9240", "PPI 9240 9240"),
        update.replace("469 N336", "469 N337"),
        update.replace("RT11///", "RT10///"),
        update.replace("EBI 462", "EBI 999"),
        update.replacen("150030 10", "150030 00", 1),
    ] {
        assert!(parse_telegram(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn deep_hypocenter_requires_plum_for_regional_forecasts() {
    let raw = include_str!("fixtures/official_telegram/manual-37.telegram");
    assert!(parse_telegram(raw.replace("010 75", "150 75").as_bytes()).is_ok());
    let deep = raw.replace("010 75", "160 75");
    assert!(parse_telegram(deep.as_bytes()).is_err());
    assert!(parse_telegram(deep.replace(" 10", " 19").as_bytes()).is_ok());
}

#[test]
fn code_token_budget_bounds_station_lists_but_not_the_appended_text() {
    let mut raw = REALTIME.split_once("EIP").unwrap().0.to_owned();
    raw.push_str("EIP");
    for i in 0..32_768 {
        write!(raw, " {i:07} P56").unwrap();
    }
    raw.push_str(" 9999=");
    assert!(
        matches!(parse_telegram(raw.as_bytes()), Err(EewError::InvalidTelegram(reason)) if reason.contains("tokens"))
    );
    let text = "x ".repeat(65_537);
    let message = format!("38 03 20 191120000001 C11 9999\n{text}=");
    assert_eq!(
        parse_telegram(message.as_bytes())
            .unwrap()
            .body
            .text
            .as_deref(),
        Some(text.trim())
    );
}
