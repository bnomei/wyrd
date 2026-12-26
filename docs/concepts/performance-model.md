# Performance model: bind once, settle predictably

Use this guide when a Wyrd integration runs every frame or targets a constrained host. It explains
the architectural guarantees and how to measure them; it does not promise a frame time for an
entire game.

## The contract

`Runtime::bind` turns a validated `Weave` into a list of evaluation steps in topological order.
Each step stores its source ports in input order and the operation to run, including the width of
each Boolean gate. Binding also interns host paths and commands and allocates storage for state,
the outbox and delays. The runtime can then read each input directly without walking an edge list.

Each later `Runtime::loom()` performs one deterministic pass over that bound DAG:

```text
seed senses / OnStart → gather inbound values
→ evaluate topological order → append SignalOut and EmitCommand results
```

The first pass zeroes unwired inputs and writes constant outputs. Later passes reuse those
values unless `set_port_checked` or `restore` has written to port storage. In that case the
next pass resets the fixed ports before any knot reads them.

The per-tick work therefore grows with the active graph and its effects, rather than with string
lookups or topology construction. It is a full settle, not a dirty-node incremental evaluator.
Bind at setup or room load; do not rebuild a Weave every frame.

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

For a decision graph whose structure ships in the game binary, set `budget: Budget::trusted_ai()`
in `BindOpts` or `CompileOpts`. `validate_report` then warns where the default budget would
reject the topology: above 256 knots, 512 threads, depth 16 or fan-out 8. The graph still has
to fit the 16-bit representation (65,535 knots and 65,535 threads), pass structural validation
and respect the 32-tick delay path and aggregate delay storage limits. Keep the default or a
tighter budget for external graphs. A host can feed player data to a trusted graph without
letting that data define the graph.

Binding sizes storage from the actual graph. The preset does not buy extra searches or commands
for an opponent. Measure a full decision on the target hardware, including how many candidates
the host evaluates, before increasing the work per turn.

## What “no allocation on the hot path” means

After bind, loom does not allocate graph topology. Delay storage and outbox capacity are prepared
from the graph, and the runtime's `zero_alloc_loom` test checks that repeated settles do not grow
those buffers.

This is deliberately narrower than a global no-allocation promise. Your host can still allocate
while sampling, applying effects, logging, building command vectors, running Bevy systems, or doing
any other game work. On the hottest path, iterate the runtime outbox directly; the convenient
`outbox_to_commands` helper creates a new `Vec`.

## Numeric paths and constrained hosts

`wyrd-for-games` supports either `signal-f32` or Q16 `signal-i32`. The latter is useful when the
host wants predictable fixed-point signals; binding prepares specialized map plans and the runtime
uses bounded integer implementations where appropriate. This is not a universal performance
ranking: profile the actual knot mix on the actual device. `wyrd-for-games-bevy` is f32-only
because Bevy types are float-native.

For a Playdate-class host, use `wyrd-for-games` directly, bind on room load, resolve handles once,
and profile a representative graph on physical hardware.

## Measure the right thing

Run the checked behaviour first:

```bash
cargo test -p wyrd-for-games --test zero_alloc_loom
cargo test -p wyrd-for-games --doc --no-default-features \
  --features "std,signal-f32,serde-ron,serde-json,schema" --locked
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

# Q16 behaviour on the target toolchain
cargo bench -p wyrd-for-games --no-default-features --features "std,signal-i32"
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

When a game is slow, measure host sampling and application beside `loom()`. A graph may be cheap
while a spatial query, animation update, or command allocation dominates the actual frame.

## Source anchors

- Main package source, tests, and benchmarks: [`wyrd-for-games`](../../crates/wyrd-for-games)
- Bevy package source and benchmark: [`wyrd-for-games-bevy`](../../crates/wyrd-for-games-bevy)
