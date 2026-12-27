//! Opaque, durable continuation checkpoints for [`Runtime`](super::Runtime).
//!
//! Capture a snapshot after loom settles and the host has applied the outbox,
//! before the next [`Runtime::begin_frame`]. Checkpoints preserve knot state,
//! port values, held senses, time and the random stream. [`Runtime::restore`]
//! clears the outbox so the host cannot apply saved effects twice.

#[cfg(feature = "declarations")]
pub(crate) mod view;

use crate::authoring::weave::Edge;
use crate::foundation::Signal;
use crate::foundation::{NumericPath, Seed};
use crate::runtime_impl::bind::{
    CompiledPlan, CompiledWeave, KnotState, ResolvedKnot, Runtime, MAX_PORTS,
};
use crate::runtime_impl::error::{BindRestoreError, RestoreError};
use std::boxed::Box;
use std::string::String;
use std::vec::Vec;

/// RON checkpoint codec error.
#[cfg(feature = "serde-ron")]
#[derive(Debug)]
pub enum RuntimeStateRonCodecError {
    /// RON parsing failed.
    Parse(ron::error::SpannedError),
    /// RON serialization failed.
    Serialize(ron::Error),
}

#[cfg(feature = "serde-ron")]
impl core::fmt::Display for RuntimeStateRonCodecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Parse(error) => write!(f, "runtime checkpoint RON parse error: {error}"),
            Self::Serialize(error) => {
                write!(f, "runtime checkpoint RON serialization error: {error}")
            }
        }
    }
}
#[cfg(feature = "serde-ron")]
impl std::error::Error for RuntimeStateRonCodecError {}

/// JSON checkpoint codec error.
#[cfg(feature = "serde-json")]
#[derive(Debug)]
pub enum RuntimeStateJsonCodecError {
    /// JSON parsing failed.
    Parse(serde_json::Error),
    /// JSON serialization failed.
    Serialize(serde_json::Error),
}
#[cfg(feature = "serde-json")]
impl core::fmt::Display for RuntimeStateJsonCodecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Parse(error) => write!(f, "runtime checkpoint JSON parse error: {error}"),
            Self::Serialize(error) => {
                write!(f, "runtime checkpoint JSON serialization error: {error}")
            }
        }
    }
}
#[cfg(feature = "serde-json")]
impl std::error::Error for RuntimeStateJsonCodecError {}

/// Serialize a checkpoint as pretty RON.
#[cfg(feature = "serde-ron")]
pub fn runtime_state_to_ron(state: &RuntimeState) -> Result<String, RuntimeStateRonCodecError> {
    ron::ser::to_string_pretty(state, ron::ser::PrettyConfig::default())
        .map_err(RuntimeStateRonCodecError::Serialize)
}
/// Deserialize a checkpoint from RON. Bind it with [`Runtime::bind_restored`] to validate topology and state.
#[cfg(feature = "serde-ron")]
pub fn runtime_state_from_ron(text: &str) -> Result<RuntimeState, RuntimeStateRonCodecError> {
    ron::from_str(text).map_err(RuntimeStateRonCodecError::Parse)
}
/// Serialize a checkpoint as JSON.
#[cfg(feature = "serde-json")]
pub fn runtime_state_to_json(state: &RuntimeState) -> Result<String, RuntimeStateJsonCodecError> {
    serde_json::to_string_pretty(state).map_err(RuntimeStateJsonCodecError::Serialize)
}
/// Deserialize a checkpoint from JSON. Bind it with [`Runtime::bind_restored`] to validate topology and state.
#[cfg(feature = "serde-json")]
pub fn runtime_state_from_json(text: &str) -> Result<RuntimeState, RuntimeStateJsonCodecError> {
    serde_json::from_str(text).map_err(RuntimeStateJsonCodecError::Parse)
}

/// Version of the checkpoint contract checked by [`Runtime::restore`].
pub const RUNTIME_STATE_FORMAT_VERSION: u32 = 2;

/// Opaque cloneable continuation state produced by [`Runtime::snapshot`].
///
/// The Rust layout is private, but its Serde representation is a versioned
/// save contract. It contains no outbox effects: host-applied signals and
/// commands are never replayed by a restore.
///
/// Equality compares every saved field, including the random stream and
/// exact signal bits. Unlike report equality, it distinguishes signed zeros
/// and treats identical NaN payloads as equal. It does not validate a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeState {
    version: u32,
    numeric_path: NumericPath,
    fingerprint: u64,
    data: RuntimeStateData,
}

#[derive(Clone, Debug)]
struct RuntimeStateData {
    sense_values: Vec<Signal>,
    port_vals: Vec<Signal>,
    knots: Vec<KnotState>,
    /// Decoding pads rows to the longest array. Keep the original lengths
    /// so restore and reserialization still see truncated arrays.
    knot_entries: [usize; KnotState::ARRAYS.len()],
    delay_buf: Vec<Signal>,
    tick: u64,
    phase: u8,
    rng: u64,
}

impl PartialEq for RuntimeStateData {
    fn eq(&self, other: &Self) -> bool {
        fn words(values: &[Signal]) -> impl Iterator<Item = u32> + '_ {
            values.iter().copied().map(signal_to_wire)
        }
        self.tick == other.tick
            && self.phase == other.phase
            && self.rng == other.rng
            && self.knot_entries == other.knot_entries
            && words(&self.sense_values).eq(words(&other.sense_values))
            && words(&self.port_vals).eq(words(&other.port_vals))
            && words(&self.delay_buf).eq(words(&other.delay_buf))
            && self.knots.len() == other.knots.len()
            && self.knots.iter().zip(&other.knots).all(|(a, b)| {
                signal_to_wire(a.prev_in) == signal_to_wire(b.prev_in)
                    && signal_to_wire(a.prev_dec) == signal_to_wire(b.prev_dec)
                    && a.counter == b.counter
                    && a.timer_left == b.timer_left
                    && a.delay_head == b.delay_head
                    && a.flag == b.flag
                    && a.on_start_done == b.on_start_done
            })
    }
}

impl Eq for RuntimeStateData {}

