//! Compile a validated [`Weave`] into a plan shared by independent [`Runtime`]s.
//!
//! Value slots follow the execution plan. Serialized checkpoints keep port rows
//! and delay rings in authored knot order, independent of run grouping.

#![allow(clippy::result_large_err)] // Preserve contextual public BindError payloads.

use alloc::sync::Arc;
use std::collections::BTreeMap;
use std::string::String;
use std::vec::Vec;

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::authoring::validate::validate_budget;
use crate::authoring::{Budget, Weave};
use crate::foundation::{
    ports_of, HostTime, KnotId, KnotKind, PortDir, PortSlot, Seed, Signal, SignalDomain, ZERO,
};

use crate::runtime_impl::error::{BindError, HandleError, RecipeEndpoint, RecipeResolveError};
use crate::runtime_impl::handles::{CmdId, HostPathId, KnotHandle, SenseId};
use crate::runtime_impl::loom::settle_hidden;
use crate::runtime_impl::outbox::{Emit, Outbox, PortWriter, SignalOutSample};
use crate::runtime_impl::schedule::Schedule;

/// Bind-time options (sandbox / host policy).
#[derive(Clone, Debug)]
pub struct BindOpts {
    /// Optional host PRNG seed for `Random` knots (mixed with weave id at bind).
    pub seed: Option<Seed>,
    /// Hard cap on `EmitCommand` outbox entries per frame (default 8).
    ///
    /// [`Outbox::dropped_emits`] counts excess commands across all looms
    /// in the frame. A cap of zero drops every emit.
    pub max_emits_per_tick: u16,
    /// Validate budget (default matches [`Budget::default`]).
    pub budget: Budget,
}

impl Default for BindOpts {
    fn default() -> Self {
        Self {
            seed: None,
            max_emits_per_tick: 8,
            budget: Budget::default(),
        }
    }
}

/// Host paths and command names live in the plan's intern tables, not in
/// `kind`. Checkpoint fingerprints use the names behind these ids.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedKnot {
    pub(crate) kind: KnotKind,
    pub(crate) path: Option<u16>,
    pub(crate) cmd: Option<u16>,
    /// Runtime index. Stateful knots precede stateless knots, in authored order within each group.
    pub(crate) state: u16,
    /// Offset of this delay's ring in the shared sample buffer.
    pub(crate) ring: u16,
}

impl ResolvedKnot {
    fn keeps_state(&self) -> bool {
        matches!(
            self.kind,
            KnotKind::OnStart
                | KnotKind::RisingFromZero
                | KnotKind::FallingToZero
                | KnotKind::Change
                | KnotKind::Flag { .. }
                | KnotKind::Counter
                | KnotKind::Timer { .. }
                | KnotKind::Delay { .. }
                | KnotKind::Threshold { .. }
                | KnotKind::Random { .. }
                | KnotKind::EmitCommand { .. }
        )
    }
}

/// Compilation policy shared by every instance of a weave.
#[derive(Clone, Debug)]
pub struct CompileOpts {
    /// Validate the weave against this budget.
    pub budget: Budget,
    /// Maximum command emissions per frame (default 8).
    pub max_emits_per_tick: u16,
}

impl Default for CompileOpts {
    fn default() -> Self {
        Self {
            budget: Budget::default(),
            max_emits_per_tick: 8,
        }
    }
}

/// Immutable executable graph. Clones and fresh runtimes share its compiled tables.
///
/// Each instance owns its state, handles and outbox and can outlive this
/// value. Like [`Runtime`], this requires pointer-width atomics.
#[derive(Clone)]
pub struct CompiledWeave {
    pub(crate) plan: Arc<CompiledPlan>,
}

pub(crate) struct CompiledPlan {
    weave_id: String,
    pub(crate) delay_buffer_len: usize,
    act_signals: usize,
    act_emits: usize,
    pub(crate) max_emits_per_tick: u16,
    pub(crate) seed_mix: u64,
    pub(crate) state_fingerprint: u64,
    pub(crate) knots: Vec<ResolvedKnot>,
    /// Authored knot IDs indexed by runtime state slot.
    pub(crate) stateful: Vec<KnotId>,
    /// Identifies unused entries that must survive a checkpoint round trip.
    pub(crate) stateless: Vec<u64>,
    /// Check knot-specific bounds in authored order to report the first error.
    pub(crate) limited: Vec<KnotId>,
    pub(crate) names: Names,
    pub(crate) path_names: Vec<String>,
    pub(crate) cmd_names: Vec<String>,
    inbound_edge_count: usize,
    /// Unwired inputs, which hold zero in every loom.
    clear_port_count: usize,
    pub(crate) schedule: Schedule,
    /// Indexed by knot, not by sense ordinal. Non-`SignalIn` entries are `None`.
    pub(crate) sense_domains: Vec<Option<SignalDomain>>,
}

/// Pack one bit per authored knot, least significant bit first.
pub(crate) fn knot_set(members: impl ExactSizeIterator<Item = bool>) -> Vec<u64> {
    let mut set = alloc::vec![0; members.len().div_ceil(64)];
    for (knot, member) in members.enumerate() {
        set[knot / 64] |= u64::from(member) << (knot % 64);
    }
    set
}

/// Reports use lexical order; handle resolution uses the same names by hash.
pub(crate) struct Names {
    pub(crate) sorted: Vec<(String, KnotId)>,
    /// One-based indices into `sorted`. A zero ends the probe for a missing name.
    table: Vec<u16>,
}

impl Names {
    fn new(mut sorted: Vec<(String, KnotId)>) -> Self {
        sorted.sort_unstable();
        let mut table = alloc::vec![0; (2 * sorted.len()).next_power_of_two()];
        for (position, (name, _)) in (1..=u16::MAX).zip(&sorted) {
            let mut at = Self::hash(name) & (table.len() - 1);
            while table[at] != 0 {
                at = (at + 1) & (table.len() - 1);
            }
            table[at] = position;
        }
        Self { sorted, table }
    }

