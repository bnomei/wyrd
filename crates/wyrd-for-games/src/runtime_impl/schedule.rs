//! Group a validated graph into execution runs and assign value slots at bind time.
//!
//! Independent knots can change places. Random draws and each outbox list
//! retain the graph's topological order. Only pure intermediates bypassed
//! by a choice can move past the end of the regular loom runs.
//!
//! Port addresses follow authored knot order, not execution order. Both ends
//! of a thread map to the same slot. Direct writes and checkpoint restores
//! use separate port rows until the next loom.

use alloc::boxed::Box;
use alloc::vec::Vec;
use std::collections::BTreeMap;

use crate::foundation::{KnotId, KnotKind, PortDir, PortSlot, Signal, ZERO};
use crate::runtime_impl::bind::{ResolvedKnot, MAX_PORTS};
use crate::runtime_impl::choice::{Lowering, Role, Scan, WORD_BITS};
use crate::runtime_impl::kind_tag::{KindTag, Operation, RunKind};

/// One wired input of a knot: source knot, source port and destination port.
pub(crate) type Inbound = (KnotId, PortSlot, PortSlot);

/// Immutable execution plan shared by every instance of one compiled weave.
pub(crate) struct Schedule {
    /// Initial values. Slot zero stays zero and backs every unwired input.
    /// SignalIn outputs follow it in the order of `sense_ins`.
    pub(crate) values: Vec<Signal>,
    /// Value slot behind each port, by `knot * MAX_PORTS + port`.
    pub(crate) port_slots: Vec<u32>,
    /// `(port, slot)` pairs excluding slot zero, which needs no copy into zeroed rows.
    ports: Vec<(u32, u32)>,
    pub(crate) sense_ins: Vec<KnotId>,
    /// Leading groups of [`LANES`] senses with consecutive knot IDs within
    /// each group. Gaps between groups do not prevent a block copy.
    pub(crate) sense_blocks: usize,
    /// OnStart knots and their output slots.
    pub(crate) on_starts: Vec<(KnotId, u32)>,
    /// Slot and interned path of each SignalOut, in topological order. Samples
    /// have their own outbox list, so they need no order relative to commands.
    pub(crate) signal_outs: Vec<(u32, u16)>,
    /// Slots that pure operations, scans and picks read, in evaluation order.
    pub(crate) sources: Vec<u32>,
    /// Knots with state, effects or a bind-time plan, in evaluation order.
    pub(crate) steps: Vec<Step>,
    pub(crate) choices: Box<Choices>,
    pub(crate) runs: Vec<Run>,
    /// Length of the run prefix executed on every loom. The remaining runs
    /// reconstruct deferred ports from that pass without repeating effects.
    pub(crate) loom_runs: usize,
    /// First value slot that requires the deferred runs.
    pub(crate) loom_values: usize,
}

/// Tables that only [`RunKind::Scan`] and [`RunKind::Pick`] read.
#[derive(Default)]
pub(crate) struct Choices {
    pub(crate) scans: Vec<ScanStep>,
    pub(crate) masks: Vec<[u32; LANES]>,
    /// Start of each pick in `sources`: the scan's row slot, then its values.
    pub(crate) picks: Vec<u32>,
}

/// Consecutive operations of one kind. A run may read its own earlier outputs.
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub(crate) kind: RunKind,
    pub(crate) len: u32,
    /// First output slot. Steps use their own offsets because their widths vary.
    pub(crate) out: u32,
    /// Offset into `sources` for fixed-width operations, otherwise into
    /// `scans`, `picks` or `steps` according to `kind`.
    pub(crate) start: u32,
}

/// A knot scheduled for individual dispatch. Its ID addresses runtime state
/// independently of the order in which the steps run.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    /// Slot of each input; unwired inputs read slot zero.
    pub(crate) sources: [u32; 3],
    /// First output slot.
    pub(crate) out: u32,
    pub(crate) tag: KindTag,
    pub(crate) kid: KnotId,
    /// Interned command; zero and unread for other kinds.
    pub(crate) cmd: u16,
}

