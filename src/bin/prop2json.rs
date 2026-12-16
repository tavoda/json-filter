//! `prop2json` — rebuild a JSON document from `path=value` property lines.

use std::io::{self, Read};

const USAGE: &str = "\
prop2json -- rebuild a JSON document from `path=value` property lines.

Usage:
  prop2json [OPTIONS] [FILE...]

Reads every FILE in turn, or the standard input when no file is given and when
a file is named `-`. Prints one JSON document per input on the standard output,
with object keys in alphabetical order.

Blank lines and lines starting with `#` or `;` are skipped. A quoted value is a
string, a value that starts with `{` or `[` is read as inline JSON, and
anything else is read as a number, a boolean, `null` or a plain string.

Inside a path, `[@ADD]` begins a new array element at the end of the array and
`[]` goes on writing whichever element sits at the end, so a whole item can be
written without knowing how many elements are already there. A position written
after one of those is counted before it and moves down by one for every element
put in front of it:

  item[0].name=abcd     the first element
  item[@ADD].name=efgh  a new one
  item[].sub=xxxx       ...still that new one
  item[1].name=ijkl     the next, pushed down out of its way

Options:
  -c, --compact              print one line instead of indented JSON
  -s, --skip-null-in-array   leave nulls out of arrays: a gap left by a path
                             such as `list[2]=x`, or a value written as `null`,
                             drops out and the rest of the array closes up
  -h, --help                 print this text

Examples:
  prop2json config.properties
  prop2json --skip-null-in-array sparse.properties
  prop2json < all.properties > rebuilt.json
  cat *.properties | prop2json --compact
";

fn main() {
    let mut compact = false;
    let mut skip_nulls_in_array = false;
    let mut inputs: Vec<String> = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            "-c" | "--compact" => compact = true,
            "-s" | "--skip-null-in-array" => skip_nulls_in_array = true,
            "-" => inputs.push("-".to_string()),
            other if other.starts_with('-') => {
                eprintln!("prop2json: no such option `{other}` (try --help)");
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
        if !convert(input, &text, compact, skip_nulls_in_array) {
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
                eprintln!("prop2json: cannot read the standard input: {e}");
                None
            }
        };
    }
    match std::fs::read_to_string(input) {
        Ok(text) => Some(text),
        Err(e) => {
            eprintln!("prop2json: cannot read `{input}`: {e}");
            None
        }
    }
}

/// Rebuild one document, reporting whatever went wrong on stderr.
fn convert(label: &str, text: &str, compact: bool, skip_nulls_in_array: bool) -> bool {
    match json_filter::unflatten(text, skip_nulls_in_array) {
        Ok(value) => {
            let text = if compact {
                serde_json::to_string(&value)
            } else {
                serde_json::to_string_pretty(&value)
            };
            match text {
                Ok(rendered) => {
                    println!("{rendered}");
                    true
                }
                Err(e) => {
                    eprintln!("prop2json: `{label}` cannot be printed as JSON: {e}");
                    false
                }
            }
        }
        Err(e) => {
            eprintln!("prop2json: `{label}`: {e}");
            false
        }
    }
}