    pub(crate) fn get(&self, name: &str) -> Option<KnotId> {
        let mut at = Self::hash(name);
        loop {
            at &= self.table.len() - 1;
            let position = usize::from(self.table[at]);
            let (known, id) = self.sorted.get(position.wrapping_sub(1))?;
            if known == name {
                return Some(*id);
            }
            at += 1;
        }
    }

    fn hash(name: &str) -> usize {
        let mut hash = 0u64;
        for chunk in name.as_bytes().chunks(8) {
            let word = chunk
                .iter()
                .fold(0, |word, &byte| word << 8 | u64::from(byte));
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        (hash >> 32) as usize
    }
}

/// Continuation state shared by the runtime and checkpoint representations.
#[derive(Clone, Default)]
pub(crate) struct State {
    /// Held inputs by knot index. Writes do not change settled ports until loom.
    pub(crate) sense_values: Vec<Signal>,
    /// Settled outputs. A runtime adds scratch slots for deferred choice ports.
    pub(crate) values: Vec<Signal>,
    /// Rows indexed by `knot * MAX_PORTS + slot`. An empty buffer reads as zero.
    pub(crate) port_vals: Vec<Signal>,
    /// Use exact port rows until the next settle. A direct edit or restore
    /// can give the two ends of a thread different values.
    pub(crate) ports_written: bool,
    /// Runtime slots omit stateless knots unless a restore must preserve their entries.
    pub(crate) knots: Vec<KnotState>,
    /// Decoded checkpoints index `knots` by authored ID instead of runtime slot.
    pub(crate) authored: bool,
    /// Contents of every delay ring. The plan holds the offsets and lengths.
    pub(crate) delay_buf: Vec<Signal>,
    pub(crate) tick: u64,
    pub(crate) phase: u8,
    /// Deterministic xorshift state for Random knots (never zero).
    pub(crate) rng: u64,
}

/// One instance of a compiled weave. Sample senses through [`PortWriter`],
/// settle with [`Self::loom`], then read [`Self::outbox`].
pub struct Runtime {
    pub(crate) owner: usize,
    pub(crate) plan: Arc<CompiledPlan>,
    pub(crate) state: State,
    pub(crate) out_signals: Vec<SignalOutSample>,
    pub(crate) out_emits: Vec<Emit>,
    pub(crate) dropped_emits: usize,
    /// Local copy so the const accessor need not dereference the shared plan.
    pub(crate) state_fingerprint: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KnotState {
    pub(crate) prev_in: Signal,
    pub(crate) prev_dec: Signal,
    /// Count, or the bits of the last sample of a Random knot.
    pub(crate) counter: i32,
    pub(crate) timer_left: u16,
    pub(crate) delay_head: u16,
    pub(crate) flag: bool,
    pub(crate) on_start_done: bool,
}

pub(crate) const MAX_PORTS: usize = 8;

static NEXT_RUNTIME_OWNER: AtomicUsize = AtomicUsize::new(1);

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn dense_knot_id(index: usize, weave_id: &str) -> Result<KnotId, BindError> {
    KnotId::try_from(index).map_err(|_| BindError::CapacityExceeded {
        weave_id: String::from(weave_id),
        resource: "knot",
        count: index + 1,
    })
}

fn intern_host_path(
    mut path: String,
    path_index: &mut BTreeMap<String, u16>,
    prefix_len: usize,
    weave_id: &str,
) -> Result<u16, BindError> {
    if let Some(id) = path_index.get(&path) {
        return Ok(*id);
    }

    let index = prefix_len + path_index.len();
    let id = u16::try_from(index).map_err(|_| BindError::CapacityExceeded {
        weave_id: String::from(weave_id),
        resource: "host path",
        count: index + 1,
    })?;
    if path.capacity() > path.len().saturating_mul(2) {
        path.shrink_to_fit();
    }
    path_index.insert(path, id);
    Ok(id)
}

fn intern_command(
    mut name: String,
    cmd_index: &mut BTreeMap<String, u16>,
    prefix_len: usize,
    weave_id: &str,
) -> Result<u16, BindError> {
    if let Some(id) = cmd_index.get(&name) {
        return Ok(*id);
    }

    let index = prefix_len + cmd_index.len();
    let id = u16::try_from(index).map_err(|_| BindError::CapacityExceeded {
        weave_id: String::from(weave_id),
        resource: "command",
        count: index + 1,
    })?;
    if name.capacity() > name.len().saturating_mul(2) {
        name.shrink_to_fit();
    }
    cmd_index.insert(name, id);
    Ok(id)
}

fn checked_delay_buffer_len(
    current_len: usize,
    len: usize,
    weave_id: &str,
) -> Result<usize, BindError> {
    current_len
        .checked_add(len)
        .ok_or_else(|| BindError::CapacityExceeded {
            weave_id: String::from(weave_id),
            resource: "delay buffer",
            count: usize::MAX,
        })
}

/// Both the ring offset and the combined length of all delay rings must fit `u16`.
fn delay_buffer_layout(
    current_len: usize,
    len: usize,
    weave_id: &str,
) -> Result<(u16, usize), BindError> {
    let offset = u16::try_from(current_len).map_err(|_| BindError::CapacityExceeded {
        weave_id: String::from(weave_id),
        resource: "delay buffer offset",
        count: current_len,
    })?;
    let new_len = checked_delay_buffer_len(current_len, len, weave_id)?;
    if new_len > u16::MAX as usize {
        return Err(BindError::CapacityExceeded {
            weave_id: String::from(weave_id),
            resource: "delay buffer",
            count: new_len,
        });
    }
    Ok((offset, new_len))
}

impl CompiledWeave {
    /// Compatibility fingerprint for checkpoints. Independent compilations
    /// can share a fingerprint without sharing their authored names.
    pub fn fingerprint(&self) -> u64 {
        self.plan.state_fingerprint
    }