impl KnotState {
    /// Field order for `knot_entries` and restore diagnostics.
    const ARRAYS: [&'static str; 7] = [
        "prev_in",
        "prev_dec",
        "counter",
        "flag",
        "timer_left",
        "on_start_done",
        "delay_head",
    ];
}

/// Read-only state of a live runtime or a checkpoint validated against its plan.
///
/// Pass `&runtime` directly to a declared reader. For a save, call
/// [`CompiledWeave::checked_state`] once and share the returned borrow
/// across readers. Neither operation advances the graph or replays effects.
#[derive(Clone, Copy)]
pub struct StateRef<'a> {
    plan: &'a CompiledPlan,
    sense_values: &'a [Signal],
    knots: &'a [KnotState],
    delay_buf: &'a [Signal],
    tick: u64,
    ports: Ports<'a>,
}

#[derive(Clone, Copy)]
enum Ports<'a> {
    Rows(&'a [Signal]),
    Settled(&'a [Signal]),
}

impl<'a> From<&'a Runtime> for StateRef<'a> {
    #[inline]
    fn from(runtime: &'a Runtime) -> Self {
        Self {
            plan: &runtime.plan,
            sense_values: &runtime.sense_values,
            knots: &runtime.knots,
            delay_buf: &runtime.delay_buf,
            tick: runtime.tick,
            ports: if runtime.ports_written {
                Ports::Rows(&runtime.port_vals)
            } else {
                Ports::Settled(&runtime.values)
            },
        }
    }
}

impl CompiledWeave {
    /// Check a save using the same validation as [`Runtime::restore`].
    /// Returns the same [`RestoreError`] without allocating or creating a runtime.
    pub fn checked_state<'a>(
        &'a self,
        state: &'a RuntimeState,
    ) -> Result<StateRef<'a>, RestoreError> {
        self.plan.checked_state(state)
    }
}

impl RuntimeState {
    /// Host tick recorded in this save, independent of whether it is restorable.
    pub const fn tick(&self) -> u64 {
        self.data.tick
    }

    /// Snapshot format version carried by this state.
    pub const fn format_version(&self) -> u32 {
        self.version
    }

    /// Deterministic fingerprint of the immutable runtime this state requires.
    pub const fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// Numeric representation selected when this checkpoint was captured.
    pub const fn numeric_path(&self) -> NumericPath {
        self.numeric_path
    }
}

/// Authorable initial values addressed by stable knot names.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RuntimePreset {
    entries: Vec<RuntimePresetEntry>,
}

/// One named semantic initial-state value in a [`RuntimePreset`].
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RuntimePresetEntry {
    /// Set a Flag latch before the first frame.
    Flag {
        /// Authored knot name.
        knot: String,
        /// Initial latch state.
        value: bool,
    },
    /// Set a Counter before the first frame.
    Counter {
        /// Authored knot name.
        knot: String,
        /// Initial whole-number count.
        value: i32,
    },
    /// Set a held SignalIn value before the first frame.
    Sense {
        /// Authored SignalIn knot name.
        knot: String,
        /// Domain-checked held value.
        value: Signal,
    },
}

impl RuntimePreset {
    /// Create an empty semantic preset.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
    /// Add one semantic entry. Duplicate names are rejected by [`Runtime::bind_with_preset`].
    pub fn push(&mut self, entry: RuntimePresetEntry) {
        self.entries.push(entry);
    }
    /// Read the authored entries without exposing mutable runtime storage.
    pub fn entries(&self) -> &[RuntimePresetEntry] {
        &self.entries
    }
}

/// Owned, authored-name state entry for checkpoint auditing.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "signal-i32", derive(Eq))]
pub enum RuntimeStateEntry {
    /// A held SignalIn value.
    Sense {
        /// Authored SignalIn knot name.
        knot: String,
        /// Domain-checked held value.
        value: Signal,
    },
    /// A Flag latch.
    Flag {
        /// Authored Flag knot name.
        knot: String,
        /// Current latch state.
        value: bool,
    },
    /// The counter's integer state before conversion to the wire representation.
    Counter {
        /// Authored Counter knot name.
        knot: String,
        /// Exact count, even if the `f32` output rounds it.
        value: i32,
    },
    /// Timer remaining loom ticks.
    Timer {
        /// Authored Timer knot name.
        knot: String,
        /// Remaining loom ticks before expiry.
        remaining: u16,
    },
    /// Delay-ring metadata and contents in logical output order.
    Delay {
        /// Authored Delay knot name.
        knot: String,
        /// Immutable ring length fixed at bind.
        len: u16,
        /// Current ring head index.
        head: u16,
        /// Ring contents in logical output order.
        values: Vec<Signal>,
    },
    /// Edge detector history.
    Edge {
        /// Authored edge-detector knot name.
        knot: String,
        /// Previous input sample used for rising/falling detection.
        previous: Signal,
    },
    /// OnStart completion state.
    OnStart {
        /// Authored OnStart knot name.
        knot: String,
        /// Whether the one-shot pulse has already fired.
        completed: bool,
    },
    /// Random cached sample; the stream position remains opaque.
    Random {
        /// Authored Random knot name.
        knot: String,
        /// Last random sample, or zero before the first draw.
        last_sample: Signal,
        /// Whether the xorshift stream position is intentionally omitted.
        stream_is_opaque: bool,
    },
}

/// Named values for inspection, not a restorable checkpoint. The report
/// omits internal state such as the position in the random stream.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "signal-i32", derive(Eq))]
pub struct RuntimeStateReport {
    /// Checkpoint format version.
    pub version: u32,
    /// Numeric signal path.
    pub numeric_path: NumericPath,
    /// Immutable runtime fingerprint.
    pub fingerprint: u64,
    /// Last frame tick.
    pub tick: u64,
    /// Named state entries in lexical knot-name order.
    pub entries: Vec<RuntimeStateEntry>,
}

/// Checkpoints store one array per knot field in authored knot order,
/// independent of the in-memory layout of [`KnotState`].
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeStateWire<
    Words = Vec<u32>,
    Inputs = Vec<u32>,
    Counts = Vec<i32>,
    Flags = Vec<bool>,
    Ticks = Vec<u16>,
