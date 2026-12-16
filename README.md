# json-filter

Two small Rust programs that turn a JSON document into flat `path=value`
property lines and back again, plus a library holding the same two functions.

| binary | does |
| --- | --- |
| `json2prop` | JSON to `path.path[0].leaf=value` lines |
| `prop2json` | those lines back to JSON |

## Build

```sh
cargo build --release
```

Both binaries land in `target/release/`. `cargo run --bin json2prop -- file.json`
and `cargo run --bin prop2json -- file.properties` work too.

## Format

```
server.host="localhost"        object member
server.ports[0]=8080           array element
users[0].name="John"           object inside an array
features.cache=null            null, true, false stay bare
server.allowed_origins=[]      an empty array
app.limits={}                  an empty object
```

A path is object members joined by `.` with array elements written `[index]`.
`prop2json` reads that same shape back.

## How values are typed

By default `json2prop` puts every string inside JSON quotes and leaves
everything else bare, so `port="8080"` comes back as a string while
`port=8080` comes back as a number. `prop2json` decides like this:

| written as | read back as |
| --- | --- |
| `"anything"` | a string, JSON escapes honoured |
| `42`, `-3.5`, `1e5` | a number |
| `true` / `false` / `null` | a boolean, or null |
| `{...}` / `[...]` | inline JSON, handy for one-off hand edits |
| anything else | a string |

`json2prop --raw` writes strings bare, which looks more like a classic
`.properties` file. It stays round-trip safe as long as no string looks like a
number, a boolean or `null`, and none carries leading or trailing whitespace:
those cases get quoted even in `--raw` mode.

## Use

```sh
# flatten, grep, edit, rebuild
json2prop config.json > config.properties
sed -i 's/^app.workers=4/app.workers=16/' config.properties
prop2json config.properties > config.new.json

# pipes work as well
curl -s https://example.com/api.json | json2prop | grep '\[0\]'
cat *.properties | prop2json --compact
```

Both binaries read every file argument, or the standard input when there is
none and when an argument is `-`, and write to the standard output. The exit
status is `0` on success, `1` on a bad input and `2` on a bad option.
`prop2json` skips blank lines and lines starting with `#` or `;`, and a
repeated path keeps the last value.

## Options

| flag | on | does |
| --- | --- | --- |
| `--raw` | `json2prop` | writes strings bare instead of quoted |
| `--compact`, `-c` | `prop2json` | prints one line instead of indented JSON |
| `--skip-null-in-array`, `-s` | `prop2json` | leaves nulls out of arrays |
| `--help`, `-h` | both | prints the same text as this file |

## Arrays with holes in them

A property file names the elements it has and stays quiet about the rest, so a
rebuild has to invent something for the gaps. By default it writes a null, the
way a JSON array with a hole in it is spelled:

```sh
$ echo 'list[2]=x' | prop2json --compact
{"list":[null,null,"x"]}
```

`--skip-null-in-array` drops those nulls and closes the array up instead. A
value written as `null` goes the same way, since it lands in the same slot:

```sh
$ echo 'list[2]=x' | prop2json --compact -s
{"list":["x"]}
```

Object members written `null` are kept: `middleName=null` names a key the
document asked for, which is not the same thing as a gap.

The elements move down when nulls are dropped, so `list[2]` lands at `list[0]`
and the rebuilt array is no longer indexed by the numbers in the property file.
Turn the flag on when a reader cares about the members rather than where they
sit; leave it off when positions carry meaning, as they do for a fixed-shape
record such as `[lat, lon, altitude]`.

## Limits

* An object key holding `.`, `[`, `]`, `=`, `"` or a newline, or one that is
  empty, has no property spelling, so `json2prop` refuses the document rather
  than write a line that cannot be read back.
* Object keys come out in alphabetical order, in the properties and in the
  rebuilt JSON alike, which keeps the output stable and diffable.
* A top-level scalar such as `42` has no path to hang a value on and is
  refused.
* An empty top-level object or array flattens to nothing, so it comes back as
  `{}`.
* A property file that mixes a scalar with its own children (`a=1` next to
  `a.b=2`) is refused as a conflict.
* A path nesting deeper than 256 steps is refused, so a hostile property file
  cannot run the rebuild out of stack. JSON nesting past 128 levels is refused
  by the JSON parser before it ever gets that far.

## Tests

```sh
cargo test        # unit tests, including round trips over every shape
./roundtrip.sh    # runs both binaries over examples/*.json and checks that
                  # the properties and the document come back unchanged
```