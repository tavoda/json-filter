//! Flatten JSON documents to `path=value` property lines and back.
//!
//! Line format produced by [`flatten`]:
//!
//! ```text
//! server.host="localhost"
//! server.ports[0]=8080
//! users[0].age=30
//! ```
//!
//! * A path is object members joined by `.` and array elements as `[index]`.
//! * Strings are quoted with JSON escapes so that `"8080"` stays a string on
//!   the way back; the json2prop binary takes `--raw` to write them bare.
//! * `true`, `false`, `null`, numbers and the empty containers `{}` / `[]`
//!   are written bare.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A single step of a property path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    /// Object member, e.g. `host` in `server.host`, or `age` in `users[0].age`.
    Key(String),
    /// Array element, e.g. `3` in `ports[3]`.
    Index(usize),
}

/// Anything that can go wrong while flattening or unflattening.
#[derive(Debug)]
pub enum Error {
    /// Malformed input: bad path, bad value, or no path to hang a value on.
    Parse(String),
    /// Paths that cannot be merged into a single document.
    Build(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Parse(msg) | Error::Build(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for Error {}

// ---------------------------------------------------------------------- flatten

/// Flatten a JSON document into one `path=value` line per leaf value.
pub fn flatten(value: &Value, raw: bool) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter() {
                check_key(key, "")?;
                flatten_into(child, key.clone(), &mut lines, raw)?;
            }
        }
        Value::Array(arr) => {
            for (index, child) in arr.iter().enumerate() {
                flatten_into(child, format!("[{index}]"), &mut lines, raw)?;
            }
        }
        other => {
            return Err(Error::Parse(format!(
                "the top-level {other} has no path; wrap it in an object or an array"
            )))
        }
    }
    Ok(lines)
}

fn flatten_into(value: &Value, prefix: String, lines: &mut Vec<String>, raw: bool) -> Result<()> {
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                lines.push(format!("{prefix}={{}}"));
                return Ok(());
            }
            for (key, child) in map.iter() {
                check_key(key, &prefix)?;
                let path = format!("{prefix}.{key}");
                flatten_into(child, path, lines, raw)?;
            }
            Ok(())
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                lines.push(format!("{prefix}=[]"));
                return Ok(());
            }
            for (index, child) in arr.iter().enumerate() {
                let path = format!("{prefix}[{index}]");
                flatten_into(child, path, lines, raw)?;
            }
            Ok(())
        }
        scalar => {
            lines.push(format!("{prefix}={}", format_scalar(scalar, raw)));
            Ok(())
        }
    }
}

fn check_key(key: &str, prefix: &str) -> Result<()> {
    let at = if prefix.is_empty() {
        String::new()
    } else {
        format!(" inside `{prefix}`")
    };
    if key.is_empty() {
        return Err(Error::Build(format!(
            "an empty object key{at} cannot be written as a property path"
        )));
    }
    if let Some(c) = key
        .chars()
        .find(|c| matches!(c, '.' | '[' | ']' | '=' | '"' | '\n' | '\r'))
    {
        return Err(Error::Build(format!(
            "the object key `{key}`{at} holds the reserved character `{c}`"
        )));
    }
    Ok(())
}

/// Render a non-container value as the right hand side of a property line.
fn format_scalar(value: &Value, raw: bool) -> String {
    match value {
        Value::String(s) => {
            if raw && !needs_quotes(s) {
                s.clone()
            } else {
                serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
            }
        }
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(n) => n.to_string(),
        other => unreachable!("containers are handled by flatten_into: {other}"),
    }
}

/// Whether a bare string would read back as something other than a string.
fn needs_quotes(s: &str) -> bool {
    s.is_empty()
        || s.trim() != s
        || matches!(s, "true" | "false" | "null")
        || s.chars().any(|c| matches!(c, '\n' | '\r'))
        || number_from_str(s).is_some()
}

// -------------------------------------------------------------------- unflatten