    /// Check a validated weave against the host budget and compile a shared plan.
    ///
    /// # Errors
    ///
    /// Returns [`BindError`] if the weave exceeds a budget or runtime capacity,
    /// or its knots cannot be placed in topological order.
    pub fn compile(weave: Weave, opts: CompileOpts) -> Result<Self, BindError> {
        let topo = validate_budget(&weave, &opts.budget, None).map_err(|source| {
            BindError::InvalidWeave {
                weave_id: String::from(weave.id()),
                source,
            }
        })?;

        Self::bind_validated(weave, opts, topo, Vec::new(), Vec::new())
    }

    /// Lower a budget-checked weave using its topological order. Production starts
    /// with empty name tables; capacity fixtures can supply preinterned names.
    fn bind_validated(
        weave: Weave,
        opts: CompileOpts,
        topo: Vec<KnotId>,
        mut path_names: Vec<String>,
        mut cmd_names: Vec<String>,
    ) -> Result<Self, BindError> {
        let mut path_index: BTreeMap<String, u16> = BTreeMap::new();
        let mut cmd_index: BTreeMap<String, u16> = BTreeMap::new();

        let (def, edges) = weave.into_parts();
        let mut weave_id = def.id;
        weave_id.shrink_to_fit();
        let mut names = Vec::with_capacity(def.knots.len());
        let mut knots = Vec::with_capacity(def.knots.len());
        for (i, mut k) in def.knots.into_iter().enumerate() {
            let id = dense_knot_id(i, &weave_id)?;
            names.push((k.id, id));

            let (path, cmd) = match &mut k.kind {
                KnotKind::SignalOut { path, .. } => (
                    Some(intern_host_path(
                        core::mem::take(path),
                        &mut path_index,
                        path_names.len(),
                        &weave_id,
                    )?),
                    None,
                ),
                KnotKind::EmitCommand { name } => (
                    None,
                    Some(intern_command(
                        core::mem::take(name),
                        &mut cmd_index,
                        cmd_names.len(),
                        &weave_id,
                    )?),
                ),
                _ => (None, None),
            };

            knots.push(ResolvedKnot {
                kind: k.kind,
                path,
                cmd,
                state: 0,
                ring: 0,
            });
        }
        let listed = |member: fn(&ResolvedKnot) -> bool| -> Vec<KnotId> {
            let knots = knots.iter().zip((0..).map(KnotId::from_raw));
            let members = knots.filter(|(knot, _)| member(knot));
            members.map(|(_, id)| id).collect()
        };
        let stateful = listed(ResolvedKnot::keeps_state);
        let limited = listed(|knot| {
            matches!(
                knot.kind,
                KnotKind::SignalIn { .. }
                    | KnotKind::Timer { .. }
                    | KnotKind::Delay { .. }
                    | KnotKind::Random { .. }
            )
        });
        let mut next = [stateful.len() as u16, 0];
        for knot in &mut knots {
            let next = &mut next[usize::from(knot.keeps_state())];
            knot.state = *next;
            *next += 1;
        }
        // Move keys into their assigned slots without touching the preinterned prefix.
        path_names.reserve_exact(path_index.len());
        path_names.resize_with(path_names.len() + path_index.len(), String::new);
        for (path, id) in path_index {
            path_names[usize::from(id)] = path;
        }
        cmd_names.reserve_exact(cmd_index.len());
        cmd_names.resize_with(cmd_names.len() + cmd_index.len(), String::new);
        for (name, id) in cmd_index {
            cmd_names[usize::from(id)] = name;
        }

        let n = knots.len();
        if topo.len() != n {
            return Err(BindError::InvalidTopology { weave_id });
        }
        // Counts become exclusive row ends; the sentinel stays at the total edge count.
        let mut offsets = alloc::vec![0usize; n + 1];
        for edge in &edges {
            offsets[usize::from(edge.to)] += 1;
        }
        let mut end = 0;
        for offset in &mut offsets {
            end += *offset;
            *offset = end;
        }
        // Filling from the end preserves author order within each row and
        // turns the offsets into row starts. The fingerprint uses `edges`.
        let mut inbound_edges = alloc::vec![Default::default(); edges.len()];
        for edge in edges.iter().rev() {
            let cursor = &mut offsets[usize::from(edge.to)];
            *cursor -= 1;
            inbound_edges[*cursor] = (edge.from, edge.from_slot, edge.to_slot);
        }

        let mut clear_port_count = 0;
        let mut act_signals = 0usize;
        let mut act_emits = 0usize;
        let mut delay_buffer_len = 0;
        // Ring starts follow knot order, which is the checkpoint layout of the delay buffer.
        let mut sense_domains = alloc::vec![None; n];
        for (ki, k) in knots.iter_mut().enumerate() {
            let start = offsets[ki];
            let inbound = &inbound_edges[start..offsets[ki + 1]];
            for p in ports_of(&k.kind) {
                if p.dir == PortDir::In {
                    let wired = inbound.iter().any(|&(_, _, ts)| ts == p.slot);
                    clear_port_count += usize::from(!wired);
                }
            }
            match &k.kind {
                KnotKind::SignalIn { domain } => sense_domains[ki] = Some(*domain),
                KnotKind::Delay { ticks } if *ticks != 0 => {
                    let (offset, end) =
                        delay_buffer_layout(delay_buffer_len, usize::from(*ticks), &weave_id)?;
                    k.ring = offset;
                    delay_buffer_len = end;
                }
                KnotKind::SignalOut { .. } => act_signals += 1,
                KnotKind::EmitCommand { .. } => act_emits += 1,
                _ => {}
            }
        }

        let schedule = Schedule::build(&knots, topo, |kid| {
            &inbound_edges[offsets[usize::from(kid)]..offsets[usize::from(kid) + 1]]
        });

        let seed_mix = fnv1a64(weave_id.as_bytes());
        let state_fingerprint = crate::runtime_impl::runtime_state::runtime_fingerprint_for(
            &knots,
            &edges,
            &path_names,
            &cmd_names,
            opts.max_emits_per_tick,
            seed_mix,
            None,
        );

        Ok(Self {
            plan: Arc::new(CompiledPlan {
                weave_id,
                delay_buffer_len,
                act_signals,
                act_emits,
                stateless: knot_set(knots.iter().map(|knot| !knot.keeps_state())),
                knots,
                stateful,
                limited,
                names: Names::new(names),
                path_names,
                cmd_names,
                inbound_edge_count: edges.len(),
                clear_port_count,
                schedule,
                sense_domains,
                max_emits_per_tick: opts.max_emits_per_tick,
                seed_mix,
                state_fingerprint,
            }),
        })
    }

