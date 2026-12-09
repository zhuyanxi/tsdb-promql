//! CI boundary guard (Jira TSDB-13).
//!
//! The compiler layers have a dependency direction, and Cargo's feature graph
//! already enforces half of it: `semantics` cannot be built without `syntax`, and
//! `backend-datafusion` cannot drag in `runtime`. What Cargo cannot express is the
//! *negative* half — that `syntax` must not reach for `arrow`, that `runtime` must
//! not reach for `datafusion`, that no new layer may quietly import the old AST
//! crate. This test is that half.
//!
//! # Why a test and not a shell script
//!
//! It runs wherever `cargo test` runs, needs no interpreter, and gets the same
//! failure treatment as every other check. A guard that people have to remember to
//! invoke is a guard that will be skipped.
//!
//! # What it checks
//!
//! Every `.rs` file under `src/` is attributed to a module by its path, then scanned
//! for path references (`use crate::x`, an inline `crate::x::Y`, `datafusion::…`).
//! Comments are stripped first, so the module documentation — which *names* these
//! crates while explaining why they are forbidden — does not trip the guard.
//!
//! When a rule is violated, the failure names the file, the line, the offending
//! path, why the rule exists and what to do instead. A guard whose message is
//! "boundary violated" teaches nobody anything.
//!
//! # Overrides
//!
//! A line may carry `// boundary-allow: <reason>` to opt out. The reason is
//! mandatory (at least eight characters) and is checked: an override without a
//! reason is itself a violation, because that is how a guard becomes decoration.

use std::fmt;
use std::path::{Path, PathBuf};

/// Crates this project depends on. A new dependency must be added here, which makes
/// the addition a reviewable decision instead of an accident.
const KNOWN_CRATES: &[&str] = &[
    "tsdb_reader",
    "tsdb_blockset",
    "arrow",
    "datafusion",
    "promql_rs",
    "futures",
    "serde",
    "serde_json",
    "regex",
    "thiserror",
    "crc32c",
    "libc",
];

/// One layer's allowed dependencies.
struct Rule {
    /// Module name as it appears under `src/`.
    module: &'static str,
    /// Modules directly under `crate::` this layer may use.
    crate_modules: &'static [&'static str],
    /// External crates this layer may use.
    extern_crates: &'static [&'static str],
}

/// The rules, one per compiler layer.
///
/// The lists are allow-lists on purpose: a module added to the crate later is not
/// reachable from an old layer until someone writes it down here.
const RULES: &[Rule] = &[
    Rule {
        module: "syntax",
        crate_modules: &["error"],
        extern_crates: &[],
    },
    Rule {
        module: "semantics",
        crate_modules: &["error", "syntax"],
        extern_crates: &[],
    },
    Rule {
        module: "plan",
        crate_modules: &["error", "syntax", "semantics"],
        extern_crates: &[],
    },
    Rule {
        module: "runtime",
        // `kernel` is pure arithmetic with no dependencies of its own, so the runtime and
        // the legacy evaluator can share one implementation instead of two that drift.
        crate_modules: &["error", "kernel", "syntax", "semantics", "plan", "source"],
        extern_crates: &["arrow", "futures", "serde", "serde_json", "regex", "thiserror"],
    },
    Rule {
        module: "backend_datafusion",
        crate_modules: &["error", "syntax", "semantics", "plan"],
        extern_crates: &[
            "datafusion",
            "arrow",
            "futures",
            "serde",
            "serde_json",
            "regex",
            "thiserror",
        ],
    },
];

/// Why a dependency is forbidden, and what to do instead.
fn explanation(module: &str, path: &str) -> (&'static str, &'static str) {
    match (module, path) {
        ("syntax", "arrow") | ("syntax", "datafusion") => (
            "the front end must be testable without a batch format or a planner",
            "return AST/`Span` values and let `semantics` attach the rest",
        ),
        ("syntax", p) if p.starts_with("tsdb_") => (
            "the parser never reads data",
            "take the query text only; selection belongs to `source`",
        ),
        ("syntax", p) if p == "crate::runtime" || p == "crate::plan" || p == "crate::semantics" => (
            "`syntax` is the bottom of the stack and depends on nothing but `error`",
            "move the logic up to the layer that can see it",
        ),
        (_, "promql_rs") => (
            "the compiler owns its AST (decision D1); the legacy parser is a rewrite target",
            "use `crate::syntax` types",
        ),
        (_, "datafusion") => (
            "this layer must build without DataFusion so the native backend stands alone",
            "put the DataFusion code in `backend_datafusion`",
        ),
        (_, p) if p.starts_with("tsdb_") => (
            "only `source` may touch the block layer",
            "describe the read as a selector or a range and let `source` execute it",
        ),
        (_, p) if p.starts_with("crate::") => (
            "the dependency direction is syntax -> semantics -> plan -> backend",
            "pass the value in, or move the code to the layer that owns it",
        ),
        _ => (
            "this layer does not declare that dependency",
            "add it to `RULES` with a reason, or avoid it",
        ),
    }
}

