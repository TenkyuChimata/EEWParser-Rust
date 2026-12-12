//! Offline JMA EEW XML and code Telegram decoding into a shared semantic model.
//! Use [`parse_auto`] for unknown formats. Converting XML to a code Telegram
//! is optional and loses XML-only fields such as long-period ground motion.
//!
//! Byte APIs check the size and UTF-8 of the entire slice. A Telegram ends at
//! the first `=`. To read just one message from a reader, see [`input::read_stream`].
//!
//! ```
//! # use eew_parser::{parse_auto, EventTracker, EventDecision, EewError};
//! let report = parse_auto(include_bytes!("../data.txt"))?;
//! assert_eq!(report.serial(), Some(46));
//! let mut tracker = EventTracker::new();
//! assert_eq!(tracker.observe(&report), EventDecision::Final);
//! assert_eq!(tracker.observe(&report), EventDecision::Duplicate);
//! let key = EventTracker::key(&report).unwrap();
//! let sent = tracker.state(&key).unwrap().latest_message_time.unwrap();
//! assert_eq!(sent.offset().whole_hours(), 9);
//! assert_eq!(sent.to_hms(), (16, 14, 18));
//! # Ok::<(), EewError>(())
//! ```
mod codes;
mod error;
pub mod input;
pub mod model;
mod parser;
mod semantic_telegram;
mod state;
mod telegram_encoder;
mod timestamp;
mod xml;

pub use error::AppError as EewError;
use input::{InputFormat, detect, ensure_format, telegram_through_terminator};
pub use model::*;
pub use parser::{Ebi, Telegram as DecodedEew, decode_serial};
pub use state::{EventDecision, EventKey, EventState, EventTracker, Lifecycle, ProductFamily};

/// Maximum accepted payload size. Protects both DOM construction and tokenization.
pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Decode a complete UTF-8 code Telegram through its first `=`.
pub fn parse_telegram(input: &[u8]) -> Result<EewInformation, EewError> {
    parse_telegram_with_convention(input, NcnConvention::Current)
}
/// Decode historical NCN corrections only when their protocol convention is
/// known by the caller. Current parsing never guesses the retirement date.
pub fn parse_telegram_with_convention(
    input: &[u8],
    convention: NcnConvention,
) -> Result<EewInformation, EewError> {
    let source = checked_input(input, InputFormat::Telegram)?;
    semantic_telegram::parse_with_convention(telegram_through_terminator(source)?, convention)
}
/// Decode JMA XML, preserving the original payload in [`Source::raw`].
pub fn parse_xml(input: &[u8]) -> Result<EewInformation, EewError> {
    xml::parse(checked_input(input, InputFormat::Xml)?)
}
/// Detect and decode one UTF-8 XML or code Telegram message.
pub fn parse_auto(input: &[u8]) -> Result<EewInformation, EewError> {
    let source = utf8(input)?;
    match detect(source).ok_or(EewError::EmptyInput)? {
        InputFormat::Xml => xml::parse(source),
        InputFormat::Telegram => semantic_telegram::parse_with_convention(
            telegram_through_terminator(source)?,
            NcnConvention::Current,
        ),
        InputFormat::Auto => unreachable!("detected format"),
    }
}
/// Explicit legacy display projection. Prefer [`parse_telegram`] for protocol
/// codes, lifecycle flags, optional values and structured information.
pub fn decode_telegram_legacy(input: &[u8]) -> Result<DecodedEew, EewError> {
    let raw = telegram_through_terminator(checked_input(input, InputFormat::Telegram)?)?;
    parser::decoder(raw)
}
/// Explicit, potentially lossy format conversion. This is a generated Telegram,
/// never the original JMA input. Unrepresentable products/states return errors.
pub fn encode_xml_as_telegram(input: &[u8]) -> Result<String, EewError> {
    let raw = checked_input(input, InputFormat::Xml)?;
    telegram_encoder::encode(&xml::decode(raw)?)
}
fn checked_input(input: &[u8], expected: InputFormat) -> Result<&str, EewError> {
    let source = utf8(input)?;
    let actual = detect(source).ok_or(EewError::EmptyInput)?;
    ensure_format(actual, expected)?;
    Ok(source)
}
fn utf8(input: &[u8]) -> Result<&str, EewError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(EewError::InputTooLarge {
            limit: MAX_INPUT_BYTES,
        });
    }
    Ok(std::str::from_utf8(input)?)
}
