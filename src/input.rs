use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::str::FromStr;

use crate::MAX_INPUT_BYTES;
use crate::error::AppError;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InputFormat {
    #[default]
    Auto,
    Telegram,
    Xml,
}

impl InputFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Telegram => "telegram",
            Self::Xml => "xml",
        }
    }
}

impl FromStr for InputFormat {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "telegram" => Ok(Self::Telegram),
            "xml" => Ok(Self::Xml),
            _ => Err(AppError::InvalidArguments(format!(
                "unknown input format {value:?}; expected auto, telegram, or xml"
            ))),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct RawInput {
    pub content: String,
    pub format: InputFormat,
}

pub fn read_file(path: impl AsRef<Path>, requested: InputFormat) -> Result<RawInput, AppError> {
    let file = fs::File::open(path)?;
    read_stream(file, requested)
}

pub fn read_stdin(requested: InputFormat) -> Result<RawInput, AppError> {
    read_stream(io::stdin().lock(), requested)
}

/// Reads XML through EOF. Telegram streams finish at their first `=`.
/// Up to one read-buffer of bytes after `=` can be consumed from `reader` and
/// discarded; this function reads a single message, not a reusable framed stream.
pub fn read_stream<R: Read>(mut reader: R, requested: InputFormat) -> Result<RawInput, AppError> {
    let mut chunk = [0_u8; 8192];
    let mut bytes = Vec::with_capacity(chunk.len());
    let mut xml = false;
    loop {
        let count = match reader.read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        let remaining = MAX_INPUT_BYTES - bytes.len();
        let start = bytes.len();
        bytes.extend_from_slice(&chunk[..count.min(remaining)]);

        // Only the first '=' needs a format decision. The prefix up through
        // that ASCII byte cannot end halfway through a valid UTF-8 character.
        if !xml && let Some(end) = bytes[start..].iter().position(|&b| b == b'=') {
            let prefix = std::str::from_utf8(&bytes[..=start + end])?;
            if detect(prefix) == Some(InputFormat::Telegram) {
                bytes.truncate(start + end + 1);
                break;
            }
            ensure_format(InputFormat::Xml, requested)?;
            xml = true;
        }
        if count > remaining {
            return Err(AppError::InputTooLarge {
                limit: MAX_INPUT_BYTES,
            });
        }
    }
    classify(
        String::from_utf8(bytes).map_err(|e| e.utf8_error())?,
        requested,
    )
}

pub fn classify(content: String, requested: InputFormat) -> Result<RawInput, AppError> {
    if content.len() > MAX_INPUT_BYTES {
        return Err(AppError::InputTooLarge {
            limit: MAX_INPUT_BYTES,
        });
    }
    let format = detect(&content).ok_or(AppError::EmptyInput)?;
    ensure_format(format, requested)?;
    Ok(RawInput { content, format })
}

pub(crate) fn ensure_format(actual: InputFormat, requested: InputFormat) -> Result<(), AppError> {
    if requested != InputFormat::Auto && requested != actual {
        return Err(AppError::InputFormatConflict {
            expected: requested.as_str(),
            actual: actual.as_str(),
        });
    }
    Ok(())
}

pub(crate) fn message_start(content: &str) -> &str {
    content.trim_prefix('\u{feff}').trim_start()
}

pub fn detect(content: &str) -> Option<InputFormat> {
    Some(match message_start(content).as_bytes().first()? {
        b'<' => InputFormat::Xml,
        _ => InputFormat::Telegram,
    })
}

pub fn telegram_through_terminator(content: &str) -> Result<&str, AppError> {
    let content = message_start(content);
    let end = content
        .find('=')
        .ok_or_else(|| AppError::InvalidTelegram("missing terminal '='".to_string()))?;
    Ok(&content[..=end])
}

pub fn telegram_for_json(content: &str) -> String {
    let mut output = String::with_capacity(content.len());
    for line in content.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if !output.is_empty() {
            output.push(' ');
        }
        output.push_str(line);
    }
    output
}

