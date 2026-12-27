# Performance model: bind once, settle predictably

Use this guide when a Wyrd integration runs every frame or targets a constrained host. It explains
the architectural guarantees and how to measure them; it does not promise a frame time for an
entire game.

## The contract

`Runtime::bind` turns a validated `Weave` into an execution schedule. The runtime keeps output
values in a dense array. Where dependencies allow, it evaluates several knots with the same
operation in one loop. A chain that alternates operations can still pay for a separate dispatch
at every knot. Binding also interns host paths and commands and reserves storage for state,
the outbox and delays.

Each later `Runtime::loom()` performs one deterministic pass over that bound DAG:

```text
copy senses / OnStart → settle the schedule
→ append SignalOut and EmitCommand results in topological order
```

Constants and unwired inputs keep their places in the array, so no pass rewrites them. Random
knots share one stream and always draw in topological order. Each outbox list keeps its own
topological order. A disabled command or a command dropped by the cap still consumes its
trigger's rising edge. Holding the trigger high cannot retry it on the next frame.

The per-tick work therefore grows with the active graph and its effects, rather than with string
lookups or topology construction. It is a full settle, not a dirty-node incremental evaluator.
Bind at setup or room load; do not rebuild a Weave every frame.

### Ordered choices share work across rows

`last` and `last from` build ordinary gates and `Select` knots. Bind recognizes groups of 3 to
512 rows, including equivalent hand-wired graphs. Larger tables and shared intermediate results
can split a choice into smaller groups. This limit applies to the optimization only. Validation
still counts the full graph against its budgets.

For example, a false `loaded` fact rules out every rate that requires cargo. A scan uses one
bit per row to eliminate those rates together. It starts with the last row in source order,
tests 32 rows at a time and stops at the first match. Each step tests four neighboring facts
at once. The winning row supplies both a value and a match bit, so a zero rate can beat a nonzero
one. When all candidate values and the fallback are ready at the start of the pass, the scan
can copy the winner immediately. A computed value, such as a threshold crossing, waits for
its producer on this pass. Timers, commands and random draws still run even if their values
lose the choice.

Expose any value you need every frame through `SignalOut`. **Reading a deferred intermediate
with `get_port_checked` allocates** a temporary buffer and reconstructs the skipped operations
from the last settle. It does not advance state. A checkpoint also reconstructs these ports;
`snapshot_into` can reuse the buffer across frames.

## Why that matters for game rules

Puzzles often run continuously: overlap facts change, doors need their current state, movers need
a current target, and trigger requests must not duplicate while a player remains in a volume.
Dense runtime handles and precomputed topology keep this rule layer predictable while the host does
the heavier work—physics, rendering, collision queries, asset loading, and animation.

That is a reason to keep a Weave focused on an active room or puzzle island, not a claim that Wyrd
alone makes a whole game fast. Profile the complete Sample → Loom → Apply path in your engine.

## Bounds are part of the design

The default graph budget rejects more than 256 knots or 512 threads and reports soft warnings past
64 knots or 128 threads. It also limits chain depth, fan-out, and cumulative delay-path length.
`BindOpts::budget` lets a host choose stricter or measured limits, while
`BindOpts::max_emits_per_tick` defaults to eight emitted commands and reports dropped emits.

Treat those limits as game safety and frame-budget guardrails. Raise them only after measuring a
representative loaded graph on the target hardware.

## What “no allocation on the hot path” means

After bind, `begin_frame`, sense writes, one `loom` and reading the outbox need no allocations.
Each stateless `eval` starts a new frame, so a hundred calls can share one host tick and reuse
the same binding. Generated bindings write directly into the runtime's stored senses. Only a
successful sample copies that row into the graph, settles it and reads the resolved outputs.
If a field fails validation, earlier writes remain in the stored senses. Retry with a complete
sample.

Calling `loom` repeatedly *without* `begin_frame` appends effects and can grow the outbox.
The `zero_alloc_loom` test counts allocator calls while a choice settles, its outputs are read
and `snapshot_into` refreshes a warm checkpoint.

This is deliberately narrower than a global no-allocation promise. Your host can still allocate
while sampling, applying effects, logging, building command vectors, running Bevy systems, or doing
any other game work. On the hottest path, iterate the runtime outbox directly; the convenient
`outbox_to_commands` helper creates a new `Vec`.

### Read levels and memory without building a report

Use a persistent weave's `view` block or bind a standalone `view!` once per `CompiledWeave`.
Binding resolves names, domains, delay offsets and group membership. Groups can allocate at
bind. An undeclared view adds no table to the plan or runtime.

