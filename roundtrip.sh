#!/usr/bin/env bash
# Round-trip check: JSON -> properties -> JSON -> properties must come back
# to the same properties, and to the same document when a JSON differ is
# available. Run it with `./roundtrip.sh`.
set -euo pipefail

cd "$(dirname "$0")"
cargo build --quiet

J2P=target/debug/json2prop
P2J=target/debug/prop2json
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

status=0
for file in examples/*.json; do
    name=$(basename "$file" .json)

    "$J2P" "$file" > "$work/$name.props"
    "$P2J" "$work/$name.props" > "$work/$name.json"
    "$J2P" "$work/$name.json" > "$work/$name.props2"

    if ! diff -q "$work/$name.props" "$work/$name.props2" >/dev/null; then
        echo "FAILED $name: the properties differ after a round trip"
        diff -u "$work/$name.props" "$work/$name.props2" | head -30
        status=1
        continue
    fi

    if command -v python3 >/dev/null; then
        if ! python3 -c 'import json,sys; a=json.load(open(sys.argv[1])); b=json.load(open(sys.argv[2])); sys.exit(0 if a==b else 1)' "$file" "$work/$name.json"; then
            echo "FAILED $name: the rebuilt document is not equal to the original"
            status=1
            continue
        fi
    fi

    echo "ok       $name"
done

exit $status