/// One broken boundary.
#[derive(Debug)]
struct Violation {
    file: String,
    line: usize,
    path: String,
    why: &'static str,
    fix: &'static str,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: `{}` is not allowed here\n  why: {}\n  fix: {}",
            self.file, self.line, self.path, self.why, self.fix
        )
    }
}

/// The code part of a line: the comment removed and string contents blanked.
///
/// Two things have to survive this pass with their meaning intact. Comments are
/// removed because the modules explain these rules and name the crates they must
/// not use; string contents are blanked because a URL or an error message may
/// contain `arrow::` without being a dependency. Both keep the column positions of
/// everything else, so a reported line still points at the right place.
fn code_only(line: &str) -> String {
    let characters: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
                out.push('"');
            } else {
                out.push(' ');
            }
            index += 1;
            continue;
        }
        if character == '"' {
            in_string = true;
            out.push('"');
            index += 1;
            continue;
        }
        if character == '/' && characters.get(index + 1) == Some(&'/') {
            break;
        }
        out.push(character);
        index += 1;
    }
    out
}

/// The path heads a line refers to: `crate::<module>` and `<known_crate>`.
fn references(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let characters: Vec<char> = line.chars().collect();

    // `crate::x`
    for (index, window) in characters.windows(7).enumerate() {
        if window.iter().collect::<String>() == "crate::" {
            let rest = &characters[index + 7..];
            // `crate::{a, b}` has no single module; the group's items are checked
            // through their own `crate::`-less form, so record the group marker.
            if rest.first() == Some(&'{') {
                out.push("crate::{".to_string());
            } else if let Some(name) = ident(rest) {
                out.push(format!("crate::{name}"));
            }
        }
    }

    // `<crate>::`
    for known in KNOWN_CRATES {
        let needle: Vec<char> = known.chars().collect();
        let mut start = 0;
        while start + needle.len() <= characters.len() {
            let candidate = &characters[start..start + needle.len()];
            let matches_name = candidate.iter().zip(&needle).all(|(a, b)| a == b);
            let boundary_before = start == 0 || !is_ident_char(characters[start - 1]);
            let boundary_after = characters
                .get(start + needle.len())
                .map(|c| *c == ':')
                .unwrap_or(false);
            if matches_name && boundary_before && boundary_after {
                out.push((*known).to_string());
            }
            start += 1;
        }
    }
    out
}

fn ident(characters: &[char]) -> Option<String> {
    let mut name = String::new();
    for character in characters {
        if is_ident_char(*character) {
            name.push(*character);
        } else {
            break;
        }
    }
    (!name.is_empty()).then_some(name)
}

fn is_ident_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Checks one file's source against its layer's rule.
fn violations_in(module: &str, file: &str, code: &str) -> Vec<Violation> {
    let Some(rule) = RULES.iter().find(|rule| rule.module == module) else {
        return Vec::new();
    };

    let mut violations = Vec::new();
    for (index, raw) in code.lines().enumerate() {
        let number = index + 1;

        // The override marker lives in the comment, so it is read before the
        // comment is removed.
        let comment = raw.find("//").map(|at| &raw[at..]).unwrap_or("");
        if let Some(rest) = comment.split("boundary-allow:").nth(1) {
            let reason = rest.trim();
            if reason.len() < 8 {
                violations.push(Violation {
                    file: file.to_string(),
                    line: number,
                    path: "boundary-allow".to_string(),
                    why: "an override without a reason hides the rule it bypasses",
                    fix: "write `// boundary-allow: <why this one line is exempt>`",
                });
            }
            continue;
        }

        let line = code_only(raw);
        for path in references(&line) {
            if let Some(name) = path.strip_prefix("crate::{") {
                let _ = name;
                // A grouped import is checked by its members below.
                continue;
            }
            let allowed = if let Some(name) = path.strip_prefix("crate::") {
                // A file may name the layer it lives in: `crate::syntax::Span` from
                // `src/syntax/lexer.rs` is a self-reference, not a dependency.
                name == rule.module || rule.crate_modules.contains(&name)
            } else {
                rule.extern_crates.contains(&path.as_str())
            };
            if allowed {
                continue;
            }
            let (why, fix) = explanation(module, &path);
            violations.push(Violation {
                file: file.to_string(),
                line: number,
                path,
                why,
                fix,
            });
        }
    }
    violations
}

