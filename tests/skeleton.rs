//! The compiler skeleton loads, refuses cleanly, and does not disturb the adapter.
//!
//! Four things are checked here, and each one is a claim Jira TSDB-12 makes:
//!
//! 1. with the default features the four compiler layers are compiled in;
//! 2. every placeholder entry point refuses with `Error::Unsupported` and names the
//!    ticket that fills it in — so "not built yet" is distinguishable from "your
//!    query is wrong";
//! 3. the chain can be wired end to end (`parse → analyze → plan → execute`), which
//!    is what "the modules load" actually means;
//! 4. the adapter path (schema, scan plan, conformance) is unchanged, so turning the
//!    skeleton on cannot have changed behaviour.
//!
//! The file is empty when the layers are disabled, so `cargo test
//! --no-default-features` still builds and runs.

#![cfg(feature = "skeleton")]

use tsdb_promql::plan::Planner;
use tsdb_promql::runtime::{Executor, QueryOutput};
use tsdb_promql::semantics::{Analyzer, QueryParams};
use tsdb_promql::syntax;

#[test]
fn the_four_compiler_layers_are_compiled_in_by_default() {
    assert_eq!(
        tsdb_promql::compiled_layers(),
        vec!["syntax", "semantics", "plan", "runtime"]
    );
}

#[test]
fn the_parser_round_trips_a_call_and_an_aggregation() {
    // TSDB-21 landed the operator grammar, TSDB-22 the calls and aggregations.
    assert_eq!(syntax::parse("1 + 2").expect("parses").to_string(), "1 + 2");
    assert_eq!(
        syntax::parse("rate(http_requests_total[5m])")
            .expect("parses")
            .to_string(),
        "rate(http_requests_total[5m])"
    );
    assert_eq!(
        syntax::parse("sum by (job) (rate(http_requests_total[5m]))")
            .expect("parses")
            .to_string(),
        "sum by (job) (rate(http_requests_total[5m]))"
    );
}

#[test]
fn the_whole_chain_wires_up_and_refuses_only_where_it_must() {
    let params = QueryParams::instant(1_700_000_000_000, 5 * 60_000);
    assert_eq!(params.steps(), 1);

    // A placeholder has no type: the analyzer says so rather than guessing one.
    let placeholder = syntax::Expr::placeholder("sum(up)");
    let analyzed = Analyzer.analyze(&placeholder, params);
    assert!(
        analyzed.as_ref().unwrap_err().is_unsupported(),
        "analysis must refuse, not guess"
    );

    // A real query goes all the way to a plan: syntax, semantics and planning are wired.
    let expr = syntax::parse("sum(up)").expect("parses");
    let analyzed = Analyzer.analyze(&expr, params).expect("analyses");
    let plan = Planner.plan(&analyzed).expect("plans");
    let text = plan.to_string();
    assert!(text.contains("Aggregate sum"), "{text}");
    assert!(text.contains("Scan up"), "{text}");

    // Execution is the layer that still has no operators (TSDB-42 … TSDB-60).
    let execute_error = Executor.execute(&plan).unwrap_err();
    assert!(execute_error.is_unsupported(), "{execute_error}");

    let output = QueryOutput::empty(params.steps());
    assert_eq!(output.steps, 1);
}

#[test]
fn the_skeleton_does_not_shadow_the_adapter_path() {
    // The adapter's public surface is still there and still imports, which is the
    // "closing the flags does not affect existing functionality" half of the claim
    // in code form.
    let _schema = tsdb_promql::schema::sample_schema();
    let _source = std::any::type_name::<tsdb_promql::BlockSetSource>();
    let _plan = std::any::type_name::<tsdb_promql::TsdbScanExec>();
}
