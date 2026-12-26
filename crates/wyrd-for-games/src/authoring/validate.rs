//! Structural validation and soft/hard resource budgets for weaves.
//!
//! Definition validation (`validate_def`) enforces ids, ports, fan-in, required
//! connections, numeric path match, and acyclicity. Post-validation budget
//! checks (`validate` / `validate_report`) enforce hard limits and collect soft
//! warnings for tooling. Bind uses the same budget walk and keeps its topological
//! order and resolved endpoints for compilation.

use core::fmt;

use std::collections::{BTreeMap, BTreeSet};
use std::prelude::v1::vec;
use std::string::String;
use std::vec::Vec;

use crate::foundation::{
    port_domain, port_slot, ports_of, KnotId, KnotKind, NumericPath, PortDir, PortDomain, PortSlot,
    Signal, SignalDomain, ONE, ZERO,
};

use crate::{ValidationError, Weave, WeaveDef};

/// Hard and soft resource limits applied after structural validation.
#[derive(Clone, Debug)]
pub struct Budget {
    /// Hard cap on knot count (bind rejects above this).
    pub max_knots: u16,
    /// Hard cap on thread count.
    pub max_threads: u16,
    /// Soft knot count; exceeded yields [`BudgetWarning::SoftKnots`].
    pub soft_knots: u16,
    /// Soft thread count; exceeded yields [`BudgetWarning::SoftThreads`].
    pub soft_threads: u16,
    /// Hard cap on longest topo chain depth.
    pub max_chain_depth: u16,
    /// Soft chain depth; exceeded yields [`BudgetWarning::SoftChainDepth`].
    pub soft_chain_depth: u16,
    /// Hard cap on outbound threads from any single knot.
    pub max_fan_out: u16,
    /// Soft fan-out; exceeded yields [`BudgetWarning::SoftFanOut`].
    pub soft_fan_out: u16,
    /// Hard cap on summed `Delay` ticks along any topo path.
    pub max_delay_path_sum: u16,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_knots: 256,
            max_threads: 512,
            soft_knots: 64,
            soft_threads: 128,
            max_chain_depth: 16,
            soft_chain_depth: 8,
            max_fan_out: 8,
            soft_fan_out: 4,
            max_delay_path_sum: 32,
        }
    }
}

impl Budget {
    /// Allow a host-authored AI graph up to Wyrd's representation limits.
    ///
    /// The default limits on knots, threads, depth and fan-out become warnings
    /// in [`validate_report`]. The delay limit and structural checks still apply.
    /// Set this on [`crate::BindOpts`] or [`crate::CompileOpts`] only when the
    /// host controls the topology. Keep a bounded budget for imported graphs.
    ///
    /// This does not reserve space for a maximum-size graph or limit how often
    /// a host evaluates it. Command capacity is a separate host option.
    pub fn trusted_ai() -> Self {
        let defaults = Self::default();
        Self {
            max_knots: u16::MAX,
            max_threads: u16::MAX,
            soft_knots: defaults.max_knots,
            soft_threads: defaults.max_threads,
            max_chain_depth: u16::MAX,
            soft_chain_depth: defaults.max_chain_depth,
            max_fan_out: u16::MAX,
            soft_fan_out: defaults.max_fan_out,
            max_delay_path_sum: defaults.max_delay_path_sum,
        }
    }
}

/// Soft-limit warning; graph remains valid for bind.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BudgetWarning {
    /// Knot count exceeded the soft budget but remains under the hard cap.
    SoftKnots {
        /// Observed knot count.
        count: u16,
        /// Configured soft limit from [`Budget::soft_knots`].
        soft: u16,
    },
    /// Thread count exceeded the soft budget but remains under the hard cap.
    SoftThreads {
        /// Observed thread count.
        count: u16,
        /// Configured soft limit from [`Budget::soft_threads`].
        soft: u16,
    },
    /// Longest topo chain depth exceeded the soft budget.
    SoftChainDepth {
        /// Observed chain depth at [`Self::SoftChainDepth::at_knot`].
        depth: u16,
        /// Configured soft limit from [`Budget::soft_chain_depth`].
        soft: u16,
        /// Knot id where the soft depth threshold was crossed.
        at_knot: String,
    },
    /// Outbound thread count from one knot exceeded the soft fan-out budget.
    SoftFanOut {
        /// Observed fan-out from [`Self::SoftFanOut::at_knot`].
        fan_out: u16,
        /// Configured soft limit from [`Budget::soft_fan_out`].
        soft: u16,
        /// Knot id whose outbound threads triggered the warning.
        at_knot: String,
    },
}

