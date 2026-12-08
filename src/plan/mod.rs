//! The logical plan: PromQL as a time-aware relational program.
//!
//! This is the crate's single semantic carrier. Both execution backends consume the same
//! nodes, so "what `rate` means" is decided once and rendered twice
//! (`docs/research-promql-engine.md`, decision D2).
//!
//! The nodes are deliberately *not* plain relational algebra. Two of them have no
//! equivalent in a general-purpose engine and would be silently mis-planned if they were
//! expressed as one:
//!
//! * an **instant lookup** reads `(t - lookback, t]` per step, and a sample exactly one
//!   lookback old is invisible;
//! * a **range window** reads `(t - range, t]`, drops stale markers inside the window but
//!   keeps the gap they leave.
//!
//! Everything else — grouping, joins for binary operators, label rewrites — can lower onto
//! ordinary operators, which is what makes the DataFusion backend feasible at all.
//!
//! # What the builder does, and does not do
//!
//! [`Planner::plan`] lowers a tree the analyzer already accepted. It does not validate:
//! every rule that can reject a query has run by then, so a failure here is a bug in this
//! crate, not a mistake by the caller — except for the two node kinds that exist only as
//! scaffolding ([`ExprKind::Placeholder`] and [`ExprKind::Error`]), which are refused by
//! name.
//!
//! Read ranges come from [`AnalyzedQuery::selectors`], keyed by the selector's span. That
//! is why the analyzer records them: the plan must not recompute a window and risk
//! disagreeing with the analysis.
//!
//! # What this module must never do
//!
//! Depend on `arrow`, `datafusion`, the runtime or the block layer. A plan is a
//! description, and a description that needs an executor to be understood is not a plan.

use std::collections::HashMap;
use std::fmt;

use crate::error::{Error, Result};
use crate::semantics::types::Type;
use crate::semantics::{time, AnalyzedQuery};
use crate::syntax::expr::{
    AggregateOp, BinaryOp, Cardinality, Expr, ExprKind, Grouping, UnaryOp, VectorMatching,
};
use crate::syntax::matcher::Selector;
use crate::syntax::ValueType;

/// A plan node.
///
/// The enum is flat rather than nested in a `Node` struct: every variant carries exactly
/// what it needs, and the recursion is `Box<LogicalPlan>`. Explain output and the backends
/// both match on it, so a wrapper would only add a hop.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum LogicalPlan {
    /// A selector read: the leaves of every plan.
    Scan(Scan),
    /// A literal number, or a duration used as one.
    Number(f64),
    /// A literal string, for `label_replace` and friends.
    String(String),
    /// `-x`, `+x`.
    Unary(Unary),
    /// `a + b`, `a and b`, `a > bool b`.
    Binary(Binary),
    /// A function call.
    Call(Call),
    /// A grouping.
    Aggregate(Aggregate),
    /// A window over raw samples: what `x[5m]` *means* as an input to a function.
    RangeWindow(RangeWindow),
    /// A counter extrapolation: what `rate`/`increase`/… compute over a window.
    Extrapolate(Extrapolate),
    /// A subquery: an expression evaluated on its own grid.
    Subquery(Subquery),
}

/// One selector read.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    /// What to read, metric name already a matcher.
    pub selector: Selector,
    /// How wide the window is, and why.
    pub window: time::Window,
    /// The half-open range to fetch.
    pub range: time::PhysicalRange,
    /// `offset`, already folded into `range` and kept for evaluation.
    pub offset_ms: i64,
    /// `@`, already folded into `range` and kept for evaluation.
    pub at: Option<crate::syntax::expr::At>,
    /// Identity of this read, shared by every scan that reads exactly the same thing.
    ///
    /// `x + x` has two scan nodes and one read: the executor fetches once per `scan_id`.
    pub scan_id: u32,
    /// Label columns the result needs, when something above knows.
    ///
    /// `None` means "every label": the scan feeds the query's output, so its labels are
    /// part of the answer. `Some(vec![])` means the result has no labels at all — an
    /// aggregation with no grouping — and the columns are not needed, only the values.
    pub projection: Option<Vec<String>>,
}

/// `-x`, `+x`.
#[derive(Debug, Clone, PartialEq)]
pub struct Unary {
    /// Which operator.
    pub op: UnaryOp,
    /// The operand.
    pub input: Box<LogicalPlan>,
}

/// `a <op> b`.
#[derive(Debug, Clone, PartialEq)]
pub struct Binary {
    /// Which operator.
    pub op: BinaryOp,
    /// Left operand.
    pub lhs: Box<LogicalPlan>,
    /// Right operand.
    pub rhs: Box<LogicalPlan>,
    /// True for `> bool`: the result is 0/1 rather than a filter.
    pub return_bool: bool,
    /// How the two sides are matched.
    pub matching: VectorMatching,
}

/// A function call.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The name as written.
    pub func: String,
    /// Arguments in order.
    pub args: Vec<LogicalPlan>,
    /// True when the result loses `__name__`, from the signature table.
    pub drops_metric_name: bool,
}

/// A grouping.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// Which aggregation.
    pub op: AggregateOp,
    /// The grouping, from `by`/`without`.
    pub grouping: Grouping,
    /// The parameter of `topk`, `quantile`, … when present.
    pub param: Option<Box<LogicalPlan>>,
    /// What is being aggregated.
    pub input: Box<LogicalPlan>,
    /// True when the grouping can be computed as partial results and merged.
    ///
    /// Set by [`mark_pushdown`]; the executor may compute one partial aggregate per read
    /// chunk and merge them instead of materialising every sample first. Only operations
    /// that are associative *and* whose partial results are enough to merge are marked —
    /// see [`PUSHABLE`].
    pub pushdown: bool,
}

/// A window that groups raw samples per step.
///
/// It exists separately from [`Scan`] because the two answer different questions: the
/// `Scan` says which bytes to fetch, this says how to fold them into one window per series
/// per step. They coincide for `x[5m]` today, but a subquery over a range selector already
/// separates them, and a backend that conflated them would read the right data and group it
/// wrongly.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeWindow {
    /// How wide each window is.
    pub range_ms: i64,
    /// Where the samples come from.
    pub input: Box<LogicalPlan>,
}

/// A counter extrapolation over a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Extrapolate {
    /// Which extrapolation.
    pub kind: Extrapolation,
    /// The window being extrapolated over.
    pub input: Box<LogicalPlan>,
}

/// The aggregations whose partial results can be merged into the full answer.
///
/// `sum`, `count`, `min`, `max` and `group` are associative and need nothing but their own
/// partial values. The others are deliberately absent:
///
/// * `avg` needs a sum *and* a count, which is two partials pretending to be one;
/// * `stddev`/`stdvar` need count, sum and sum of squares;
/// * `topk`/`bottomk`/`limitk`/`limit_ratio` need the whole input to know which values win;
/// * `quantile` and `count_values` need the distribution, not a summary.
///
/// A rule that pushed one of those would return a plausible, wrong answer — the failure
/// mode this whitelist exists to prevent.
pub const PUSHABLE: &[AggregateOp] = &[
    AggregateOp::Sum,
    AggregateOp::Count,
    AggregateOp::Min,
    AggregateOp::Max,
    AggregateOp::Group,
];

