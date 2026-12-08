//! buildroot — multicall CLI over system backend(s).
use std::env;
use std::ffi::OsString;
use std::process::ExitCode;

const B0: &[&str] = &["make", "conf", "olddefconfig"];
const B1: &[&str] = &["make"];
const B2: &[&str] = &["make", "menuconfig", "nconfig"];
const MAP: &[(&str, &[&str])] = &[
    ("defconfig", B0),
    ("build", B1),
    ("menuconfig", B2),
    ("*", B1),
];

fn try_run(backends: &[&str], args: &[OsString]) -> ExitCode {
    for b in backends {
        match buildroot::run_backend(b, args) {
            Ok(Some(st)) => return ExitCode::from(if st.success() { 0 } else { 1 }),
            Ok(None) => continue,
            Err(e) => {
                eprintln!("buildroot: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    eprintln!(
        "buildroot: no backend found (tried: {})",
        backends.join(", ")
    );
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let argv0 = env::args().next().unwrap_or_default();
    let base = std::path::Path::new(&argv0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let mut args: Vec<OsString> = env::args_os().skip(1).collect();
    if MAP.iter().any(|(c, _)| *c == base) {
        let backends: &[&str] = MAP
            .iter()
            .find(|(c, _)| *c == base)
            .map(|(_, b)| *b)
            .unwrap_or(&[]);
        return try_run(backends, &args);
    }
    if !args.is_empty() {
        let first = args[0].to_string_lossy().to_string();
        if let Some((_, backends)) = MAP.iter().find(|(c, _)| *c == first) {
            args.remove(0);
            return try_run(backends, &args);
        }
    }
    let backends: &[&str] = MAP
        .iter()
        .find(|(c, _)| *c == "*")
        .map(|(_, b)| *b)
        .unwrap_or(&[]);
    if backends.is_empty() {
        eprintln!("usage: buildroot <command> [args]");
        return ExitCode::from(2);
    }
    try_run(backends, &args)
}