impl fmt::Display for BudgetWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SoftKnots { count, soft } => {
                write!(f, "soft knot budget: {count} knots (soft {soft})")
            }
            Self::SoftThreads { count, soft } => {
                write!(f, "soft thread budget: {count} threads (soft {soft})")
            }
            Self::SoftChainDepth {
                depth,
                soft,
                at_knot,
            } => write!(
                f,
                "soft chain depth: {depth} edges at knot '{at_knot}' (soft {soft})"
            ),
            Self::SoftFanOut {
                fan_out,
                soft,
                at_knot,
            } => write!(
                f,
                "soft fan-out: {fan_out} from knot '{at_knot}' (soft {soft})"
            ),
        }
    }
}

/// Soft budget warnings from a successful hard-limit pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidateReport {
    /// Soft-limit warnings collected during a successful hard-limit pass.
    pub warnings: Vec<BudgetWarning>,
}
impl ValidateReport {
    /// True when no soft warnings were recorded.
    pub fn ok(&self) -> bool {
        self.warnings.is_empty()
    }
}

impl fmt::Display for ValidateReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.warnings.is_empty() {
            return f.write_str("validate ok");
        }
        for (i, warning) in self.warnings.iter().enumerate() {
            if i != 0 {
                f.write_str("; ")?;
            }
            warning.fmt(f)?;
        }
        Ok(())
    }
}

/// Hard budget check only; does not collect soft warnings.
pub fn validate(weave: &Weave, budget: &Budget) -> Result<(), ValidationError> {
    validate_budget::<false>(weave, budget, None).map(drop)
}

/// Hard budget check plus soft-limit warnings for tooling.
pub fn validate_report(weave: &Weave, budget: &Budget) -> Result<ValidateReport, ValidationError> {
    let mut report = ValidateReport::default();
    validate_budget::<false>(weave, budget, Some(&mut report.warnings))?;
    Ok(report)
}

#[derive(Default)]
pub(crate) struct CompileWalk {
    pub(crate) topo: Vec<KnotId>,
    // Present only for a complete compile walk; indexed by authored thread position.
    pub(crate) endpoints: Option<Vec<(u16, u16)>>,
}

pub(crate) fn validate_compile_walk(
    weave: &Weave,
    budget: &Budget,
) -> Result<CompileWalk, ValidationError> {
    validate_budget::<true>(weave, budget, None)
}

// Both traversals check thread count first: the last valid index is at most 65,534.
const NO_EDGE: u16 = u16::MAX;