    /// Allocate fresh state without recompiling the graph. Handles are unique to this instance.
    /// `None` uses the same default seed as [`BindOpts::default`]; supplied seeds
    /// are mixed with the weave id. Every instance starts with empty outboxes.
    ///
    /// # Errors
    /// Returns [`BindError`] if the runtime owner-token space is exhausted.
    pub fn instantiate(&self, seed: Option<Seed>) -> Result<Runtime, BindError> {
        #[allow(deprecated)] // fetch_update supports the crate's Rust 1.75 MSRV.
        let owner = NEXT_RUNTIME_OWNER
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |owner| {
                owner.checked_add(1)
            })
            .unwrap_or(usize::MAX);
        reserve_owner(owner, &self.plan.weave_id)?;
        let n = self.plan.knots.len();
        let base = seed.unwrap_or(Seed(0xC0FF_EE00_D15C_AFEDu64));
        Ok(Runtime {
            owner,
            plan: Arc::clone(&self.plan),
            state: State {
                sense_values: alloc::vec![ZERO; n],
                values: self.plan.schedule.values.clone(),
                port_vals: Vec::new(),
                // Before the first loom every port reads as zero, constants included.
                ports_written: true,
                knots: alloc::vec![KnotState::default(); self.plan.stateful.len()],
                authored: false,
                delay_buf: alloc::vec![ZERO; self.plan.delay_buffer_len],
                tick: 0,
                phase: 0,
                rng: (base.0 ^ self.plan.seed_mix) | 1,
            },
            out_signals: Vec::with_capacity(self.plan.act_signals),
            out_emits: Vec::with_capacity(
                self.plan
                    .act_emits
                    .min(usize::from(self.plan.max_emits_per_tick)),
            ),
            dropped_emits: 0,
            state_fingerprint: self.plan.state_fingerprint,
        })
    }
}

impl Runtime {
    /// Share this instance's executable plan without copying its state or handles.
    pub fn compiled(&self) -> CompiledWeave {
        CompiledWeave {
            plan: Arc::clone(&self.plan),
        }
    }

    /// Last host tick supplied to `begin_frame` or restored from a checkpoint.
    /// Starts at zero. Settling does not advance the host clock.
    pub const fn tick(&self) -> u64 {
        self.state.tick
    }

    /// Compile a weave and allocate its first independent runtime.
    ///
    /// # Errors
    /// Returns [`BindError`] for invalid graphs, exceeded budgets or capacities.
    pub fn bind(weave: Weave, opts: BindOpts) -> Result<Self, BindError> {
        CompiledWeave::compile(
            weave,
            CompileOpts {
                budget: opts.budget,
                max_emits_per_tick: opts.max_emits_per_tick,
            },
        )?
        .instantiate(opts.seed)
    }

    /// Restart the shared random stream using the same seed mix as bind.
    /// This does not reset gate history or replace a held sample.
    pub fn reseed(&mut self, seed: Seed) {
        self.state.rng = (seed.0 ^ self.plan.seed_mix) | 1;
    }

    /// Resolve a `SignalIn` knot name, returning `None` for other knot kinds.
    pub fn sense_id(&self, name: &str) -> Option<SenseId> {
        let knot = self.plan.names.get(name)?;
        if !matches!(
            self.plan.knots.get(usize::from(knot))?.kind,
            KnotKind::SignalIn { .. }
        ) {
            return None;
        }
        Some(SenseId::new(self.owner, knot.get()))
    }

    /// Resolve a required `SignalIn` knot for a typed recipe port.
    pub fn required_sense(&self, name: &str) -> Result<SenseId, RecipeResolveError> {
        let Some(knot) = self.plan.names.get(name) else {
            return Err(RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::SignalIn,
                name: String::from(name),
            });
        };
        if !matches!(
            self.plan
                .knots
                .get(usize::from(knot))
                .map(|resolved| &resolved.kind),
            Some(KnotKind::SignalIn { .. })
        ) {
            return Err(RecipeResolveError::Invalid {
                endpoint: RecipeEndpoint::SignalIn,
                name: String::from(name),
                reason: "the knot is not a SignalIn",
            });
        }
        Ok(SenseId::new(self.owner, knot.get()))
    }

    /// Resolve an author knot name for checked tooling access.
    pub fn knot_id(&self, name: &str) -> Option<KnotHandle> {
        let knot = self.plan.names.get(name)?;
        Some(KnotHandle::new(self.owner, knot.get()))
    }