/// Adjacent value slots per fact block, also used for bulk sense copies.
pub(crate) const LANES: usize = 4;

/// Test one word of choice rows against all fact blocks at a time.
///
/// Masks are laid out by row word, then block, then lane. A cleared bit
/// means the row requires that lane's fact. Unused lanes keep all bits set.
#[derive(Clone, Copy)]
pub(crate) struct ScanStep {
    /// Offset in `sources` to the list of block starting slots.
    pub(crate) blocks: u32,
    pub(crate) block_count: u32,
    /// First of its masks: one per block for every word of rows.
    pub(crate) masks: u32,
    /// Rows with conditions, which is also the index of the fallback row.
    pub(crate) rows: u32,
}

/// Sort by dependency round, then operation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    round: u32,
    kind: RunKind,
}

impl Key {
    const FIRST: Self = Self {
        round: 0,
        kind: RunKind::Eq,
    };

    /// First key at which `kind` can read an output produced at `self`.
    /// Within a run, topological order already puts the source first.
    fn next(self, kind: RunKind) -> Self {
        Self {
            round: self.round + u32::from(self.kind > kind),
            kind,
        }
    }
}

/// An operation before its slots are known. Inputs and output are indices into
/// the port table, extended past the real ports by values no port exposes.
pub(crate) struct Item {
    inputs: [u32; 4],
    pub(crate) out: u32,
    pub(crate) operation: Operation,
    kid: KnotId,
}

impl Item {
    pub(crate) fn inputs(&self) -> &[u32] {
        match self.operation {
            Operation::Pure(op, _) => &self.inputs[..op.width()],
            Operation::Step(_) => &self.inputs[..3],
            Operation::SignalOut => &self.inputs[..1],
        }
    }
}

#[derive(Clone, Copy)]
enum Work {
    Item(usize),
    Scan(usize),
}