fn validate_budget<const KEEP_ORDER: bool>(
    weave: &Weave,
    budget: &Budget,
    warnings: Option<&mut Vec<BudgetWarning>>,
) -> Result<CompileWalk, ValidationError> {
    let knots = weave.knots();
    let threads = weave.threads();
    budget_limit("knots", knots.len(), budget.max_knots as usize, None)?;
    budget_limit("threads", threads.len(), budget.max_threads as usize, None)?;

    if threads.is_empty() {
        // Every knot is a root, and none is a Delay because its input must be wired.
        if let Some(warnings) = warnings {
            if knots.len() > budget.soft_knots as usize {
                warnings.push(BudgetWarning::SoftKnots {
                    count: knots.len() as u16,
                    soft: budget.soft_knots,
                });
            }
        }
        return Ok(CompileWalk {
            topo: if KEEP_ORDER {
                // The normal ready stack visits roots in reverse order.
                (0..knots.len() as u16)
                    .rev()
                    .map(KnotId::from_raw)
                    .collect()
            } else {
                Vec::new()
            },
            endpoints: KEEP_ORDER.then(Vec::new),
        });
    }

    let index: BTreeMap<&str, usize> = knots
        .iter()
        .enumerate()
        .map(|(i, knot)| (knot.id.as_str(), i))
        .collect();
    let mut edges = Vec::with_capacity(threads.len());
    let mut indeg = vec![0u16; knots.len()];
    let mut fan_out = vec![0u16; knots.len()];
    for thread in threads {
        let from = index[thread.from.knot.as_str()];
        let to = index[thread.to.knot.as_str()];
        edges.push((from as u16, to as u16)); // Counts passed the u16 hard limits.
        indeg[to] = indeg[to].saturating_add(1);
        fan_out[from] = fan_out[from].saturating_add(1);
        budget_limit(
            "fan-out",
            fan_out[from] as usize,
            budget.max_fan_out as usize,
            Some(&knots[from].id),
        )?;
    }

    // Rewrite (source, target) to (next edge, target). Prepending backwards
    // keeps siblings in authored order; even 65,535 threads end at index 65,534.
    let mut heads = vec![NO_EDGE; knots.len()];
    for (i, (source, _)) in edges.iter_mut().enumerate().rev() {
        *source = core::mem::replace(&mut heads[usize::from(*source)], i as u16);
    }

    let mut queue: Vec<usize> = indeg
        .iter()
        .enumerate()
        .filter_map(|(i, d)| (*d == 0).then_some(i))
        .collect();
    let mut depth = vec![0u16; knots.len()];
    let mut delay_sum: Vec<u32> = knots
        .iter()
        .map(|k| u32::from(delay_ticks(&k.kind)))
        .collect();
    let mut order = Vec::with_capacity(if KEEP_ORDER { knots.len() } else { 0 });
    while let Some(node) = queue.pop() {
        budget_limit(
            "chain depth",
            depth[node] as usize,
            budget.max_chain_depth as usize,
            Some(&knots[node].id),
        )?;
        budget_limit(
            "delay path sum",
            delay_sum[node] as usize,
            budget.max_delay_path_sum as usize,
            Some(&knots[node].id),
        )?;
        if KEEP_ORDER {
            order.push(KnotId::try_from(node).expect("knot count passed the u16 budget"));
        }
        let mut edge = heads[node];
        while edge != NO_EDGE {
            let (link, target) = edges[usize::from(edge)];
            // After reading its link, this edge will not be visited again.
            if KEEP_ORDER {
                edges[usize::from(edge)].0 = node as u16;
            }
            edge = link;
            let next = usize::from(target);
            depth[next] = depth[next].max(depth[node].saturating_add(1));
            delay_sum[next] = delay_sum[next]
                .max(delay_sum[node].saturating_add(u32::from(delay_ticks(&knots[next].kind))));
            indeg[next] -= 1;
            if indeg[next] == 0 {
                queue.push(next);
            }
        }
    }

    let walk = CompileWalk {
        endpoints: if KEEP_ORDER && order.len() == knots.len() {
            Some(edges)
        } else {
            None
        },
        topo: order,
    };
    let Some(warnings) = warnings else {
        return Ok(walk);
    };
    if knots.len() > budget.soft_knots as usize {
        warnings.push(BudgetWarning::SoftKnots {
            count: knots.len() as u16,
            soft: budget.soft_knots,
        });
    }
    if threads.len() > budget.soft_threads as usize {
        warnings.push(BudgetWarning::SoftThreads {
            count: threads.len() as u16,
            soft: budget.soft_threads,
        });
    }
    for (i, &count) in fan_out.iter().enumerate() {
        if count > budget.soft_fan_out {
            warnings.push(BudgetWarning::SoftFanOut {
                fan_out: count,
                soft: budget.soft_fan_out,
                at_knot: knots[i].id.clone(),
            });
        }
    }
    for (i, &count) in depth.iter().enumerate() {
        if count > budget.soft_chain_depth {
            warnings.push(BudgetWarning::SoftChainDepth {
                depth: count,
                soft: budget.soft_chain_depth,
                at_knot: knots[i].id.clone(),
            });
        }
    }
    Ok(walk)
}

pub(crate) fn validate_def(def: &WeaveDef) -> Result<(), ValidationError> {
    validate_def_with_external_inputs(def, &BTreeMap::new())
}

// Temporary, in author thread order; never retained by Weave or runtime.
struct CheckedThread {
    from: u16,
    to: u16,
    next_out: u16,
    from_slot: PortSlot,
    to_slot: PortSlot,
}

pub(crate) fn validate_def_with_external_inputs(
    def: &WeaveDef,
    external: &BTreeMap<(&str, &str), &str>,
) -> Result<(), ValidationError> {
    validate_indexed_def(def, external, None)
}

/// Validate a complete builder graph with one resolved knot pair per thread,
/// in the same order. Only the builder guarantees unique knot ids and matching
/// indices. Decoded definitions and patterns must resolve names here instead.
pub(super) fn validate_builder_def(
    def: &WeaveDef,
    endpoints: &[(u16, u16)],
) -> Result<(), ValidationError> {
    validate_indexed_def(def, &BTreeMap::new(), Some(endpoints))
}

