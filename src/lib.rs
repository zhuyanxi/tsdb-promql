//! PromQL over immutable Prometheus TSDB blocks.
//!
//! `tsdb-promql` is the third crate of a stack: [`tsdb_reader`] reads one block,
//! [`tsdb_blockset`] presents many blocks as one logical data set, and this crate
//! exposes that data set to a PromQL engine as a [`source::SeriesSource`], in
//! Arrow batches, behind a DataFusion [`execution_plan::TsdbScanExec`] scan.
//!
//! ```text
//! PromQL AST ──► TsdbSeriesSource ──► BlockSet ──► SampleStream
//!                     │                              │
//!              matcher + range                 Arrow RecordBatch
//!                     │                              │
//!                     └──────► DataFusion plan ◄─────┘
//! ```
//!
//! # Layers (Jira TSDB-12)
//!
//! Alongside the adapter path above, this crate is growing into an independent
//! PromQL compiler: text in, Arrow batches out, with DataFusion as one of two
//! interchangeable execution backends. The layers are behind feature flags so a
//! build can contain exactly the part it needs, and the flags encode the dependency
//! direction rather than leaving it to convention:
//!
//! ```text
//! syntax ──► semantics ──► plan ──┬──► runtime              (no DataFusion)
//!                                 └──► backend-datafusion   (optional)
//! ```
//!
//! | Feature | Modules | Must not depend on |
//! |---|---|---|
//! | `syntax` | `syntax` | arrow, datafusion, the block layer |
//! | `semantics` | `semantics` | arrow, datafusion, the block layer |
//! | `plan` | `plan` | arrow, datafusion, the block layer |
//! | `runtime` | `runtime` | datafusion |
//! | `backend-datafusion` | `backend_datafusion` | the native runtime |
//! | `skeleton` (default) | the four compiler layers above | — |
//!
//! The table names modules as code rather than as links: with the flags off they do
//! not exist, and this documentation has to build in every configuration.
//!
//! Every module in this group is a **skeleton**: it carries the contracts and
//! placeholder implementations agreed in TSDB-12, and each operation refuses with
//! [`Error::Unsupported`] naming the Jira item that will fill it in. Turning the
//! flags off (`--no-default-features`) reproduces the pre-refactor crate exactly;
//! turning them on adds types and refusals, never behaviour. The adapter path
//! described above is unaffected either way.
//!
//! # What is here
//!
//! * [`matcher_adapter`] — a PromQL selector becomes a matcher list, including
//!   the "all matchers match the empty string" validity rule;
//! * [`hints`] — selector time hints become the physical `[start, end)` range the
//!   block set reads, with the half-open window Prometheus actually uses;
//! * [`source`] — the adapter itself: lazy, cancellable, error-propagating;
//! * [`schema`] / [`sample_adapter`] — the Arrow contract, lossless for
//!   timestamps, values and integer histogram counts;
//! * [`partition`] — how series are split over partitions without splitting one;
//! * [`parse`](mod@parse) — the panic-safe front door to `promql-rs` (gap G1);
//! * [`execution_plan`] — a DataFusion `ExecutionPlan` over the block set;
//! * [`conformance`] — a runner for Prometheus `.test` files that produces a
//!   machine-readable report;
//! * [`query`] — a bounded reference evaluator for the PromQL subset this crate
//!   supports, used to verify the adapter end to end (see `docs/baseline.md`,
//!   decision D1).
//!
//! # Guarantees
//!
//! 1. the version pins in `Cargo.toml` are exact (`tsdb-reader =0.3.0`,
//!    `tsdb-blockset =0.1.1`, `promql-rs =0.1.1`);
//! 2. no PromQL semantics are pushed down into the reader or the block set;
//! 3. a value is never silently converted: integer histograms stay integers, a
//!    stale marker stays a stale marker, an unsupported feature is an error;
//! 4. `tsdb-reader` and `tsdb-blockset` gain no PromQL, Arrow or DataFusion
//!    dependency from this crate.
//!
//! # What this crate is not
//!
//! It is not a Prometheus server: no scraping, no alerting, no rule evaluation,
//! no HTTP API, and no writes. See `docs/compatibility.md` for the exact PromQL
//! surface that is implemented and for the known gaps.

#![deny(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![forbid(unsafe_code)]

// The compiler layers. Order matters for readability only: the actual dependency
// direction is enforced by the feature graph in Cargo.toml (semantics enables
// syntax, plan enables semantics, and so on).
#[cfg(feature = "syntax")]
pub mod syntax;
#[cfg(feature = "semantics")]
pub mod semantics;
#[cfg(feature = "plan")]
pub mod plan;
#[cfg(feature = "runtime")]
pub mod runtime;
#[cfg(feature = "backend-datafusion")]
pub mod backend_datafusion;

// The adapter path: unchanged, and independent of the compiler features above.
pub mod conformance;
pub mod error;
pub mod kernel;
pub mod eval;
pub mod execution_plan;
pub mod hints;
pub mod matcher_adapter;
pub mod parse;
pub mod partition;
pub mod query;
pub mod sample_adapter;
pub mod schema;
pub mod source;
pub mod value;

pub use error::{Category, Error, Result};
pub use execution_plan::{Projection, TsdbScanExec};
pub use hints::{SelectHints, SelectKind, DEFAULT_LOOKBACK_MS};
pub use matcher_adapter::{convert_matcher, matchers_from_selector, SelectorMatchers};
pub use parse::parse_expression;
pub use partition::{PartitionScheme, PartitionStrategy};
pub use sample_adapter::{SampleBatch, SampleBatchBuilder};
pub use conformance::{ConformanceReport, Status, TestFile};
pub use query::{execute, parse, Query, QueryResult, MAX_RANGE_POINTS};
pub use source::{BlockSetSource, ScanOptions, SeriesCursor, SeriesSource, SeriesSamples};
pub use value::{InstantSample, RangeSeries, Value};

/// Which compiler layers this build contains, innermost first.
///
/// The list is the runtime answer to "what is compiled in"; it exists so callers
/// and tests can branch on it without scattering `cfg!` across the codebase, and so
/// a build with the layers disabled is visibly different from one without.
///
/// ```text
/// cargo run --features skeleton                  -> ["syntax", "semantics", "plan", "runtime"]
/// cargo run --no-default-features                -> []
/// cargo run --features backend-datafusion        -> ["syntax", "semantics", "plan", "backend-datafusion"]
/// ```
pub fn compiled_layers() -> Vec<&'static str> {
    let mut layers = Vec::new();
    if cfg!(feature = "syntax") {
        layers.push("syntax");
    }
    if cfg!(feature = "semantics") {
        layers.push("semantics");
    }
    if cfg!(feature = "plan") {
        layers.push("plan");
    }
    if cfg!(feature = "runtime") {
        layers.push("runtime");
    }
    if cfg!(feature = "backend-datafusion") {
        layers.push("backend-datafusion");
    }
    layers
}