> {
    version: u32,
    numeric_path: NumericPath,
    fingerprint: u64,
    sense_values: Words,
    port_vals: Words,
    prev_in: Inputs,
    prev_dec: Inputs,
    counter: Counts,
    flag: Flags,
    timer_left: Ticks,
    on_start_done: Flags,
    delay_buf: Words,
    delay_head: Ticks,
    tick: u64,
    phase: u8,
    rng: u64,
}

fn signal_to_wire(value: Signal) -> u32 {
    #[cfg(feature = "signal-f32")]
    {
        value.to_bits()
    }
    #[cfg(feature = "signal-i32")]
    {
        value as u32
    }
}

fn signal_from_wire(value: u32) -> Signal {
    #[cfg(feature = "signal-f32")]
    {
        f32::from_bits(value)
    }
    #[cfg(feature = "signal-i32")]
    {
        value as i32
    }
}

#[cfg(feature = "serde")]
struct SignalWords<'a>(&'a [Signal]);

#[cfg(feature = "serde")]
impl serde::Serialize for SignalWords<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().copied().map(signal_to_wire))
    }
}

#[cfg(feature = "serde")]
struct KnotArray<'a, T>(&'a [KnotState], fn(&KnotState) -> T);

#[cfg(feature = "serde")]
impl<T: serde::Serialize> serde::Serialize for KnotArray<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(self.1))
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for RuntimeState {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let [prev_in, prev_dec, counter, flag, timer_left, on_start_done, delay_head] =
            self.data.knot_entries.map(|len| &self.data.knots[..len]);
        RuntimeStateWire {
            version: self.version,
            numeric_path: self.numeric_path,
            fingerprint: self.fingerprint,
            sense_values: SignalWords(&self.data.sense_values),
            port_vals: SignalWords(&self.data.port_vals),
            prev_in: KnotArray(prev_in, |knot| signal_to_wire(knot.prev_in)),
            prev_dec: KnotArray(prev_dec, |knot| signal_to_wire(knot.prev_dec)),
            counter: KnotArray(counter, |knot| knot.counter),
            flag: KnotArray(flag, |knot| knot.flag),
            timer_left: KnotArray(timer_left, |knot| knot.timer_left),
            on_start_done: KnotArray(on_start_done, |knot| knot.on_start_done),
            delay_buf: SignalWords(&self.data.delay_buf),
            delay_head: KnotArray(delay_head, |knot| knot.delay_head),
            tick: self.data.tick,
            phase: self.data.phase,
            rng: self.data.rng,
        }
        .serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for RuntimeState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire: RuntimeStateWire = RuntimeStateWire::deserialize(deserializer)?;
        let knot_entries = [
            wire.prev_in.len(),
            wire.prev_dec.len(),
            wire.counter.len(),
            wire.flag.len(),
            wire.timer_left.len(),
            wire.on_start_done.len(),
            wire.delay_head.len(),
        ];
        let most = knot_entries.into_iter().fold(0, usize::max);
        let mut knots = alloc::vec![KnotState::default(); most];
        fn fill<T>(knots: &mut [KnotState], array: Vec<T>, set: impl Fn(&mut KnotState, T)) {
            for (knot, value) in knots.iter_mut().zip(array) {
                set(knot, value);
            }
        }
        fill(&mut knots, wire.prev_in, |knot, value| {
            knot.prev_in = signal_from_wire(value);
        });
        fill(&mut knots, wire.prev_dec, |knot, value| {
            knot.prev_dec = signal_from_wire(value);
        });
        fill(&mut knots, wire.counter, |knot, value| knot.counter = value);
        fill(&mut knots, wire.flag, |knot, value| knot.flag = value);
        fill(&mut knots, wire.timer_left, |knot, value| {
            knot.timer_left = value;
        });
        fill(&mut knots, wire.on_start_done, |knot, value| {
            knot.on_start_done = value;
        });
        fill(&mut knots, wire.delay_head, |knot, value| {
            knot.delay_head = value;
        });
        Ok(Self {
            version: wire.version,
            numeric_path: wire.numeric_path,
            fingerprint: wire.fingerprint,
            data: RuntimeStateData {
                sense_values: wire
                    .sense_values
                    .into_iter()
                    .map(signal_from_wire)
                    .collect(),
                port_vals: wire.port_vals.into_iter().map(signal_from_wire).collect(),
                knots,
                knot_entries,
                delay_buf: wire.delay_buf.into_iter().map(signal_from_wire).collect(),
                tick: wire.tick,
                phase: wire.phase,
                rng: wire.rng,
            },
        })
    }
}

impl Runtime {
    /// Bind a runtime then apply every named preset entry atomically.
    pub fn bind_with_preset(
        weave: crate::authoring::Weave,
        opts: crate::runtime_impl::bind::BindOpts,
        preset: &RuntimePreset,
    ) -> Result<Self, crate::runtime_impl::error::PresetError> {
        use crate::runtime_impl::error::PresetError;
        let mut runtime =
            Self::bind(weave, opts).map_err(|error| PresetError::Bind(Box::new(error)))?;
        // This fresh runtime is never published if a later entry fails.
        let mut seen = (preset.entries.len() > 1)
            .then(|| alloc::vec![0u8; runtime.plan.knots.len().div_ceil(8)]);
        for entry in &preset.entries {
            let name = match entry {
                RuntimePresetEntry::Flag { knot, .. }
                | RuntimePresetEntry::Counter { knot, .. }
                | RuntimePresetEntry::Sense { knot, .. } => knot,
            };
            let Some(id) = runtime.plan.name_to_id.get(name).copied() else {
                return Err(PresetError::Missing { knot: name.clone() });
            };
            let index = usize::from(id);
            if let Some(seen) = &mut seen {
                let byte = &mut seen[index / 8];
                let bit = 1u8 << (index % 8);
                if *byte & bit != 0 {
                    return Err(PresetError::Duplicate { knot: name.clone() });
                }
                *byte |= bit;
            }
            match entry {
                RuntimePresetEntry::Flag { value, .. }
                    if matches!(
                        runtime.plan.knots[index].kind,
                        crate::foundation::KnotKind::Flag { .. }
                    ) =>
                {
                    runtime.knots[index].flag = *value
                }
                RuntimePresetEntry::Counter { value, .. }
                    if matches!(
                        runtime.plan.knots[index].kind,
                        crate::foundation::KnotKind::Counter
                    ) =>
                {
                    runtime.knots[index].counter = *value
                }
                RuntimePresetEntry::Sense { value, .. } => match runtime.plan.knots[index].kind {
                    crate::foundation::KnotKind::SignalIn { domain }
                        if crate::runtime_impl::outbox::domain_value_is_valid(domain, *value) =>
                    {
                        runtime.sense_values[index] = *value
                    }
                    crate::foundation::KnotKind::SignalIn { domain } => {
                        return Err(PresetError::InvalidSignal {
                            knot: name.clone(),
                            domain,
                        })
                    }
                    _ => {
                        return Err(PresetError::WrongKind {
                            knot: name.clone(),
                            expected: "SignalIn",
                        })
                    }
                },
                RuntimePresetEntry::Flag { .. } => {
                    return Err(PresetError::WrongKind {
                        knot: name.clone(),
                        expected: "Flag",
                    })
                }
                RuntimePresetEntry::Counter { .. } => {
                    return Err(PresetError::WrongKind {
                        knot: name.clone(),
                        expected: "Counter",
                    })
                }
            }
        }
        Ok(runtime)
    }

