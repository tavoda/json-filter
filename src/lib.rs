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
//! * A path is object members joined by `.` and array elements as `[index]`,
//!   with `[@ADD]` beginning a new element and `[]` going on with the last
//!   one, as [`Element`] describes.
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
    /// Array element, spelled `[3]`, `[@ADD]` or `[]`.
    Index(Element),
}

/// Where a `[...]` step of a property path points inside an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Element {
    /// A written position, e.g. `3` in `ports[3]`. It counts the array as it
    /// stood before any `[@ADD]` put elements in front of it.
    At(usize),
    /// `[@ADD]`: begin a new element at the end of the array.
    Add,
    /// `[]`: go on writing the element at the end of the array, whatever put
    /// it there, or the first one while the array is still empty.
    Continue,
}

impl Element {
    /// How the element was written, for putting back in an error message.
    fn written(&self) -> String {
        match self {
            Element::At(at) => at.to_string(),
            Element::Add => "@ADD".to_string(),
            Element::Continue => String::new(),
        }
    }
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

/// What a bracket holds instead of a position: `[@ADD]` begins a new element.
const APPEND: &str = "@ADD";

/// How many empty elements one line may open at once. A property file that
/// wants a big array writes it out element by element; a lone jump to a huge
/// position would have all those holes filled with nulls, so it is refused.
const MAX_GAP: usize = 65_536;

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
                let mut inner = String::new();
                while j < bytes.len() && bytes[j] != b']' {
                    inner.push(bytes[j] as char);
                    j += 1;
                }
                if j >= bytes.len() {
                    return Err(Error::Parse(format!(
                        "`{}` leaves a `[` unclosed",
                        short(path)
                    )));
                }
                let element = match inner.as_str() {
                    // `[]` carries on with the element the `[@ADD]` before it
                    // began, whatever position that ended up at.
                    "" => Element::Continue,
                    APPEND => Element::Add,
                    _ => {
                        let at = inner.parse().map_err(|_| {
                            Error::Parse(format!(
                                "`{}` in `{}` is no array index",
                                short(&inner),
                                short(path)
                            ))
                        })?;
                        Element::At(at)
                    }
                };
                segs.push(Seg::Index(element));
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
    Array(Array),
}

/// An array under construction, with what the `[@ADD]` and `[]` steps have
/// recorded about it so far.
#[derive(Default)]
struct Array {
    /// The elements so far, a gap left by a sparse path being `Node::Empty`.
    items: Vec<Node>,
    /// How many elements `[@ADD]` and `[]` have put in here. A position
    /// written after that counts the array without them, so it moves along by
    /// as much as has been put in front of it.
    shift: usize,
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

fn as_array(node: &mut Node) -> Option<&mut Array> {
    if matches!(node, Node::Empty) {
        *node = Node::Array(Array::default());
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
        [Seg::Index(element), rest @ ..] => {
            let written = element.written();
            let parent = node.describe();
            let array = match as_array(node) {
                Some(array) => array,
                None => {
                    return Err(Error::Build(format!(
                        "`{path}` wants an array element `[{written}]` where the parent holds {parent}"
                    )))
                }
            };
            // Which element the step points at, and what it leaves behind for
            // the lines that follow. A written position slides along by the
            // number of elements put in ahead of it, which is what keeps
            // `item[1]` clear of a new item written in front of it.
            let index = match *element {
                Element::At(at) => at.saturating_add(array.shift),
                Element::Add => {
                    let at = array.items.len();
                    array.shift += 1;
                    at
                }
                Element::Continue => array.items.len().saturating_sub(1),
            };
            let gap = index.saturating_sub(array.items.len());
            if gap > MAX_GAP {
                return Err(Error::Build(format!(
                    "`{}` opens {gap} empty elements at once, more than the {MAX_GAP} allowed",
                    short(path)
                )));
            }
            while array.items.len() <= index {
                array.items.push(Node::Empty);
            }
            let child = &mut array.items[index];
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
                .items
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

    #[test]
    fn a_marked_line_begins_a_new_item_and_the_ones_below_it_carry_on() {
        let text = "item[0].name=abcd\nitem[@ADD].name=efgh\nitem[].sub=xxxx\nitem[1].name=ijkl";
        assert_eq!(
            unflatten(text, false).unwrap(),
            json(r#"{"item":[{"name":"abcd"},{"name":"efgh","sub":"xxxx"},{"name":"ijkl"}]}"#)
        );
    }

    #[test]
    fn a_position_after_a_new_item_moves_along_by_the_items_added() {
        // the two new items take the first two places, so `a[0]` lands third
        assert_eq!(
            unflatten("a[@ADD]=1\na[@ADD]=2\na[0]=3", false).unwrap(),
            json(r#"{"a":[1,2,3]}"#)
        );
        // and each array keeps its own count, one inside another as well
        assert_eq!(
            unflatten("grid[0][0]=a\ngrid[0][@ADD]=b\ngrid[1][0]=c", false).unwrap(),
            json(r#"{"grid":[["a","b"],["c"]]}"#)
        );
    }

    #[test]
    fn a_position_that_does_not_line_up_leaves_a_hole_for_the_null_option() {
        // `a[1]` is counted before the two new items, so it lands at [3]
        assert_eq!(
            unflatten("a[@ADD]=x\na[@ADD]=y\na[1]=z", false).unwrap(),
            json(r#"{"a":["x","y",null,"z"]}"#)
        );
        // which is what --skip-null-in-array is there for
        assert_eq!(
            unflatten("a[@ADD]=x\na[@ADD]=y\na[1]=z", true).unwrap(),
            json(r#"{"a":["x","y","z"]}"#)
        );
    }

    #[test]
    fn a_bare_bracket_goes_into_the_element_at_the_end_of_the_array() {
        // an element that is already there, with no `[@ADD]` in sight
        assert_eq!(
            unflatten("a[0].name=abcd\na[].sub=xxxx", false).unwrap(),
            json(r#"{"a":[{"name":"abcd","sub":"xxxx"}]}"#)
        );
        // with nothing there yet it takes the first element, the very one that
        // writing `[0]` would have written
        assert_eq!(unflatten("a[]=x", false).unwrap(), json(r#"{"a":["x"]}"#));
        assert_eq!(
            unflatten("a[0][]=x", false).unwrap(),
            json(r#"{"a":[["x"]]}"#)
        );
        // after a gap it goes to the element that the gap ended with, rather
        // than starting a new one further down
        assert_eq!(
            unflatten("a[0].n=1\na[2].n=2\na[].m=3", false).unwrap(),
            json(r#"{"a":[{"n":1},null,{"n":2,"m":3}]}"#)
        );
    }

    #[test]
    fn a_new_item_cannot_be_added_where_a_value_already_sits() {
        let err = unflatten("a=1\na[@ADD]=2", false).unwrap_err().to_string();
        assert!(err.contains("wants an array element `[@ADD]`"), "{err}");
    }

    #[test]
    fn added_items_and_skipped_nulls_work_together() {
        assert_eq!(
            unflatten("a[0]=null\na[@ADD].b=1", true).unwrap(),
            json(r#"{"a":[{"b":1}]}"#)
        );
    }

    #[test]
    fn refuses_a_jump_that_would_fill_the_array_with_holes() {
        let err = unflatten("a[0]=1\na[4000000000]=2", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("empty elements"), "{err}");
        assert!(unflatten("a[0]=1\na[100]=2", false).is_ok());
    }
}