fn validate_indexed_def(
    def: &WeaveDef,
    external: &BTreeMap<(&str, &str), &str>,
    endpoints: Option<&[(u16, u16)]>,
) -> Result<(), ValidationError> {
    if def.id.is_empty() {
        return Err(ValidationError::InvalidWeaveId {
            weave_id: def.id.clone(),
            reason: "must be non-empty",
        });
    }
    if def.knots.is_empty() {
        return Err(ValidationError::EmptyWeave {
            weave_id: def.id.clone(),
        });
    }
    if def.knots.len() > u16::MAX as usize {
        return Err(ValidationError::RepresentationOverflow {
            what: "knot",
            actual: def.knots.len(),
            limit: u16::MAX as usize,
        });
    }
    if def.threads.len() > u16::MAX as usize {
        return Err(ValidationError::RepresentationOverflow {
            what: "thread",
            actual: def.threads.len(),
            limit: u16::MAX as usize,
        });
    }
    if def.numeric != NumericPath::compiled() {
        return Err(ValidationError::NumericMismatch {
            expected: NumericPath::compiled(),
            actual: def.numeric,
        });
    }

    let mut index = BTreeMap::new();
    for (i, knot) in def.knots.iter().enumerate() {
        if knot.id.is_empty() {
            return Err(ValidationError::InvalidKnotId {
                knot_id: knot.id.clone(),
                reason: "must be non-empty",
            });
        }
        if endpoints.is_none() && index.insert(knot.id.as_str(), i).is_some() {
            return Err(ValidationError::DuplicateKnotId {
                knot_id: knot.id.clone(),
            });
        }
        validate_kind(knot)?;
    }
    let lookup = |id: &str| {
        index
            .get(id)
            .copied()
            .ok_or_else(|| ValidationError::UnknownKnot {
                knot_id: String::from(id),
            })
    };
    let mut wired_inputs = vec![0u8; def.knots.len()];
    let mut heads = vec![NO_EDGE; def.knots.len()];
    let mut checked = Vec::with_capacity(def.threads.len());
    for (i, thread) in def.threads.iter().enumerate() {
        let (from, to) = if let Some(pairs) = endpoints {
            let (from, to) = pairs[i];
            (usize::from(from), usize::from(to))
        } else {
            (lookup(&thread.from.knot)?, lookup(&thread.to.knot)?)
        };
        let from_slot = check_port(&def.knots[from], &thread.from.port, PortDir::Out)?;
        let to_slot = check_port(&def.knots[to], &thread.to.port, PortDir::In)?;
        let bit = 1u8 << to_slot.get();
        if wired_inputs[to] & bit != 0 {
            return Err(ValidationError::FanIn {
                knot_id: thread.to.knot.clone(),
                port: thread.to.port.clone(),
            });
        }
        wired_inputs[to] |= bit;
        // Knot and thread counts passed the u16 limits above.
        let next_out = core::mem::replace(&mut heads[from], checked.len() as u16);
        checked.push(CheckedThread {
            from: from as u16,
            to: to as u16,
            next_out,
            from_slot,
            to_slot,
        });
    }
    for (i, knot) in def.knots.iter().enumerate() {
        for port in ports_of(&knot.kind) {
            if port.dir != PortDir::In || !required(&knot.kind, port.name, port.required) {
                continue;
            }
            if wired_inputs[i] & (1u8 << port.slot.get()) == 0
                && !external.contains_key(&(knot.id.as_str(), port.name))
            {
                return Err(ValidationError::UnconnectedRequired {
                    knot_id: knot.id.clone(),
                    port: String::from(port.name),
                });
            }
        }
    }
    if !def.threads.is_empty() {
        // Each accepted internal thread occupied exactly one distinct input slot.
        let mut indeg = wired_inputs;
        let mut queue: Vec<usize> = indeg
            .iter_mut()
            .enumerate()
            .filter_map(|(i, d)| {
                *d = d.count_ones() as u8;
                (*d == 0).then_some(i)
            })
            .collect();
        let mut seen = 0usize;
        while let Some(node) = queue.pop() {
            seen += 1;
            // Reversed siblings change neither the count seen nor the residual indegrees.
            let mut edge = heads[node];
            while edge != NO_EDGE {
                let record = &checked[usize::from(edge)];
                edge = record.next_out;
                let next = usize::from(record.to);
                indeg[next] -= 1;
                if indeg[next] == 0 {
                    queue.push(next);
                }
            }
        }
        if seen != def.knots.len() {
            let at_knot = indeg
                .iter()
                .position(|d| *d != 0)
                .map(|i| def.knots[i].id.clone());
            return Err(ValidationError::Cycle { at_knot });
        }
    }
    // The builder leaves `index` empty. With every thread checked, only
    // external pattern inputs require name lookups, and the builder has none.
    infer_domains(
        &def.knots,
        &def.threads,
        |id| index[id],
        external,
        Some(&checked),
    )?;
    Ok(())
}

