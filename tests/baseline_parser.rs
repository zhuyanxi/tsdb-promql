//! P2.0 baseline: what `promql-rs 0.1.1` parses, and what it does not.
//!
//! This is a *pinning* test, not an aspiration. If a future `promql-rs` starts
//! accepting `foo:bar:baz` or stops panicking on `time()`, this file fails and
//! `docs/baseline.md` has to be re-measured — which is exactly what should
//! happen, because the compatibility statement downstream depends on it.

use tsdb_promql::parse::parse_expression;

/// Expressions the pinned parser handles and the evaluator may therefore see.
#[test]
fn the_parser_accepts_the_syntax_the_task_list_covers() {
    let accepted = [
        // Selectors and matchers.
        "up",
        r#"up{job="api"}"#,
        r#"up{job!="api"}"#,
        r#"up{job=~"api|web"}"#,
        r#"up{job!~"api.*"}"#,
        r#"{__name__=~"up|down"}"#,
        // Range vectors, offsets and the @ modifier.
        "up[5m]",
        "up offset 1h",
        "up offset 1h30m",
        "up @ 1700000000",
        "up @ start()",
        "up @ end()",
        "up[5m] offset 1h",
        // Functions the task list names.
        "rate(http_requests_total[5m])",
        "increase(http_requests_total[1h])",
        "irate(x[5m])",
        "delta(gauge[10m])",
        "resets(x[1h])",
        "histogram_quantile(0.9, rate(x_bucket[5m]))",
        "avg_over_time(x[5m])",
        // Aggregations, in both modifier positions.
        "sum(x)",
        "sum by (job) (x)",
        "sum(x) by (job)",
        "sum without (instance) (x)",
        "sum(x) without (instance)",
        "topk(3, x)",
        "bottomk(3, x)",
        "count_values(\"v\", x)",
        "quantile(0.5, x)",
        // Scalars and literals.
        "1",
        "1e3",
        "0x10",
        "Inf",
        "NaN",
        "-Inf",
    ];
    for expression in accepted {
        parse_expression(expression)
            .unwrap_or_else(|error| panic!("{expression} should parse: {error}"));
    }
}

/// Syntax the pinned parser rejects. Recorded so the gap list stays honest.
#[test]
fn the_parser_rejects_these_known_forms() {
    let rejected = [
        // Colons are legal in Prometheus metric names (recording rules).
        "foo:bar:baz",
        // Quoted label names were added in Prometheus 2.x.
        r#"up{"job"="api"}"#,
        // Negative offsets.
        "up offset -5m",
        // Plain syntax errors.
        "sum(",
        "up{",
        "unknown_function(x)",
    ];
    for expression in rejected {
        let error = parse_expression(expression)
            .err()
            .unwrap_or_else(|| panic!("{expression} should not parse"));
        // Assert the category, not the message: TSDB-14 made "which stage refused"
        // the stable contract, and a message is allowed to be reworded.
        assert!(error.is_parse(), "{expression}: {error}");
    }
}

/// Zero-argument functions make `promql-rs` panic. The guard must turn that into
/// an error, and the error must say so, otherwise the failure looks like a
/// syntax error to whoever gets the message.
#[test]
fn zero_argument_functions_are_reported_as_an_upstream_panic() {
    for expression in ["time()", "pi()"] {
        let error = parse_expression(expression).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("panicked"),
            "{expression} should report the upstream panic, got {message}"
        );
    }
}

/// The AST of a selector keeps the metric name and the matchers apart; this is
/// what `matcher_adapter` then folds back together.
#[test]
fn a_selector_keeps_metric_and_matchers_apart_in_the_ast() {
    let expr = parse_expression(r#"up{job="api"}"#).unwrap();
    match expr {
        promql_rs::ast::Expr::VectorSelector(selector) => {
            assert_eq!(selector.metric, "up");
            assert_eq!(selector.label_matchers.len(), 1);
            assert_eq!(selector.label_matchers[0].name, "job");
            assert_eq!(selector.label_matchers[0].value, "api");
        }
        other => panic!("expected a vector selector, got {other:?}"),
    }
}

/// A range selector wraps the vector selector and carries the window.
#[test]
fn a_matrix_selector_carries_its_window() {
    let expr = parse_expression("up[5m]").unwrap();
    match expr {
        promql_rs::ast::Expr::MatrixSelector(selector) => {
            assert_eq!(selector.range.as_millis(), 300_000);
        }
        other => panic!("expected a matrix selector, got {other:?}"),
    }
}

/// `rate()` is a function call whose argument is the matrix selector; the
/// evaluator relies on this shape.
#[test]
fn rate_wraps_a_matrix_selector() {
    let expr = parse_expression("rate(up[5m])").unwrap();
    match expr {
        promql_rs::ast::Expr::FunctionCall(call) => {
            assert_eq!(call.func.name, "rate");
            assert_eq!(call.args.len(), 1);
            assert!(matches!(
                call.args[0],
                promql_rs::ast::Expr::MatrixSelector(_)
            ));
        }
        other => panic!("expected a function call, got {other:?}"),
    }
}