    /// Resolve a required author knot for a typed recipe port.
    pub fn required_knot(&self, name: &str) -> Result<KnotHandle, RecipeResolveError> {
        self.knot_id(name)
            .ok_or_else(|| RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::Knot,
                name: String::from(name),
            })
    }

    /// Resolve a `SignalOut` path string interned at bind.
    pub fn path_id(&self, path: &str) -> Option<HostPathId> {
        self.plan
            .path_names
            .iter()
            .position(|p| p == path)
            .and_then(|i| u16::try_from(i).ok())
            .map(|index| HostPathId::new(self.owner, index))
    }

    /// Resolve a required `SignalOut` path for a typed recipe port.
    pub fn required_path(&self, path: &str) -> Result<HostPathId, RecipeResolveError> {
        self.path_id(path)
            .ok_or_else(|| RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::SignalOut,
                name: String::from(path),
            })
    }

    /// Resolve an `EmitCommand` name interned at bind.
    pub fn cmd_id(&self, name: &str) -> Option<CmdId> {
        self.plan
            .cmd_names
            .iter()
            .position(|candidate| candidate == name)
            .and_then(|i| u16::try_from(i).ok())
            .map(|index| CmdId::new(self.owner, index))
    }

    /// Resolve a required `EmitCommand` name for a typed recipe port.
    pub fn required_command(&self, name: &str) -> Result<CmdId, RecipeResolveError> {
        self.cmd_id(name)
            .ok_or_else(|| RecipeResolveError::Missing {
                endpoint: RecipeEndpoint::EmitCommand,
                name: String::from(name),
            })
    }

    /// Interned path string for a dense host path id.
    pub fn path_name(&self, id: HostPathId) -> Result<&str, HandleError> {
        self.ensure_owner(id.owner, "host path")?;
        self.plan
            .path_names
            .get(usize::from(id.index))
            .map(|s| s.as_str())
            .ok_or(HandleError::InvalidHostPath { path: id })
    }

    /// Interned emit command name for a dense command id.
    pub fn cmd_name(&self, id: CmdId) -> Result<&str, HandleError> {
        self.ensure_owner(id.owner, "command")?;
        self.plan
            .cmd_names
            .get(usize::from(id.index))
            .map(|s| s.as_str())
            .ok_or(HandleError::InvalidCommand { cmd: id })
    }

    /// Set the host tick and clear the outbox, including the dropped-emit
    /// count. Held senses and settled ports retain their previous values.
    #[inline]
    pub fn begin_frame(&mut self, time: HostTime) {
        self.state.tick = time.tick;
        self.state.phase = 1;
        self.out_signals.clear();
        self.out_emits.clear();
        self.dropped_emits = 0;
    }

    /// Write held senses without changing the current settled ports.
    #[inline]
    pub fn port_writer(&mut self) -> PortWriter<'_> {
        PortWriter {
            owner: self.owner,
            sense_domains: &self.plan.sense_domains,
            sense_values: &mut self.state.sense_values,
        }
    }

    /// Borrow this frame's effects without draining them.
    pub fn outbox(&self) -> Outbox<'_> {
        Outbox {
            signals: &self.out_signals,
            emits: &self.out_emits,
            dropped_emits: self.dropped_emits,
        }
    }

    /// Capacity of the SignalOut outbox buffer (reserved at bind).
    pub fn outbox_signals_capacity(&self) -> usize {
        self.out_signals.capacity()
    }

    /// Length of the flat delay ring (sized at bind).
    pub fn delay_buf_len(&self) -> usize {
        self.state.delay_buf.len()
    }

    #[inline]
    pub(crate) fn port_index(&self, knot: KnotId, slot: PortSlot) -> usize {
        usize::from(knot) * MAX_PORTS + usize::from(slot)
    }

    #[inline]
    fn checked_port_index(&self, knot: KnotHandle, slot: PortSlot) -> Result<usize, HandleError> {
        self.ensure_owner(knot.owner, "knot")?;
        let dense = KnotId::from_raw(knot.index);
        let Some(resolved) = self.plan.knots.get(usize::from(dense)) else {
            return Err(HandleError::InvalidKnot { knot });
        };
        if usize::from(slot) >= ports_of(&resolved.kind).len() {
            return Err(HandleError::InvalidPort { knot, port: slot });
        }
        Ok(self.port_index(dense, slot))
    }

    /// Read a catalog port, returning a handle error for a foreign knot or invalid address.
    ///
    /// Reconstructing a deferred choice port allocates a temporary buffer
    /// without advancing state or appending effects. For a level you read
    /// every frame, wire a `SignalOut` and use [`Self::signal`].
    #[inline]
    pub fn get_port_checked(
        &self,
        knot: KnotHandle,
        slot: PortSlot,
    ) -> Result<Signal, HandleError> {
        Ok(self.port(self.checked_port_index(knot, slot)?))
    }

    #[inline]
    fn port(&self, index: usize) -> Signal {
        let schedule = &self.plan.schedule;
        let slot = schedule.port_slots[index] as usize;
        if self.state.ports_written {
            self.state.port_vals.get(index).copied().unwrap_or(ZERO)
        } else if slot < schedule.loom_values {
            self.state.values[slot]
        } else {
            self.hidden_port(slot)
        }
    }

    #[cold]
    fn hidden_port(&self, slot: usize) -> Signal {
        let mut values = self.state.values.clone();
        settle_hidden(&mut values, &self.plan.schedule);
        values[slot]
    }

    /// Write a catalog port, leaving storage unchanged on a handle error.
    ///
    /// Only the addressed port changes. The first write after [`Self::loom`]
    /// expands all port rows and may grow the runtime's buffer. The next
    /// settle replaces the edit. Use [`PortWriter::set_sense`] for held inputs.
    #[inline]
    pub fn set_port_checked(
        &mut self,
        knot: KnotHandle,
        slot: PortSlot,
        v: Signal,
    ) -> Result<(), HandleError> {
        let i = self.checked_port_index(knot, slot)?;
        if !self.state.ports_written {
            self.plan
                .port_rows_into(&self.state.values, &mut self.state.port_vals);
            self.state.ports_written = true;
        }
        let ports = self.plan.schedule.port_slots.len();
        self.state.port_vals.resize(ports, ZERO);
        self.state.port_vals[i] = v;
        Ok(())
    }

    /// Dense-id alias for [`Self::get_port_checked`] (tooling and bind-shape tests).
    #[inline]
    #[allow(dead_code)]
    pub(crate) fn get_port(&self, knot: KnotId, slot: PortSlot) -> Result<Signal, HandleError> {
        let handle = KnotHandle::new(self.owner, knot.get());
        self.get_port_checked(handle, slot)
    }

    /// Dense-id alias for [`Self::set_port_checked`] (tooling and bind-shape tests).
    #[inline]
    #[allow(dead_code)]
    pub(crate) fn set_port(
        &mut self,
        knot: KnotId,
        slot: PortSlot,
        v: Signal,
    ) -> Result<(), HandleError> {
        let handle = KnotHandle::new(self.owner, knot.get());
        self.set_port_checked(handle, slot, v)
    }

    pub(super) fn ensure_owner(
        &self,
        owner: usize,
        handle: &'static str,
    ) -> Result<(), HandleError> {
        if owner == self.owner {
            Ok(())
        } else {
            Err(HandleError::ForeignRuntime { handle })
        }
    }

    /// Count all bound knots, including constants and seeds without evaluation steps.
    pub fn kind_tag_count(&self) -> usize {
        self.plan.knots.len()
    }

    /// Count unwired inputs that must hold zero when the graph settles.
    pub fn clear_port_index_count(&self) -> usize {
        self.plan.clear_port_count
    }

    /// Count authored threads, excluding private dependencies added by the schedule.
    pub fn inbound_edge_count(&self) -> usize {
        self.plan.inbound_edge_count
    }
}

