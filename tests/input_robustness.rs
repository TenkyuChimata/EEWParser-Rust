use eew_parser::{
    EewError, MAX_INPUT_BYTES,
    input::{InputFormat, read_stream},
    parse_xml,
};
use std::io::{self, Cursor, Read};

struct Chunked<R> {
    reader: R,
    size: usize,
    interrupt: bool,
}
impl<R: Read> Read for Chunked<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let size = bytes.len().min(self.size);
        self.reader.read(&mut bytes[..size])
    }
}

#[test]
fn stream_framing_survives_interruption_and_split_unicode_prefixes() {
    let xml = "\u{feff}\u{3000} <?xml version='1.0'?><Report a='x'/>";
    let telegram = include_str!("fixtures/official_telegram/manual-38.telegram").trim_end();
    let mut telegram_stream = telegram.as_bytes().to_vec();
    telegram_stream.extend_from_slice(b"\xffnext frame");

    // The byte API accepts a complete UTF-8 buffer. Stream readers stop at '='.
    assert!(matches!(
        eew_parser::parse_auto(&telegram_stream),
        Err(EewError::InvalidUtf8(_))
    ));
    for size in [1, 3, 8192] {
        for (input, format, expected) in [
            (xml.as_bytes(), InputFormat::Xml, xml),
            (telegram_stream.as_slice(), InputFormat::Telegram, telegram),
        ] {
            let reader = Chunked {
                reader: input,
                size,
                interrupt: true,
            };
            let raw = read_stream(reader, InputFormat::Auto).unwrap();
            assert_eq!(raw.format, format);
            assert_eq!(raw.content, expected);
        }
    }
}

#[test]
fn stream_rejects_empty_malformed_or_overlong_messages() {
    assert!(matches!(
        read_stream("\u{feff}\u{3000}".as_bytes(), InputFormat::Auto),
        Err(EewError::EmptyInput)
    ));
    for bytes in [b"\xff=".as_slice(), b"\xef\xbb", b"<a b='\xff'/>"] {
        assert!(matches!(
            read_stream(bytes, InputFormat::Auto),
            Err(EewError::InvalidUtf8(_))
        ));
    }
    let input = io::repeat(b' ').take(MAX_INPUT_BYTES as u64 + 1);
    assert!(matches!(
        read_stream(input, InputFormat::Auto),
        Err(EewError::InputTooLarge { .. })
    ));
}

#[test]
fn stream_size_bound_counts_only_bytes_through_the_telegram_terminator() {
    let mut input = b"38 03 00 261107000000 C11 9999 ".to_vec();
    input.resize(MAX_INPUT_BYTES - 1, b'a');
    input.push(b'=');
    let expected_length = input.len();
    input.extend(std::iter::repeat_n(b'x', 6000));
    let reader = Chunked {
        reader: Cursor::new(input),
        size: 6000,
        interrupt: false,
    };
    let result = read_stream(reader, InputFormat::Auto).unwrap();
    assert_eq!(result.content.len(), expected_length);
    assert!(result.content.ends_with('='));
}

#[test]
fn mutated_and_truncated_bytes_never_panic_in_public_decoders() {
    // Deterministic adversarial smoke corpus, independent of semantic expected
    // values. Invalid input can return an error; it must not unwind or hang.
    let seeds: &[&[u8]] = &[
        include_bytes!("fixtures/official_telegram/manual-35.telegram"),
        include_bytes!("fixtures/official_telegram/manual-37.telegram"),
        include_bytes!("fixtures/official_telegram/manual-38.telegram"),
        include_bytes!("fixtures/official_telegram/manual-47.telegram"),
        include_bytes!("fixtures/official_telegram/manual-61.telegram"),
        include_bytes!("fixtures/official/100gal-first.xml"),
        include_bytes!("fixtures/official/cancel-first.xml"),
        include_bytes!("fixtures/official_noto_cancellation.xml"),
    ];
    let check = |bytes: &[u8]| {
        let result = std::panic::catch_unwind(|| {
            let _ = eew_parser::parse_auto(bytes);
            let _ = parse_xml(bytes);
            let _ = eew_parser::parse_telegram(bytes);
            let _ = eew_parser::parse_telegram_with_convention(
                bytes,
                eew_parser::NcnConvention::Legacy2013,
            );
            let _ = eew_parser::decode_telegram_legacy(bytes);
            let _ = eew_parser::encode_xml_as_telegram(bytes);
        });
        assert!(result.is_ok(), "public decoder panicked for {bytes:?}");
    };
    let mut random = 0x73a2_ef19_32b0_5dc1_u64;
    for seed in seeds {
        check(seed);
        // Exercise UTF-8 boundaries as well as truncated protocol tokens.
        for end in 0..seed.len() {
            check(&seed[..end]);
        }
        for _ in 0..256 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let position = random as usize % seed.len();
            let mut input = seed.to_vec();
            match random % 4 {
                0 => input[position] = (random >> 32) as u8,
                1 => {
                    input.remove(position);
                }
                2 => input
                    .splice(position..position, [b'<', b'/', 0xff])
                    .for_each(drop),
                _ => input
                    .splice(
                        position..position,
                        seed[position..].iter().copied().take(12),
                    )
                    .for_each(drop),
            }
            check(&input);
        }
    }
}

