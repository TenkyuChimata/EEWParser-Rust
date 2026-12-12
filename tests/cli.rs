use std::fs::File;
use std::process::Command;

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_EEWParser-Rust");
const CANCEL: &str = "tests/fixtures/official/cancel-last.xml";

#[test]
fn cancellation_schema_is_the_same_for_files_and_stdin() {
    let file = Command::new(CLI).args(["-p", CANCEL]).output().unwrap();
    let stdin = Command::new(CLI)
        .args(["-s", "--input-format", "xml", "--emit-control-events"])
        .stdin(File::open(CANCEL).unwrap())
        .output()
        .unwrap();
    assert!(file.status.success() && stdin.status.success());
    assert_eq!(file.stdout, stdin.stdout);
    assert!(file.stdout.ends_with(b"\n"));
    let v: Value = serde_json::from_slice(&file.stdout).unwrap();
    assert_eq!(v["body"]["isLastInfo"], true);
    assert_eq!(v["body"]["isCanceled"], true);
    assert!(v["body"].get("earthquake").is_none());
}

#[test]
fn bad_arguments_and_format_conflicts_fail_without_json() {
    for args in [
        &["-p", CANCEL, "--input-format", "telegram"][..],
        &["-p", CANCEL, "-s"],
        &["-p"],
        &["--input-format", "bogus"],
    ] {
        let output = Command::new(CLI).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty() && !output.stderr.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_path_yields_an_io_error_instead_of_panicking() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let output = Command::new(CLI)
        .arg("-p")
        .arg(OsStr::from_bytes(b"missing-\xff"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.starts_with(b"Error: I/O error:"));
}

#[test]
fn closed_output_pipe_is_reported_as_an_error() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = Command::new(CLI)
        .args(["-p", CANCEL])
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!output.stderr.is_empty());
}