fn reserve_owner(owner: usize, weave_id: &str) -> Result<(), BindError> {
    if owner == usize::MAX {
        return Err(BindError::CapacityExceeded {
            weave_id: String::from(weave_id),
            resource: "runtime owner token",
            count: owner,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::weave::Edge;
    use crate::authoring::{KnotDef, Weave, WeaveDef};
    use crate::foundation::{CalcOp, FlagPriority, KnotKind, NumericPath, SignalDomain, ONE};
    use std::vec;

    fn unchecked_weave(id: &str, knots: Vec<KnotDef>, edges: Vec<Edge>) -> Weave {
        let def = WeaveDef {
            id: String::from(id),
            numeric: NumericPath::compiled(),
            knots,
            threads: Vec::new(),
        };
        Weave::from_validated(def, edges)
    }

    fn knot(id: &str, kind: KnotKind) -> KnotDef {
        KnotDef {
            id: String::from(id),
            kind,
        }
    }

    #[test]
    fn sense_seeds_lists_only_sense_knots() {
        let mut b = Weave::builder("s").unwrap();
        let k_in = b
            .knot("in", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let _k_c = b
            .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let k_n = b.knot("n", KnotKind::Not).unwrap();
        let k_out = b
            .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
            .unwrap();
        let from = b.output(&k_in, "out").unwrap();
        let to = b.input(&k_n, "in").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&k_n, "out").unwrap();
        let to = b.input(&k_out, "in").unwrap();
        b.connect(from, to).unwrap();
        let weave = b.build().unwrap();
        let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
        assert_eq!(rt.plan.schedule.senses, [(KnotId::from_raw(0), 0)]);
        assert!(rt.plan.schedule.on_starts.is_empty());
        assert_eq!(
            rt.state.values[..],
            [ZERO, ZERO, ONE, ZERO],
            "sense, zero, constant, Not"
        );
        let mut b = Weave::builder("e").unwrap();
        let k_btn = b
            .knot("btn", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let k_em = b.knot("em", KnotKind::emit_command("fire")).unwrap();
        let from = b.output(&k_btn, "out").unwrap();
        let to = b.input(&k_em, "trigger").unwrap();
        b.connect(from, to).unwrap();
        let weave = b.build().unwrap();
        let rt = Runtime::bind(
            weave.clone(),
            BindOpts {
                seed: Some(Seed(1)),
                ..BindOpts::default()
            },
        )
        .unwrap();
        let emits = rt.plan.schedule.emits.iter();
        let slots: Vec<_> = emits
            .map(|emit| [emit.trigger, emit.enable, emit.payload])
            .collect();
        assert_eq!(
            slots,
            [[0, 0, 1]],
            "the unwired enable reads the trigger, the unwired payload reads zero"
        );
    }

    #[test]
    fn cmd_name_and_path_name_lookup() {
        let mut b = Weave::builder("e").unwrap();
        let k_btn = b
            .knot("btn", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let k_em = b.knot("em", KnotKind::emit_command("fire")).unwrap();
        let k_out = b
            .knot("out", KnotKind::signal_out("y", SignalDomain::Bool))
            .unwrap();
        let from = b.output(&k_btn, "out").unwrap();
        let to = b.input(&k_em, "trigger").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&k_btn, "out").unwrap();
        let to = b.input(&k_out, "in").unwrap();
        b.connect(from, to).unwrap();
        let weave = b.build().unwrap();
        let rt = Runtime::bind(
            weave.clone(),
            BindOpts {
                seed: Some(Seed(1)),
                ..BindOpts::default()
            },
        )
        .unwrap();
        let cmd = rt.plan.knots[usize::from(rt.plan.names.get("em").unwrap())]
            .cmd
            .unwrap();
        assert_eq!(rt.cmd_name(CmdId::new(rt.owner, cmd)), Ok("fire"));
        let invalid_cmd = CmdId::new(rt.owner, 99);
        assert_eq!(
            rt.cmd_name(invalid_cmd),
            Err(HandleError::InvalidCommand { cmd: invalid_cmd })
        );
        let path = rt.path_id("y").unwrap();
        assert_eq!(rt.path_name(path), Ok("y"));
        let invalid_path = HostPathId::new(rt.owner, 99);
        assert_eq!(
            rt.path_name(invalid_path),
            Err(HandleError::InvalidHostPath { path: invalid_path })
        );
    }

    #[test]
    fn compile_preserves_lifo_order_for_ready_roots_and_siblings() {
        let weave = Weave::compose("ties", |c| {
            let a = c.bool_input("a")?;
            let b = c.bool_input("b")?;
            c.signal_out("a-child", "a-child", &a)?;
            c.signal_out("b-first", "b-first", &b)?;
            c.signal_out("b-last", "b-last", &b)?;
            Ok(())
        })
        .unwrap();
        let mut rt = Runtime::bind(weave, BindOpts::default()).unwrap();
        rt.loom();
        let paths: Vec<_> = rt
            .outbox()
            .signals()
            .iter()
            .map(|sample| rt.path_name(sample.path).unwrap())
            .collect();
        assert_eq!(paths, ["b-last", "b-first", "a-child"]);
    }

    #[test]
    fn checked_port_access_reports_oob_without_mutation() {
        let mut b = Weave::builder("x").unwrap();
        let _k_c = b
            .knot("c", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let weave = b.build().unwrap();
        let mut rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
        let far = KnotId::try_from(999usize).unwrap();
        let far_handle = KnotHandle::new(rt.owner, far.get());
        assert_eq!(
            rt.get_port(far, PortSlot::new(0)),
            Err(HandleError::InvalidKnot { knot: far_handle })
        );
        assert_eq!(
            rt.set_port(far, PortSlot::new(0), ONE),
            Err(HandleError::InvalidKnot { knot: far_handle })
        );
        let _ = FlagPriority::SetWins;
    }

    #[test]
    fn dropped_emit_count_saturates() {
        let mut b = Weave::builder("emit-saturation").unwrap();
        let input = b
            .knot("input", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let emit = b.knot("emit", KnotKind::emit_command("fire")).unwrap();
        let from = b.output(&input, "out").unwrap();
        let to = b.input(&emit, "trigger").unwrap();
        b.connect(from, to).unwrap();
        let mut rt = Runtime::bind(
            b.build().unwrap(),
            BindOpts {
                max_emits_per_tick: 0,
                ..BindOpts::default()
            },
        )
        .unwrap();
        let cmd = rt.cmd_id("fire").unwrap();
        rt.dropped_emits = usize::MAX;

        crate::runtime_impl::loom::push_emit(
            &mut rt.out_emits,
            &mut rt.dropped_emits,
            rt.plan.max_emits_per_tick,
            cmd,
            ONE,
        );

        assert_eq!(rt.dropped_emits, usize::MAX);
        assert!(rt.out_emits.is_empty());
    }

    #[test]
    fn emit_outbox_reservation_respects_the_runtime_cap() {
        let mut b = Weave::builder("emit-reservation").unwrap();
        let trigger = b
            .knot("trigger", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        for i in 0..4 {
            let emit = b
                .knot(
                    alloc::format!("emit-{i}"),
                    KnotKind::emit_command(alloc::format!("command-{i}")),
                )
                .unwrap();
            let from = b.output(&trigger, "out").unwrap();
            let to = b.input(&emit, "trigger").unwrap();
            b.connect(from, to).unwrap();
        }
        let weave = b.build().unwrap();

        for (cap, expected) in [(0, 0), (2, 2), (4, 4), (8, 4)] {
            let rt = Runtime::bind(
                weave.clone(),
                BindOpts {
                    max_emits_per_tick: cap,
                    ..BindOpts::default()
                },
            )
            .unwrap();
            assert_eq!(rt.out_emits.capacity(), expected);
        }
    }

    #[test]
    fn clear_only_unwired_ins() {
        let mut b = Weave::builder("fl").unwrap();
        let k_f = b
            .knot("f", KnotKind::flag(FlagPriority::SetWins, false))
            .unwrap();
        let k_o = b
            .knot("o", KnotKind::signal_out("y", SignalDomain::Bool))
            .unwrap();
        let from = b.output(&k_f, "out").unwrap();
        let to = b.input(&k_o, "in").unwrap();
        b.connect(from, to).unwrap();
        let weave = b.build().unwrap();
        let rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
        assert_eq!(
            rt.clear_port_index_count(),
            3,
            "unwired Flag Ins must clear"
        );
    }

    #[test]
    fn bind_builds_hot_path_tables() {
        let mut b = Weave::builder("h").unwrap();
        let k_a = b
            .knot("a", KnotKind::signal_in(SignalDomain::Bool))
            .unwrap();
        let k_n = b.knot("n", KnotKind::not()).unwrap();
        let k_o = b
            .knot("o", KnotKind::signal_out("y", SignalDomain::Bool))
            .unwrap();
        let from = b.output(&k_a, "out").unwrap();
        let to = b.input(&k_n, "in").unwrap();
        b.connect(from, to).unwrap();
        let from = b.output(&k_n, "out").unwrap();
        let to = b.input(&k_o, "in").unwrap();
        b.connect(from, to).unwrap();
        let weave = b.build().unwrap();
        let mut rt = Runtime::bind(weave.clone(), BindOpts::default()).unwrap();
        assert_eq!(rt.kind_tag_count(), weave.knots().len());
        assert_eq!(rt.clear_port_index_count(), 0);
        assert_eq!(rt.inbound_edge_count(), 2);
        assert_eq!(
            rt.plan.schedule.runs.len(),
            1,
            "senses are seeded and signals are copied, neither is evaluated"
        );
        let n_handle = rt.knot_id("n").unwrap();
        rt.set_port_checked(n_handle, PortSlot::new(0), ONE)
            .unwrap();
        assert_eq!(rt.get_port_checked(n_handle, PortSlot::new(0)), Ok(ONE));
    }

    #[test]
    fn defensive_bind_phase_rejects_a_cycle() {
        let edge = |from, to| Edge {
            from: KnotId::from_raw(from),
            from_slot: PortSlot::new(1),
            to: KnotId::from_raw(to),
            to_slot: PortSlot::new(0),
        };
        let cycle = unchecked_weave(
            "cycle",
            vec![knot("a", KnotKind::Not), knot("b", KnotKind::Not)],
            vec![edge(0, 1), edge(1, 0)],
        );
        let error = CompiledWeave::compile(cycle, CompileOpts::default())
            .err()
            .expect("a cyclic graph cannot yield a complete order");
        assert!(matches!(error, BindError::InvalidTopology { .. }));
    }

    #[test]
    fn every_name_resolves_at_the_knot_limit() {
        let knots = (0..u16::MAX)
            .map(|i| {
                knot(
                    &alloc::format!("k{i}"),
                    KnotKind::constant(ONE, SignalDomain::Bool),
                )
            })
            .collect();
        let compiled = CompiledWeave::compile(
            unchecked_weave("full", knots, Vec::new()),
            CompileOpts {
                budget: Budget {
                    max_knots: u16::MAX,
                    ..Budget::default()
                },
                ..CompileOpts::default()
            },
        )
        .unwrap();
        for i in 0..u16::MAX {
            let id = compiled.plan.names.get(&alloc::format!("k{i}"));
            assert_eq!(id, Some(KnotId::from_raw(i)));
        }
        assert_eq!(compiled.plan.names.get("k65535"), None);
    }

    #[test]
    fn defensive_bind_phase_checks_dense_capacities_before_allocation() {
        assert_eq!(
            reserve_owner(usize::MAX, "owner"),
            Err(BindError::CapacityExceeded {
                weave_id: String::from("owner"),
                resource: "runtime owner token",
                count: usize::MAX,
            })
        );
        assert_eq!(reserve_owner(1, "owner"), Ok(()));

        let excessive_knots = (0..=(usize::from(u16::MAX) + 1))
            .map(|_| knot("", KnotKind::OnStart))
            .collect();
        // Too many knots cannot enter the budget walk, so lower them directly.
        let error = CompiledWeave::bind_validated(
            unchecked_weave("too-many-knots", excessive_knots, Vec::new()),
            CompileOpts::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .err()
        .expect("the knot count must exceed the compact id space");
        assert_eq!(
            error,
            BindError::CapacityExceeded {
                weave_id: String::from("too-many-knots"),
                resource: "knot",
                count: usize::from(u16::MAX) + 2,
            }
        );

        let delay_knots = (0..256)
            .map(|_| knot("", KnotKind::Delay { ticks: 256 }))
            .collect();
        let error = CompiledWeave::compile(
            unchecked_weave("delay-capacity", delay_knots, Vec::new()),
            CompileOpts {
                budget: Budget {
                    max_delay_path_sum: 256,
                    ..Budget::default()
                },
                ..CompileOpts::default()
            },
        )
        .err()
        .expect("the individual delays fit but their combined buffer does not");
        assert_eq!(
            error,
            BindError::CapacityExceeded {
                weave_id: String::from("delay-capacity"),
                resource: "delay buffer",
                count: usize::from(u16::MAX) + 1,
            }
        );
    }

    #[test]
    fn defensive_compact_capacity_guards_report_the_next_entry() {
        let overflow_index = usize::from(u16::MAX) + 1;
        let mut path_index = BTreeMap::new();
        assert_eq!(
            intern_host_path(
                "overflow".into(),
                &mut path_index,
                overflow_index,
                "path-capacity"
            ),
            Err(BindError::CapacityExceeded {
                weave_id: String::from("path-capacity"),
                resource: "host path",
                count: overflow_index + 1,
            })
        );

        let mut cmd_index = BTreeMap::new();
        assert_eq!(
            intern_command(
                "overflow".into(),
                &mut cmd_index,
                overflow_index,
                "command-capacity"
            ),
            Err(BindError::CapacityExceeded {
                weave_id: String::from("command-capacity"),
                resource: "command",
                count: overflow_index + 1,
            })
        );

        assert_eq!(
            delay_buffer_layout(overflow_index, 1, "delay-offset-capacity"),
            Err(BindError::CapacityExceeded {
                weave_id: String::from("delay-offset-capacity"),
                resource: "delay buffer offset",
                count: overflow_index,
            })
        );
        assert_eq!(
            checked_delay_buffer_len(usize::MAX, 1, "delay-overflow"),
            Err(BindError::CapacityExceeded {
                weave_id: String::from("delay-overflow"),
                resource: "delay buffer",
                count: usize::MAX,
            })
        );
    }

    #[test]
    fn preinterned_tables_propagate_path_and_command_capacity_errors() {
        let full_names = vec![String::new(); usize::from(u16::MAX) + 1];
        let path_error = CompiledWeave::bind_validated(
            unchecked_weave(
                "path-capacity",
                vec![knot(
                    "output",
                    KnotKind::signal_out("too-many-paths", SignalDomain::Bool),
                )],
                Vec::new(),
            ),
            CompileOpts::default(),
            vec![KnotId::from_raw(0)],
            full_names,
            Vec::new(),
        )
        .err()
        .expect("the next host path must exceed its compact id space");
        assert!(matches!(
            path_error,
            BindError::CapacityExceeded {
                resource: "host path",
                count,
                ..
            } if count == usize::from(u16::MAX) + 2
        ));

        let full_names = vec![String::new(); usize::from(u16::MAX) + 1];
        let command_error = CompiledWeave::bind_validated(
            unchecked_weave(
                "command-capacity",
                vec![knot("emit", KnotKind::emit_command("too-many-commands"))],
                Vec::new(),
            ),
            CompileOpts::default(),
            vec![KnotId::from_raw(0)],
            Vec::new(),
            full_names,
        )
        .err()
        .expect("the next command must exceed its compact id space");
        assert!(matches!(
            command_error,
            BindError::CapacityExceeded {
                resource: "command",
                count,
                ..
            } if count == usize::from(u16::MAX) + 2
        ));
    }

    #[test]
    fn div_without_an_rhs_edge_divides_by_zero_defensively() {
        let weave = unchecked_weave(
            "unwired-divisor",
            vec![knot(
                "div",
                KnotKind::calc(CalcOp::Div, SignalDomain::Level),
            )],
            Vec::new(),
        );
        let mut runtime = Runtime::bind(weave, BindOpts::default())
            .expect("the defensive bind phase can represent an unwired calc");
        runtime.loom();
        let div = runtime.knot_id("div").unwrap();
        assert_eq!(runtime.get_port_checked(div, PortSlot::new(2)), Ok(ZERO));
    }

    #[test]
    fn sense_id_rejects_existing_non_sense_knots() {
        let mut b = Weave::builder("sense-id-kind").unwrap();
        b.knot("constant", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let rt = Runtime::bind(b.build().unwrap(), BindOpts::default()).unwrap();

        assert_eq!(rt.sense_id("constant"), None);
    }
}