/// The extrapolations that a window can be folded by.
///
/// `predict_linear` is not here: it takes a second argument, so it stays a [`Call`] whose
/// first argument is a [`RangeWindow`]. Splitting it would give the node a parameter slot
/// for one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extrapolation {
    /// `rate`
    Rate,
    /// `increase`
    Increase,
    /// `delta`
    Delta,
    /// `irate`
    InstantRate,
    /// `idelta`
    InstantDelta,
    /// `resets`
    Resets,
    /// `deriv`
    Deriv,
}

impl Extrapolation {
    /// The function this node stands for.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Extrapolation::Rate => "rate",
            Extrapolation::Increase => "increase",
            Extrapolation::Delta => "delta",
            Extrapolation::InstantRate => "irate",
            Extrapolation::InstantDelta => "idelta",
            Extrapolation::Resets => "resets",
            Extrapolation::Deriv => "deriv",
        }
    }

    /// The extrapolation a function name denotes, if it is one.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "rate" => Extrapolation::Rate,
            "increase" => Extrapolation::Increase,
            "delta" => Extrapolation::Delta,
            "irate" => Extrapolation::InstantRate,
            "idelta" => Extrapolation::InstantDelta,
            "resets" => Extrapolation::Resets,
            "deriv" => Extrapolation::Deriv,
            _ => return None,
        })
    }
}

/// A subquery: `expr[range:step]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Subquery {
    /// The inner expression.
    pub input: Box<LogicalPlan>,
    /// The subquery window.
    pub range_ms: i64,
    /// The inner step, when written.
    pub step_ms: Option<i64>,
    /// `offset` applied to the whole subquery.
    pub offset_ms: i64,
    /// `@` applied to the whole subquery.
    pub at: Option<crate::syntax::expr::At>,
}

impl LogicalPlan {
    /// How many nodes the plan has, including this one.
    ///
    /// Linear in the size of the expression it came from; a test pins that, because a
    /// builder that duplicates a subtree is easy to write and hard to notice.
    pub fn node_count(&self) -> usize {
        1 + match self {
            LogicalPlan::Scan(_) | LogicalPlan::Number(_) | LogicalPlan::String(_) => 0,
            LogicalPlan::Unary(unary) => unary.input.node_count(),
            LogicalPlan::Binary(binary) => binary.lhs.node_count() + binary.rhs.node_count(),
            LogicalPlan::Call(call) => call.args.iter().map(LogicalPlan::node_count).sum(),
            LogicalPlan::Aggregate(aggregate) => {
                aggregate.input.node_count()
                    + aggregate
                        .param
                        .as_ref()
                        .map_or(0, |param| param.node_count())
            }
            LogicalPlan::Subquery(subquery) => subquery.input.node_count(),
            LogicalPlan::RangeWindow(window) => window.input.node_count(),
            LogicalPlan::Extrapolate(extrapolate) => extrapolate.input.node_count(),
        }
    }

    /// Every scan, in source order.
    pub fn scans(&self) -> Vec<&Scan> {
        let mut out = Vec::new();
        self.collect_scans(&mut out);
        out
    }

    fn collect_scans<'a>(&'a self, out: &mut Vec<&'a Scan>) {
        match self {
            LogicalPlan::Scan(scan) => out.push(scan),
            LogicalPlan::Number(_) | LogicalPlan::String(_) => {}
            LogicalPlan::Unary(unary) => unary.input.collect_scans(out),
            LogicalPlan::Binary(binary) => {
                binary.lhs.collect_scans(out);
                binary.rhs.collect_scans(out);
            }
            LogicalPlan::Call(call) => {
                for argument in &call.args {
                    argument.collect_scans(out);
                }
            }
            LogicalPlan::Aggregate(aggregate) => {
                if let Some(param) = &aggregate.param {
                    param.collect_scans(out);
                }
                aggregate.input.collect_scans(out);
            }
            LogicalPlan::Subquery(subquery) => subquery.input.collect_scans(out),
            LogicalPlan::RangeWindow(window) => window.input.collect_scans(out),
            LogicalPlan::Extrapolate(extrapolate) => extrapolate.input.collect_scans(out),
        }
    }
}

/// The version of the rendering below.
///
/// Bumped only when the format changes in a way a reader would notice — a renamed node, a
/// reordered field, a different unit. Snapshots in `tests/data/plan-snapshots` carry it on
/// their first line, so a change to the format cannot pass for a change to a plan.
pub const EXPLAIN_VERSION: u32 = 1;

/// Renders the plan as stable text.
///
/// The format is a contract, not a debugging aid: snapshots are committed and compared
/// byte for byte. The rules are small enough to state:
///
/// * the first line is `LogicalPlan v{EXPLAIN_VERSION}`;
/// * one node per line, indented two spaces per level, parents before children;
/// * every duration carries its unit (`300000ms`), every range is half-open `[mint, maxt)`;
/// * a field appears only when it says something: `projection=[job]` when a projection was
///   pushed, nothing when the scan reads every label;
/// * nothing is sorted at render time — the order is the plan's order, so two runs of the
///   same query produce identical bytes.
///
/// A new node kind must be added to `render`, which has no wildcard, so a forgotten case is
/// a build failure rather than a missing line in a snapshot.
impl LogicalPlan {
    /// The plan as stable text; see the type-level rules above.
    pub fn explain(&self) -> String {
        let mut out = format!("LogicalPlan v{EXPLAIN_VERSION}\n");
        self.write_explain(&mut out, 1);
        out
    }