    /// Inspect the current runtime through stable authored names.
    pub fn inspect_state(&self) -> RuntimeStateReport {
        StateRef::from(self).report()
    }

    /// Validate and inspect a checkpoint without mutating this runtime.
    pub fn inspect_checkpoint(
        &self,
        state: &RuntimeState,
    ) -> Result<RuntimeStateReport, RestoreError> {
        Ok(self.plan.checked_state(state)?.report())
    }
    /// Bind a fresh runtime and restore a compatible checkpoint. Resolve new
    /// handles for this instance. The checkpoint supplies the random stream
    /// regardless of the bind seed, and the outbox starts empty.
    pub fn bind_restored(
        weave: crate::authoring::Weave,
        opts: crate::runtime_impl::bind::BindOpts,
        state: &RuntimeState,
    ) -> Result<Self, BindRestoreError> {
        let mut runtime =
            Self::bind(weave, opts).map_err(|error| BindRestoreError::Bind(Box::new(error)))?;
        runtime.restore(state).map_err(BindRestoreError::Restore)?;
        Ok(runtime)
    }

    /// Snapshot every mutable value needed for deterministic continuation.
    ///
    /// Capture only after `loom` and host apply, before the next
    /// [`Runtime::begin_frame`]. Outbox effects are deliberately excluded;
    /// restore resumes stateful memory with an empty outbox.
    ///
    /// Checkpoints contain every port in authored knot order, including
    /// intermediate choice values that the regular settle pass skipped.
    /// Reconstructing these values does not advance the graph.
    ///
    /// # Examples
    ///
    /// ```
    /// use wyrd::{weave, BindOpts, HostTime, KnotKind, Runtime, SignalDomain, ONE, ZERO};
    ///
    /// let weave = weave! {
    ///     id: "snapshot.docs";
    ///     knots {
    ///         input = KnotKind::signal_in(SignalDomain::Bool);
    ///         output = KnotKind::signal_out("snapshot.output", SignalDomain::Bool);
    ///     }
    ///     threads { input.out -> output.in; }
    /// }?;
    /// let mut runtime = Runtime::bind(weave.clone(), BindOpts::default())?;
    /// let input = runtime.required_sense("input")?;
    ///
    /// runtime.begin_frame(HostTime { tick: 1 });
    /// runtime.port_writer().set_sense(input, ONE)?;
    /// runtime.loom();
    /// let state = runtime.snapshot();
    ///
    /// runtime.begin_frame(HostTime { tick: 2 });
    /// runtime.port_writer().set_sense(input, ZERO)?;
    /// runtime.loom();
    /// assert_eq!(runtime.outbox().signals()[0].value, ZERO);
    ///
    /// let restored = Runtime::bind_restored(weave, BindOpts::default(), &state)?;
    /// assert!(restored.outbox().signals().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn snapshot(&self) -> RuntimeState {
        let mut port_vals = Vec::new();
        self.port_rows_into(&mut port_vals);
        RuntimeState {
            version: RUNTIME_STATE_FORMAT_VERSION,
            numeric_path: NumericPath::compiled(),
            fingerprint: self.runtime_fingerprint(),
            data: RuntimeStateData {
                sense_values: self.sense_values.clone(),
                port_vals,
                knots: self.knots.clone(),
                knot_entries: [self.knots.len(); KnotState::ARRAYS.len()],
                delay_buf: self.delay_buf.clone(),
                tick: self.tick,
                phase: self.phase,
                rng: self.rng,
            },
        }
    }

    /// Refresh an existing snapshot while reusing its owned buffer capacity.
    ///
    /// Every field is overwritten, so `state` may come from an incompatible
    /// runtime. Reuse is best-effort: buffers allocate when their retained
    /// capacity is too small and may retain a previous high-water capacity.
    /// Choices can require temporary space in the port buffer. Reuse that
    /// same snapshot across frames to keep the space available.
    pub fn snapshot_into(&self, state: &mut RuntimeState) {
        state.version = RUNTIME_STATE_FORMAT_VERSION;
        state.numeric_path = NumericPath::compiled();
        state.fingerprint = self.runtime_fingerprint();
        state.data.sense_values.clone_from(&self.sense_values);
        self.port_rows_into(&mut state.data.port_vals);
        state.data.knots.clone_from(&self.knots);
        state.data.knot_entries = [self.knots.len(); KnotState::ARRAYS.len()];
        state.data.delay_buf.clone_from(&self.delay_buf);
        state.data.tick = self.tick;
        state.data.phase = self.phase;
        state.data.rng = self.rng;
    }

    /// Restore a compatible snapshot without changing runtime-local handles.
    ///
    /// Saved port values are readable immediately, before the next settle.
    /// The outbox starts empty so the host cannot reapply the saved frame.
    /// Every compatibility and shape check runs before any mutable runtime
    /// field is assigned, so a rejected restore leaves the runtime unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`RestoreError`] for an incompatible format, numeric path or
    /// executable fingerprint, an unsettled frame, or invalid state data.
    pub fn restore(&mut self, state: &RuntimeState) -> Result<(), RestoreError> {
        self.plan.validate_checkpoint(state)?;
        self.sense_values.copy_from_slice(&state.data.sense_values);
        self.write_port_rows(&state.data.port_vals);
        self.knots.copy_from_slice(&state.data.knots);
        self.delay_buf.copy_from_slice(&state.data.delay_buf);
        self.out_signals.clear();
        self.out_emits.clear();
        self.dropped_emits = 0;
        self.tick = state.data.tick;
        self.phase = state.data.phase;
        self.rng = state.data.rng;
        Ok(())
    }

    /// Format version emitted by [`Self::snapshot`].
    pub const fn state_format_version() -> u32 {
        RUNTIME_STATE_FORMAT_VERSION
    }

    /// Deterministic immutable compatibility fingerprint for this runtime.
    pub const fn runtime_fingerprint(&self) -> u64 {
        self.state_fingerprint
    }
}

