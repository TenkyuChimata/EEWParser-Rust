# Fixture provenance

Tests run offline. The manifests record SHA-256 hashes for the source files and identify the generated examples.

## Published examples

- [official/manifest.json](official/manifest.json) lists 70 JMA XML examples from the September 2026 sample archive, plus 9 XML and 15 JSON files from DMDATA. JMA examples can describe simulated earthquakes. The additional DMDATA sample `official_noto_cancellation.xml` appears in the [root manifest](manifest.json).
- [official_telegram/manifest.json](official_telegram/manifest.json) gives the physical PDF pages for all eight supported code types in [JMA No. 40202, February 2023](https://www.data.jma.go.jp/suishin/shiyou/pdf/no40202). The transcriptions normalize layout whitespace, omit the transport envelope and retain the appended Japanese text for code 38.

## Recorded messages

- [observed/manifest.json](observed/manifest.json) indexes all 43 DMDATA JSON records supplied for event `20261016123810`. [historical.rs](../historical.rs) checks the converted fields and replays reports 1–42 followed by cancellation 37. The separately supplied code 39 Telegram is stored once in [observed/cancellation.telegram](observed/cancellation.telegram).
- [production_20261106/manifest.json](production_20261106/manifest.json) tracks 22 XML messages for three events. The JSON strings from the supplied production log were decoded to UTF-8 without reserializing the XML. Each entry records the source line, byte counts, event ID and serial.
- The repository's [data.txt](../../data.txt) is a pre-existing Telegram example. Its original network source is unverified.

## Generated cases

The 29 XML files in `synthetic/20261016123810/` reconstruct fields available in the observed JSON. Prefecture grouping is synthetic. The observed manifest points to each representative with `syntheticXml`. For 14 updates, `samePayloadAs` reuses an equivalent payload. The historical test compares the entire body except for the XML-only `NextAdvisory` text. It checks serial and press, report and target times against the original JSON sequence.

[conversion.rs](../conversion.rs) checks generated Telegram projections in `expected/` and `production_20261106/expected_telegrams.json`. Inline mutations in the Rust tests are synthetic. The original user archives, production log and generation scripts are outside this checkout.

## XML verification

All 70 JMA examples match the [December 9, 2026 sample archive](https://xml.kishou.go.jp/jmaxml_20261209_Samples.zip) byte for byte and validate against the [corresponding JMA schemas](https://xml.kishou.go.jp/tec_material.html). All 29 synthetic files also validate.

Of the 131 XML fixtures, 119 pass XSD validation. The 12 exceptions comprise five public DMDATA samples (`cancel-first`, `noto-last`, `plum-warning-first`, `rti-first`, `rti-last`) and seven production messages. They place `NextAdvisory` before `Earthquake`, `Condition` before `ArrivalTime`, or both. Reordering just those elements in memory makes all 12 validate. The fixtures preserve their original order to exercise the parser's tolerance of these variations.