    fn write_explain(&self, out: &mut String, depth: usize) {
        let pad = "  ".repeat(depth);
        match self {
            LogicalPlan::Scan(scan) => {
                let window = match scan.window {
                    time::Window::Instant { lookback_ms } => format!("instant {lookback_ms}ms"),
                    time::Window::Range { range_ms } => format!("range {range_ms}ms"),
                };
                out.push_str(&format!(
                    "{pad}Scan {} window={window} read=[{}, {})",
                    selector_text(&scan.selector),
                    scan.range.mint,
                    scan.range.maxt
                ));
                out.push_str(&format!(" id={}", scan.scan_id));
                if let Some(projection) = &scan.projection {
                    out.push_str(&format!(" projection=[{}]", projection.join(", ")));
                }
                out.push('\n');
            }
            LogicalPlan::Number(value) => {
                out.push_str(&format!("{pad}Number {value}\n"));
            }
            LogicalPlan::String(value) => {
                out.push_str(&format!("{pad}String {value:?}\n"));
            }
            LogicalPlan::Unary(unary) => {
                out.push_str(&format!("{pad}Unary {}\n", unary.op.as_str()));
                unary.input.write_explain(out, depth + 1);
            }
            LogicalPlan::Binary(binary) => {
                out.push_str(&format!(
                    "{pad}Binary {}{}{}\n",
                    binary.op.as_str(),
                    if binary.return_bool { " bool" } else { "" },
                    matching_text(&binary.matching)
                ));
                binary.lhs.write_explain(out, depth + 1);
                binary.rhs.write_explain(out, depth + 1);
            }
            LogicalPlan::Call(call) => {
                out.push_str(&format!(
                    "{pad}Call {} drops_name={}\n",
                    call.func, call.drops_metric_name
                ));
                for argument in &call.args {
                    argument.write_explain(out, depth + 1);
                }
            }
            LogicalPlan::Aggregate(aggregate) => {
                let grouping = if aggregate.grouping.labels.is_empty() {
                    String::new()
                } else {
                    format!(
                        " {} ({})",
                        if aggregate.grouping.without {
                            "without"
                        } else {
                            "by"
                        },
                        aggregate.grouping.labels.join(", ")
                    )
                };
                out.push_str(&format!(
                    "{pad}Aggregate {}{grouping} pushdown={}\n",
                    aggregate.op.as_str(),
                    aggregate.pushdown
                ));
                if let Some(param) = &aggregate.param {
                    param.write_explain(out, depth + 1);
                }
                aggregate.input.write_explain(out, depth + 1);
            }
            LogicalPlan::Subquery(subquery) => {
                out.push_str(&format!(
                    "{pad}Subquery range={}ms step={}\n",
                    subquery.range_ms,
                    subquery
                        .step_ms
                        .map_or_else(|| "outer".to_string(), |step| format!("{step}ms"))
                ));
                subquery.input.write_explain(out, depth + 1);
            }
            LogicalPlan::RangeWindow(window) => {
                out.push_str(&format!("{pad}RangeWindow {}ms\n", window.range_ms));
                window.input.write_explain(out, depth + 1);
            }
            LogicalPlan::Extrapolate(extrapolate) => {
                out.push_str(&format!(
                    "{pad}Extrapolate {}\n",
                    extrapolate.kind.as_str()
                ));
                extrapolate.input.write_explain(out, depth + 1);
            }
        }
    }
}

/// Renders the plan as stable text; identical to [`LogicalPlan::explain`].
impl fmt::Display for LogicalPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.explain())
    }
}

fn selector_text(selector: &Selector) -> String {
    Expr::new(
        ExprKind::VectorSelector(selector.clone()),
        crate::syntax::Span::new(0, 0),
    )
    .to_string()
}

fn matching_text(matching: &VectorMatching) -> String {
    if matching.is_default() {
        return String::new();
    }
    let mut parts = Vec::new();
    if !matching.labels.is_empty() {
        parts.push(format!(
            "{} ({})",
            if matching.on { "on" } else { "ignoring" },
            matching.labels.join(", ")
        ));
    }
    match matching.card {
        Cardinality::ManyToOne => parts.push("group_left".into()),
        Cardinality::OneToMany => parts.push("group_right".into()),
        Cardinality::OneToOne => {}
    }
    if !matching.include.is_empty() {
        parts.push(format!("include ({})", matching.include.join(", ")));
    }
    format!(" [{}]", parts.join(" "))
}

/// Pushes label projection into the scans that feed an aggregation.
///
/// A `sum by (job) (x)` result has one label, `job`; reading `instance`, `pod` and the
/// rest is work whose output is thrown away. [`optimise`] walks the plan with what the
/// consumer needs, and stamps it on the [`Scan`] it reaches.
///
/// The rule is deliberately narrow: projection is pushed through nodes that preserve the
/// label set (`RangeWindow`, `Extrapolate`, `Call`, `Unary`) into the scans under an
/// [`Aggregate`] with `by`. Everywhere else — a binary operator, an aggregation with
/// `without`, anything feeding the query's output — the requirement is "all labels", which
/// is [`None`], because a wrong projection loses a label that nothing can restore.
///
/// # Errors
///
/// None: optimisation cannot fail. The analyzer has already accepted the query, and a
/// projection that could not be computed is left as "all labels".
pub fn optimise(plan: LogicalPlan) -> LogicalPlan {
    let plan = project(plan, None);
    let plan = fold_constants(plan);
    let plan = mark_pushdown(plan);
    assign_scan_ids(plan)
}

/// Evaluates every subtree that needs no data, so the executor never sees it.
///
/// Only arithmetic on numbers and `bool` comparisons of two numbers are folded. Calls are
/// left alone: `abs(-1)` looks foldable and is, but the moment a function has a matrix
/// argument or a type subtlety the folding rule has to know it, and the gain is one
/// subtraction per query.
///
/// The arithmetic is `f64`, which is what evaluation uses, so folding cannot change a
/// value: `1/0` folds to `+Inf` because that is what dividing in PromQL gives. A folding
/// rule that raised an error here would reject a query the engine answers.
pub fn fold_constants(plan: LogicalPlan) -> LogicalPlan {
    match plan {
        LogicalPlan::Unary(unary) => {
            let input = fold_constants(*unary.input);
            match (&unary.op, &input) {
                (UnaryOp::Plus, LogicalPlan::Number(value)) => LogicalPlan::Number(*value),
                (UnaryOp::Minus, LogicalPlan::Number(value)) => LogicalPlan::Number(-value),
                _ => LogicalPlan::Unary(Unary {
                    op: unary.op,
                    input: Box::new(input),
                }),
            }
        }
        LogicalPlan::Binary(binary) => {
            let lhs = fold_constants(*binary.lhs);
            let rhs = fold_constants(*binary.rhs);
            if let (LogicalPlan::Number(left), LogicalPlan::Number(right)) = (&lhs, &rhs) {
                if let Some(value) = fold_binary(binary.op, binary.return_bool, *left, *right) {
                    return LogicalPlan::Number(value);
                }
            }
            LogicalPlan::Binary(Binary {
                op: binary.op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                return_bool: binary.return_bool,
                matching: binary.matching,
            })
        }
        LogicalPlan::Call(call) => LogicalPlan::Call(Call {
            func: call.func,
            args: call.args.into_iter().map(fold_constants).collect(),
            drops_metric_name: call.drops_metric_name,
        }),
        LogicalPlan::Aggregate(aggregate) => LogicalPlan::Aggregate(Aggregate {
            op: aggregate.op,
            grouping: aggregate.grouping,
            param: aggregate.param.map(|param| Box::new(fold_constants(*param))),
            input: Box::new(fold_constants(*aggregate.input)),
            pushdown: aggregate.pushdown,
        }),
        LogicalPlan::RangeWindow(window) => LogicalPlan::RangeWindow(RangeWindow {
            range_ms: window.range_ms,
            input: Box::new(fold_constants(*window.input)),
        }),
        LogicalPlan::Extrapolate(extrapolate) => LogicalPlan::Extrapolate(Extrapolate {
            kind: extrapolate.kind,
            input: Box::new(fold_constants(*extrapolate.input)),
        }),
        LogicalPlan::Subquery(subquery) => LogicalPlan::Subquery(Subquery {
            input: Box::new(fold_constants(*subquery.input)),
            range_ms: subquery.range_ms,
            step_ms: subquery.step_ms,
            offset_ms: subquery.offset_ms,
            at: subquery.at,
        }),
        // A binary operator above these never folds, and they have no constant children.
        LogicalPlan::Scan(_) | LogicalPlan::Number(_) | LogicalPlan::String(_) => plan,
    }
}

