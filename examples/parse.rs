//! Parse a PromQL expression and print the AST, without touching any block.
//!
//! ```sh
//! cargo run --example parse -- 'sum(rate(http_requests_total[5m])) by (job)'
//! ```
//!
//! This is the smallest runnable example the P2.0 acceptance criteria ask for:
//! it exercises `promql-rs` through the panic-safe front door
//! (`tsdb_promql::parse::parse_expression`) and nothing else.

use std::process::ExitCode;

use tsdb_promql::parse::parse_expression;

fn main() -> ExitCode {
    let Some(expression) = std::env::args().nth(1) else {
        eprintln!("usage: parse <promql expression>");
        return ExitCode::FAILURE;
    };
    match parse_expression(&expression) {
        Ok(ast) => {
            println!("{ast:#?}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{expression}: {error}");
            ExitCode::FAILURE
        }
    }
}
