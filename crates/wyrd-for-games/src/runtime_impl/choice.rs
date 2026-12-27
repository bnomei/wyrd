//! Recognize ordered choices at bind time and collect the facts each row requires.
//!
//! [`Composer::last`](crate::Composer::last) builds ordinary gates and `Select` knots.
//! A scan reverses source order so the lowest surviving bit selects the last
//! matching row. Picks share a scan when their conditions agree in order, even
//! if their values and fallbacks differ. The schedule builds masks once it
//! knows the facts' value slots.

use alloc::vec::Vec;

use crate::runtime_impl::kind_tag::{Operation, RunKind};
use crate::runtime_impl::schedule::Item;

/// Shorter choices settle faster as plain Selects.
const MIN_ROWS: usize = 3;
/// Bounds bind work and table size when choices share or nest their rows.
const MAX_ROWS: usize = 512;
/// Rows per mask word, independent of the host's pointer width.
pub(crate) const WORD_BITS: usize = u32::BITS as usize;

/// Shared row tests in priority order, excluding the unconditional fallback.
pub(crate) struct Scan {
    pub(crate) conditions: Vec<u32>,
    /// Distinct Boolean inputs the scheduler must settle before the scan.
    pub(crate) facts: Vec<u32>,
    /// Each `(fact, row)` where a false fact eliminates the row from the scan.
    pub(crate) needs: Vec<(u32, u32)>,
    /// Private value reference for the winning row index, not the index itself.
    pub(crate) row: u32,
    /// `Or` outputs that can share the scan's match bit.
    pub(crate) matched: Vec<u32>,
    /// Fuse the first pick into the scan only when every value, including
    /// the fallback, is available before the first run (sense, constant or OnStart).
    pub(crate) table: Option<(u32, Vec<u32>)>,
}

impl Scan {
    pub(crate) fn kind(&self) -> RunKind {
        match self.table {
            Some(_) => RunKind::Table,
            None => RunKind::Scan,
        }
    }

    /// Everything the scan outputs besides its row.
    pub(crate) fn results(&self) -> impl Iterator<Item = u32> + '_ {
        let table = self.table.iter().map(|&(result, _)| result);
        self.matched.iter().copied().chain(table)
    }
}

/// How the schedule obtains an operation's result after choice lowering.
#[derive(Clone)]
pub(crate) enum Role {
    /// Replay the original pure operation only when reconstructing ports.
    Hidden,
    Settle,
    /// Take the value of the row that `scan` found. The fallback comes last.
    Pick {
        scan: usize,
        values: Vec<u32>,
    },
    /// Take an output of `scan` itself: whether a conditional row won, or the
    /// value of the row that did.
    Scanned {
        scan: usize,
    },
}

/// One role per topological item and the scans its picks and match bits share.
pub(crate) struct Lowering {
    pub(crate) roles: Vec<Role>,
    pub(crate) scans: Vec<Scan>,
}

impl Lowering {
    /// `items` are in topological order and name values below `refs`.
    pub(crate) fn new(items: &[Item], refs: usize) -> Self {
        let mut lowering = Self {
            roles: alloc::vec![Role::Settle; items.len()],
            scans: Vec::new(),
        };
        let is_select =
            |item: &&Item| matches!(item.operation, Operation::Pure(RunKind::Select, _));
        if items.iter().filter(is_select).count() < MIN_ROWS {
            return lowering;
        }
        let graph = Graph::new(items, refs);
        // Walk back from steps, effects and results with no readers, which
        // the host may inspect. An `Or` can appear before its pick in this
        // walk, so find all picks first, then recompute dependencies using
        // the scans' match bits.
        for find_matches in [false, true] {
            let mut used: Vec<bool> = graph.readers.iter().map(|&count| count == 0).collect();
            for (index, item) in items.iter().enumerate().rev() {
                if matches!(item.operation, Operation::Pure(..)) && !used[index] {
                    lowering.roles[index] = Role::Hidden;
                    continue;
                }
                if let Some(role) = if find_matches {
                    lowering.matched(&graph, item.out)
                } else {
                    lowering.pick(&graph, item.out)
                } {
                    lowering.roles[index] = role;
                }
                let (reads, facts) = match &lowering.roles[index] {
                    Role::Pick { scan, values } => (&values[..], &lowering.scans[*scan].facts[..]),
                    Role::Scanned { scan } => (&[][..], &lowering.scans[*scan].facts[..]),
                    _ => (item.inputs(), &[][..]),
                };
                for &value in reads.iter().chain(facts) {
                    if let Some(producer) = graph.producer(value) {
                        used[producer] = true;
                    }
                }
            }
        }
        lowering
    }

    fn pick(&mut self, graph: &Graph, value: u32) -> Option<Role> {
        let (rows, fallback) = graph.choice(value)?;
        let conditions: Vec<u32> = rows.iter().map(|row| row.0).collect();
        let known = self
            .scans
            .iter()
            .position(|scan| scan.conditions == conditions);
        let scan = known.unwrap_or(self.scans.len());
        if known.is_none() {
            // The scan's row takes the next value past the graph's own.
            let row = (graph.producers.len() + scan) as u32;
            self.scans.push(graph.scan(conditions, row));
        }
        let values: Vec<u32> = rows.iter().map(|row| row.1).chain([fallback]).collect();
        if known.is_none() && values.iter().all(|&value| graph.producer(value).is_none()) {
            self.scans[scan].table = Some((value, values));
            return Some(Role::Scanned { scan });
        }
        Some(Role::Pick { scan, values })
    }

