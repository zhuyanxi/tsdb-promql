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

pub mod conformance;
pub mod error;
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

pub use error::{Error, Result};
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
