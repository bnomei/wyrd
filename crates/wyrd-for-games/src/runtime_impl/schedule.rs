//! Order a compiled graph for settling and give every output a value slot.
//!
//! Bind groups operations into runs without moving a reader ahead of its
//! inputs. Independent knots can change places, but signals, commands and
//! random draws keep the graph's original topological order.
//!
//! A port address follows authored knot order. Its value slot follows run
//! order. Both ends of a thread share a slot until a host writes a port
//! directly, at which point the runtime materializes separate port rows.

use alloc::vec::Vec;
use std::collections::BTreeMap;

use crate::foundation::{KnotId, KnotKind, PortDir, PortSlot, Signal, ZERO};
use crate::runtime_impl::bind::{ResolvedKnot, MAX_PORTS};
use crate::runtime_impl::choice::{Lowering, Role, Scan};
use crate::runtime_impl::kind_tag::{KindTag, Operation, PureOp};

/// One wired input of a knot: source knot, source port and destination port.
pub(crate) type Inbound = (KnotId, PortSlot, PortSlot);

/// Immutable execution plan shared by every instance of one compiled weave.
pub(crate) struct Schedule {
    /// Initial values. Slot zero stays zero and backs every unwired input.
    /// SignalIn outputs follow it in the order of `sense_ins`.
    pub(crate) values: Vec<Signal>,
    /// Value slot behind each port, by `knot * MAX_PORTS + port`.
    pub(crate) port_slots: Vec<u32>,
    /// Nonzero `(port, slot)` pairs for checkpoints and direct port writes.
    ports: Vec<(u32, u32)>,
    pub(crate) sense_ins: Vec<KnotId>,
    /// Whether loom copies the senses as one block, as named weaves author
    /// them. A short row copies faster one by one.
    pub(crate) sense_block: bool,
    /// OnStart knots and their output slots.
    pub(crate) on_starts: Vec<(KnotId, u32)>,
    /// Slots that pure operations, scans and picks read, in evaluation order.
    pub(crate) sources: Vec<u32>,
    /// Knots with state, effects or a bind-time plan, in evaluation order.
    pub(crate) steps: Vec<Step>,
    pub(crate) scans: Vec<ScanStep>,
    pub(crate) masks: Vec<usize>,
    /// Start of each pick in `sources`: the scan's row slot, then its values.
    pub(crate) picks: Vec<u32>,
    pub(crate) runs: Vec<Run>,
    /// Later runs settle pure values that only ports read, on request.
    pub(crate) loom_runs: usize,
    /// Slots from here on belong to those later runs.
    pub(crate) loom_values: usize,
}

/// Consecutive operations of one kind. Their outputs fill consecutive slots.
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub(crate) kind: RunKind,
    pub(crate) len: u32,
    /// First output slot.
    pub(crate) out: u32,
    /// First entry in the table that `kind` reads.
    pub(crate) start: u32,
}

/// Loop that settles a run. When several kinds are ready, the lowest goes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RunKind {
    Pure(PureOp),
    Scan,
    Pick,
    Steps,
}

/// Everything loom needs to settle one knot outside a pure run.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    /// Slot of each input; unwired inputs read slot zero.
    pub(crate) sources: [u32; 3],
    /// First output slot.
    pub(crate) out: u32,
    pub(crate) tag: KindTag,
    pub(crate) kid: KnotId,
    /// Interned host path or command; zero and unread for other kinds.
    pub(crate) act: u16,
}

/// Find the first row whose facts all hold. Writes its one-based index, or
/// zero, as raw bits and whether there was one.
#[derive(Clone, Copy)]
pub(crate) struct ScanStep {
    /// First fact in `sources`.
    pub(crate) facts: u32,
    pub(crate) fact_count: u32,
    /// First of its masks: one per fact for every word of rows.
    pub(crate) masks: u32,
    pub(crate) rows: u32,
}

/// Sort by dependency round, then operation. Ties keep topological order so
/// a run can consume its own earlier outputs, as in a chain of Not knots.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    round: u32,
    kind: RunKind,
}