impl CompiledPlan {
    fn checked_state<'a>(&'a self, state: &'a RuntimeState) -> Result<StateRef<'a>, RestoreError> {
        self.validate_checkpoint(state)?;
        let data = &state.data;
        Ok(StateRef {
            plan: self,
            sense_values: &data.sense_values,
            knots: &data.knots,
            delay_buf: &data.delay_buf,
            tick: data.tick,
            ports: Ports::Rows(&data.port_vals),
        })
    }

    fn validate_checkpoint(&self, state: &RuntimeState) -> Result<(), RestoreError> {
        if state.version != RUNTIME_STATE_FORMAT_VERSION {
            return Err(RestoreError::UnsupportedVersion {
                found: state.version,
                supported: RUNTIME_STATE_FORMAT_VERSION,
            });
        }
        if state.numeric_path != NumericPath::compiled() {
            return Err(RestoreError::NumericPathMismatch {
                expected: NumericPath::compiled(),
                found: state.numeric_path,
            });
        }
        if state.data.phase != 2 {
            return Err(RestoreError::InvalidPhase {
                found: state.data.phase,
            });
        }
        let expected = self.state_fingerprint;
        if state.fingerprint != expected {
            return Err(RestoreError::FingerprintMismatch {
                expected,
                found: state.fingerprint,
            });
        }

        self.validate_snapshot_shapes(&state.data)?;

        #[cfg(feature = "signal-f32")]
        {
            let data = &state.data;
            let first = |previous: fn(&KnotState) -> f32| {
                let mut values = data.knots.iter().map(previous);
                values.position(|value| !value.is_finite())
            };
            for (field, knot) in [
                ("port_vals", first_nonfinite(&data.port_vals)),
                ("prev_in", first(|knot| knot.prev_in)),
                ("prev_dec", first(|knot| knot.prev_dec)),
                ("delay_buf", first_nonfinite(&data.delay_buf)),
            ] {
                if let Some(knot) = knot {
                    return Err(RestoreError::InvalidSignal {
                        field,
                        knot,
                        domain: crate::foundation::SignalDomain::Level,
                    });
                }
            }
        }

        Ok(())
    }

    fn validate_snapshot_shapes(&self, data: &RuntimeStateData) -> Result<(), RestoreError> {
        check_len("sense_values", self.knots.len(), data.sense_values.len())?;
        check_len(
            "port_vals",
            self.knots.len() * MAX_PORTS,
            data.port_vals.len(),
        )?;
        for (field, entries) in KnotState::ARRAYS.into_iter().zip(data.knot_entries) {
            check_len(field, self.knots.len(), entries)?;
        }
        check_len("delay_buf", self.delay_buffer_len, data.delay_buf.len())?;
        if data.rng == 0 {
            return Err(RestoreError::InvalidRng);
        }
        for (knot, resolved) in self.knots.iter().enumerate() {
            if let crate::foundation::KnotKind::Timer { ticks, .. } = resolved.kind {
                let remaining = data.knots[knot].timer_left;
                if remaining > ticks {
                    return Err(RestoreError::InvalidTimer {
                        knot,
                        remaining,
                        max: ticks,
                    });
                }
            }
            if let crate::foundation::KnotKind::Delay { ticks } = resolved.kind {
                let head = data.knots[knot].delay_head;
                if ticks == 0 {
                    if head != 0 {
                        return Err(RestoreError::InvalidDelayHead {
                            knot,
                            head,
                            len: ticks,
                        });
                    }
                } else if head >= ticks {
                    return Err(RestoreError::InvalidDelayHead {
                        knot,
                        head,
                        len: ticks,
                    });
                }
            }
            if let crate::foundation::KnotKind::SignalIn { domain } = resolved.kind {
                if !crate::runtime_impl::outbox::domain_value_is_valid(
                    domain,
                    data.sense_values[knot],
                ) {
                    return Err(RestoreError::InvalidSignal {
                        field: "sense_values",
                        knot,
                        domain,
                    });
                }
            }
            if let crate::foundation::KnotKind::Random { domain, .. } = resolved.kind {
                #[cfg(feature = "signal-f32")]
                if !f32::from_bits(data.knots[knot].counter as u32).is_finite() {
                    return Err(RestoreError::InvalidSignal {
                        field: "counter.random_sample",
                        knot,
                        domain,
                    });
                }
                #[cfg(feature = "signal-i32")]
                let _ = domain;
            }
        }
        Ok(())
    }

    // Rings are laid out in authored order but reports and named traces use
    // lexical order. Only those callers need the full offset table.
    fn delay_offsets(&self) -> Vec<u16> {
        let mut offsets = alloc::vec![0; self.knots.len()];
        for step in &self.schedule.steps {
            if let crate::runtime_impl::kind_tag::KindTag::Delay { offset, .. } = step.tag {
                offsets[usize::from(step.kid)] = offset;
            }
        }
        offsets
    }
}