/// Build a JSON document back out of `path=value` lines.
///
/// Blank lines and lines starting with `#` or `;` are skipped. Whitespace in
/// front of a value is dropped; a quoted value is a string, a value starting
/// with `{` or `[` is inline JSON, anything else is read as a number, a
/// boolean, `null` or a plain string. A repeated path keeps the last value.
///
/// With `skip_nulls_in_array` a null is left out of an array instead of
/// written, so both the gaps left by a path such as `a[2]` and a value spelled
/// `null` drop away and the remaining elements close up. A null object member
/// is a key the file asked for, so those are kept.
pub fn unflatten(text: &str, skip_nulls_in_array: bool) -> Result<Value> {
    let mut root = Node::Empty;
    for (offset, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let lineno = offset + 1;
        let (path, value) = trimmed.split_once('=').ok_or_else(|| {
            Error::Parse(format!(
                "line {lineno}: `{}` holds no `=` separator",
                short(trimmed)
            ))
        })?;
        let path = path.trim_end();
        if path.is_empty() {
            return Err(Error::Parse(format!(
                "line {lineno}: `{}` holds no path before the `=`",
                short(trimmed)
            )));
        }
        let segs = parse_path(path).map_err(|e| Error::Parse(format!("line {lineno}: {e}")))?;
        let value = parse_value(value)
            .map_err(|e| Error::Parse(format!("line {lineno}: value `{}`: {e}", short(value))))?;
        insert(&mut root, &segs, value, &short(path))
            .map_err(|e| Error::Build(format!("line {lineno}: {e}")))?;
    }
    Ok(match root {
        Node::Empty => Value::Object(Map::new()),
        other => into_value(other, skip_nulls_in_array),
    })
}

