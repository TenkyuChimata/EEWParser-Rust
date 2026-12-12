use std::env;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

use eew_parser::input::{InputFormat, read_file, read_stdin};
use eew_parser::{EewError, parse_auto};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), EewError> {
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut stdin = false;
    let mut format = InputFormat::Auto;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                writeln!(
                    io::stdout().lock(),
                    "Usage: EEWParser-Rust [-p PATH | -s] [--input-format auto|xml|telegram]\n\
                     Read one message from PATH (default ./data.txt) or stdin (-s) and print JSON."
                )?;
                return Ok(());
            }
            Some("-s") => stdin = true,
            Some("-p") => {
                path = Some(
                    args.next()
                        .ok_or_else(|| EewError::InvalidArguments("-p requires a path".into()))?,
                );
            }
            Some("--input-format") => {
                let value = args.next().ok_or_else(|| {
                    EewError::InvalidArguments(
                        "--input-format requires auto, telegram, or xml".into(),
                    )
                })?;
                format = value
                    .to_str()
                    .ok_or_else(|| {
                        EewError::InvalidArguments(format!("invalid input format {value:?}"))
                    })?
                    .parse()?;
            }
            // Historical scripts may still pass this flag. All messages now share one schema.
            Some("--emit-control-events") => {}
            _ => {
                return Err(EewError::InvalidArguments(format!(
                    "unknown argument {arg:?}"
                )));
            }
        }
    }

    let input = match (stdin, path) {
        (true, Some(_)) => {
            return Err(EewError::InvalidArguments(
                "-p and -s cannot be used together".into(),
            ));
        }
        (true, None) => read_stdin(format)?,
        (false, path) => read_file(path.unwrap_or_else(|| "./data.txt".into()), format)?,
    };
    let information = parse_auto(input.content.as_bytes())?;
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &information)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}