impl Key {
    const FIRST: Self = Self {
        round: 0,
        kind: RunKind::Pure(PureOp::Eq),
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
        }
    }
}

/// One entry of the evaluation order.
#[derive(Clone, Copy)]
enum Work {
    Item(usize),
    Scan(usize),
}

impl Schedule {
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
            sense_block: false,
            on_starts: Vec::new(),
            sources: Vec::with_capacity(knots.len() * 3),
            steps: Vec::new(),
            scans: Vec::new(),
            masks: Vec::new(),
            picks: Vec::new(),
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
                            let act = knot.path.or(knot.cmd).unwrap_or_default();
                            schedule.place_step(item, tag, act, delay_offsets);
                        }
                        (_, Operation::Pure(..)) => schedule.place_pure(key.kind, &items[index]),
                    },
                }
            }
            if !hidden {
                schedule.loom_runs = schedule.runs.len();
                schedule.loom_values = schedule.values.len();
            }
        }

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

    /// Add a value whose slot is known now.
    fn seed(&mut self, value: Signal) -> u32 {
        self.values.push(value);
        self.values.len() as u32 - 1
    }

    /// Seed senses and constants and list every other knot's operation in
    /// topological order. Entries past the ports in `port_slots` are values
    /// that no port exposes.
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
        let mut pairs = self.sense_ins.windows(2);
        self.sense_block = self.sense_ins.len() >= 8
            && pairs.all(|pair| usize::from(pair[1]) == usize::from(pair[0]) + 1);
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
                            operation: Operation::Pure(PureOp::Truthy, [None; 2]),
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

    /// Extend the current run or open one, and return the new output slot.
    fn open(&mut self, kind: RunKind, start: usize, outputs: usize) -> u32 {
        let out = self.values.len();
        self.values.resize(out + outputs, ZERO);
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
        let out = self.open(RunKind::Scan, self.scans.len(), 2);
        self.port_slots[scan.row as usize] = out;
        for &value in &scan.matched {
            self.port_slots[value as usize] = out + 1;
        }
        self.scans.push(ScanStep {
            facts: self.sources.len() as u32,
            fact_count: scan.facts.len() as u32,
            masks: self.masks.len() as u32,
            rows: scan.conditions.len() as u32,
        });
        self.read(&scan.facts);
        self.masks.extend_from_slice(&scan.masks);
    }

    fn place_pick(&mut self, row: u32, values: &[u32], result: u32) {
        let out = self.open(RunKind::Pick, self.picks.len(), 1);
        self.picks.push(self.sources.len() as u32);
        self.read(&[row]);
        self.read(values);
        self.port_slots[result as usize] = out;
    }

    fn place_step(&mut self, item: &Item, tag: KindTag, act: u16, rings: &[(KnotId, u16)]) {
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
            act,
        });
        let ports = &mut self.port_slots[item.out as usize..][..tag.outputs()];
        for (port, slot) in ports.iter_mut().zip(out..) {
            *port = slot;
        }
    }
}

/// Order the hidden or the visible work into runs. The stable sort keeps each
/// run in topological order.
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
            // Every fact precedes the first knot that needs the scan.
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
            (_, Operation::Pure(op, _)) => after(RunKind::Pure(op), item.inputs(), &keys),
            (_, Operation::Step(_)) => after(RunKind::Steps, item.inputs(), &keys),
        };
        match item.operation {
            // Effects have no readers. One final key preserves outbox order,
            // including which commands survive the frame's emit cap.
            Operation::Step(KindTag::SignalOut | KindTag::EmitCommand { .. }) => {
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
        };
        keys[item.out as usize..][..outputs].fill(key);
        order.push((key, Work::Item(index)));
    }
    order.sort_by_key(|&(key, _)| key);
    order
}

fn input_count(kind: &KnotKind) -> u32 {
    crate::foundation::ports_of(kind)
        .iter()
        .filter(|port| port.dir == PortDir::In)
        .count() as u32
}