fn validate_kind(knot: &crate::KnotDef) -> Result<(), ValidationError> {
    if ports_of(&knot.kind).is_empty() {
        return Err(ValidationError::InvalidParameter {
            knot_id: knot.id.clone(),
            parameter: "arity",
            reason: "unsupported port arity",
        });
    }
    validate_kind_domains(knot)?;
    match &knot.kind {
        KnotKind::Constant { domain, value } => {
            validate_signal_parameter(knot, "value", *domain, *value)?;
        }
        KnotKind::Compare {
            domain,
            rhs_const: Some(value),
            ..
        } => validate_signal_parameter(knot, "rhs_const", *domain, *value)?,
        KnotKind::Map {
            domain,
            in_min,
            in_max,
            out_min,
            out_max,
        }
        | KnotKind::Digitize {
            domain,
            in_min,
            in_max,
            out_min,
            out_max,
            ..
        } => {
            validate_signal_parameter(knot, "in_min", *domain, *in_min)?;
            validate_signal_parameter(knot, "in_max", *domain, *in_max)?;
            validate_signal_parameter(knot, "out_min", *domain, *out_min)?;
            validate_signal_parameter(knot, "out_max", *domain, *out_max)?;
        }
        KnotKind::Threshold {
            domain, high, low, ..
        } => {
            validate_signal_parameter(knot, "high", *domain, *high)?;
            validate_signal_parameter(knot, "low", *domain, *low)?;
        }
        KnotKind::Clamp { domain, min, max } => {
            validate_signal_parameter(knot, "min", *domain, *min)?;
            validate_signal_parameter(knot, "max", *domain, *max)?;
        }
        _ => {}
    }

    let invalid = match &knot.kind {
        KnotKind::Digitize { steps: 0, .. } => Some(("steps", "must be greater than zero")),
        KnotKind::Digitize { in_min, in_max, .. } | KnotKind::Map { in_min, in_max, .. }
            if in_min > in_max =>
        {
            Some(("in_min", "must not exceed in_max"))
        }
        KnotKind::Threshold {
            high,
            low,
            use_hysteresis: true,
            ..
        } if low > high => Some(("low", "must not exceed high when hysteresis is enabled")),
        KnotKind::Clamp { min, max, .. } if min > max => Some(("min", "must not exceed max")),
        _ => None,
    };
    if let Some((parameter, reason)) = invalid {
        return Err(ValidationError::InvalidParameter {
            knot_id: knot.id.clone(),
            parameter,
            reason,
        });
    }
    Ok(())
}

fn validate_kind_domains(knot: &crate::KnotDef) -> Result<(), ValidationError> {
    let invalid = match &knot.kind {
        KnotKind::Compare { domain, op, .. } if !op.supports_domain(*domain) => Some((
            "domain",
            "comparison operator does not support the selected domain",
        )),
        KnotKind::Calc { domain, .. }
        | KnotKind::Map { domain, .. }
        | KnotKind::Abs { domain }
        | KnotKind::Neg { domain }
        | KnotKind::Digitize { domain, .. }
        | KnotKind::Threshold { domain, .. }
        | KnotKind::Random { domain, .. }
        | KnotKind::Sqrt { domain }
        | KnotKind::Clamp { domain, .. }
            if !domain.is_numeric() =>
        {
            Some(("domain", "must be Level or Count"))
        }
        KnotKind::Convert { from, to } if from == to => {
            Some(("domain", "conversion domains must differ"))
        }
        _ => None,
    };
    if let Some((parameter, reason)) = invalid {
        return Err(ValidationError::InvalidParameter {
            knot_id: knot.id.clone(),
            parameter,
            reason,
        });
    }
    Ok(())
}

fn validate_signal_parameter(
    knot: &crate::KnotDef,
    parameter: &'static str,
    domain: SignalDomain,
    value: Signal,
) -> Result<(), ValidationError> {
    #[cfg(feature = "signal-f32")]
    if !value.is_finite() {
        return Err(invalid_signal_parameter(knot, parameter, "must be finite"));
    }

    if domain == SignalDomain::Bool && value != ZERO && value != ONE {
        return Err(invalid_signal_parameter(
            knot,
            parameter,
            "must be ZERO or ONE for Bool domain",
        ));
    }

    #[cfg(feature = "signal-f32")]
    if domain == SignalDomain::Count {
        let wide = f64::from(value);
        if wide < f64::from(i32::MIN) || wide > f64::from(i32::MAX) {
            return Err(invalid_signal_parameter(
                knot,
                parameter,
                "must fit in i32 for Count domain",
            ));
        }
        if (value as i32) as f32 != value {
            return Err(invalid_signal_parameter(
                knot,
                parameter,
                "must be a whole number for Count domain",
            ));
        }
    }

    Ok(())
}

