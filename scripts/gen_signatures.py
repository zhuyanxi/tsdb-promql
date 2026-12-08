#!/usr/bin/env python3
"""Generates src/semantics/signatures_table.rs from upstream's function table.

The table is data, not code: 91 functions with their argument types, return type,
variadic tail and experimental flag all come from `promql/parser/functions.go` at the
commit this crate was ported against. Typing them by hand would be 91 chances to be
wrong, and the errors would be invisible until a query that uses the function is
rejected for no reason.

Two fields are *not* in upstream's table, because they are not about types:
`drops_metric_name` and `samples`. Both are derived below from rules stated in the
output, so a reader can see what is evidence and what is doctrine.
"""

# Upstream's `Variadic` field is a count of *extra* arguments, not a position:
#   0  -> not variadic
#   n>0 -> at least len(ArgTypes)-1 arguments, at most that plus n
#   -1 -> at least len(ArgTypes)-1 argument, no upper bound
# Modelling it as "fixed prefix + tail type" would quietly accept `round(v, 1, 2)`.
import hashlib
import pathlib
import re
import subprocess
import sys

OWNER, REPO = "prometheus", "prometheus"
COMMIT = "ccdfcea89903f5966d3f6b73631f1b37f907dbeb"
PATH = "promql/parser/functions.go"
URL = f"https://raw.githubusercontent.com/{OWNER}/{REPO}/{COMMIT}/{PATH}"
CACHE = pathlib.Path("/tmp/prometheus-functions.go")

# Functions that only rearrange labels or report metadata: they do not change what a
# sample means, so the metric name survives. Everything else drops it — that rule is
# what `docs/compatibility.md` §5.2 records, and the corpus pins the two ends of it
# (`last_over_time` keeps, `sum_over_time` drops).
# Each entry is either backed by a corpus expectation or by the shape of the function;
# saying which is which is the difference between a rule and a guess. `timestamp` was in
# this list as a guess, and the corpus refutes it: `timestamp(metric{job="1"} @ 10)` is
# expected as `{job="1"} 10` — the value is derived from the sample, so the name goes,
# exactly like `rate`.
KEEP_NAME = {
    # Corpus: `sort(http_requests)` -> `http_requests{…}`.
    "sort",
    # Corpus: `sort_desc(http_requests)` -> `http_requests{…}`.
    "sort_desc",
    # Same family as `sort`: the samples are the same, only their order changed.
    "sort_by_label",
    "sort_by_label_desc",
    # Corpus: `label_join(testmetric, …)` -> `testmetric{…}`.
    "label_join",
    # The sample is unchanged and only a label is rewritten; the name is part of neither.
    "label_replace",
    # Corpus: `info(metric)` -> `metric{…}`.
    "info",
    # Corpus: `last_over_time({__name__=~"data…"}[2m])` -> `data{type="numbers"} 3`.
    "last_over_time",
}

# Functions the corpus evaluates with histogram samples. Evidence, not doctrine: a
# function missing here is "no histogram evidence yet", not "cannot take histograms".
HISTOGRAM = {
    "rate",
    "irate",
    "increase",
    "delta",
    "idelta",
    "avg_over_time",
    "sum_over_time",
    "count_over_time",
    "last_over_time",
    "first_over_time",
    "histogram_quantile",
    "histogram_count",
    "histogram_sum",
    "histogram_avg",
    "histogram_stddev",
    "histogram_stdvar",
    "histogram_fraction",
}


def source() -> str:
    if "--refresh" not in sys.argv and CACHE.exists():
        return CACHE.read_text()
    vendored = pathlib.Path(
        "/Users/pingli/.cargo/git/checkouts/promql-rs-3a2911e2b050d0f3/4c2c530/"
        "promql-parser/upstream/functions.go"
    )
    if vendored.exists():
        print(f"reading {vendored}", file=sys.stderr)
        CACHE.write_text(vendored.read_text())
        return CACHE.read_text()
    print(f"downloading {URL}", file=sys.stderr)
    result = subprocess.run(
        ["curl", "-sS", "-m", "60", URL], capture_output=True, text=True, check=True
    )
    if "package parser" not in result.stdout:
        raise SystemExit("download did not look like a Go source file")
    CACHE.write_text(result.stdout)
    return result.stdout


