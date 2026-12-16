//! `json2prop` — turn a JSON document into `path=value` property lines.

use std::io::{self, Read, Write};

const USAGE: &str = "\
json2prop -- turn a JSON document into `path=value` property lines.

Usage:
  json2prop [OPTIONS] [FILE...]

Reads every FILE in turn, or the standard input when no file is given and when
a file is named `-`. Writes one `path=value` line per leaf value, or per empty
object (`{}`) and empty array (`[]`), on the standard output.

Options:
  -r, --raw    write strings bare instead of quoted. Round-trips only when no
               string looks like a number, a boolean or `null`, or carries
               leading or trailing whitespace.
  -h, --help   print this text.

Examples:
  json2prop config.json
  curl -s https://example.com/api.json | json2prop
  json2prop --raw a.json b.json > all.properties
";

fn main() {
    let mut raw = false;
    let mut inputs: Vec<String> = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            "-r" | "--raw" => raw = true,
            "-" => inputs.push("-".to_string()),
            other if other.starts_with('-') => {
                eprintln!("json2prop: no such option `{other}` (try --help)");
                std::process::exit(2);
            }
            other => inputs.push(other.to_string()),
        }
    }
    if inputs.is_empty() {
        inputs.push("-".to_string());
    }

    let mut failed = false;
    for input in &inputs {
        let text = match read(input) {
            Some(text) => text,
            None => {
                failed = true;
                continue;
            }
        };
        if !convert(input, &text, raw) {
            failed = true;
        }
    }
    if failed {
        std::process::exit(1);
    }
}

/// Read a whole input, where `-` means the standard input.
fn read(input: &str) -> Option<String> {
    if input == "-" {
        let mut buf = String::new();
        return match io::stdin().read_to_string(&mut buf) {
            Ok(_) => Some(buf),
            Err(e) => {
                eprintln!("json2prop: cannot read the standard input: {e}");
                None
            }
        };
    }
    match std::fs::read_to_string(input) {
        Ok(text) => Some(text),
        Err(e) => {
            eprintln!("json2prop: cannot read `{input}`: {e}");
            None
        }
    }
}

/// Flatten one document, reporting whatever went wrong on stderr.
fn convert(label: &str, text: &str, raw: bool) -> bool {
    let value = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("json2prop: `{label}` holds no valid JSON: {e}");
            return false;
        }
    };
    match json_filter::flatten(&value, raw) {
        Ok(lines) => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            for line in lines {
                if writeln!(out, "{line}").is_err() {
                    eprintln!("json2prop: cannot write the standard output");
                    return false;
                }
            }
            true
        }
        Err(e) => {
            eprintln!("json2prop: `{label}`: {e}");
            false
        }
    }
}