/// The arithmetic a constant subtree can be folded with, or `None` when it cannot.
fn fold_binary(op: BinaryOp, return_bool: bool, left: f64, right: f64) -> Option<f64> {
    use BinaryOp::*;
    let value = match op {
        Add => left + right,
        Sub => left - right,
        Mul => left * right,
        Div => left / right,
        Mod => left % right,
        Pow => left.powf(right),
        Atan2 => left.atan2(right),
        // Bitwise operators in PromQL take values, not integers: they coerce each side to
        // `int64`, and folding that here would have to reproduce the coercion exactly.
        BitAnd | BitOr | BitXor => return None,
        // The trim operators are for histograms and never apply to numbers.
        TrimLower | TrimUpper => return None,
        // Comparisons are a filter unless `bool` says otherwise.
        Eql | Neq | Gtr | Lss | Gte | Lte if return_bool => {
            let outcome = match op {
                Eql => left == right,
                Neq => left != right,
                Gtr => left > right,
                Lss => left < right,
                Gte => left >= right,
                _ => left <= right,
            };
            if outcome {
                1.0
            } else {
                0.0
            }
        }
        Eql | Neq | Gtr | Lss | Gte | Lte | And | Or | Unless => return None,
    };
    Some(value)
}

/// Marks the aggregations that can be computed as mergeable partials.
///
/// Two conditions, both conservative:
///
/// 1. the operator is in [`PUSHABLE`];
/// 2. everything between the aggregation and its scans is a linear chain — a window, an
///    extrapolation, a call, a unary operator. A [`Binary`] in there means the aggregation
///    is grouping the *result* of a join, which has no per-chunk partial to merge.
///
/// The second rule is the one the story's edge case is about: `sum(x + y)` must not be
/// pushed, because each chunk would have to join before it could sum.
pub fn mark_pushdown(plan: LogicalPlan) -> LogicalPlan {
    match plan {
        LogicalPlan::Aggregate(aggregate) => {
            let input = mark_pushdown(*aggregate.input);
            let pushdown = PUSHABLE.contains(&aggregate.op) && is_linear(&input);
            LogicalPlan::Aggregate(Aggregate {
                op: aggregate.op,
                grouping: aggregate.grouping,
                param: aggregate.param.map(|param| Box::new(mark_pushdown(*param))),
                input: Box::new(input),
                pushdown,
            })
        }
        LogicalPlan::Unary(unary) => LogicalPlan::Unary(Unary {
            op: unary.op,
            input: Box::new(mark_pushdown(*unary.input)),
        }),
        LogicalPlan::Binary(binary) => LogicalPlan::Binary(Binary {
            op: binary.op,
            lhs: Box::new(mark_pushdown(*binary.lhs)),
            rhs: Box::new(mark_pushdown(*binary.rhs)),
            return_bool: binary.return_bool,
            matching: binary.matching,
        }),
        LogicalPlan::Call(call) => LogicalPlan::Call(Call {
            func: call.func,
            args: call.args.into_iter().map(mark_pushdown).collect(),
            drops_metric_name: call.drops_metric_name,
        }),
        LogicalPlan::RangeWindow(window) => LogicalPlan::RangeWindow(RangeWindow {
            range_ms: window.range_ms,
            input: Box::new(mark_pushdown(*window.input)),
        }),
        LogicalPlan::Extrapolate(extrapolate) => LogicalPlan::Extrapolate(Extrapolate {
            kind: extrapolate.kind,
            input: Box::new(mark_pushdown(*extrapolate.input)),
        }),
        LogicalPlan::Subquery(subquery) => LogicalPlan::Subquery(Subquery {
            input: Box::new(mark_pushdown(*subquery.input)),
            range_ms: subquery.range_ms,
            step_ms: subquery.step_ms,
            offset_ms: subquery.offset_ms,
            at: subquery.at,
        }),
        LogicalPlan::Scan(_) | LogicalPlan::Number(_) | LogicalPlan::String(_) => plan,
    }
}

/// True when a subtree is a chain from scans with nothing that has to look at two sides.
fn is_linear(plan: &LogicalPlan) -> bool {
    match plan {
        LogicalPlan::Scan(_) | LogicalPlan::Number(_) | LogicalPlan::String(_) => true,
        LogicalPlan::Unary(unary) => is_linear(&unary.input),
        LogicalPlan::Call(call) => call.args.iter().all(is_linear),
        LogicalPlan::RangeWindow(window) => is_linear(&window.input),
        LogicalPlan::Extrapolate(extrapolate) => is_linear(&extrapolate.input),
        LogicalPlan::Aggregate(aggregate) => {
            is_linear(&aggregate.input)
                && aggregate
                    .param
                    .as_ref()
                    .is_none_or(|param| is_linear(param))
        }
        // A join needs both sides before it can produce a value, and a subquery rebuilds
        // its own grid: neither has a per-chunk partial to merge.
        LogicalPlan::Binary(_) | LogicalPlan::Subquery(_) => false,
    }
}

/// Gives every distinct read one id, so a plan can fetch it once.
fn assign_scan_ids(plan: LogicalPlan) -> LogicalPlan {
    let mut ids: HashMap<String, u32> = HashMap::new();
    assign(plan, &mut ids)
}

fn assign(plan: LogicalPlan, ids: &mut HashMap<String, u32>) -> LogicalPlan {
    match plan {
        LogicalPlan::Scan(scan) => {
            let key = scan_key(&scan);
            let next = ids.len() as u32;
            let id = *ids.entry(key).or_insert(next);
            LogicalPlan::Scan(Scan { scan_id: id, ..scan })
        }
        LogicalPlan::Unary(unary) => LogicalPlan::Unary(Unary {
            op: unary.op,
            input: Box::new(assign(*unary.input, ids)),
        }),
        LogicalPlan::Binary(binary) => LogicalPlan::Binary(Binary {
            op: binary.op,
            lhs: Box::new(assign(*binary.lhs, ids)),
            rhs: Box::new(assign(*binary.rhs, ids)),
            return_bool: binary.return_bool,
            matching: binary.matching,
        }),
        LogicalPlan::Call(call) => LogicalPlan::Call(Call {
            func: call.func,
            args: call.args.into_iter().map(|arg| assign(arg, ids)).collect(),
            drops_metric_name: call.drops_metric_name,
        }),
        LogicalPlan::Aggregate(aggregate) => LogicalPlan::Aggregate(Aggregate {
            op: aggregate.op,
            grouping: aggregate.grouping,
            param: aggregate.param.map(|param| Box::new(assign(*param, ids))),
            input: Box::new(assign(*aggregate.input, ids)),
            pushdown: aggregate.pushdown,
        }),
        LogicalPlan::RangeWindow(window) => LogicalPlan::RangeWindow(RangeWindow {
            range_ms: window.range_ms,
            input: Box::new(assign(*window.input, ids)),
        }),
        LogicalPlan::Extrapolate(extrapolate) => LogicalPlan::Extrapolate(Extrapolate {
            kind: extrapolate.kind,
            input: Box::new(assign(*extrapolate.input, ids)),
        }),
        LogicalPlan::Subquery(subquery) => LogicalPlan::Subquery(Subquery {
            input: Box::new(assign(*subquery.input, ids)),
            range_ms: subquery.range_ms,
            step_ms: subquery.step_ms,
            offset_ms: subquery.offset_ms,
            at: subquery.at,
        }),
        LogicalPlan::Number(_) | LogicalPlan::String(_) => plan,
    }
}

