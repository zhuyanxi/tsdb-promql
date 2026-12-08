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
            _ => {}
        }
    }
}

/// Renders one node per line, indented by depth.
///
/// Deliberately plain: the stable, documented format is TSDB-39's, and inventing a second
/// one here would give the crate two explain formats to keep in sync.
impl fmt::Display for LogicalPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.render(f, 0)
    }
}

impl LogicalPlan {
    fn render(&self, f: &mut fmt::Formatter<'_>, depth: usize) -> fmt::Result {
        let pad = "  ".repeat(depth);
        match self {
            LogicalPlan::Scan(scan) => {
                let window = match scan.window {
                    time::Window::Instant { lookback_ms } => format!("instant {lookback_ms}ms"),
                    time::Window::Range { range_ms } => format!("range {range_ms}ms"),
                };
                writeln!(
                    f,
                    "{pad}Scan {} window={window} read=[{}, {})",
                    selector_text(&scan.selector),
                    scan.range.mint,
                    scan.range.maxt
                )
            }
            LogicalPlan::Number(value) => writeln!(f, "{pad}Number {value}"),
            LogicalPlan::String(value) => writeln!(f, "{pad}String {value:?}"),
            LogicalPlan::Unary(unary) => {
                writeln!(f, "{pad}Unary {}", unary.op.as_str())?;
                unary.input.render(f, depth + 1)
            }
            LogicalPlan::Binary(binary) => {
                writeln!(
                    f,
                    "{pad}Binary {}{}{}",
                    binary.op.as_str(),
                    if binary.return_bool { " bool" } else { "" },
                    matching_text(&binary.matching)
                )?;
                binary.lhs.render(f, depth + 1)?;
                binary.rhs.render(f, depth + 1)
            }
            LogicalPlan::Call(call) => {
                writeln!(
                    f,
                    "{pad}Call {} drops_name={}",
                    call.func, call.drops_metric_name
                )?;
                for argument in &call.args {
                    argument.render(f, depth + 1)?;
                }
                Ok(())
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
                writeln!(f, "{pad}Aggregate {}{grouping}", aggregate.op.as_str())?;
                if let Some(param) = &aggregate.param {
                    param.render(f, depth + 1)?;
                }
                aggregate.input.render(f, depth + 1)
            }
            LogicalPlan::Subquery(subquery) => {
                writeln!(
                    f,
                    "{pad}Subquery range={}ms step={}",
                    subquery.range_ms,
                    subquery
                        .step_ms
                        .map_or_else(|| "outer".to_string(), |step| format!("{step}ms"))
                )?;
                subquery.input.render(f, depth + 1)
            }
        }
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
            }))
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
    fn a_range_selector_scans_a_window() {
        let plan = plan_of("rate(x[5m])");
        let LogicalPlan::Call(call) = &plan else {
            panic!("expected a call, got {plan:?}");
        };
        assert_eq!(call.func, "rate");
        assert!(call.drops_metric_name, "rate drops the name");
        let LogicalPlan::Scan(scan) = &call.args[0] else {
            panic!("expected a scan under the call");
        };
        assert_eq!(scan.window, time::Window::Range { range_ms: 300_000 });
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
        assert!(matches!(subquery.input.as_ref(), LogicalPlan::Call(_)));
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
        assert!(text.contains("Call rate drops_name=true"), "{text}");
        assert!(text.contains("Scan x window=range 300000ms"), "{text}");
        assert!(text.contains("read=[300001, 600001)"), "{text}");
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