impl<'a> StateRef<'a> {
    #[inline]
    pub(super) fn signal(&self, output: super::handles::OutputSlot) -> Signal {
        match self.ports {
            Ports::Rows(rows) => rows[usize::from(output.knot) * MAX_PORTS],
            Ports::Settled(values) => values[output.slot as usize],
        }
    }

    fn delay_slices(&self, knot: usize, offset: u16, len: u16) -> (&'a [Signal], &'a [Signal]) {
        let start = usize::from(offset);
        let head = usize::from(self.knots[knot].delay_head);
        let (before, after) = self.delay_buf[start..start + usize::from(len)].split_at(head);
        (after, before)
    }

    fn report(&self) -> RuntimeStateReport {
        use crate::foundation::KnotKind;
        let delay_offsets = self.plan.delay_offsets();
        let mut entries = Vec::new();
        for (name, id) in &self.plan.name_to_id {
            let i = usize::from(*id);
            match &self.plan.knots[i].kind {
                KnotKind::SignalIn { .. } => entries.push(RuntimeStateEntry::Sense {
                    knot: name.clone(),
                    value: self.sense_values[i],
                }),
                KnotKind::Flag { .. } => entries.push(RuntimeStateEntry::Flag {
                    knot: name.clone(),
                    value: self.knots[i].flag,
                }),
                KnotKind::Counter => entries.push(RuntimeStateEntry::Counter {
                    knot: name.clone(),
                    value: self.knots[i].counter,
                }),
                KnotKind::Timer { .. } => entries.push(RuntimeStateEntry::Timer {
                    knot: name.clone(),
                    remaining: self.knots[i].timer_left,
                }),
                KnotKind::Delay { ticks } => {
                    let (front, back) = self.delay_slices(i, delay_offsets[i], *ticks);
                    entries.push(RuntimeStateEntry::Delay {
                        knot: name.clone(),
                        len: *ticks,
                        head: self.knots[i].delay_head,
                        values: [front, back].concat(),
                    });
                }
                KnotKind::OnStart => entries.push(RuntimeStateEntry::OnStart {
                    knot: name.clone(),
                    completed: self.knots[i].on_start_done,
                }),
                KnotKind::Random { .. } => {
                    entries.push(RuntimeStateEntry::Random {
                        knot: name.clone(),
                        last_sample: signal_from_wire(self.knots[i].counter as u32),
                        stream_is_opaque: true,
                    });
                }
                KnotKind::RisingFromZero | KnotKind::FallingToZero | KnotKind::Change => entries
                    .push(RuntimeStateEntry::Edge {
                        knot: name.clone(),
                        previous: self.knots[i].prev_in,
                    }),
                _ => {}
            }
        }
        RuntimeStateReport {
            version: RUNTIME_STATE_FORMAT_VERSION,
            numeric_path: NumericPath::compiled(),
            fingerprint: self.plan.state_fingerprint,
            tick: self.tick,
            entries,
        }
    }
}

/// Checkpoint compatibility depends on authored knot and thread order, not
/// scheduled runs. The weave id contributes its seed mix, not the instance seed.
pub(crate) fn runtime_fingerprint_for(
    knots: &[ResolvedKnot],
    edges: &[Edge],
    path_names: &[String],
    cmd_names: &[String],
    max_emits_per_tick: u16,
    seed_mix: u64,
    _bind_seed: Option<Seed>,
) -> u64 {
    let mut hash = Fnv1a::new();
    hash.bytes(b"wyrd-runtime-state-v1");
    hash.usize(knots.len());
    for knot in knots {
        fingerprint_knot(&mut hash, knot, path_names, cmd_names);
    }
    hash.usize(edges.len());
    for edge in edges {
        hash.u16(edge.from.get());
        hash.u8(edge.from_slot.get());
        hash.u16(edge.to.get());
        hash.u8(edge.to_slot.get());
    }
    hash.usize(path_names.len());
    for path in path_names {
        hash.bytes(path.as_bytes());
        hash.u8(0xff);
    }
    hash.usize(cmd_names.len());
    for command in cmd_names {
        hash.bytes(command.as_bytes());
        hash.u8(0xff);
    }
    #[cfg(feature = "signal-f32")]
    hash.u8(1);
    #[cfg(feature = "signal-i32")]
    hash.u8(2);
    hash.u16(max_emits_per_tick);
    hash.u64(seed_mix);
    hash.finish()
}

#[cfg(feature = "signal-f32")]
fn first_nonfinite(values: &[f32]) -> Option<usize> {
    const WORDS: usize = 32;
    let chunks = values.chunks_exact(WORDS);
    let tail = chunks.remainder();
    for (index, chunk) in chunks.enumerate() {
        // Restore diagnostics need the first invalid index, not just the chunk.
        if !chunk.iter().fold(true, |ok, value| ok & value.is_finite()) {
            return chunk
                .iter()
                .position(|value| !value.is_finite())
                .map(|word| index * WORDS + word);
        }
    }
    tail.iter()
        .position(|value| !value.is_finite())
        .map(|word| values.len() - tail.len() + word)
}

fn check_len(field: &'static str, expected: usize, found: usize) -> Result<(), RestoreError> {
    if expected == found {
        Ok(())
    } else {
        Err(RestoreError::ShapeMismatch {
            field,
            expected,
            found,
        })
    }
}

struct Fnv1a(u64);

impl Fnv1a {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.u8(*byte);
        }
    }

    fn u8(&mut self, value: u8) {
        self.0 ^= u64::from(value);
        self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
    }

    fn u16(&mut self, value: u16) {
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn usize(&mut self, value: usize) {
        self.u64(value as u64);
    }

    const fn finish(&self) -> u64 {
        self.0
    }
}