/// Show a piece of input inside a message without dumping a whole long line.
fn short(text: &str) -> String {
    match text.char_indices().nth(72) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// How many steps a single property path may nest. Rebuilding a document
/// recurses once per step, so an unbounded path would use up the whole stack;
/// no real configuration comes anywhere near this.
const MAX_DEPTH: usize = 256;

/// Split a property path into its steps.
///
/// A path may nest no deeper than [`MAX_DEPTH`] steps, which keeps a
/// hand-edited or hostile property file from using up the whole stack while
/// the document is rebuilt.
pub fn parse_path(path: &str) -> Result<Vec<Seg>> {
    if path.matches(|c| c == '.' || c == '[').count() >= MAX_DEPTH {
        return Err(Error::Parse(format!(
            "`{}` nests deeper than {MAX_DEPTH} steps",
            short(path)
        )));
    }

    let bytes = path.as_bytes();
    let mut segs = Vec::new();
    let mut i = 0;
    let mut after_index = false;

    while i < bytes.len() {
        match bytes[i] {
            b'.' => {
                after_index = false;
                i += 1;
                segs.push(Seg::Key(read_key(path, bytes, &mut i)?));
            }
            b'[' => {
                let mut j = i + 1;
                let mut digits = String::new();
                while j < bytes.len() && bytes[j] != b']' {
                    digits.push(bytes[j] as char);
                    j += 1;
                }
                if j >= bytes.len() {
                    return Err(Error::Parse(format!(
                        "`{}` leaves a `[` unclosed",
                        short(path)
                    )));
                }
                let index: usize = digits.parse().map_err(|_| {
                    Error::Parse(format!(
                        "`{}` in `{}` is no array index",
                        short(&digits),
                        short(path)
                    ))
                })?;
                segs.push(Seg::Index(index));
                i = j + 1;
                after_index = true;
            }
            _ => {
                if after_index {
                    return Err(Error::Parse(format!(
                        "`{}` needs a `.` or a `[` right after a `]`",
                        short(path)
                    )));
                }
                segs.push(Seg::Key(read_key(path, bytes, &mut i)?));
                after_index = false;
            }
        }
    }

    if segs.is_empty() {
        return Err(Error::Parse(format!("`{}` is not a path", short(path))));
    }
    Ok(segs)
}

/// Read the key that starts at `i`, which ends at the next `.` or `[`.
fn read_key(path: &str, bytes: &[u8], i: &mut usize) -> Result<String> {
    let start = *i;
    let mut end = *i;
    while end < bytes.len() && !matches!(bytes[end], b'.' | b'[' | b']') {
        end += 1;
    }
    if end == start {
        return Err(Error::Parse(format!(
            "`{}` holds an empty key, which no JSON document could be rebuilt from",
            short(path)
        )));
    }
    *i = end;
    Ok(path[start..end].to_string())
}

/// Read the right hand side of a property line as a JSON value.
fn parse_value(raw: &str) -> Result<Value> {
    let text = raw.trim_start_matches(|c| c == ' ' || c == '\t');
    if text.is_empty() {
        return Ok(Value::String(String::new()));
    }
    match text.as_bytes()[0] {
        b'"' | b'{' | b'[' => {
            serde_json::from_str::<Value>(text)
                .map_err(|e| Error::Parse(format!("no valid JSON: {e}")))
        }
        _ => Ok(infer_scalar(text)),
    }
}

fn infer_scalar(text: &str) -> Value {
    match text {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => match number_from_str(text) {
            Some(n) => Value::Number(n),
            None => Value::String(text.to_string()),
        },
    }
}

fn number_from_str(text: &str) -> Option<serde_json::Number> {
    let first = *text.as_bytes().first()?;
    if !(first.is_ascii_digit() || first == b'-' || first == b'+') {
        return None;
    }
    if let Ok(i) = text.parse::<i128>() {
        return serde_json::Number::from_i128(i);
    }
    if let Ok(u) = text.parse::<u128>() {
        return serde_json::Number::from_u128(u);
    }
    text.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
}

/// A node of the document being rebuilt from property paths.
enum Node {
    /// Nothing here yet: a fresh slot, or a gap left by a sparse array.
    Empty,
    Scalar(Value),
    Object(BTreeMap<String, Node>),
    Array(Vec<Node>),
}

impl Node {
    fn describe(&self) -> String {
        match self {
            Node::Empty => "an empty slot".to_string(),
            Node::Scalar(value) => short(&format!("the value `{value}`")),
            Node::Object(_) => "an object".to_string(),
            Node::Array(_) => "an array".to_string(),
        }
    }
}

fn as_object(node: &mut Node) -> Option<&mut BTreeMap<String, Node>> {
    if matches!(node, Node::Empty) {
        *node = Node::Object(BTreeMap::new());
    }
    match node {
        Node::Object(map) => Some(map),
        _ => None,
    }
}

fn as_array(node: &mut Node) -> Option<&mut Vec<Node>> {
    if matches!(node, Node::Empty) {
        *node = Node::Array(Vec::new());
    }
    match node {
        Node::Array(array) => Some(array),
        _ => None,
    }
}

fn insert(node: &mut Node, segs: &[Seg], value: Value, path: &str) -> Result<()> {
    match segs {
        [] => match node {
            Node::Empty | Node::Scalar(_) => {
                *node = Node::Scalar(value);
                Ok(())
            }
            _ => Err(Error::Build(format!(
                "`{path}` sets a value where its children are already set"
            ))),
        },
        [Seg::Key(key), rest @ ..] => {
            let parent = node.describe();
            let object = match as_object(node) {
                Some(map) => map,
                None => {
                    return Err(Error::Build(format!(
                        "`{path}` wants an object member `{key}` where the parent holds {parent}"
                    )))
                }
            };
            let child = object.entry(key.clone()).or_insert(Node::Empty);
            insert(child, rest, value, path)
        }
        [Seg::Index(index), rest @ ..] => {
            let parent = node.describe();
            let array = match as_array(node) {
                Some(array) => array,
                None => {
                    return Err(Error::Build(format!(
                        "`{path}` wants an array element `[{index}]` where the parent holds {parent}"
                    )))
                }
            };
            while array.len() <= *index {
                array.push(Node::Empty);
            }
            let child = &mut array[*index];
            insert(child, rest, value, path)
        }
    }
}

fn into_value(node: Node, skip_nulls_in_array: bool) -> Value {
    match node {
        Node::Empty => Value::Null,
        Node::Scalar(value) => value,
        Node::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (key, child) in map {
                out.insert(key, into_value(child, skip_nulls_in_array));
            }
            Value::Object(out)
        }
        Node::Array(array) => {
            let mut items: Vec<Value> = array
                .into_iter()
                .map(|child| into_value(child, skip_nulls_in_array))
                .collect();
            if skip_nulls_in_array {
                items.retain(|item| !item.is_null());
            }
            Value::Array(items)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("the test input must be valid JSON")
    }

    #[test]
    fn flattens_nested_structures() {
        let value = json(
            r#"{"server":{"host":"localhost","ports":[8080,8081]},
                "users":[{"name":"John","age":30}]}"#,
        );
        assert_eq!(
            flatten(&value, false).unwrap(),
            vec![
                "server.host=\"localhost\"",
                "server.ports[0]=8080",
                "server.ports[1]=8081",
                "users[0].age=30",
                "users[0].name=\"John\"",
            ]
        );
    }

    #[test]
    fn quotes_strings_and_can_leave_them_bare() {
        let value = json(r#"{"a":"8080","b":"true","c":"","d":"padded ","e":"plain"}"#);
        assert_eq!(
            flatten(&value, false).unwrap(),
            vec![
                "a=\"8080\"",
                "b=\"true\"",
                "c=\"\"",
                "d=\"padded \"",
                "e=\"plain\"",
            ]
        );
        assert_eq!(
            flatten(&value, true).unwrap(),
            vec![
                "a=\"8080\"",
                "b=\"true\"",
                "c=\"\"",
                "d=\"padded \"",
                "e=plain",
            ]
        );
    }

    #[test]
    fn round_trips_every_shape() {
        let original =
            json(r#"{"a":{"b":[1,2,{"c":null,"d":"x"}],"e":true},"f":[],"g":{},"h":"8080"}"#);
        let lines = flatten(&original, false).unwrap();
        assert_eq!(unflatten(&lines.join("\n"), false).unwrap(), original);
    }

    #[test]
    fn round_trips_a_top_level_array() {
        let original = json(r#"[{"a":1},{"a":2}]"#);
        let lines = flatten(&original, false).unwrap();
        assert_eq!(lines, vec!["[0].a=1", "[1].a=2"]);
        assert_eq!(unflatten(&lines.join("\n"), false).unwrap(), original);
    }

    #[test]
    fn reads_back_a_bare_document() {
        let text = "a.b=1\na.c=hello\nlist[0]=x\nlist[1]=true\n";
        assert_eq!(
            unflatten(text, false).unwrap(),
            json(r#"{"a":{"b":1,"c":"hello"},"list":["x",true]}"#)
        );
    }

    #[test]
    fn skips_blanks_and_comments_and_keeps_the_last_value() {
        let text = "# a comment\n\n; another one\na=1\na=2\n";
        assert_eq!(unflatten(text, false).unwrap(), json(r#"{"a":2}"#));
    }

    #[test]
    fn fills_the_gaps_of_a_sparse_array_with_null() {
        assert_eq!(
            unflatten("a[2]=x", false).unwrap(),
            json(r#"{"a":[null,null,"x"]}"#)
        );
    }

    #[test]
    fn leaves_nulls_out_of_arrays_on_request() {
        // the gap of a sparse array closes up
        assert_eq!(unflatten("a[2]=x", true).unwrap(), json(r#"{"a":["x"]}"#));
        // and so does a value spelled `null`
        assert_eq!(
            unflatten("a[0]=null\na[1]=x", true).unwrap(),
            json(r#"{"a":["x"]}"#)
        );
        // an array left with nothing in it stays an empty array
        assert_eq!(
            unflatten("a[0]=null", true).unwrap(),
            json(r#"{"a":[]}"#)
        );
        // with the option off, the nulls are still written
        assert_eq!(
            unflatten("a[0]=null\na[1]=x", false).unwrap(),
            json(r#"{"a":[null,"x"]}"#)
        );
    }

    #[test]
    fn skipping_nulls_leaves_objects_and_their_own_keys_alone() {
        // `b` is a member the file asked for, not a gap in an array
        assert_eq!(
            unflatten("a[0].b=null", true).unwrap(),
            json(r#"{"a":[{"b":null}]}"#)
        );
        // a nested array loses its own nulls, one level at a time
        assert_eq!(
            unflatten("a[1][1]=x", true).unwrap(),
            json(r#"{"a":[["x"]]}"#)
        );
    }

    #[test]
    fn accepts_inline_json_values() {
        assert_eq!(
            unflatten("a=[1,\"two\"]", false).unwrap(),
            json(r#"{"a":[1,"two"]}"#)
        );
        assert_eq!(
            unflatten("server.tls={\"cert\":\"x.key\",\"verify\":false}", false).unwrap(),
            json(r#"{"server":{"tls":{"cert":"x.key","verify":false}}}"#)
        );
    }

    #[test]
    fn rejects_a_value_that_is_also_a_parent() {
        let err = unflatten("a=1\na.b=2", false).unwrap_err().to_string();
        assert!(err.contains("where the parent holds"), "{err}");
    }

    #[test]
    fn rejects_paths_that_cannot_be_read_back() {
        assert!(parse_path("a[0]b").is_err());
        assert!(parse_path("a..b").is_err());
        assert!(parse_path("a[9").is_err());
        assert!(parse_path("a[x]").is_err());
        assert!(parse_path("a.").is_err());
    }

    #[test]
    fn refuses_a_path_that_nests_too_deep() {
        let deep = format!("a{}", ".k".repeat(400));
        let err = unflatten(&format!("{deep}=1"), false).unwrap_err().to_string();
        assert!(err.contains("nests deeper"), "{err}");
        assert!(unflatten("a.b.c.d.e.f.g.h.i.j=1", false).is_ok());
    }

    #[test]
    fn rejects_keys_with_reserved_characters() {
        let err = flatten(&json(r#"{"a.b":1}"#), false).unwrap_err().to_string();
        assert!(err.contains("reserved"), "{err}");
        assert!(flatten(&json(r#"{"":1}"#), false).is_err());
        assert!(flatten(&json("42"), false).is_err());
    }
}