fn invalid_signal_parameter(
    knot: &crate::KnotDef,
    parameter: &'static str,
    reason: &'static str,
) -> ValidationError {
    ValidationError::InvalidParameter {
        knot_id: knot.id.clone(),
        parameter,
        reason,
    }
}

/// Concrete domains of one validated weave, indexed in [`Weave::knots`] order.
/// This owned table stays usable after the weave is consumed by bind.
#[derive(Debug)]
pub struct ResolvedPortDomains {
    offsets: Vec<usize>,
    values: Vec<Option<SignalDomain>>,
}

impl ResolvedPortDomains {
    /// Domains in catalog slot order, or `None` for an unknown knot index.
    /// Each valid port has one entry; an unwired unconstrained port has value `None`.
    pub fn ports(&self, knot_index: usize) -> Option<&[Option<SignalDomain>]> {
        let start = *self.offsets.get(knot_index)?;
        let end = *self.offsets.get(knot_index + 1)?;
        Some(&self.values[start..end])
    }
}

impl Weave {
    /// Infer concrete port domains from the catalog and this weave's wiring.
    /// Build the table once when preparing tooling. Bind and settle neither build
    /// nor retain it. Unlike [`port_domain`], this resolves polymorphic ports.
    ///
    /// ```
    /// use wyrd::{SignalDomain, Weave};
    /// let weave = Weave::compose("delay", |c| {
    ///     let count = c.count_input("count")?;
    ///     c.delay("delayed", 2, &count)?;
    ///     Ok(())
    /// })?;
    /// let domains = weave.resolved_port_domains();
    /// assert_eq!(domains.ports(1).unwrap(), &[Some(SignalDomain::Count); 2]);
    /// # Ok::<(), wyrd::ComposeError>(())
    /// ```
    pub fn resolved_port_domains(&self) -> ResolvedPortDomains {
        let index: BTreeMap<_, _> = self
            .knots()
            .iter()
            .enumerate()
            .map(|(i, k)| (k.id.as_str(), i))
            .collect();
        let (offsets, mut inference) = infer_domains(
            self.knots(),
            self.threads(),
            |id| index[id],
            &BTreeMap::new(),
            None,
        )
        .expect("Weave already passed domain validation");
        let values = (0..inference.nodes.len())
            .map(|i| {
                let root = inference.find(i);
                inference.nodes[root].domain
            })
            .collect();
        ResolvedPortDomains { offsets, values }
    }
}