impl Schedule {
    /// `topo` orders producers before readers. Delay offsets are sorted by
    /// knot ID so run grouping cannot change the checkpoint's ring layout.
    pub(crate) fn build<'a>(
        knots: &[ResolvedKnot],
        topo: Vec<KnotId>,
        inbound: impl Fn(KnotId) -> &'a [Inbound],
        delay_offsets: &[(KnotId, u16)],
    ) -> Self {
        let mut schedule = Self {
            values: Vec::with_capacity(knots.len() + 1),
            port_slots: alloc::vec![0; knots.len() * MAX_PORTS],
            ports: Vec::new(),
            sense_ins: Vec::new(),
            sense_blocks: 0,
            on_starts: Vec::new(),
            signal_outs: Vec::new(),
            sources: Vec::with_capacity(knots.len() * 3),
            steps: Vec::new(),
            choices: Box::default(),
            runs: Vec::new(),
            loom_runs: 0,
            loom_values: 0,
        };
        let items = schedule.expand(knots, topo, &inbound);
        let Lowering { roles, scans } = Lowering::new(&items, schedule.port_slots.len());
        // Each scan's row index gets the next entry past the values so far.
        let refs = schedule.port_slots.len() + scans.len();
        schedule.port_slots.resize(refs, 0);

        for hidden in [false, true] {
            if hidden && scans.is_empty() {
                break;
            }
            for (key, work) in order(&items, &roles, &scans, refs, hidden) {
                match work {
                    Work::Scan(scan) => schedule.place_scan(&scans[scan]),
                    Work::Item(index) => match (&roles[index], items[index].operation) {
                        (Role::Pick { scan, values }, _) => {
                            schedule.place_pick(scans[*scan].row, values, items[index].out);
                        }
                        (_, Operation::Step(tag)) => {
                            let item = &items[index];
                            let knot = &knots[usize::from(item.kid)];
                            let cmd = knot.cmd.unwrap_or_default();
                            schedule.place_step(item, tag, cmd, delay_offsets);
                        }
                        (_, Operation::Pure(..)) => schedule.place_pure(key.kind, &items[index]),
                        (_, Operation::SignalOut) => {
                            let Item { inputs, kid, .. } = items[index];
                            let path = knots[usize::from(kid)].path.unwrap_or_default();
                            let slot = schedule.port_slots[inputs[0] as usize];
                            schedule.signal_outs.push((slot, path));
                        }
                    },
                }
            }
            if !hidden {
                schedule.loom_runs = schedule.runs.len();
                schedule.loom_values = schedule.values.len();
            }
        }

        // Map input ports through the original threads, not through private
        // `Truthy` conversions or choice shortcuts used during execution.
        schedule.port_slots.truncate(knots.len() * MAX_PORTS);
        for kid in (0..knots.len()).map(|kid| KnotId::from_raw(kid as u16)) {
            for &(from, output, to) in inbound(kid) {
                let source = usize::from(from) * MAX_PORTS + usize::from(output);
                schedule.port_slots[usize::from(kid) * MAX_PORTS + usize::from(to)] =
                    schedule.port_slots[source];
            }
        }
        let slots = (0..).zip(schedule.port_slots.iter().copied());
        schedule.ports = slots.filter(|&(_, slot)| slot != 0).collect();
        schedule
    }

    /// Expand fully settled slots into zeroed port rows in checkpoint order.
    pub(crate) fn write_ports(&self, values: &[Signal], ports: &mut [Signal]) {
        for &(port, slot) in &self.ports {
            ports[port as usize] = values[slot as usize];
        }
    }

    fn seed(&mut self, value: Signal) -> u32 {
        self.values.push(value);
        self.values.len() as u32 - 1
    }

    /// Reserve slots for senses, constants and `OnStart`. The remaining
    /// operations refer to ports or private values until their runs are placed.
    fn expand<'a>(
        &mut self,
        knots: &[ResolvedKnot],
        topo: Vec<KnotId>,
        inbound: &impl Fn(KnotId) -> &'a [Inbound],
    ) -> Vec<Item> {
        self.seed(ZERO);
        for (ki, knot) in knots.iter().enumerate() {
            if let KnotKind::SignalIn { .. } = knot.kind {
                self.port_slots[ki * MAX_PORTS] = self.seed(ZERO);
                self.sense_ins.push(KnotId::from_raw(ki as u16));
            }
        }
        let groups = self.sense_ins.chunks_exact(LANES);
        let consecutive =
            |group: &&[KnotId]| usize::from(group[LANES - 1]) == usize::from(group[0]) + LANES - 1;
        self.sense_blocks = groups.take_while(consecutive).count();
        // Bool outputs that can hold more than zero and one: a restored delay
        // ring may contain any finite value, and a Select passes it through.
        let mut loose = alloc::vec![false; knots.len()];
        let mut truths: BTreeMap<u32, u32> = BTreeMap::new();
        let mut items: Vec<Item> = Vec::with_capacity(topo.len());
        for kid in topo {
            let ki = usize::from(kid);
            let own = (ki * MAX_PORTS) as u32;
            let edges = inbound(kid);
            match knots[ki].kind {
                KnotKind::OnStart => {
                    let slot = self.seed(ZERO);
                    self.port_slots[ki * MAX_PORTS] = slot;
                    self.on_starts.push((kid, slot));
                }
                KnotKind::Constant { value, .. } => {
                    self.port_slots[ki * MAX_PORTS] = self.seed(value);
                }
                KnotKind::Delay { ticks } if ticks != 0 => loose[ki] = true,
                KnotKind::Delay { .. } | KnotKind::Select => {
                    loose[ki] = edges.iter().any(|&(from, _, _)| loose[usize::from(from)]);
                }
                _ => {}
            }
            let wired = |slot| edges.iter().any(|&(_, _, to)| to == PortSlot::new(slot));
            let Some(operation) = Operation::from_kind(&knots[ki].kind, wired) else {
                continue;
            };
            // An unwired input points at its own port, which has no slot yet.
            let mut inputs = core::array::from_fn(|slot| own + slot as u32);
            for &(from, output, to) in edges {
                let mut source = u32::from(from.get()) * MAX_PORTS as u32 + u32::from(output.get());
                if loose[usize::from(from)] && operation.reads_bit(to) {
                    source = *truths.entry(source).or_insert_with(|| {
                        let out = self.port_slots.len() as u32;
                        self.port_slots.push(0);
                        items.push(Item {
                            inputs: [source; 4],
                            out,
                            operation: Operation::Pure(RunKind::Truthy, [None; 2]),
                            kid,
                        });
                        out
                    });
                }
                inputs[usize::from(to)] = source;
            }
            if let Operation::Pure(_, parameters) = operation {
                for (input, value) in inputs[1..].iter_mut().zip(parameters) {
                    if let Some(value) = value {
                        *input = self.port_slots.len() as u32;
                        let slot = self.seed(value);
                        self.port_slots.push(slot);
                    }
                }
            }
            items.push(Item {
                inputs,
                out: own + input_count(&knots[ki].kind),
                operation,
                kid,
            });
        }
        items
    }

    fn open(&mut self, kind: RunKind, start: usize, outputs: usize) -> u32 {
        let out = self.values.len();
        self.values.resize(out + outputs, ZERO);
        // Never merge the first deferred operation into the last loom run,
        // even when both have the same kind.
        let current = self.runs[self.loom_runs..].last_mut();
        match current.filter(|run| run.kind == kind) {
            Some(run) => run.len += 1,
            None => self.runs.push(Run {
                kind,
                len: 1,
                out: out as u32,
                start: start as u32,
            }),
        }
        out as u32
    }

    fn read(&mut self, values: &[u32]) {
        let slots = values.iter().map(|&value| self.port_slots[value as usize]);
        self.sources.extend(slots);
    }

    fn place_pure(&mut self, kind: RunKind, item: &Item) {
        let out = self.open(kind, self.sources.len(), 1);
        self.read(item.inputs());
        self.port_slots[item.out as usize] = out;
    }

    fn place_scan(&mut self, scan: &Scan) {
        let out = self.open(RunKind::Scan, self.choices.scans.len(), 2);
        self.port_slots[scan.row as usize] = out;
        for &value in &scan.matched {
            self.port_slots[value as usize] = out + 1;
        }
        let slot = |&(fact, row): &(u32, u32)| (self.port_slots[fact as usize] as usize, row);
        let mut needs: Vec<(usize, u32)> = scan.needs.iter().map(slot).collect();
        needs.sort_unstable();
        // Slot zero, at least one fact and the two scan outputs guarantee a
        // full block. Clamping the last block can include the outputs or
        // overlap a previous block; only required lanes clear mask bits.
        let last_block = self.values.len() - LANES;
        let mut blocks: Vec<usize> = Vec::new();
        for &(slot, _) in &needs {
            if blocks.last().map_or(true, |&block| slot >= block + LANES) {
                blocks.push(slot.min(last_block));
            }
        }
        let rows = scan.conditions.len();
        let masks = self.choices.masks.len();
        // Reserve bit `rows` for the unconditional fallback, even when it
        // starts a new word. No padding bit can win ahead of it.
        let words = rows / WORD_BITS + 1;
        self.choices
            .masks
            .resize(masks + words * blocks.len(), [u32::MAX; LANES]);
        let mut block = 0;
        for (slot, row) in needs {
            while slot >= blocks[block] + LANES {
                block += 1;
            }
            let mask = masks + row as usize / WORD_BITS * blocks.len() + block;
            self.choices.masks[mask][slot - blocks[block]] &= !(1 << (row as usize % WORD_BITS));
        }
        self.choices.scans.push(ScanStep {
            blocks: self.sources.len() as u32,
            block_count: blocks.len() as u32,
            masks: masks as u32,
            rows: rows as u32,
        });
        self.sources
            .extend(blocks.iter().map(|&block| block as u32));
    }

    fn place_pick(&mut self, row: u32, values: &[u32], result: u32) {
        let out = self.open(RunKind::Pick, self.choices.picks.len(), 1);
        self.choices.picks.push(self.sources.len() as u32);
        self.read(&[row]);
        self.read(values);
        self.port_slots[result as usize] = out;
    }

    fn place_step(&mut self, item: &Item, tag: KindTag, cmd: u16, rings: &[(KnotId, u16)]) {
        let mut tag = tag;
        if let KindTag::Delay { offset, .. } = &mut tag {
            let ring = rings
                .binary_search_by_key(&item.kid, |&(kid, _)| kid)
                .expect("every nonempty delay has a ring");
            *offset = rings[ring].1;
        }
        let out = self.open(RunKind::Steps, self.steps.len(), tag.outputs());
        let [a, b, c, _] = item.inputs.map(|value| self.port_slots[value as usize]);
        self.steps.push(Step {
            sources: [a, b, c],
            out,
            tag,
            kid: item.kid,
            cmd,
        });
        let ports = &mut self.port_slots[item.out as usize..][..tag.outputs()];
        for (port, slot) in ports.iter_mut().zip(out..) {
            *port = slot;
        }
    }
}

