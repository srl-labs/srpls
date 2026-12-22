//! The program as a client starts it: its flags, and a session over its standard streams.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn srpls() -> Command {
    Command::new(env!("CARGO_BIN_EXE_srpls"))
}

#[test]
fn the_version_is_printed_and_a_nos_is_required() {
    // The VS Code extension asks with one dash, and reads the output as a version.
    for flag in ["-version", "--version"] {
        let said = srpls().arg(flag).output().unwrap();
        assert!(said.status.success() && said.stdout.strip_suffix(b"\n").is_some_and(|version| version.iter().all(|byte| !byte.is_ascii_whitespace())), "{flag}");
    }
    for flags in [&["--help"][..], &["-h"], &["validate", "--help"], &["schema", "--help"]] {
        let said = srpls().args(flags).output().unwrap();
        assert!(said.status.success() && String::from_utf8_lossy(&said.stdout).contains("Usage: srpls"), "{flags:?}");
    }
    assert_eq!(srpls().output().unwrap().status.code(), Some(2));
    assert_eq!(srpls().args(["--nos", "junos"]).output().unwrap().status.code(), Some(2));
}

#[test]
fn a_session_is_served_until_exit() {
    // A home without models, on any system.
    let home = env!("CARGO_TARGET_TMPDIR");
    let mut server = srpls().args(["--nos", "srlinux"]).env("HOME", home).env("USERPROFILE", home).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input = server.stdin.take().unwrap();
    for body in [r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#, r#"{"jsonrpc":"2.0","method":"exit"}"#] {
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    drop(input);
    let mut said = String::new();
    server.stdout.take().unwrap().read_to_string(&mut said).unwrap();
    assert!(server.wait().unwrap().success());
    assert!(said.starts_with("Content-Length: ") && said.contains(r#""serverInfo""#), "{said}");
}

#[test]
fn validate_checks_a_file() {
    // A config in the classic CLI, which needs no models.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let text = "configure\n    system\n        name \"r1\"\n        bogus 1\n    exit\nexit all\n";
    let validate = |name: &str, flags: &[&str]| {
        std::fs::write(dir.join(name), text).unwrap();
        srpls().args(["validate", "--config-file"]).arg(dir.join(name)).args(flags).output().unwrap()
    };
    // The NOS is in the name of the config, or given.
    for (name, flags) in [("classic.sros.cfg", &[][..]), ("classic.cfg", &["--nos", "sros"])] {
        let said = validate(name, flags);
        assert_eq!(said.status.code(), Some(1), "{name}");
        assert!(String::from_utf8_lossy(&said.stdout).ends_with("cfg:4:9: warning: Unknown classic command: bogus\n"), "{name}");
    }
    // What could not be checked: no NOS, an unknown one, no file.
    assert_eq!(validate("classic.cfg", &[]).status.code(), Some(2));
    assert_eq!(validate("classic.cfg", &["--nos", "junos"]).status.code(), Some(2));
    assert_eq!(srpls().args(["validate", "--nos", "sros"]).output().unwrap().status.code(), Some(2));
}
