//! Compile a validated [`Weave`] into a plan shared by independent [`Runtime`]s.
//!
//! [`Schedule`] orders the knots for settling and places their values. Port rows
//! and delay storage keep authored knot order, so handles and checkpoints stay
//! independent of the execution plan.

#![allow(clippy::result_large_err)] // Preserve contextual public BindError payloads.

use alloc::sync::Arc;
use std::collections::BTreeMap;
use std::string::String;
use std::vec::Vec;

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::authoring::validate::{validate_compile_walk, CompileWalk};
use crate::authoring::{Budget, Weave, WeaveDef};
use crate::foundation::{
    port_slot, ports_of, HostTime, KnotId, KnotKind, PortDir, PortSlot, Seed, Signal, SignalDomain,
    ZERO,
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
    /// Further emits in the same frame are dropped without panicking. Their
    /// exact count is exposed through [`Outbox::dropped_emits`] until the next
    /// [`Runtime::begin_frame`]. A cap of zero drops every emit.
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

#[derive(Clone, Debug)]
pub(crate) struct ResolvedKnot {
    pub(crate) kind: KnotKind,
    /// For SignalOut / Emit after intern
    pub(crate) path: Option<u16>,
    pub(crate) cmd: Option<u16>,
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
/// Compilation validates budgets and resolves names, ports, topology, dispatch and
/// delay layouts once. Instantiation allocates only mutable state and outboxes;
/// no runtime state or host handles are shared. Dropping this value does not
/// invalidate its instances. Like [`Runtime`], this requires pointer-width atomics.
#[derive(Clone)]
pub struct CompiledWeave {
    pub(crate) plan: Arc<CompiledPlan>,
}

pub(crate) struct CompiledPlan {
    weave_id: String,
    delay_buffer_len: usize,
    act_signals: usize,
    act_emits: usize,
    pub(crate) max_emits_per_tick: u16,
    pub(crate) seed_mix: u64,
    state_fingerprint: u64,
    pub(crate) knots: Vec<ResolvedKnot>,
    /// Author name → dense knot index, in deterministic name order.
    pub(crate) name_to_id: BTreeMap<String, KnotId>,
    pub(crate) path_names: Vec<String>,
    pub(crate) cmd_names: Vec<String>,
    inbound_edge_count: usize,
    /// Unwired inputs, which hold zero in every loom.
    clear_port_count: usize,
    pub(crate) schedule: Schedule,
    /// Domain of each SignalIn by knot index; `None` for other kinds. Host writes check it
    /// here instead of striding the much larger `knots` rows.
    pub(crate) sense_domains: Vec<Option<SignalDomain>>,
}

/// Bound runtime: shared executable graph and independently owned mutable state.
///
/// Sole executable artifact after bind. Sample senses through [`PortWriter`],
/// settle with [`Self::loom`], then read [`Self::outbox`].
pub struct Runtime {
    pub(crate) owner: usize,
    pub(crate) plan: Arc<CompiledPlan>,
    /// Host-fed sense outputs (SignalIn).
    pub(crate) sense_values: Vec<Signal>,
    /// Settled outputs followed by scratch slots for deferred choice ports.
    pub(crate) values: Vec<Signal>,
    /// Port rows indexed by `knot * MAX_PORTS + slot`. Current only while
    /// `ports_written`; otherwise the schedule maps ports to `values`.
    pub(crate) port_vals: Vec<Signal>,
    /// Knot state for stateful runes
    pub(crate) prev_in: Vec<Signal>,
    pub(crate) prev_dec: Vec<Signal>,
    pub(crate) counter: Vec<i32>,
    pub(crate) flag: Vec<bool>,
    pub(crate) timer_left: Vec<u16>,
    pub(crate) on_start_done: Vec<bool>,
    /// Delay ring: flat buffer + per-knot (offset, len, head).
    pub(crate) delay_buf: Vec<Signal>,
    pub(crate) delay_head: Vec<u16>,
    pub(crate) out_signals: Vec<SignalOutSample>,
    pub(crate) out_emits: Vec<Emit>,
    pub(crate) dropped_emits: usize,
    pub(crate) tick: u64,
    pub(crate) phase: u8,
    /// Before the first settle, after restore, or after a direct port write,
    /// reads must use the exact port rows. The next loom replaces this view.
    pub(crate) ports_written: bool,
    /// Deterministic xorshift state for Random knots (never zero).
    pub(crate) rng: u64,
    /// Copy of the plan fingerprint, preserving the existing const accessor.
    pub(crate) state_fingerprint: u64,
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

/// Convert an authoring-order index to the compact runtime knot id.
///
/// Both bind passes use this guard: the first protects name and intern tables,
/// and the second protects the dense hot-path arrays built from those tables.
fn dense_knot_id(index: usize, weave_id: &str) -> Result<KnotId, BindError> {
    KnotId::try_from(index).map_err(|_| BindError::CapacityExceeded {
        weave_id: String::from(weave_id),
        resource: "knot",
        count: index + 1,
    })
}

/// Intern a SignalOut path while preserving compact host-path ids.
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

/// Intern an EmitCommand name while preserving compact command ids.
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

/// Add a delay extent while preserving the error reported by the original bind
/// phase when the host architecture's usize capacity would overflow.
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

/// Calculate the next delay-ring extent before allocating the backing buffer.
///
/// `current_len` is passed separately so the compact-index guard remains
/// directly testable even though a validated weave cannot reach its impossible
/// overflow state.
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
    /// Validate and consume a weave into dense executable state.
    ///
    /// # Errors
    ///
    /// Returns [`BindError`] when budget validation fails, dense capacity is
    /// exceeded, a port cannot be resolved, or topo order cannot be built.
    pub fn compile(weave: Weave, opts: CompileOpts) -> Result<Self, BindError> {
        let walk = validate_compile_walk(&weave, &opts.budget).map_err(|source| {
            BindError::InvalidWeave {
                weave_id: String::from(weave.id()),
                source,
            }
        })?;

        Self::bind_validated(weave, opts, walk, Vec::new(), Vec::new())
    }

    /// Lower a budget-checked weave using its topological order. Production starts
    /// with empty name tables; capacity fixtures can supply preinterned names.
    fn bind_validated(
        weave: Weave,
        opts: CompileOpts,
        CompileWalk { topo, endpoints }: CompileWalk,
        mut path_names: Vec<String>,
        mut cmd_names: Vec<String>,
    ) -> Result<Self, BindError> {
        let mut name_to_id = BTreeMap::new();
        let mut path_index: BTreeMap<String, u16> = BTreeMap::new();
        let mut cmd_index: BTreeMap<String, u16> = BTreeMap::new();

        let def = WeaveDef::from(weave);
        let mut weave_id = def.id;
        weave_id.shrink_to_fit();
        let mut knots = Vec::with_capacity(def.knots.len());
        for (i, mut k) in def.knots.into_iter().enumerate() {
            let id = dense_knot_id(i, &weave_id)?;
            name_to_id.insert(k.id, id);

            // Resolved endpoint spellings live in the intern tables, not the kind.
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
            });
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

        let mut threads = Vec::with_capacity(def.threads.len());
        for (i, t) in def.threads.iter().enumerate() {
            let (fk, tk) = if let Some(pairs) = &endpoints {
                let (from, to) = pairs[i];
                (KnotId::from_raw(from), KnotId::from_raw(to))
            } else {
                // Without a complete walk resolve both names before either port.
                let fk =
                    name_to_id
                        .get(&t.from.knot)
                        .ok_or_else(|| BindError::InvalidReference {
                            weave_id: weave_id.clone(),
                            knot: t.from.knot.clone(),
                            port: t.from.port.clone(),
                        })?;
                let tk = name_to_id
                    .get(&t.to.knot)
                    .ok_or_else(|| BindError::InvalidReference {
                        weave_id: weave_id.clone(),
                        knot: t.to.knot.clone(),
                        port: t.to.port.clone(),
                    })?;
                (*fk, *tk)
            };
            let fs = port_slot(&knots[usize::from(fk)].kind, &t.from.port).ok_or_else(|| {
                BindError::InvalidReference {
                    weave_id: weave_id.clone(),
                    knot: t.from.knot.clone(),
                    port: t.from.port.clone(),
                }
            })?;
            let ts = port_slot(&knots[usize::from(tk)].kind, &t.to.port).ok_or_else(|| {
                BindError::InvalidReference {
                    weave_id: weave_id.clone(),
                    knot: t.to.knot.clone(),
                    port: t.to.port.clone(),
                }
            })?;
            threads.push((fk, fs, tk, ts));
        }
        drop(endpoints);

        let n = knots.len();
        if topo.len() != n {
            return Err(BindError::InvalidTopology { weave_id });
        }
        // Counts become exclusive row ends; the sentinel stays at the total edge count.
        let mut offsets = alloc::vec![0usize; n + 1];
        for &(_, _, to, _) in &threads {
            offsets[usize::from(to)] += 1;
        }
        let mut end = 0;
        for offset in &mut offsets {
            end += *offset;
            *offset = end;
        }
        // Fill each row backwards in reverse author order. The cursors finish at
        // row starts, and the fingerprint still sees the original thread order.
        let mut inbound_edges = alloc::vec![Default::default(); threads.len()];
        for &(from, fs, to, ts) in threads.iter().rev() {
            let cursor = &mut offsets[usize::from(to)];
            *cursor -= 1;
            inbound_edges[*cursor] = (from, fs, ts);
        }

        let mut clear_port_count = 0;
        let mut act_signals = 0usize;
        let mut act_emits = 0usize;
        let mut delay_buffer_len = 0;
        // Ring starts follow knot order, which is the checkpoint layout of the delay buffer.
        let mut delay_offsets: Vec<(KnotId, u16)> = Vec::new();
        let mut sense_domains = alloc::vec![None; n];
        for (ki, k) in knots.iter().enumerate() {
            let kid = dense_knot_id(ki, &weave_id)?;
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
                    delay_offsets.push((kid, offset));
                    delay_buffer_len = end;
                }
                KnotKind::SignalOut { .. } => act_signals += 1,
                KnotKind::EmitCommand { .. } => act_emits += 1,
                _ => {}
            }
        }

        let schedule = Schedule::build(
            &knots,
            topo,
            |kid| &inbound_edges[offsets[usize::from(kid)]..offsets[usize::from(kid) + 1]],
            &delay_offsets,
        );

        let seed_mix = fnv1a64(weave_id.as_bytes());
        let state_fingerprint = crate::runtime_impl::runtime_state::runtime_fingerprint_for(
            &knots,
            &threads,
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
                knots,
                name_to_id,
                path_names,
                cmd_names,
                inbound_edge_count: threads.len(),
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
            sense_values: alloc::vec![ZERO; n],
            values: self.plan.schedule.values.clone(),
            port_vals: alloc::vec![ZERO; n * MAX_PORTS],
            prev_in: alloc::vec![ZERO; n],
            prev_dec: alloc::vec![ZERO; n],
            counter: alloc::vec![0; n],
            flag: alloc::vec![false; n],
            timer_left: alloc::vec![0; n],
            on_start_done: alloc::vec![false; n],
            delay_buf: alloc::vec![ZERO; self.plan.delay_buffer_len],
            delay_head: alloc::vec![0; n],
            out_signals: Vec::with_capacity(self.plan.act_signals),
            out_emits: Vec::with_capacity(
                self.plan
                    .act_emits
                    .min(usize::from(self.plan.max_emits_per_tick)),
            ),
            dropped_emits: 0,
            tick: 0,
            phase: 0,
            // Before the first loom every port reads as zero, constants included.
            ports_written: true,
            rng: (base.0 ^ self.plan.seed_mix) | 1,
            state_fingerprint: self.plan.state_fingerprint,
        })
    }
}