// Union-find domain inference: Variable ports on one knot must unify, and each
// thread unions its source and sink. Compare knots with rhs_const relax the
// required rhs port before this pass runs.
fn infer_domains(
    knots: &[crate::KnotDef],
    threads: &[crate::ThreadDef],
    lookup: impl Fn(&str) -> usize,
    external: &BTreeMap<(&str, &str), &str>,
    checked: Option<&[CheckedThread]>,
) -> Result<(Vec<usize>, DomainInference), ValidationError> {
    let port_count = knots.iter().map(|knot| ports_of(&knot.kind).len()).sum();
    let mut inference = DomainInference {
        nodes: Vec::with_capacity(port_count),
    };
    let mut offsets = Vec::with_capacity(knots.len() + 1);
    let mut variables = Vec::new();

    for (knot_index, knot) in knots.iter().enumerate() {
        offsets.push(inference.nodes.len());
        variables.clear(); // Variable ids are local to one knot's small port table.
        for port in ports_of(&knot.kind) {
            let constraint = require_port_domain(knot, port.slot)?;
            let domain = match constraint {
                PortDomain::Fixed(domain) => Some(domain),
                PortDomain::Variable(_) | PortDomain::Any => None,
            };
            let node = inference.make_set(domain);
            debug_assert_eq!(node, offsets[knot_index] + usize::from(port.slot));

            if let PortDomain::Variable(variable) = constraint {
                inference.nodes[node].active = true;
                if let Some(&(_, first, first_port)) =
                    variables.iter().find(|&&(id, _, _)| id == variable)
                {
                    let ports = (first_port, port.name);
                    validate_variable_domains(&mut inference, first, node, knot, ports)?;
                } else {
                    variables.push((variable, node, port.name));
                }
            }
        }
    }

    offsets.push(inference.nodes.len());
    for (i, thread) in threads.iter().enumerate() {
        let (from_index, to_index, from_slot, to_slot) = if let Some(checked) = checked {
            let edge = &checked[i];
            (
                usize::from(edge.from),
                usize::from(edge.to),
                edge.from_slot,
                edge.to_slot,
            )
        } else {
            let from = lookup(&thread.from.knot);
            let to = lookup(&thread.to.knot);
            let from_slot = port_slot(&knots[from].kind, &thread.from.port)
                .expect("ports were checked before domain validation");
            let to_slot = port_slot(&knots[to].kind, &thread.to.port)
                .expect("ports were checked before domain validation");
            (from, to, from_slot, to_slot)
        };
        let from_node = offsets[from_index] + usize::from(from_slot);
        let to_node = offsets[to_index] + usize::from(to_slot);
        inference.nodes[from_node].active = true;
        inference.nodes[to_node].active = true;
        if let Some((from_domain, to_domain)) = inference.union(from_node, to_node) {
            return Err(ValidationError::SignalDomainMismatch {
                from_knot: thread.from.knot.clone(),
                from_port: thread.from.port.clone(),
                from_domain,
                to_knot: thread.to.knot.clone(),
                to_port: thread.to.port.clone(),
                to_domain,
            });
        }
    }

    let mut deferred = BTreeSet::new();
    for &(knot_id, port_name) in external.keys() {
        let knot_index = lookup(knot_id);
        let slot = port_slot(&knots[knot_index].kind, port_name)
            .expect("pattern exports were checked before domain validation");
        let node = offsets[knot_index] + usize::from(slot);
        inference.nodes[node].active = true;
        deferred.insert(inference.find(node)); // No more unions; roots are stable.
    }

    for (knot_index, knot) in knots.iter().enumerate() {
        for port in ports_of(&knot.kind) {
            let node = offsets[knot_index] + usize::from(port.slot);
            if !inference.nodes[node].active || inference.nodes[node].domain.is_some() {
                continue;
            }
            validate_resolved_domain(&mut inference, node, &deferred, &knot.id, port.name)?;
        }
    }

    Ok((offsets, inference))
}

fn require_port_domain(
    knot: &crate::KnotDef,
    slot: PortSlot,
) -> Result<PortDomain, ValidationError> {
    port_domain(&knot.kind, slot).ok_or_else(|| ValidationError::InvalidParameter {
        knot_id: knot.id.clone(),
        parameter: "domain",
        reason: "port has no domain constraint",
    })
}

fn validate_variable_domains(
    inference: &mut DomainInference,
    first: usize,
    node: usize,
    knot: &crate::KnotDef,
    ports: (&str, &str),
) -> Result<(), ValidationError> {
    if let Some((from_domain, to_domain)) = inference.union(first, node) {
        return Err(ValidationError::SignalDomainMismatch {
            from_knot: knot.id.clone(),
            from_port: String::from(ports.0),
            from_domain,
            to_knot: knot.id.clone(),
            to_port: String::from(ports.1),
            to_domain,
        });
    }
    Ok(())
}

fn validate_resolved_domain(
    inference: &mut DomainInference,
    node: usize,
    deferred: &BTreeSet<usize>,
    knot_id: &str,
    port: &str,
) -> Result<(), ValidationError> {
    let root = inference.find(node);
    if inference.nodes[root].domain.is_none() && !deferred.contains(&root) {
        return Err(ValidationError::UnresolvedSignalDomain {
            knot_id: String::from(knot_id),
            port: String::from(port),
        });
    }
    Ok(())
}

#[derive(Copy, Clone)]
struct DomainNode {
    parent: usize,
    rank: u8,
    domain: Option<SignalDomain>,
    active: bool,
}

#[derive(Default)]
struct DomainInference {
    nodes: Vec<DomainNode>,
}

impl DomainInference {
    fn make_set(&mut self, domain: Option<SignalDomain>) -> usize {
        let index = self.nodes.len();
        self.nodes.push(DomainNode {
            parent: index,
            rank: 0,
            domain,
            active: false,
        });
        index
    }

    fn find(&mut self, node: usize) -> usize {
        let parent = self.nodes[node].parent;
        if parent != node {
            let root = self.find(parent);
            self.nodes[node].parent = root;
        }
        self.nodes[node].parent
    }