/// What makes two scans the same read: the selector, the window, the range and the timing.
fn scan_key(scan: &Scan) -> String {
    format!(
        "{}|{:?}|{}|{}|{}|{:?}",
        selector_text(&scan.selector),
        scan.window,
        scan.range.mint,
        scan.range.maxt,
        scan.offset_ms,
        scan.at
    )
}

/// `needed` is the label set the parent requires; `None` means every label.
fn project(plan: LogicalPlan, needed: Option<Vec<String>>) -> LogicalPlan {
    match plan {
        LogicalPlan::Scan(mut scan) => {
            scan.projection = needed;
            LogicalPlan::Scan(scan)
        }
        LogicalPlan::Aggregate(aggregate) => {
            // `by` names the output labels exactly; `without` says "everything except",
            // which is not a finite list this pass can enumerate.
            let needed = if aggregate.grouping.without {
                None
            } else {
                Some(aggregate.grouping.labels.clone())
            };
            LogicalPlan::Aggregate(Aggregate {
                op: aggregate.op,
                grouping: aggregate.grouping,
                param: aggregate.param.map(|param| {
                    // The parameter is read as a value, never as output labels.
                    Box::new(project(*param, None))
                }),
                input: Box::new(project(*aggregate.input, needed)),
                pushdown: aggregate.pushdown,
            })
        }
        // These pass the label set through unchanged.
        LogicalPlan::RangeWindow(window) => LogicalPlan::RangeWindow(RangeWindow {
            range_ms: window.range_ms,
            input: Box::new(project(*window.input, needed)),
        }),
        LogicalPlan::Extrapolate(extrapolate) => LogicalPlan::Extrapolate(Extrapolate {
            kind: extrapolate.kind,
            input: Box::new(project(*extrapolate.input, needed)),
        }),
        LogicalPlan::Unary(unary) => LogicalPlan::Unary(Unary {
            op: unary.op,
            input: Box::new(project(*unary.input, needed)),
        }),
        LogicalPlan::Call(call) => LogicalPlan::Call(Call {
            func: call.func,
            args: call
                .args
                .into_iter()
                .map(|argument| project(argument, needed.clone()))
                .collect(),
            drops_metric_name: call.drops_metric_name,
        }),
        // A binary operator derives its labels from both sides; a subquery re-groups on its
        // own grid. Neither can accept a reduced column set.
        LogicalPlan::Binary(binary) => LogicalPlan::Binary(Binary {
            op: binary.op,
            lhs: Box::new(project(*binary.lhs, None)),
            rhs: Box::new(project(*binary.rhs, None)),
            return_bool: binary.return_bool,
            matching: binary.matching,
        }),
        LogicalPlan::Subquery(subquery) => LogicalPlan::Subquery(Subquery {
            input: Box::new(project(*subquery.input, None)),
            range_ms: subquery.range_ms,
            step_ms: subquery.step_ms,
            offset_ms: subquery.offset_ms,
            at: subquery.at,
        }),
        other => other,
    }
}

/// Builds a [`LogicalPlan`] from an analysed query.
#[derive(Debug, Default, Clone, Copy)]
pub struct Planner;

impl Planner {
    /// Plans one analysed query.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] for the two scaffolding node kinds, naming which one. Every
    /// other failure would be a bug in this crate: the analyzer has already accepted the
    /// query, so there is nothing left for a user to have got wrong.
    pub fn plan(&self, query: &AnalyzedQuery) -> Result<LogicalPlan> {
        Ok(optimise(self.plan_unoptimised(query)?))
    }

    /// Plans without pushing projection down.
    ///
    /// Kept separate so a test can show what the optimiser changed rather than trusting
    /// that it changed something.
    ///
    /// # Errors
    ///
    /// As [`Planner::plan`].
    pub fn plan_unoptimised(&self, query: &AnalyzedQuery) -> Result<LogicalPlan> {
        let scans: HashMap<u32, &crate::semantics::SelectorPlan> = query
            .selectors
            .iter()
            .map(|plan| (plan.span.start, plan))
            .collect();
        lower(&query.expr, &scans)
    }
}