/// Order work by input readiness, subject to random draw and outbox order.
/// The deferred pass starts with all loom values already available.
fn order(
    items: &[Item],
    roles: &[Role],
    scans: &[Scan],
    refs: usize,
    hidden: bool,
) -> Vec<(Key, Work)> {
    let mut order: Vec<(Key, Work)> = Vec::with_capacity(items.len());
    let mut keys = alloc::vec![Key::FIRST; refs];
    let after = |kind: RunKind, reads: &[u32], keys: &[Key]| {
        let ready = reads.iter().map(|&value| keys[value as usize].next(kind));
        ready.max().unwrap_or(Key { round: 0, kind })
    };
    let mut last_random = 0;
    for (index, (item, role)) in items.iter().zip(roles).enumerate() {
        if matches!(role, Role::Hidden) != hidden {
            continue;
        }
        if let Role::Pick { scan, .. } | Role::Matched { scan } = *role {
            let Scan {
                row,
                ref facts,
                ref matched,
                ..
            } = scans[scan];
            // Schedule a shared scan once, at its first consumer. Match bits
            // depend only on the facts; picks also wait for all candidate values.
            if keys[row as usize].kind != RunKind::Scan {
                let key = after(RunKind::Scan, facts, &keys);
                order.push((key, Work::Scan(scan)));
                for &value in matched.iter().chain([&row]) {
                    keys[value as usize] = key;
                }
            }
        }
        let mut key = match (role, item.operation) {
            (Role::Matched { .. }, _) => continue,
            (Role::Pick { scan, values }, _) => after(RunKind::Pick, values, &keys)
                .max(keys[scans[*scan].row as usize].next(RunKind::Pick)),
            (_, Operation::Pure(op, _)) => after(op, item.inputs(), &keys),
            (_, Operation::Step(_) | Operation::SignalOut) => {
                after(RunKind::Steps, item.inputs(), &keys)
            }
        };
        match item.operation {
            // Both sinks have no readers. A shared final key keeps each
            // outbox list in topological order, including which emits fit the cap.
            Operation::SignalOut | Operation::Step(KindTag::EmitCommand { .. }) => {
                key.round = u32::MAX;
            }
            Operation::Step(KindTag::RandomLevel { .. } | KindTag::RandomCount { .. }) => {
                // The shared stream adds an implicit dependency between draws.
                key.round = key.round.max(last_random);
                last_random = key.round;
            }
            _ => {}
        }
        let outputs = match item.operation {
            Operation::Pure(..) => 1,
            Operation::Step(tag) => tag.outputs(),
            Operation::SignalOut => 0,
        };
        keys[item.out as usize..][..outputs].fill(key);
        order.push((key, Work::Item(index)));
    }
    // Stability preserves dependencies within a run and breaks ties between
    // effects or random draws in the original topological order.
    order.sort_by_key(|&(key, _)| key);
    order
}

fn input_count(kind: &KnotKind) -> u32 {
    crate::foundation::ports_of(kind)
        .iter()
        .filter(|port| port.dir == PortDir::In)
        .count() as u32
}