impl Runtime {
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

    /// Restore PRNG stream (room retry). Same mix as bind: `seed ^ fnv(weave.id) | 1`.
    pub fn reseed(&mut self, seed: Seed) {
        self.rng = (seed.0 ^ self.plan.seed_mix) | 1;
    }

    /// Resolve a `SignalIn` author name to a dense sense id (setup only).
    pub fn sense_id(&self, name: &str) -> Option<SenseId> {
        let knot = self.plan.name_to_id.get(name).copied()?;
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
        let Some(knot) = self.plan.name_to_id.get(name).copied() else {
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
        self.plan
            .name_to_id
            .get(name)
            .map(|knot| KnotHandle::new(self.owner, knot.get()))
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

    /// Start a frame: set tick and clear acts and dropped-emit telemetry.
    pub fn begin_frame(&mut self, time: HostTime) {
        self.tick = time.tick;
        self.phase = 1;
        self.out_signals.clear();
        self.out_emits.clear();
        self.dropped_emits = 0;
    }

    /// Borrow for host sense writes (`set_sense` with dense ids only).
    pub fn port_writer(&mut self) -> PortWriter<'_> {
        PortWriter {
            owner: self.owner,
            sense_domains: &self.plan.sense_domains,
            sense_values: &mut self.sense_values,
        }
    }

    /// Read-only view of acts and dropped-emit telemetry for this frame.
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
        self.delay_buf.len()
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
    /// After [`Self::loom`], reading an intermediate port skipped by an optimized
    /// choice allocates a temporary buffer and evaluates the deferred operations.
    /// This never advances state or appends effects. For a value needed on every
    /// frame, wire it to a `SignalOut` so it stays in the regular settle pass.
    #[inline]
    pub fn get_port_checked(
        &self,
        knot: KnotHandle,
        slot: PortSlot,
    ) -> Result<Signal, HandleError> {
        Ok(self.port(self.checked_port_index(knot, slot)?))
    }

    /// Read slot zero of a generated `SignalOut`. The binding resolves the
    /// knot once, but replacing its runtime must still invalidate the handle.
    #[cfg(feature = "declarations")]
    #[doc(hidden)]
    #[inline]
    pub fn signal_input(&self, knot: KnotHandle) -> Result<Signal, HandleError> {
        self.ensure_owner(knot.owner, "knot")?;
        Ok(self.port(usize::from(knot.index) * MAX_PORTS))
    }

    #[inline]
    fn port(&self, index: usize) -> Signal {
        let schedule = &self.plan.schedule;
        let slot = schedule.port_slots[index] as usize;
        if self.ports_written {
            self.port_vals[index]
        } else if slot < schedule.loom_values {
            self.values[slot]
        } else {
            self.hidden_port(slot)
        }
    }

    /// Value of a knot inside a choice, which loom does not settle.
    #[cold]
    fn hidden_port(&self, slot: usize) -> Signal {
        let mut values = self.values.clone();
        settle_hidden(&mut values, &self.plan.schedule);
        values[slot]
    }

    /// Store every port value by `knot * MAX_PORTS + slot`, as checkpoints do.
    pub(crate) fn port_rows_into(&self, rows: &mut Vec<Signal>) {
        rows.clear();
        if self.ports_written {
            rows.extend_from_slice(&self.port_vals);
            return;
        }
        let schedule = &self.plan.schedule;
        let first = self.port_vals.len();
        if schedule.loom_values == self.values.len() {
            rows.resize(first, ZERO);
            schedule.write_ports(&self.values, rows);
            return;
        }
        // Only optimized choices need scratch space. Keep it past the rows in
        // the caller's buffer so later snapshot_into calls can reuse it.
        rows.reserve(first + self.values.len());
        rows.resize(first, ZERO);
        rows.extend_from_slice(&self.values);
        let (ports, values) = rows.split_at_mut(first);
        settle_hidden(values, schedule);
        schedule.write_ports(values, ports);
        rows.truncate(first);
    }

    /// Replace the port rows the host sees until the next loom.
    pub(crate) fn write_port_rows(&mut self, rows: &[Signal]) {
        self.port_vals.copy_from_slice(rows);
        self.ports_written = true;
    }

    /// Write a catalog port, leaving storage unchanged on a handle error.
    ///
    /// This changes only the addressed port, not its peers on the same thread.
    /// The first write after [`Self::loom`] materializes all port rows, including
    /// deferred choice intermediates. The next settle replaces these edits.
    /// Use [`PortWriter::set_sense`] for host input that persists across frames.
    #[inline]
    pub fn set_port_checked(
        &mut self,
        knot: KnotHandle,
        slot: PortSlot,
        v: Signal,
    ) -> Result<(), HandleError> {
        let i = self.checked_port_index(knot, slot)?;
        if !self.ports_written {
            self.port_vals.fill(ZERO);
            let schedule = &self.plan.schedule;
            settle_hidden(&mut self.values, schedule);
            schedule.write_ports(&self.values, &mut self.port_vals);
            self.ports_written = true;
        }
        self.port_vals[i] = v;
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

    fn ensure_owner(&self, owner: usize, handle: &'static str) -> Result<(), HandleError> {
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

    /// Count all bound threads, including inputs copied directly by a step.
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
    use crate::authoring::{KnotDef, PortRefDef, ThreadDef, Weave, WeaveDef};
    use crate::foundation::{CalcOp, FlagPriority, KnotKind, NumericPath, SignalDomain, ONE};
    use crate::runtime_impl::kind_tag::KindTag;
    use std::vec;

    fn unchecked_weave(id: &str, knots: Vec<KnotDef>, threads: Vec<ThreadDef>) -> Weave {
        Weave::from_validated(WeaveDef {
            id: String::from(id),
            numeric: NumericPath::compiled(),
            knots,
            threads,
        })
    }

    // Invalid references and unrepresentable knot counts cannot enter the budget
    // walk. Exercise their lowering errors before the order length is checked.
    fn bind_unchecked(id: &str, knots: Vec<KnotDef>, threads: Vec<ThreadDef>) -> BindError {
        CompiledWeave::bind_validated(
            unchecked_weave(id, knots, threads),
            CompileOpts::default(),
            CompileWalk::default(),
            Vec::new(),
            Vec::new(),
        )
        .err()
        .expect("malformed internal weave must not bind")
    }

    fn tag_of(plan: &CompiledPlan, kid: KnotId) -> KindTag {
        let mut steps = plan.schedule.steps.iter();
        steps.find(|step| step.kid == kid).unwrap().tag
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
        assert_eq!(rt.plan.schedule.sense_ins, [KnotId::from_raw(0)]);
        assert!(rt.plan.schedule.on_starts.is_empty());
        assert_eq!(
            rt.values[..],
            [ZERO, ZERO, ONE, ZERO],
            "zero, sense, constant, Not"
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
        let em = *rt.plan.name_to_id.get("em").expect("em knot");
        assert!(matches!(
            tag_of(&rt.plan, em),
            KindTag::EmitCommand {
                enable_wired: false
            }
        ));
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
        let cmd = rt.plan.knots[usize::from(*rt.plan.name_to_id.get("em").unwrap())]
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
            2,
            "senses are seeded, not evaluated"
        );
        let n_handle = rt.knot_id("n").unwrap();
        rt.set_port_checked(n_handle, PortSlot::new(0), ONE)
            .unwrap();
        assert_eq!(rt.get_port_checked(n_handle, PortSlot::new(0)), Ok(ONE));
    }

    #[test]
    fn defensive_bind_phase_rejects_invalid_internal_definitions() {
        let constant = || knot("constant", KnotKind::constant(ONE, SignalDomain::Bool));
        let out = || knot("out", KnotKind::signal_out("out", SignalDomain::Bool));

        let error = bind_unchecked(
            "missing-from",
            vec![constant()],
            vec![ThreadDef {
                from: PortRefDef::new("missing", "out"),
                to: PortRefDef::new("constant", "out"),
            }],
        );
        assert!(matches!(
            error,
            BindError::InvalidReference { knot, port, .. } if knot == "missing" && port == "out"
        ));

        let error = bind_unchecked(
            "missing-to",
            vec![constant()],
            vec![ThreadDef {
                from: PortRefDef::new("constant", "out"),
                to: PortRefDef::new("missing", "in"),
            }],
        );
        assert!(matches!(
            error,
            BindError::InvalidReference { knot, port, .. } if knot == "missing" && port == "in"
        ));

        let error = bind_unchecked(
            "missing-from-port",
            vec![constant(), out()],
            vec![ThreadDef {
                from: PortRefDef::new("constant", "in"),
                to: PortRefDef::new("out", "in"),
            }],
        );
        assert!(matches!(
            error,
            BindError::InvalidReference { knot, port, .. } if knot == "constant" && port == "in"
        ));

        let error = bind_unchecked(
            "missing-to-port",
            vec![constant(), out()],
            vec![ThreadDef {
                from: PortRefDef::new("constant", "out"),
                to: PortRefDef::new("out", "out"),
            }],
        );
        assert!(matches!(
            error,
            BindError::InvalidReference { knot, port, .. } if knot == "out" && port == "out"
        ));

        let cycle = unchecked_weave(
            "cycle",
            vec![knot("a", KnotKind::Not), knot("b", KnotKind::Not)],
            vec![
                ThreadDef {
                    from: PortRefDef::new("a", "out"),
                    to: PortRefDef::new("b", "in"),
                },
                ThreadDef {
                    from: PortRefDef::new("b", "out"),
                    to: PortRefDef::new("a", "in"),
                },
            ],
        );
        let error = CompiledWeave::compile(cycle, CompileOpts::default())
            .err()
            .expect("a cyclic graph cannot yield a complete order");
        assert!(matches!(error, BindError::InvalidTopology { .. }));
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
        let error = bind_unchecked("too-many-knots", excessive_knots, Vec::new());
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
            CompileWalk {
                topo: vec![KnotId::from_raw(0)],
                endpoints: None,
            },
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
            CompileWalk {
                topo: vec![KnotId::from_raw(0)],
                endpoints: None,
            },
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