ARG = {
    "ValueTypeVector": "ValueType::InstantVector",
    "ValueTypeMatrix": "ValueType::RangeVector",
    "ValueTypeScalar": "ValueType::Scalar",
    "ValueTypeString": "ValueType::String",
}


def parse(text: str) -> list:
    blocks = re.finditer(r'"([a-z_0-9]+)": \{(.*?)\n\t\},', text, re.S)
    entries = []
    for block in blocks:
        name, body = block.group(1), block.group(2)
        args = re.search(r"ArgTypes:\s*\[\]ValueType\{(.*?)\}", body, re.S)
        if not args:
            raise SystemExit(f"{name}: no ArgTypes")
        arg_types = [a.strip() for a in args.group(1).split(",") if a.strip()]
        result = re.search(r"ReturnType:\s*(ValueType\w+)", body)
        if not result:
            raise SystemExit(f"{name}: no ReturnType")
        variadic = re.search(r"Variadic:\s*(-?\d+)", body)
        experimental = bool(re.search(r"Experimental:\s*true", body))
        entries.append(
            {
                "name": name,
                "args": arg_types,
                "variadic": int(variadic.group(1)) if variadic else None,
                "result": result.group(1),
                "experimental": experimental,
            }
        )
    return sorted(entries, key=lambda entry: entry["name"])


def render(entries: list, digest: str) -> str:
    out = []
    add = out.append
    add("//! The function table, generated — do not edit.")
    add("//!")
    add("//! Source: `promql/parser/functions.go` at")
    add(f"//! `{COMMIT}`, sha256 `{digest[:32]}…`,")
    add("//! via `scripts/gen_signatures.py`. Run that script to refresh; the diff is the review.")
    add("//!")
    add("//! `drops_metric_name` and `samples` are this crate's own fields:")
    add("//! * a function drops `__name__` unless it only rearranges labels or reports")
    add("//!   metadata (`docs/compatibility.md` §5.2) — the rule the corpus pins at both ends;")
    add("//! * `samples` records which sample kinds the function is *known* to accept. A")
    add("//!   function marked float-only is one with no histogram evidence yet, not one")
    add("//!   that cannot take a histogram: the corpus is the only source with standing here.")
    add("")
    add("use super::{SampleSupport, Signature, Variadic};")
    add("use crate::syntax::ValueType;")
    add("")
    add(f"/// All {len(entries)} functions, sorted by name for the lookup.")
    add("pub(super) const ENTRIES: &[Signature] = &[")
    for entry in entries:
        args = ", ".join(ARG[arg] for arg in entry["args"])
        result = ARG[entry["result"]]
        variadic = entry["variadic"]
        if not variadic:
            variadic_text = "Variadic::Fixed"
        elif variadic < 0:
            variadic_text = "Variadic::Unbounded"
        else:
            variadic_text = f"Variadic::Bounded {{ max_extra: {variadic} }}"
        samples = (
            "SampleSupport::FloatAndHistogram"
            if entry["name"] in HISTOGRAM
            else "SampleSupport::FloatOnly"
        )
        drops = "false" if entry["name"] in KEEP_NAME else "true"
        add("    Signature {")
        add(f"        name: \"{entry['name']}\",")
        add(f"        arguments: &[{args}],")
        add(f"        variadic: {variadic_text},")
        add(f"        result: {result},")
        add(f"        drops_metric_name: {drops},")
        add(f"        samples: {samples},")
        add(f"        experimental: {'true' if entry['experimental'] else 'false'},")
        add("    },")
    add("];")
    add("")
    return "\n".join(out)


def main() -> None:
    text = source()
    entries = parse(text)
    digest = hashlib.sha256(text.encode()).hexdigest()
    target = pathlib.Path("src/semantics/signatures_table.rs")
    target.write_text(render(entries, digest))
    experimental = sum(1 for entry in entries if entry["experimental"])
    print(
        f"wrote {target}: {len(entries)} functions ({experimental} experimental), "
        f"source sha256 {digest[:16]}…"
    )


if __name__ == "__main__":
    main()