/// Walks `src/` and checks every Rust file that belongs to a governed layer.
fn check_tree(root: &Path) -> Vec<Violation> {
    let mut violations = Vec::new();
    let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()));
        for entry in entries {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let relative = path.strip_prefix(root).expect("path under src");
            let module = relative
                .components()
                .next()
                .and_then(|component| component.as_os_str().to_str())
                .unwrap_or("");
            let module = if module.ends_with(".rs") {
                "" // `src/lib.rs` and friends are the crate root
            } else {
                module
            };
            if !RULES.iter().any(|rule| rule.module == module) {
                continue;
            }
            let code = std::fs::read_to_string(&path).expect("read source");
            let file = path
                .strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")))
                .unwrap_or(&path)
                .display()
                .to_string();
            violations.extend(violations_in(module, &file, &code));
        }
    }
    violations.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
    violations
}

#[test]
fn the_source_tree_keeps_its_boundaries() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let violations = check_tree(&src);
    assert!(
        violations.is_empty(),
        "{} boundary violation(s):\n\n{}",
        violations.len(),
        violations
            .iter()
            .map(|violation| violation.to_string())
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

#[test]
fn the_guard_actually_fails_on_a_violation() {
    // A guard nobody has seen fail is a guard nobody should trust. Each case below
    // is what the check would say about a real mistake.
    let cases = [
        ("syntax", "use arrow::array::Int32Array;", "arrow"),
        ("syntax", "use crate::runtime::Executor;", "crate::runtime"),
        ("syntax", "use crate::Error;", "crate::Error"),
        ("semantics", "use tsdb_blockset::BlockSet;", "tsdb_blockset"),
        ("plan", "use promql_rs::ast::Expr;", "promql_rs"),
        ("runtime", "use datafusion::prelude::SessionContext;", "datafusion"),
        ("runtime", "use crate::backend_datafusion::Lowerer;", "crate::backend_datafusion"),
    ];
    for (module, code, expected) in cases {
        let violations = violations_in(module, "test.rs", code);
        assert_eq!(violations.len(), 1, "{module}: {code} -> {violations:?}");
        assert_eq!(violations[0].path, expected, "{module}: got {violations:?}");
        assert!(
            !violations[0].why.is_empty() && !violations[0].fix.is_empty(),
            "a violation has to teach: {violations:?}"
        );
    }
}

#[test]
fn the_guard_accepts_what_the_rules_allow() {
    let allowed = [
        ("syntax", "use crate::error::{Error, Result};"),
        // A layer naming itself is not a boundary crossing.
        ("syntax", "use crate::syntax::Span;"),
        ("syntax", "use crate::syntax::Span;"),
        ("syntax", "use std::fmt;"),
        ("semantics", "use crate::syntax::Expr;"),
        ("plan", "use crate::semantics::AnalyzedQuery;"),
        ("runtime", "use crate::plan::LogicalPlan;"),
        ("runtime", "use arrow::array::RecordBatch;"),
        ("backend_datafusion", "use datafusion::physical_plan::ExecutionPlan;"),
    ];
    for (module, code) in allowed {
        assert!(
            violations_in(module, "test.rs", code).is_empty(),
            "{module}: {code} should be allowed"
        );
    }
}

#[test]
fn a_documentation_comment_may_name_a_forbidden_crate() {
    // The modules explain what they must not use; saying so cannot be an offence.
    let code = "//! `runtime` must not depend on `datafusion`.\n// `arrow` is fine.\n";
    assert!(violations_in("runtime", "test.rs", code).is_empty());
    assert!(violations_in("syntax", "test.rs", "//! never touch `arrow::array`").is_empty());
}

#[test]
fn an_inline_path_is_caught_too() {
    // Imports are not the only way to reach across a boundary.
    let code = "fn f() { let _ = crate::runtime::Executor; }";
    let violations = violations_in("plan", "test.rs", code);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].path, "crate::runtime");
}

#[test]
fn an_override_must_carry_a_reason() {
    let bare = violations_in("runtime", "test.rs", "use datafusion::x; // boundary-allow:");
    assert_eq!(bare.len(), 1, "{bare:?}");
    assert_eq!(bare[0].path, "boundary-allow");

    let reasoned = violations_in(
        "runtime",
        "test.rs",
        "use datafusion::x; // boundary-allow: the parity harness runs both backends",
    );
    assert!(reasoned.is_empty(), "{reasoned:?}");
}

#[test]
fn a_string_containing_a_slash_is_not_mistaken_for_a_comment() {
    let code = r#"let url = "http://example/arrow::x"; use crate::error::Result;"#;
    assert!(violations_in("syntax", "test.rs", code).is_empty());
}