// Bound resource use before constructing the DOM. roxmltree validates XML syntax.
pub(crate) fn check_xml_limits(mut xml: &str) -> Result<(), AppError> {
    const MAX_DEPTH: usize = 128;
    const MAX_ALLOCATION_MARKERS: usize = 250_000;
    const MAX_ATTRIBUTES_PER_TAG: usize = 256;
    const MAX_NAMESPACES: usize = 1024;
    let invalid = |message: &str| AppError::InvalidXml(message.to_owned());
    // The DOM estimates capacity from '<' and '=' even in text and comments.
    // Its byte-based cap still allows millions of attribute slots at 16 MiB.
    if xml.len() > MAX_ALLOCATION_MARKERS
        && xml
            .bytes()
            .filter(|b| matches!(b, b'<' | b'='))
            .nth(MAX_ALLOCATION_MARKERS)
            .is_some()
    {
        return Err(invalid(
            "XML allocation markers exceed the 250000-marker limit",
        ));
    }
    let mut namespaces = 0;
    let mut depth = 0_usize;
    'markup: while let Some(start) = xml.find('<') {
        xml = &xml[start..];
        // End tags cannot contain attributes. The XML parser checks the name
        // and nesting, so the resource pass only needs the terminator.
        if xml.starts_with("</") {
            (_, xml) = xml
                .split_once('>')
                .ok_or_else(|| invalid("unterminated XML end tag"))?;
            depth = depth.saturating_sub(1);
            continue;
        }
        for (prefix, end) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
            if let Some(content) = xml.strip_prefix(prefix) {
                (_, xml) = content.split_once(end).ok_or_else(|| {
                    invalid("unterminated XML comment, CDATA or processing instruction")
                })?;
                continue 'markup;
            }
        }
        if xml.starts_with("<!") {
            return Err(invalid("DTD and markup declarations are not supported"));
        }
        let mut quote = None;
        let mut end = None;
        let mut attributes = 0;
        let mut attribute_start = 1;
        for (index, byte) in xml.bytes().enumerate().skip(1) {
            match (quote, byte) {
                (Some(q), b) if q == b => quote = None,
                (Some(_), _) => {}
                (None, b'\'' | b'"') => quote = Some(byte),
                (None, b'=') => {
                    // Attribute duplicate/namespace resolution in the DOM
                    // parser scans earlier attributes within this tag.
                    attributes += 1;
                    if attributes > MAX_ATTRIBUTES_PER_TAG {
                        return Err(invalid("XML tag exceeds the 256-attribute limit"));
                    }

                    let name = xml[attribute_start..index]
                        .split_ascii_whitespace()
                        .next_back();
                    attribute_start = index + 1;
                    let Some(name) = name else { continue };
                    if name.ends_with(":xmlns") {
                        // roxmltree treats p:xmlns as a default namespace.
                        return Err(invalid("ambiguous prefixed xmlns attribute"));
                    }
                    // Tags with new declarations also copy inherited bindings.
                    if name == "xmlns" || name.starts_with("xmlns:") {
                        namespaces += 1;
                        if namespaces > MAX_NAMESPACES {
                            return Err(invalid(
                                "XML exceeds the 1024-namespace declaration limit",
                            ));
                        }
                    }
                }
                (None, b'>') => {
                    end = Some(index);
                    break;
                }
                (None, b'<') => return Err(invalid("unexpected < inside an XML tag")),
                _ => {}
            }
        }
        let end = end.ok_or_else(|| invalid("unterminated XML tag"))?;
        if depth >= MAX_DEPTH {
            return Err(invalid("XML element nesting exceeds the 128-level limit"));
        }
        if xml.as_bytes()[end - 1] != b'/' {
            depth += 1;
        }
        xml = &xml[end + 1..];
    }
    Ok(())
}