fn fingerprint_knot(hash: &mut Fnv1a, knot: &ResolvedKnot, paths: &[String], cmds: &[String]) {
    use crate::foundation::KnotKind;
    match &knot.kind {
        KnotKind::Constant { domain, value } => {
            hash.u8(0);
            domain_hash(hash, *domain);
            signal_hash(hash, *value);
        }
        KnotKind::SignalIn { domain } => {
            hash.u8(1);
            domain_hash(hash, *domain);
        }
        KnotKind::OnStart => hash.u8(2),
        KnotKind::Not => hash.u8(3),
        KnotKind::And { arity } => {
            hash.u8(4);
            hash.u8(*arity);
        }
        KnotKind::Or { arity } => {
            hash.u8(5);
            hash.u8(*arity);
        }
        KnotKind::Compare {
            domain,
            op,
            rhs_const,
        } => {
            hash.u8(6);
            domain_hash(hash, *domain);
            hash.u8(compare_hash(*op));
            option_signal_hash(hash, *rhs_const);
        }
        KnotKind::RisingFromZero => hash.u8(7),
        KnotKind::Flag {
            priority,
            enable_toggle,
        } => {
            hash.u8(8);
            hash.u8(flag_priority_hash(*priority));
            hash.u8(u8::from(*enable_toggle));
        }
        KnotKind::Counter => hash.u8(9),
        KnotKind::Timer { mode, ticks } => {
            hash.u8(10);
            hash.u8(timer_mode_hash(*mode));
            hash.u16(*ticks);
        }
        KnotKind::Delay { ticks } => {
            hash.u8(11);
            hash.u16(*ticks);
        }
        KnotKind::Calc { domain, op } => {
            hash.u8(12);
            domain_hash(hash, *domain);
            hash.u8(calc_hash(*op));
        }
        KnotKind::Map {
            domain,
            in_min,
            in_max,
            out_min,
            out_max,
        } => {
            hash.u8(13);
            domain_hash(hash, *domain);
            signal_hash(hash, *in_min);
            signal_hash(hash, *in_max);
            signal_hash(hash, *out_min);
            signal_hash(hash, *out_max);
        }
        KnotKind::Abs { domain } => {
            hash.u8(14);
            domain_hash(hash, *domain);
        }
        KnotKind::Neg { domain } => {
            hash.u8(15);
            domain_hash(hash, *domain);
        }
        KnotKind::Select => hash.u8(16),
        KnotKind::Digitize {
            domain,
            steps,
            in_min,
            in_max,
            out_min,
            out_max,
        } => {
            hash.u8(17);
            domain_hash(hash, *domain);
            hash.u16(*steps);
            signal_hash(hash, *in_min);
            signal_hash(hash, *in_max);
            signal_hash(hash, *out_min);
            signal_hash(hash, *out_max);
        }
        KnotKind::Threshold {
            domain,
            high,
            low,
            use_hysteresis,
        } => {
            hash.u8(18);
            domain_hash(hash, *domain);
            signal_hash(hash, *high);
            signal_hash(hash, *low);
            hash.u8(u8::from(*use_hysteresis));
        }
        KnotKind::Random {
            domain,
            require_gate,
        } => {
            hash.u8(19);
            domain_hash(hash, *domain);
            hash.u8(u8::from(*require_gate));
        }
        KnotKind::Sqrt { domain } => {
            hash.u8(20);
            domain_hash(hash, *domain);
        }
        KnotKind::Xor => hash.u8(21),
        KnotKind::FallingToZero => hash.u8(22),
        KnotKind::Change => hash.u8(23),
        KnotKind::Clamp { domain, min, max } => {
            hash.u8(24);
            domain_hash(hash, *domain);
            signal_hash(hash, *min);
            signal_hash(hash, *max);
        }
        KnotKind::Convert { from, to } => {
            hash.u8(25);
            domain_hash(hash, *from);
            domain_hash(hash, *to);
        }
        KnotKind::SignalOut { domain, .. } => {
            hash.u8(26);
            hash.bytes(paths[usize::from(knot.path.expect("interned path"))].as_bytes());
            hash.u8(0);
            domain_hash(hash, *domain);
        }
        KnotKind::EmitCommand { .. } => {
            hash.u8(27);
            hash.bytes(cmds[usize::from(knot.cmd.expect("interned command"))].as_bytes());
            hash.u8(0);
        }
    }
}

