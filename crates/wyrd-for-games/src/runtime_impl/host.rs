//! [`tick_once`] samples a host, settles its runtime once and hands the
//! resulting outbox back to the host.
//!
//! A host can read the borrowed outbox directly or keep an owned list of
//! [`HostCommand`]s. The handles in either form belong to that runtime.

use std::vec::Vec;

use crate::foundation::{HostTime, Signal};

use crate::runtime_impl::bind::Runtime;
use crate::runtime_impl::error::HandleError;
use crate::runtime_impl::handles::{CmdId, HostPathId, SenseId};
use crate::runtime_impl::outbox::{Outbox, PortWriter};

/// An outbox entry copied for later application by the host.
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "signal-i32", derive(Eq))]
#[non_exhaustive]
pub enum HostCommand {
    /// Apply one `SignalOut` sample in its declared domain, including Bool or Count.
    SetLevel {
        /// Dense host path id for the signal sink.
        path: HostPathId,
        /// Sample in the graph's signal encoding.
        value: Signal,
    },
    /// Apply a command retained under the frame's emit cap.
    Emit {
        /// Dense command id interned at bind.
        cmd: CmdId,
        /// Payload port value, or zero when unwired.
        payload: Signal,
    },
}

/// Append all signal samples, then retained emits, preserving order within
/// each list. This neither clears `out` nor records the dropped-emit count.
pub fn append_commands(outbox: Outbox<'_>, out: &mut Vec<HostCommand>) {
    let signals = outbox.signals().iter().map(|s| HostCommand::SetLevel {
        path: s.path,
        value: s.value,
    });
    let emits = outbox.emits().iter().map(|e| HostCommand::Emit {
        cmd: e.cmd,
        payload: e.payload,
    });
    out.extend(signals.chain(emits));
}

/// Collect commands in [`append_commands`] order into a new vector.
pub fn outbox_to_commands(outbox: Outbox<'_>) -> Vec<HostCommand> {
    let mut cmds = Vec::new();
    append_commands(outbox, &mut cmds);
    cmds
}

/// Host boundary for [`tick_once`]. Resolve [`SenseId`]s against the runtime
/// that will receive the writes.
pub trait Host {
    /// Discrete frame time passed to [`Runtime::begin_frame`].
    fn time(&self) -> HostTime;
    /// Write this tick's inputs. Omitted senses keep their previous values.
    fn sample_into(&mut self, ports: &mut PortWriter<'_>) -> Result<(), HandleError>;
    /// Apply the borrowed outbox after a successful sample and settle.
    fn apply(&mut self, outbox: Outbox<'_>);
}

/// Start a frame, sample inputs, settle once and apply the outbox.
///
/// If sampling fails, the new tick, cleared outbox and accepted writes
/// remain in effect. Neither [`Runtime::loom`] nor [`Host::apply`] runs.
pub fn tick_once(host: &mut impl Host, rt: &mut Runtime) -> Result<(), HandleError> {
    rt.begin_frame(host.time());
    {
        let mut w = rt.port_writer();
        host.sample_into(&mut w)?;
    }
    rt.loom();
    host.apply(rt.outbox());
    Ok(())
}

/// Keep all held inputs and discard the outbox on each tick.
#[derive(Clone, Debug, Default)]
pub struct NullHost {
    /// Tick counter, incremented with wrapping arithmetic by [`Host::apply`].
    pub tick: u64,
}

impl Host for NullHost {
    fn time(&self) -> HostTime {
        HostTime { tick: self.tick }
    }
    fn sample_into(&mut self, _ports: &mut PortWriter<'_>) -> Result<(), HandleError> {
        Ok(())
    }
    fn apply(&mut self, _outbox: Outbox<'_>) {
        self.tick = self.tick.wrapping_add(1);
    }
}

/// Replay ordered sense writes and record commands by tick.
///
/// Frames are partial writes, not snapshots. After the last scripted frame,
/// the runtime keeps settling with held inputs. Only [`Host::apply`] advances
/// the script, so a sampling error leaves the same frame selected for retry.
#[derive(Clone, Debug, Default)]
pub struct ScriptedHost {
    /// Current frame index for [`Host::time`] (incremented in [`Host::apply`]).
    pub tick: u64,
    /// Write list for sample when `tick == i` (before `apply` increments tick).
    pub frames: Vec<Vec<(SenseId, Signal)>>,
    /// Flattened HostCommand history (append-only across ticks).
    pub commands: Vec<HostCommand>,
    /// Per-tick command counts (for slicing `commands`).
    pub commands_per_tick: Vec<usize>,
}

impl ScriptedHost {
    /// Create an empty scripted host with no frames or recorded commands.
    pub fn new() -> Self {
        Self::default()
    }

    /// Push one frame of dense sense writes (order preserved).
    pub fn push_frame(&mut self, senses: impl IntoIterator<Item = (SenseId, Signal)>) {
        self.frames.push(senses.into_iter().collect());
    }

    /// Commands applied on the last completed tick (after `tick_once`).
    pub fn last_commands(&self) -> &[HostCommand] {
        let Some(&n) = self.commands_per_tick.last() else {
            return &[];
        };
        let start = self.commands.len().saturating_sub(n);
        &self.commands[start..]
    }
}

impl Host for ScriptedHost {
    fn time(&self) -> HostTime {
        HostTime { tick: self.tick }
    }

    fn sample_into(&mut self, ports: &mut PortWriter<'_>) -> Result<(), HandleError> {
        let i = self.tick as usize;
        let Some(frame) = self.frames.get(i) else {
            return Ok(());
        };
        for &(id, v) in frame {
            ports.set_sense(id, v)?;
        }
        Ok(())
    }

    fn apply(&mut self, outbox: Outbox<'_>) {
        let before = self.commands.len();
        append_commands(outbox, &mut self.commands);
        self.commands_per_tick
            .push(self.commands.len().saturating_sub(before));
        self.tick = self.tick.wrapping_add(1);
    }
}