#[test]
fn xml_marker_limit_includes_comments_and_cdata() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let xml = base.replace("</Body>", "<Text><![CDATA[<]]></Text><!--padding--></Body>");
    let count = xml.matches(['<', '=']).count();
    let at_limit = xml.replace("padding", &"=".repeat(250_000 - count));
    assert_eq!(
        parse_xml(at_limit.as_bytes()).unwrap().body.text.as_deref(),
        Some("<")
    );
    let over = at_limit.replace("<![CDATA[<", "<![CDATA[<<");
    for result in [
        parse_xml(over.as_bytes()).map(|_| ()),
        eew_parser::parse_auto(over.as_bytes()).map(|_| ()),
        eew_parser::encode_xml_as_telegram(over.as_bytes()).map(|_| ()),
    ] {
        assert!(matches!(result, Err(EewError::InvalidXml(_))));
    }
}

#[test]
fn invalid_character_references_cannot_silently_change_the_message() {
    let base = include_str!("fixtures/official/noto-first.xml");
    for reference in ["&#xD800;", "&#x110000;"] {
        let xml = base.replace("</Body>", &format!("<Text>{reference}</Text></Body>"));
        assert!(matches!(
            parse_xml(xml.as_bytes()),
            Err(EewError::InvalidXml(_))
        ));
    }
}

#[test]
fn large_xml_text_remains_valid_within_the_allocation_budget() {
    let text = "x".repeat(1_000_000);
    let xml = include_str!("fixtures/official/noto-first.xml")
        .replace("</Body>", &format!("<Text>{text}</Text></Body>"));
    assert_eq!(parse_xml(xml.as_bytes()).unwrap().body.text, Some(text));
}

#[test]
fn xml_depth_counts_empty_elements_and_ignores_literal_markup() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let literal = "<n>".repeat(500);
    // Report and Body use the first two levels, the empty Leaf uses one.
    let xml = base.replace(
        "</Body>",
        &format!(
            "{}<Leaf a='>' b='/'/><!--{literal}--><![CDATA[{literal}]]><?p {literal}?>{}</Body>",
            "<n>".repeat(125),
            "</n>".repeat(125)
        ),
    );
    assert!(parse_xml(xml.as_bytes()).is_ok());
    let deeper = xml.replace("<Leaf a='>' b='/'/>", "<Leaf><n/></Leaf>");
    assert!(matches!(
        parse_xml(deeper.as_bytes()),
        Err(EewError::InvalidXml(_))
    ));
}

#[test]
fn xml_namespace_work_is_bounded_across_tags() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let declarations = 1024 - base.matches("xmlns").count();
    let extensions = "<X xmlns:p='urn:p' value=' xmlns:q= '/>".repeat(declarations);
    let xml = base.replace("</Body>", &format!("{extensions}</Body>"));
    assert!(parse_xml(xml.as_bytes()).is_ok());
    let oversized = xml.replace("</Body>", "<X xmlns='urn:x'/></Body>");
    assert!(matches!(
        parse_xml(oversized.as_bytes()),
        Err(EewError::InvalidXml(_))
    ));
}

#[test]
fn attribute_names_cannot_redefine_the_report_namespace() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let disguised = base.replace("<Report xmlns=", "<Report xmlns:p='urn:t' p:xmlns=");
    assert!(matches!(
        parse_xml(disguised.as_bytes()),
        Err(EewError::InvalidXml(_))
    ));
    let duplicate = base.replace("<Report ", "<Report xmlns='urn:other' ");
    assert!(matches!(
        parse_xml(duplicate.as_bytes()),
        Err(EewError::InvalidXml(_))
    ));
}

#[test]
fn xml_attribute_limit_ignores_quoted_equals() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let attrs = (1..256).map(|n| format!(" x{n}='a'")).collect::<String>();
    let at_limit = base.replace(
        "</Body>",
        &format!("<Text data='{}'{attrs}>text</Text></Body>", "=".repeat(300)),
    );
    assert_eq!(
        parse_xml(at_limit.as_bytes()).unwrap().body.text.as_deref(),
        Some("text")
    );
    let over = at_limit.replace("<Text data=", "<Text extra='a' data=");
    assert!(matches!(
        parse_xml(over.as_bytes()),
        Err(EewError::InvalidXml(_))
    ));
}