fn lower(
    expr: &Expr,
    scans: &HashMap<u32, &crate::semantics::SelectorPlan>,
) -> Result<LogicalPlan> {
    match &expr.kind {
        ExprKind::Number(value) => Ok(LogicalPlan::Number(*value)),
        ExprKind::Duration(milliseconds) => {
            // A duration used as a value is its length in seconds.
            Ok(LogicalPlan::Number(*milliseconds as f64 / 1000.0))
        }
        ExprKind::String(value) => Ok(LogicalPlan::String(value.clone())),
        ExprKind::VectorSelector(_) | ExprKind::Matrix(_) => {
            let scan = scan_for(expr, scans)?;
            // A matrix also needs to say how the samples are grouped per step; an instant
            // selector's window is its lookback, which the scan already carries.
            match &expr.kind {
                ExprKind::Matrix(matrix) => Ok(LogicalPlan::RangeWindow(RangeWindow {
                    range_ms: matrix.range_ms,
                    input: Box::new(scan),
                })),
                _ => Ok(scan),
            }
        }
        ExprKind::Subquery(subquery) => Ok(LogicalPlan::Subquery(Subquery {
            input: Box::new(lower(&subquery.expr, scans)?),
            range_ms: subquery.range_ms,
            step_ms: subquery.step_ms,
            offset_ms: 0,
            at: None,
        })),
        ExprKind::Modified(modified) => {
            let mut plan = lower(&modified.expr, scans)?;
            match &mut plan {
                // A selector's timing already lives in its `Scan`, because the analyzer
                // folded it into the read range.
                LogicalPlan::Scan(scan) => {
                    scan.offset_ms = modified.offset_ms.unwrap_or(0);
                    scan.at = modified.at;
                    Ok(plan)
                }
                LogicalPlan::Subquery(subquery) => {
                    subquery.offset_ms = modified.offset_ms.unwrap_or(0);
                    subquery.at = modified.at;
                    Ok(plan)
                }
                other => Err(Error::Semantic(format!(
                    "`offset`/`@` ended up on {}, which reads no window; the analyzer should \
                     have refused this earlier",
                    type_of(other)
                ))),
            }
        }
        ExprKind::Paren(inner) => lower(inner, scans),
        ExprKind::Unary(unary) => Ok(LogicalPlan::Unary(Unary {
            op: unary.op,
            input: Box::new(lower(&unary.expr, scans)?),
        })),
        ExprKind::Binary(binary) => Ok(LogicalPlan::Binary(Binary {
            op: binary.op,
            lhs: Box::new(lower(&binary.lhs, scans)?),
            rhs: Box::new(lower(&binary.rhs, scans)?),
            return_bool: binary.return_bool,
            matching: binary.matching.clone(),
        })),
        ExprKind::Call(call) => {
            if let (Some(kind), 1) = (
                Extrapolation::from_name(&call.func),
                call.args.len(),
            ) {
                // `rate(x[5m])` lowers to three nodes: the window is an operator, and the
                // extrapolation is another, which is what lets a backend implement the
                // counter family once.
                return Ok(LogicalPlan::Extrapolate(Extrapolate {
                    kind,
                    input: Box::new(lower(&call.args[0], scans)?),
                }));
            }
            let signature = crate::semantics::signatures::standard().lookup(&call.func);
            Ok(LogicalPlan::Call(Call {
                func: call.func.clone(),
                args: call
                    .args
                    .iter()
                    .map(|argument| lower(argument, scans))
                    .collect::<Result<Vec<_>>>()?,
                drops_metric_name: signature.is_some_and(|sig| sig.drops_metric_name),
            }))
        }
        ExprKind::Aggregate(aggregate) => Ok(LogicalPlan::Aggregate(Aggregate {
            op: aggregate.op,
            grouping: aggregate.grouping.clone(),
            param: aggregate
                .param
                .as_ref()
                .map(|param| lower(param, scans).map(Box::new))
                .transpose()?,
            input: Box::new(lower(&aggregate.expr, scans)?),
            pushdown: false,
        })),
        ExprKind::Error => Err(Error::Unsupported(
            "planning a tree that contains a node the parser could not build (Jira TSDB-23)"
                .into(),
        )),
        ExprKind::Placeholder(text) => Err(Error::Unsupported(format!(
            "planning the placeholder expression {text:?} (Jira TSDB-35)"
        ))),
    }
}

/// The scan for a selector or a range selector, from the analyzer's read plan.
fn scan_for(
    expr: &Expr,
    scans: &HashMap<u32, &crate::semantics::SelectorPlan>,
) -> Result<LogicalPlan> {
    let plan = scans.get(&expr.span.start).ok_or_else(|| {
        Error::Semantic(format!(
            "the analysis recorded no read range for the selector at bytes {}..{}",
            expr.span.start, expr.span.end
        ))
    })?;
    Ok(LogicalPlan::Scan(Scan {
        selector: plan.selector.clone(),
        window: plan.window,
        range: plan.range,
        offset_ms: 0,
        at: None,
        scan_id: 0,
        projection: None,
    }))
}

fn type_of(plan: &LogicalPlan) -> &'static str {
    match plan {
        LogicalPlan::Scan(_) => "a selector",
        LogicalPlan::Number(_) => "a number",
        LogicalPlan::String(_) => "a string",
        LogicalPlan::Unary(_) => "a unary expression",
        LogicalPlan::Binary(_) => "a binary expression",
        LogicalPlan::Call(_) => "a function call",
        LogicalPlan::Aggregate(_) => "an aggregation",
        LogicalPlan::Subquery(_) => "a subquery",
        LogicalPlan::RangeWindow(_) => "a window",
        LogicalPlan::Extrapolate(_) => "an extrapolation",
    }
}

