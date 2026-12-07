#!/usr/bin/env python3
"""Freezes the corpus parse gate: the expressions the corpus needs and the old parser refused.

`target/parser-failures.txt` is written by `examples/official_conformance.rs` and lives in
`target/`, which is not committed. A gate that depends on an uncommitted file is not a
gate, so this script copies it into `tests/data/corpus-parse-gate.json` with provenance.

The list is a *fixed regression set*, not a live view of the corpus: it records what was
hard on the day it was taken, and it must keep getting easier. Adding to it is fine;
removing an entry needs the expression to parse, which the gate checks anyway.
"""

import hashlib
import json
import pathlib
import sys

SOURCE = pathlib.Path("target/parser-failures.txt")


def main() -> None:
    path = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else SOURCE
    if not path.exists():
        raise SystemExit(
            f"{path} is missing; run `cargo run --release --example official_conformance -- "
            f"<corpus>` first, which writes it"
        )
    expressions = [line for line in path.read_text().splitlines() if line.strip()]
    if not expressions:
        raise SystemExit(f"{path} is empty; an empty gate would pass every check")

    unique = sorted(set(expressions))
    digest = hashlib.sha256("\n".join(unique).encode()).hexdigest()
    fixture = {
        "provenance": {
            "source": str(path),
            "expressions": len(unique),
            "sha256": digest,
            "generated_by": "scripts/gen_corpus_gate.py",
        },
        "expressions": unique,
    }
    target = pathlib.Path("tests/data/corpus-parse-gate.json")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n")
    print(f"wrote {target}: {len(unique)} expressions, sha256 {digest[:16]}…")


if __name__ == "__main__":
    main()