Successful reads allocate nothing. A scalar or queue handle takes constant work. `any` stops
at the first nonzero member, `min` visits every selected counter, and iterating a trace visits
only the named edges or delays and the samples you consume. Delay queues expose two slices in
playback order, so even a wrapped queue needs no copy. `inspect_state()` builds an owned
report instead. Keep it for diagnostics that need every entry.

Checking a save still validates the full checkpoint. Reuse `plan.checked_state(&save)?`
across readers, or read the runtime directly after `restore`, which already ran the checks.
For one level without macros, resolve `required_output` once and use `Runtime::signal`.
Reading the outbox gives you ordered effects instead: a second settle appends to it and a
restore empties it, even when a saved level is high.

## Numeric paths and constrained hosts

`wyrd-for-games` supports either `signal-f32` or Q16 `signal-i32`. The latter is useful when the
host wants predictable fixed-point signals. Bind prepares a plan for each `Map` and `Digitize`.
The runtime groups compatible operations into runs and keeps each knot's range and rounding
rules. Profile the actual knot mix on the target device before choosing a signal path for
speed. `wyrd-for-games-bevy` is f32-only because Bevy types are float-native.

For a Playdate-class host, use `wyrd-for-games` directly, bind on room load, resolve handles once,
and profile a representative graph on physical hardware.

## Measure the right thing

Run the checked behaviour first:

```bash
cargo test -p wyrd-for-games --features declarations --test zero_alloc_loom
cargo test -p wyrd-for-games --doc --no-default-features \
  --features "std,signal-f32,serde-ron,serde-json,schema,declarations" --locked
```

Then run the benchmark families that match the question:

```bash
# Runtime chains, catalog operations, stateful knots, bind, and isolated evaluation paths
cargo bench -p wyrd-for-games

# One family while iterating
cargo bench -p wyrd-for-games --bench settle_chain
cargo bench -p wyrd-for-games --bench bind

# Named declarations: 100 decisions on a warm graph. Drop the filter to include setup.
cargo bench -p wyrd-for-games --features declarations --bench named_weave -- eval_100
cargo bench -p wyrd-for-games --no-default-features \
  --features "std,signal-i32,declarations" --bench named_weave -- eval_100

# Checkpoint and live reads, group size, output width and reader setup
cargo bench -p wyrd-for-games --features declarations --bench state_views
cargo bench -p wyrd-for-games --no-default-features \
  --features "std,signal-i32,declarations" --bench state_views

# Q16 behaviour on the target toolchain
cargo bench -p wyrd-for-games --no-default-features --features "std,signal-i32"

# Compare a chain at the high endpoint with 64 parallel knots at the midpoint.
cargo bench -p wyrd-for-games --no-default-features --features "std,signal-i32" \
  --bench settle_iso -- iso_eval_digitize_high_endpoint_chain
cargo bench -p wyrd-for-games --no-default-features --features "std,signal-i32" \
  --bench runtime_foundation -- numeric_digitize_midpoint_parallel_64
```

The repository includes runtime chain, catalog, stateful, bind, and isolated evaluation benchmarks,
plus a headless Bevy Sample → Loom → Apply benchmark, all run locally with Divan.
Correctness CI covers the integer and `no_std` paths, but that is not an i32 performance measurement.

Benchmark throughput counters report loom calls, decisions, host updates, binds or pattern
expansions. They do not report knot count. Benchmark names call out identity, endpoint,
first-loom, and steady-state cases so those controls are not mistaken for representative arithmetic
workloads. Bind rows separate pre-cloned bind cost from cloning and clone-plus-bind load cost.

`named_weave` uses a 32-row freight table with overlapping conditions and zero-price overrides.
Start with `eval_100`: each timed iteration scores 100 candidates at one host tick on the same
warm binding. It cycles through 256 precomputed inputs, writes typed senses, settles the graph
and reads both outputs for every candidate. Divan reports time per batch and decisions per second.

`build_table` constructs and validates the graph. `bind_precloned` binds an already built graph,
while `build_and_bind_table` times the full `freight::bind()` call, including handle resolution.
None of these setup costs enter `eval_100`. No row measures Rust compilation.

`state_views` compares two reads per frame over 100 frames: the previous checkpoint and the
live graph after settling. `ValidateOnly` keeps the frame loop but omits both projections;
`validate_only` isolates a single checkpoint check. `Rollback` restores and replays the frame
and compares full continuations. Separate cases measure group binding, traversal and one
middle output among 1 to 32 paths.

When a game is slow, measure host sampling and application beside `loom()`. A graph may be cheap
while a spatial query, animation update, or command allocation dominates the actual frame.

## Source anchors

- Main package source, tests, and benchmarks: [`wyrd-for-games`](../../crates/wyrd-for-games)
- Bevy package source and benchmark: [`wyrd-for-games-bevy`](../../crates/wyrd-for-games-bevy)
