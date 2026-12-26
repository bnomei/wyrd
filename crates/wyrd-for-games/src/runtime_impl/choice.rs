//! Recognize ordered choices at bind time and compile their conditions into masks.
//!
//! [`Composer::last`](crate::Composer::last) builds ordinary gates and Selects.
//! A scan numbers rows in reverse source order so its first set bit selects
//! the last matching row. Row zero means fallback, independent of its value.
//! Only pure intermediates used exclusively by a scan can be deferred until
//! port inspection or a checkpoint. State and effects always settle in loom.

use alloc::vec::Vec;

use crate::runtime_impl::kind_tag::{Operation, PureOp};
use crate::runtime_impl::schedule::Item;

/// Shorter choices settle faster as plain Selects.
const MIN_ROWS: usize = 3;
/// Bounds bind work and table size when choices share or nest their rows.
const MAX_ROWS: usize = 512;
/// Rows that loom tests at a time.
pub(crate) const WORD_BITS: usize = usize::BITS as usize;

/// Conditions of one or more choices, from the highest priority down.
pub(crate) struct Scan {
    pub(crate) conditions: Vec<u32>,
    /// Bool values that the conditions combine.
    pub(crate) facts: Vec<u32>,
    /// One mask per fact per [`WORD_BITS`] rows. A cleared bit means that
    /// row requires the fact, so a false fact eliminates it from the scan.
    pub(crate) masks: Vec<usize>,
    /// Value that carries the matching row to the picks.
    pub(crate) row: u32,
    /// Ors that ask whether any condition holds.
    pub(crate) matched: Vec<u32>,
}

/// How an operation reaches its value.
#[derive(Clone)]
pub(crate) enum Role {
    /// A scan replaces it. Only its port shows the value, settled on request.
    Hidden,
    Settle,
    /// Take the value of the row that `scan` found. The fallback comes first.
    Pick {
        scan: usize,
        values: Vec<u32>,
    },
    /// Whether `scan` found any row.
    Matched {
        scan: usize,
    },
}

/// What loom settles for each operation, and the scans it runs first.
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
        let is_select = |item: &&Item| matches!(item.operation, Operation::Pure(PureOp::Select, _));
        if items.iter().filter(is_select).count() < MIN_ROWS {
            return lowering;
        }
        let graph = Graph::new(items, refs);
        // Walk back from effects, state and values without a reader, which the
        // host may take as results. The first walk finds the choices. The
        // second also takes match bits from them, so fewer gates stay in use.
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
                    Role::Matched { scan } => (&[][..], &lowering.scans[*scan].facts[..]),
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
        let values = core::iter::once(fallback).chain(rows.iter().map(|row| row.1));
        Some(Role::Pick {
            scan,
            values: values.collect(),
        })
    }

    fn matched(&mut self, graph: &Graph, value: u32) -> Option<Role> {
        graph.any(value)?;
        let mut scans = self.scans.iter();
        let scan = scans.position(|scan| graph.is_any(value, &scan.conditions))?;
        self.scans[scan].matched.push(value);
        Some(Role::Matched { scan })
    }
}

/// Operations by the first value they produce.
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
            producers[item.out as usize] = index as u32;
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

    fn pure(&self, value: u32) -> Option<(PureOp, &'a [u32])> {
        let item = &self.items[self.producer(value)?];
        match item.operation {
            Operation::Pure(op, _) => Some((op, item.inputs())),
            Operation::Step(_) => None,
        }
    }

    fn select(&self, value: u32) -> Option<[u32; 3]> {
        match self.pure(value)? {
            (PureOp::Select, &[on, a, b]) => Some([on, a, b]),
            _ => None,
        }
    }

    /// Stop at shared Selects. Another reader still needs their actual value,
    /// even when a later row overrides it in this choice.
    fn inner_select(&self, value: u32) -> Option<[u32; 3]> {
        self.select(value)
            .filter(|_| self.producer(value).map(|item| self.readers[item]) == Some(1))
    }

    /// Inputs of an Or, or `None` for any other value.
    fn any(&self, value: u32) -> Option<&'a [u32]> {
        match self.pure(value)? {
            (PureOp::Or2 | PureOp::Or3 | PureOp::Or4, inputs) => Some(inputs),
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

    /// Whether `value` is an Or over exactly these conditions, lowest first.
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
        let mut needs: Vec<(usize, usize)> = Vec::new();
        // Last condition that reached each value, and its index as a fact.
        let mut seen = alloc::vec![(u32::MAX, u32::MAX); self.producers.len()];
        let mut pending = Vec::new();
        for (index, &condition) in conditions.iter().enumerate() {
            pending.push(condition);
            while let Some(value) = pending.pop() {
                let (condition, fact) = &mut seen[value as usize];
                if core::mem::replace(condition, index as u32) == index as u32 {
                    continue;
                }
                match self.pure(value) {
                    Some((PureOp::And2 | PureOp::And3 | PureOp::And4, inputs)) => {
                        pending.extend_from_slice(inputs);
                    }
                    _ => {
                        if *fact == u32::MAX {
                            *fact = facts.len() as u32;
                            facts.push(value);
                        }
                        needs.push((index, *fact as usize));
                    }
                }
            }
        }
        let words = conditions.len().div_ceil(WORD_BITS);
        let mut masks = alloc::vec![usize::MAX; words * facts.len()];
        for (index, fact) in needs {
            masks[index / WORD_BITS * facts.len() + fact] &= !(1 << (index % WORD_BITS));
        }
        Scan {
            conditions,
            facts,
            masks,
            row,
            matched: Vec::new(),
        }
    }
}