fn domain_hash(hash: &mut Fnv1a, domain: crate::foundation::SignalDomain) {
    hash.u8(match domain {
        crate::foundation::SignalDomain::Bool => 0,
        crate::foundation::SignalDomain::Level => 1,
        crate::foundation::SignalDomain::Count => 2,
    });
}
fn compare_hash(op: crate::foundation::CompareOp) -> u8 {
    match op {
        crate::foundation::CompareOp::Eq => 0,
        crate::foundation::CompareOp::Ne => 1,
        crate::foundation::CompareOp::Lt => 2,
        crate::foundation::CompareOp::Lte => 3,
        crate::foundation::CompareOp::Gt => 4,
        crate::foundation::CompareOp::Gte => 5,
    }
}
fn flag_priority_hash(priority: crate::foundation::FlagPriority) -> u8 {
    match priority {
        crate::foundation::FlagPriority::ResetWins => 0,
        crate::foundation::FlagPriority::SetWins => 1,
    }
}
fn timer_mode_hash(mode: crate::foundation::TimerMode) -> u8 {
    match mode {
        crate::foundation::TimerMode::FedCountdown => 0,
        crate::foundation::TimerMode::PulseHold => 1,
    }
}
fn calc_hash(op: crate::foundation::CalcOp) -> u8 {
    match op {
        crate::foundation::CalcOp::Add => 0,
        crate::foundation::CalcOp::Sub => 1,
        crate::foundation::CalcOp::Mul => 2,
        crate::foundation::CalcOp::Div => 3,
    }
}
fn option_signal_hash(hash: &mut Fnv1a, value: Option<Signal>) {
    match value {
        Some(value) => {
            hash.u8(1);
            signal_hash(hash, value);
        }
        None => hash.u8(0),
    }
}
fn signal_hash(hash: &mut Fnv1a, value: Signal) {
    #[cfg(feature = "signal-f32")]
    hash.u64(u64::from(value.to_bits()));
    #[cfg(feature = "signal-i32")]
    hash.bytes(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::{HostTime, KnotKind, SignalDomain, ONE};
    use crate::{BindOpts, Weave};

    fn outbox_runtime() -> Runtime {
        let mut builder = Weave::builder("snapshot-shapes").unwrap();
        let source = builder
            .knot("source", KnotKind::constant(ONE, SignalDomain::Bool))
            .unwrap();
        let output = builder
            .knot(
                "output",
                KnotKind::signal_out("snapshot.value", SignalDomain::Bool),
            )
            .unwrap();
        let emit = builder
            .knot("emit", KnotKind::emit_command("snapshot.command"))
            .unwrap();
        for (target, port) in [(&output, "in"), (&emit, "trigger")] {
            let from = builder.output(&source, "out").unwrap();
            let to = builder.input(target, port).unwrap();
            builder.connect(from, to).unwrap();
        }
        let mut runtime = Runtime::bind(
            builder.build().unwrap(),
            BindOpts {
                max_emits_per_tick: 1,
                ..BindOpts::default()
            },
        )
        .unwrap();
        runtime.begin_frame(HostTime { tick: 0 });
        runtime.loom();
        runtime
    }

    #[test]
    fn restore_rejects_version_shapes_and_invalid_runtime_state() {
        let mut runtime = outbox_runtime();
        assert_eq!(
            Runtime::state_format_version(),
            RUNTIME_STATE_FORMAT_VERSION
        );

        let mut state = runtime.snapshot();
        state.version = 0;
        assert!(matches!(
            runtime.restore(&state),
            Err(RestoreError::UnsupportedVersion { .. })
        ));

        let mut state = runtime.snapshot();
        state.data.sense_values.pop();
        assert!(matches!(
            runtime.restore(&state),
            Err(RestoreError::ShapeMismatch {
                field: "sense_values",
                ..
            })
        ));

        let mut state = runtime.snapshot();
        state.data.port_vals.pop();
        assert!(matches!(
            runtime.compiled().checked_state(&state),
            Err(RestoreError::ShapeMismatch {
                field: "port_vals",
                ..
            })
        ));

        let mut state = runtime.snapshot();
        state.data.knot_entries[5] -= 1;
        assert!(matches!(
            runtime.restore(&state),
            Err(RestoreError::ShapeMismatch {
                field: "on_start_done",
                ..
            })
        ));

        let mut state = runtime.snapshot();
        state.data.rng = 0;
        assert!(matches!(
            runtime.restore(&state),
            Err(RestoreError::InvalidRng)
        ));
    }

    #[test]
    fn inspect_and_restore_reject_incompatible_or_corrupt_state() {
        let graph = crate::weave! {
            id: "snapshot-validation";
            knots {
                sense = KnotKind::signal_in(SignalDomain::Bool);
                timer = KnotKind::timer(crate::TimerMode::PulseHold, 2);
                ring = KnotKind::Delay { ticks: 3 };
                passthrough = KnotKind::Delay { ticks: 0 };
                random = KnotKind::random(true, SignalDomain::Level);
            }
            threads {
                sense.out -> ring.in;
                sense.out -> passthrough.in;
                sense.out -> timer.start;
                sense.out -> random.gate;
            }
        }
        .unwrap();
        let mut runtime = Runtime::bind(graph, BindOpts::default()).unwrap();
        runtime.begin_frame(HostTime { tick: 1 });
        runtime.loom();
        let valid = runtime.snapshot();
        let report = runtime.inspect_checkpoint(&valid).unwrap();
        let slot = |name: &str| usize::from(runtime.plan.name_to_id[name]);
        let (sense, timer, ring, passthrough) = (
            slot("sense"),
            slot("timer"),
            slot("ring"),
            slot("passthrough"),
        );
        #[cfg(feature = "signal-f32")]
        let random = slot("random");
        let mut reject = |state: RuntimeState, expected: RestoreError| {
            assert_eq!(runtime.inspect_checkpoint(&state).unwrap_err(), expected);
            assert_eq!(runtime.restore(&state), Err(expected));
            assert_eq!(runtime.inspect_state(), report);
        };

        let mut bad = valid.clone();
        #[cfg(feature = "signal-f32")]
        let other = NumericPath::I32Q16;
        #[cfg(feature = "signal-i32")]
        let other = NumericPath::F32;
        bad.numeric_path = other;
        reject(
            bad,
            RestoreError::NumericPathMismatch {
                expected: valid.numeric_path(),
                found: other,
            },
        );

        let mut bad = valid.clone();
        bad.data.knots[timer].timer_left = 3;
        reject(
            bad,
            RestoreError::InvalidTimer {
                knot: timer,
                remaining: 3,
                max: 2,
            },
        );
        for (knot, head, len) in [(ring, 3, 3), (passthrough, 1, 0)] {
            let mut bad = valid.clone();
            bad.data.knots[knot].delay_head = head;
            reject(bad, RestoreError::InvalidDelayHead { knot, head, len });
        }
        let mut bad = valid.clone();
        bad.data.sense_values[sense] = -ONE;
        reject(
            bad,
            RestoreError::InvalidSignal {
                field: "sense_values",
                knot: sense,
                domain: SignalDomain::Bool,
            },
        );

        #[cfg(feature = "signal-f32")]
        {
            let mut bad = valid.clone();
            bad.data.knots[random].counter = f32::NAN.to_bits() as i32;
            reject(
                bad,
                RestoreError::InvalidSignal {
                    field: "counter.random_sample",
                    knot: random,
                    domain: SignalDomain::Level,
                },
            );

            // Corrupt one backing buffer at a time so each diagnostic identifies its owner.
            macro_rules! nonfinite {
                ($field:literal, $($value:tt)+) => {{
                    let mut bad = valid.clone();
                    bad.data.$($value)+ = f32::INFINITY;
                    reject(
                        bad,
                        RestoreError::InvalidSignal {
                            field: $field,
                            knot: 1,
                            domain: SignalDomain::Level,
                        },
                    );
                }};
            }
            nonfinite!("port_vals", port_vals[1]);
            nonfinite!("prev_in", knots[1].prev_in);
            nonfinite!("prev_dec", knots[1].prev_dec);
            nonfinite!("delay_buf", delay_buf[1]);
        }
    }

    #[test]
    fn restore_clears_ephemeral_outbox_effects() {
        let source = outbox_runtime();
        let state = source.snapshot();
        let mut destination = outbox_runtime();
        destination.restore(&state).unwrap();
        assert!(destination.outbox().signals().is_empty());
        assert!(destination.outbox().emits().is_empty());
    }
}
