//! Replay complete messages in delivery order. Each file contains one message.
//! Keep the original timestamp strings in JSON. For a numeric time in v3,
//! read the accepted series' latest_message_time and call unix_timestamp_nanos().
use eew_parser::{EventDecision, EventTracker, input, parse_auto};
use std::{
    env,
    error::Error,
    io::{self, Write},
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut tracker = EventTracker::new();
    let mut output = io::stdout().lock();
    let mut paths = env::args_os().skip(1).peekable();
    let mut publish = |bytes: &[u8]| -> Result<(), Box<dyn Error>> {
        let info = parse_auto(bytes)?;
        if matches!(
            tracker.observe(&info),
            EventDecision::Accepted
                | EventDecision::Final
                | EventDecision::Cancelled { .. }
                | EventDecision::Reinstated
        ) {
            serde_json::to_writer(&mut output, &info)?;
            writeln!(output)?;
        }
        Ok(())
    };
    if paths.peek().is_none() {
        publish(include_bytes!("../data.txt"))?;
    }
    for path in paths {
        let raw = input::read_file(path, input::InputFormat::Auto)?;
        publish(raw.content.as_bytes())?;
    }
    Ok(())
}