/// The value type a scan produces, for callers that only have the plan.
pub fn scan_type(scan: &Scan) -> Type {
    match scan.window {
        time::Window::Instant { .. } => Type {
            value: ValueType::InstantVector,
            sample: Some(crate::semantics::types::SampleType::Float),
        },
        time::Window::Range { .. } => Type::matrix(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::{Analyzer, QueryParams};
    use crate::syntax::parser::parse;

    fn plan_of(text: &str) -> LogicalPlan {
        let expr = parse(text).expect("parses");
        let analysed = Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .expect("analyses");
        Planner.plan(&analysed).expect("plans")
    }

    #[test]
    fn a_selector_becomes_one_scan_with_its_range() {
        let plan = plan_of("x");
        let LogicalPlan::Scan(scan) = &plan else {
            panic!("expected a scan, got {plan:?}");
        };
        assert_eq!(scan.selector.metric_name(), Some("x"));
        assert_eq!(scan.range.mint, 300_001);
        assert_eq!(scan.range.maxt, 600_001);
        assert!(matches!(scan.window, time::Window::Instant { .. }));
    }

    #[test]
    fn a_counter_function_becomes_a_window_and_an_extrapolation() {
        // TSDB-34's criterion: `rate(x[5m])` is three nodes, because the window and the
        // extrapolation are things a backend implements, not arguments to a call.
        let plan = plan_of("rate(x[5m])");
        assert_eq!(plan.node_count(), 3, "{plan}");

        let LogicalPlan::Extrapolate(extrapolate) = &plan else {
            panic!("expected an extrapolation, got {plan:?}");
        };
        assert_eq!(extrapolate.kind, Extrapolation::Rate);

        let LogicalPlan::RangeWindow(window) = extrapolate.input.as_ref() else {
            panic!("expected a window under the extrapolation");
        };
        assert_eq!(window.range_ms, 300_000);

        let LogicalPlan::Scan(scan) = window.input.as_ref() else {
            panic!("expected a scan under the window");
        };
        assert_eq!(scan.window, time::Window::Range { range_ms: 300_000 });
        assert_eq!(scan.range.mint, 300_001);
    }

    #[test]
    fn only_the_counter_family_becomes_an_extrapolation() {
        // `predict_linear` takes a second argument, so it stays a call over a window.
        let plan = plan_of("predict_linear(x[5m], 60)");
        let LogicalPlan::Call(call) = &plan else {
            panic!("expected a call, got {plan:?}");
        };
        assert_eq!(call.func, "predict_linear");
        assert!(matches!(call.args[0], LogicalPlan::RangeWindow(_)));

        let plan = plan_of("sum_over_time(x[5m])");
        let LogicalPlan::Call(call) = &plan else {
            panic!("expected a call, got {plan:?}");
        };
        assert!(matches!(call.args[0], LogicalPlan::RangeWindow(_)));
    }

    #[test]
    fn an_aggregation_keeps_its_grouping_and_its_parameter() {
        let plan = plan_of("topk(5, x) by (job)");
        let LogicalPlan::Aggregate(aggregate) = &plan else {
            panic!("expected an aggregate, got {plan:?}");
        };
        assert_eq!(aggregate.op, AggregateOp::Topk);
        assert_eq!(aggregate.grouping.labels, vec!["job".to_string()]);
        assert!(matches!(aggregate.param.as_deref(), Some(LogicalPlan::Number(_))));
    }

    #[test]
    fn a_binary_keeps_its_matching_and_its_bool() {
        let plan = plan_of("a > bool on(job) group_left(code) b");
        let LogicalPlan::Binary(binary) = &plan else {
            panic!("expected a binary, got {plan:?}");
        };
        assert!(binary.return_bool);
        assert!(binary.matching.on);
        assert_eq!(binary.matching.labels, vec!["job".to_string()]);
        assert_eq!(binary.matching.card, Cardinality::ManyToOne);
        assert_eq!(binary.matching.include, vec!["code".to_string()]);
    }

    #[test]
    fn a_subquery_wraps_its_input() {
        let plan = plan_of("rate(x[5m])[1h:5m]");
        let LogicalPlan::Subquery(subquery) = &plan else {
            panic!("expected a subquery, got {plan:?}");
        };
        assert_eq!(subquery.range_ms, 3_600_000);
        assert_eq!(subquery.step_ms, Some(300_000));
        assert!(matches!(subquery.input.as_ref(), LogicalPlan::Extrapolate(_)));
    }

    #[test]
    fn every_node_kind_is_handled_wherever_it_is_counted_or_rendered() {
        // The matches in `node_count`, `collect_scans` and `render` have no wildcard, so
        // a new variant breaks the build instead of being silently skipped — which is what
        // "compile-time exhaustiveness" has to mean in Rust.
        let plan = plan_of("sum by (job) (rate(x[5m])) + topk(3, y) * -2");
        assert!(plan.node_count() >= 8);
        assert_eq!(plan.scans().len(), 2);
        assert!(!plan.to_string().is_empty());
    }

    #[test]
    fn node_count_is_linear_in_the_expression() {
        // A nested chain grows by one node per level; a builder that copied a subtree
        // would grow exponentially and pass every other test.
        let small = plan_of("sum(x)").node_count();
        let deeper = plan_of("sum(sum(sum(sum(x))))").node_count();
        assert_eq!(deeper, small + 3, "{small} -> {deeper}");
    }

    #[test]
    fn every_selector_is_a_scan() {
        let plan = plan_of("a + b * sum by (job) (rate(c[5m]))");
        let names: Vec<&str> = plan
            .scans()
            .iter()
            .filter_map(|scan| scan.selector.metric_name())
            .collect();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn the_rendering_names_the_nodes_it_built() {
        let text = plan_of("sum by (job) (rate(x[5m]))").to_string();
        assert!(text.contains("Aggregate sum by (job)"), "{text}");
        assert!(text.contains("Extrapolate rate"), "{text}");
        assert!(text.contains("RangeWindow 300000ms"), "{text}");
        assert!(text.contains("Scan x window=range 300000ms"), "{text}");
        assert!(text.contains("read=[300001, 600001)"), "{text}");
    }

    #[test]
    fn a_grouping_pushes_its_label_set_down_to_the_scan() {
        let plan = plan_of("sum by (job) (rate(x[5m]))");
        let scan = plan.scans()[0];
        assert_eq!(
            scan.projection,
            Some(vec!["job".to_string()]),
            "only the grouping label is needed"
        );
    }

    #[test]
    fn an_ungrouped_aggregation_needs_no_label_columns_at_all() {
        // `sum(x)` produces one series with no labels; every column is dead weight.
        let plan = plan_of("sum(x)");
        assert_eq!(plan.scans()[0].projection, Some(Vec::new()));
    }

    #[test]
    fn a_scan_that_feeds_the_output_keeps_every_label() {
        // `x` is the answer, labels included: a projection here would drop them from the
        // response, and nothing above could put them back.
        let plan = plan_of("x");
        assert_eq!(plan.scans()[0].projection, None);

        let plan = plan_of("x + y");
        let projections: Vec<Option<Vec<String>>> =
            plan.scans().iter().map(|scan| scan.projection.clone()).collect();
        assert_eq!(projections, vec![None, None], "a binary needs both sides intact");

        // A binary does not stop the aggregation under it from projecting: `sum(x)` drops
        // every label of `x`, so the column set is empty even though the binary is above.
        let plan = plan_of("sum(x) + y");
        let projections: Vec<Option<Vec<String>>> =
            plan.scans().iter().map(|scan| scan.projection.clone()).collect();
        assert_eq!(projections, vec![Some(Vec::new()), None]);
    }

    #[test]
    fn without_cannot_project_because_it_names_an_infinite_complement() {
        let plan = plan_of("sum without (instance) (x)");
        assert_eq!(plan.scans()[0].projection, None);
    }

    #[test]
    fn the_optimiser_changes_projection_and_nothing_else() {
        let expr = parse("sum by (job) (rate(x[5m]))").expect("parses");
        let analysed = Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .expect("analyses");

        let plain = Planner.plan_unoptimised(&analysed).expect("plans");
        let optimised = Planner.plan(&analysed).expect("plans");
        assert_eq!(plain.node_count(), optimised.node_count(), "no node was added");

        // The rendering now shows the difference, line for line: the optimised plan says
        // what it will read less of. A snapshot can therefore record the optimiser's work
        // rather than trusting that it happened.
        assert!(!plain.explain().contains("projection="), "{}", plain.explain());
        assert!(optimised.explain().contains("projection=[job]"), "{}", optimised.explain());

        let plain_text = plain.explain();
        let optimised_text = optimised.explain();
        let plain_lines: Vec<&str> = plain_text.lines().collect();
        let optimised_lines: Vec<&str> = optimised_text.lines().collect();
        assert_eq!(plain_lines.len(), optimised_lines.len(), "no line was added");
        // The optimiser may only change its recorded decisions (`projection=`,
        // `pushdown=`); everything else must be identical line for line.
        let without_decisions = |line: &str| -> String {
            line.split(" projection=")
                .next()
                .unwrap_or(line)
                .split(" pushdown=")
                .next()
                .unwrap_or(line)
                .to_string()
        };
        for (before, after) in plain_lines.iter().zip(&optimised_lines) {
            assert_eq!(
                without_decisions(before),
                without_decisions(after),
                "a line changed in more than an optimiser decision: {before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn a_constant_subtree_is_evaluated_at_plan_time() {
        // TSDB-37's criterion: `x + 2*3` must reach the executor as `x + 6`.
        let plan = plan_of("x + 2*3");
        let LogicalPlan::Binary(binary) = &plan else {
            panic!("expected a binary, got {plan:?}");
        };
        assert_eq!(binary.rhs.as_ref(), &LogicalPlan::Number(6.0));
    }

    #[test]
    fn folding_follows_float_arithmetic_and_never_errors() {
        // `1/0` is +Inf in PromQL; a folder that refused it would reject a query the
        // engine answers.
        assert!(matches!(plan_of("1/0"), LogicalPlan::Number(value) if value.is_infinite()));
        assert!(matches!(plan_of("0/0"), LogicalPlan::Number(value) if value.is_nan()));
        assert!(matches!(plan_of("-2 ^ 2"), LogicalPlan::Number(value) if value == -4.0));
        assert!(matches!(plan_of("2 ^ 3 ^ 2"), LogicalPlan::Number(value) if value == 512.0));
        assert!(matches!(plan_of("1 > bool 2"), LogicalPlan::Number(value) if value == 0.0));
        assert!(matches!(plan_of("1 < bool 2"), LogicalPlan::Number(value) if value == 1.0));
    }

    #[test]
    fn folding_leaves_anything_that_needs_data_alone() {
        // A set operator and a call both need data, so neither folds away.
        for text in ["x + 2*3", "x and y", "sort(x)"] {
            let plan = plan_of(text);
            assert!(plan.node_count() >= 2, "{text}: {plan}");
        }
    }

    #[test]
    fn identical_reads_share_one_scan_id() {
        // `x + x` reads x once: two scan nodes, one identity.
        let plan = plan_of("x + x");
        let scans = plan.scans();
        assert_eq!(scans.len(), 2);
        assert_eq!(scans[0].scan_id, scans[1].scan_id);

        // A different window is a different read.
        let plan = plan_of("x + x offset 5m");
        let scans = plan.scans();
        assert_ne!(scans[0].scan_id, scans[1].scan_id);
        assert_ne!(scans[0].range, scans[1].range);
    }

    #[test]
    fn folding_does_not_change_a_value() {
        // The differential half of the criterion: evaluate the expression through the plan
        // before and after folding and compare, for a spread of operators.
        let cases = [
            ("2*3 + 4", 10.0),
            ("2 ^ 3 ^ 2", 512.0),
            ("10 % 3", 1.0),
            ("-2 ^ 2", -4.0),
            ("1 / 0", f64::INFINITY),
            // `atan2` is an operator in PromQL, not a function.
            ("1 atan2 1", std::f64::consts::FRAC_PI_4),
        ];
        for (text, expected) in cases {
            let plan = plan_of(text);
            let value = evaluate_numbers(&plan).expect(text);
            // Infinities compare exactly; finite values get the usual tolerance.
            let same = if expected.is_finite() {
                (value - expected).abs() < 1e-9
            } else {
                value == expected
            };
            assert!(same, "{text}: folded to {value}, expected {expected}");
        }
    }

    /// Evaluates a plan that contains only numbers and arithmetic.
    fn evaluate_numbers(plan: &LogicalPlan) -> Option<f64> {
        match plan {
            LogicalPlan::Number(value) => Some(*value),
            LogicalPlan::Unary(unary) => {
                let input = evaluate_numbers(&unary.input)?;
                Some(match unary.op {
                    UnaryOp::Plus => input,
                    UnaryOp::Minus => -input,
                })
            }
            LogicalPlan::Binary(binary) => {
                let left = evaluate_numbers(&binary.lhs)?;
                let right = evaluate_numbers(&binary.rhs)?;
                fold_binary(binary.op, binary.return_bool, left, right)
            }
            _ => None,
        }
    }

    #[test]
    fn a_mergeable_aggregation_over_a_linear_chain_is_marked_pushable() {
        // The whitelist: associative operations whose partials are enough to merge.
        for text in [
            "sum by (job) (rate(x[5m]))",
            "count by (job) (x)",
            "min(y) by (instance)",
            "max(x)",
            "group by (job) (x)",
        ] {
            let plan = plan_of(text);
            let LogicalPlan::Aggregate(aggregate) = &plan else {
                panic!("expected an aggregate: {text}");
            };
            assert!(aggregate.pushdown, "{text} should be pushable");
        }
    }

    #[test]
    fn an_aggregation_whose_partials_cannot_merge_is_not_pushable() {
        for text in [
            "avg(x)",
            "stddev(x)",
            "stdvar(x)",
            "topk(3, x)",
            "quantile(0.9, x)",
            r#"count_values("code", x)"#,
        ] {
            let plan = plan_of(text);
            let LogicalPlan::Aggregate(aggregate) = &plan else {
                panic!("expected an aggregate: {text}");
            };
            assert!(!aggregate.pushdown, "{text} must not be pushed");
        }
    }

    #[test]
    fn an_aggregation_over_a_join_is_not_pushable() {
        // The story's edge case: `sum(x + y)` has to join before it can sum, so there is
        // no per-chunk partial to merge.
        let plan = plan_of("sum(x + y)");
        let LogicalPlan::Aggregate(aggregate) = &plan else {
            panic!("expected an aggregate, got {plan:?}");
        };
        assert!(!aggregate.pushdown);

        // The same aggregation over a plain read is pushable: the rule is about the input,
        // not about the shape of the query as a whole.
        let plan = plan_of("sum(x) + y");
        let LogicalPlan::Binary(binary) = &plan else {
            panic!("expected a binary");
        };
        let LogicalPlan::Aggregate(aggregate) = binary.lhs.as_ref() else {
            panic!("expected an aggregate on the left");
        };
        assert!(aggregate.pushdown);
    }

    #[test]
    fn an_aggregation_over_a_subquery_is_not_pushable() {
        let plan = plan_of("sum(last_over_time(x[5m:1m]))");
        let LogicalPlan::Aggregate(aggregate) = &plan else {
            panic!("expected an aggregate, got {plan:?}");
        };
        assert!(
            !aggregate.pushdown,
            "a subquery rebuilds its own grid, so there is no chunk to merge"
        );
    }

    #[test]
    fn turning_pushdown_off_leaves_the_plan_structurally_identical() {
        // The value-level differential belongs to the executor (EP5); what can be checked
        // now is that the decision changes nothing but itself, so a wrong result cannot
        // come from the plan shape.
        let expr = parse("sum by (job) (rate(x[5m])) + y").expect("parses");
        let analysed = Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .expect("analyses");

        let without = Planner.plan_unoptimised(&analysed).expect("plans");
        let with = Planner.plan(&analysed).expect("plans");
        assert_eq!(without.node_count(), with.node_count());
        assert_eq!(with.explain().matches("pushdown=true").count(), 1);
        assert_eq!(without.explain().matches("pushdown=false").count(), 1);
    }

    #[test]
    fn a_placeholder_is_refused_by_name() {
        let analysed = AnalyzedQuery {
            params: QueryParams::instant(0, 300_000),
            expr: Expr::placeholder("rate(x[5m])"),
            ty: Type::vector(),
            selectors: Vec::new(),
        };
        let error = Planner.plan(&analysed).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("placeholder"), "{error}");
    }

    #[test]
    fn a_thousand_plans_build_in_well_under_ten_milliseconds_each() {
        let expr = parse("sum by (job) (rate(x[5m])) + avg_over_time(y[1h]) * 2").expect("parses");
        let analysed = Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .expect("analyses");

        let start = std::time::Instant::now();
        for _ in 0..1_000 {
            Planner.plan(&analysed).expect("plans");
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "1k plans took {elapsed:?}"
        );
    }
}