    fn matched(&mut self, graph: &Graph, value: u32) -> Option<Role> {
        graph.any(value)?;
        let mut scans = self.scans.iter();
        let scan = scans.position(|scan| graph.is_any(value, &scan.conditions))?;
        self.scans[scan].matched.push(value);
        Some(Role::Scanned { scan })
    }
}

/// Map every computed value to its producer. An unmapped value is ready at
/// the start of the pass, so a scan can read it without waiting for a run.
struct Graph<'a> {
    items: &'a [Item],
    producers: Vec<u32>,
    /// How many inputs read each item.
    readers: Vec<u32>,
}

impl<'a> Graph<'a> {
    fn new(items: &'a [Item], refs: usize) -> Self {
        let mut producers = alloc::vec![u32::MAX; refs];
        for (index, item) in items.iter().enumerate() {
            producers[item.outputs()].fill(index as u32);
        }
        let mut graph = Self {
            items,
            producers,
            readers: alloc::vec![0; items.len()],
        };
        for &value in items.iter().flat_map(Item::inputs) {
            if let Some(producer) = graph.producer(value) {
                graph.readers[producer] += 1;
            }
        }
        graph
    }

    fn producer(&self, value: u32) -> Option<usize> {
        let index = self.producers[value as usize];
        (index != u32::MAX).then_some(index as usize)
    }

    fn pure(&self, value: u32) -> Option<(RunKind, &'a [u32])> {
        let item = &self.items[self.producer(value)?];
        match item.operation {
            Operation::Pure(op, _) => Some((op, item.inputs())),
            _ => None,
        }
    }

    fn select(&self, value: u32) -> Option<[u32; 3]> {
        match self.pure(value)? {
            (RunKind::Select, &[on, a, b]) => Some([on, a, b]),
            _ => None,
        }
    }

    /// Stop at shared Selects. Another reader still needs their actual value,
    /// even when a later row overrides it in this choice.
    fn inner_select(&self, value: u32) -> Option<[u32; 3]> {
        self.select(value)
            .filter(|_| self.producer(value).map(|item| self.readers[item]) == Some(1))
    }

    fn any(&self, value: u32) -> Option<&'a [u32]> {
        match self.pure(value)? {
            (RunKind::Or2 | RunKind::Or3 | RunKind::Or4, inputs) => Some(inputs),
            _ => None,
        }
    }

    /// `(condition, value)` rows from the highest priority down, then the fallback.
    ///
    /// The `a` inputs of consecutive Selects always form such a list. A row
    /// expands further when its value is a group guarded by any of its rows.
    fn choice(&self, value: u32) -> Option<(Vec<(u32, u32)>, u32)> {
        let mut fallback = value;
        let mut pending = Vec::new();
        let mut next = self.select(value);
        while let Some([on, a, b]) = next {
            pending.push((on, b));
            fallback = a;
            next = self.inner_select(a).filter(|_| pending.len() <= MAX_ROWS);
        }
        pending.reverse();
        let mut rows = Vec::new();
        while let Some((on, value)) = pending.pop() {
            if rows.len() + pending.len() >= MAX_ROWS {
                return None;
            }
            if !self.expand(on, value, &mut pending) {
                rows.push((on, value));
            }
        }
        (rows.len() >= MIN_ROWS).then_some((rows, fallback))
    }

    /// Replace a row by the rows of its group. The group's first row has no
    /// Select: its value stands whenever the guard holds and no other row does.
    fn expand(&self, on: u32, mut value: u32, pending: &mut Vec<(u32, u32)>) -> bool {
        let Some([first, rest @ ..]) = self.any(on) else {
            return false;
        };
        let start = pending.len();
        for &guard in rest.iter().rev() {
            match self.inner_select(value) {
                Some([on, a, b]) if on == guard => {
                    pending.push((on, b));
                    value = a;
                }
                _ => {
                    pending.truncate(start);
                    return false;
                }
            }
        }
        pending.push((*first, value));
        pending[start..].reverse();
        true
    }

    /// Visit the last `Or` input first to compare against scan priority order.
    fn is_any(&self, value: u32, conditions: &[u32]) -> bool {
        let mut pending = alloc::vec![value];
        let mut left = conditions;
        while let Some(value) = pending.pop() {
            if left.first() == Some(&value) {
                left = &left[1..];
            } else if let Some(inputs) = self.any(value).filter(|_| !left.is_empty()) {
                pending.extend_from_slice(inputs);
            } else {
                return false;
            }
        }
        left.is_empty()
    }

    /// Flatten conjunctions into required facts. Other expressions, including
    /// disjunctions, contribute one already-settled Boolean each.
    fn scan(&self, conditions: Vec<u32>, row: u32) -> Scan {
        let mut facts: Vec<u32> = Vec::new();
        let mut needs: Vec<(u32, u32)> = Vec::new();
        // Visit a shared conjunction once per row, but list each fact only
        // once per scan. Its requirements still span every row that uses it.
        let mut seen = alloc::vec![(u32::MAX, false); self.producers.len()];
        let mut pending = Vec::new();
        for (index, &condition) in conditions.iter().enumerate() {
            pending.push(condition);
            while let Some(value) = pending.pop() {
                let (condition, fact) = &mut seen[value as usize];
                let index = index as u32;
                if core::mem::replace(condition, index) == index {
                    continue;
                }
                match self.pure(value) {
                    Some((RunKind::And2 | RunKind::And3 | RunKind::And4, inputs)) => {
                        pending.extend_from_slice(inputs);
                    }
                    _ => {
                        if !core::mem::replace(fact, true) {
                            facts.push(value);
                        }
                        needs.push((value, index));
                    }
                }
            }
        }
        Scan {
            conditions,
            facts,
            needs,
            row,
            matched: Vec::new(),
            table: None,
        }
    }
}