    fn union(&mut self, left: usize, right: usize) -> Option<(SignalDomain, SignalDomain)> {
        let mut left_root = self.find(left);
        let mut right_root = self.find(right);
        if left_root == right_root {
            return None;
        }

        let left_domain = self.nodes[left_root].domain;
        let right_domain = self.nodes[right_root].domain;
        if let (Some(left_domain), Some(right_domain)) = (left_domain, right_domain) {
            if left_domain != right_domain {
                return Some((left_domain, right_domain));
            }
            // Known domains cannot change; only unresolved components need connectivity.
            return None;
        }

        if self.nodes[left_root].rank < self.nodes[right_root].rank {
            core::mem::swap(&mut left_root, &mut right_root);
        }
        self.nodes[right_root].parent = left_root;
        self.nodes[left_root].domain = left_domain.or(right_domain);
        if self.nodes[left_root].rank == self.nodes[right_root].rank {
            self.nodes[left_root].rank = self.nodes[left_root].rank.saturating_add(1);
        }
        None
    }
}

fn check_port(
    knot: &crate::KnotDef,
    name: &str,
    expected: PortDir,
) -> Result<PortSlot, ValidationError> {
    let ports = ports_of(&knot.kind);
    let info =
        ports
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| ValidationError::UnknownPort {
                knot_id: knot.id.clone(),
                port: String::from(name),
                expected: ports.iter().map(|p| String::from(p.name)).collect(),
            })?;
    if info.dir != expected {
        return Err(ValidationError::WrongPortDirection {
            knot_id: knot.id.clone(),
            port: String::from(name),
            expected,
            actual: info.dir,
        });
    }
    Ok(info.slot)
}

fn required(kind: &KnotKind, port: &str, catalog: bool) -> bool {
    match kind {
        KnotKind::Compare { rhs_const, .. } if port == "rhs" => rhs_const.is_none(),
        KnotKind::Random {
            require_gate: true, ..
        } if port == "gate" => true,
        _ => catalog,
    }
}

fn budget_limit(
    metric: &'static str,
    actual: usize,
    limit: usize,
    knot: Option<&str>,
) -> Result<(), ValidationError> {
    if actual > limit {
        return Err(ValidationError::BudgetExceeded {
            metric,
            actual: actual as u32,
            limit: limit as u32,
            at_knot: knot.map(String::from),
        });
    }
    Ok(())
}

fn delay_ticks(kind: &KnotKind) -> u16 {
    match kind {
        KnotKind::Delay { ticks } => *ticks,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        require_port_domain, validate_resolved_domain, validate_variable_domains, DomainInference,
    };
    use crate::{KnotDef, KnotKind, PortSlot, SignalDomain, ValidationError};

    fn select_knot() -> KnotDef {
        KnotDef {
            id: "select".into(),
            kind: KnotKind::select(),
        }
    }

    #[test]
    fn domain_inference_reports_internal_conflicts_and_unresolved_components() {
        let mut inference = DomainInference::default();
        let level = inference.make_set(Some(SignalDomain::Level));
        let boolean = inference.make_set(Some(SignalDomain::Bool));
        let select = select_knot();
        assert!(matches!(
            validate_variable_domains(
                &mut inference,
                level,
                boolean,
                &select,
                ("a", "b"),
            ),
            Err(ValidationError::SignalDomainMismatch {
                from_knot,
                from_port,
                to_knot,
                to_port,
                ..
            }) if from_knot == "select" && from_port == "a" && to_knot == "select" && to_port == "b"
        ));

        let unknown = inference.make_set(None);
        assert!(matches!(
            validate_resolved_domain(&mut inference, unknown, &BTreeSet::new(), "delay", "out"),
            Err(ValidationError::UnresolvedSignalDomain { knot_id, port })
                if knot_id == "delay" && port == "out"
        ));
        let deferred = BTreeSet::from([unknown]);
        assert!(
            validate_resolved_domain(&mut inference, unknown, &deferred, "delay", "out").is_ok()
        );
    }

    #[test]
    fn domain_inference_accepts_unified_nodes() {
        let mut inference = DomainInference::default();
        let first = inference.make_set(None);
        let second = inference.make_set(None);
        let select = select_knot();
        assert!(
            validate_variable_domains(&mut inference, first, second, &select, ("a", "b")).is_ok()
        );
        assert!(inference.union(first, second).is_none());
    }

    #[test]
    fn missing_catalog_domain_is_a_structured_validation_error() {
        assert!(matches!(
            require_port_domain(&select_knot(), PortSlot::new(u8::MAX)),
            Err(ValidationError::InvalidParameter {
                knot_id,
                parameter: "domain",
                reason: "port has no domain constraint",
            }) if knot_id == "select"
        ));
    }
}
