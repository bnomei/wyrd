# Changelog

All notable public changes to Wyrd are documented here. The crates follow
[Cargo SemVer](https://doc.rust-lang.org/cargo/reference/semver.html); while versions are below
1.0, a minor release may contain breaking public-API changes.

## 0.11.0 - Unreleased

Read a settled frame or a checkpoint without advancing the graph. Existing declarations
need no edits. Update the core and Bevy adapter together. The `declarations` feature
selects the matching compiler.

- Add a [`view` block](README.md#read-a-frame-without-advancing-it) to a persistent `weave!`
  or bind a standalone `view!` to a compiled plan. Read selected signals, knot state and
  delay queues without allocating a report. Readers work across instances of the same plan.
- For one output, resolve `required_output` by path or `required_sink` by knot name and
  call `Runtime::signal`. Restoring a checkpoint preserves the level and clears the outbox.
- Use `CompiledWeave::checked_state` to validate a checkpoint once for several readers.
  `RuntimeState` equality checks every saved field, including signal bits and the random
  stream, without allocating. [E04](crates/wyrd-for-games/src/examples/tier_e/e04_state_views.rs)
  shows how to retry a frame before applying its effects.
- In-memory snapshots share the compiled plan and normally store settled values instead
  of full port rows. Serialization reconstructs deferred choice ports. The checkpoint
  format stays at version 2.
- `Runtime::tick` and `RuntimeState::tick` expose the host tick. `RecipeInstance::split_mut`
  lets a host borrow its resolved ports while updating the runtime.

The [`cycles_100`](docs/concepts/performance-model.md#measure-the-right-thing) benchmark
saves, samples and settles 100 frames, reading the checkpoint and live state each time.
With views the batch took **9.89 µs with Q16 and 10.30 µs with f32**, versus 156.5 µs and
156.2 µs with owned reports. Both cases exclude binding. Times are medians of eight Divan
run medians on one x86-64 Intel Xeon CPU with Rust 1.97.1 and release LTO.

Compared with the [initial state views](https://github.com/bnomei/wyrd/commit/f1ca314d4c26ee31577cc618ab9774ba7e5cf388),
the rollback case took 55% less time with Q16 and 57% less with f32. On a separate 46-knot
Q16 controller, 100 advances on reused runtimes took 50% less time with views and 4% more
with owned reports. These percentages are medians across eight alternating pairs.

## 0.10.0 - 2026-12-27

On the 32-row freight table, **100 evaluations on one binding took 27.8% less time with f32
and 31.3% less with Q16** than in 0.9.0. Existing declarations need no edits. Update the core
and Bevy adapter together. The `declarations` feature selects the matching compiler.

- Named `eval` calls copy the sampled senses into the graph in one pass and read outputs from
  slots resolved at bind. A rejected input still stops the sample before the graph settles.
- Ordered choices can read the winning value during the scan when all values are ready.
  Computed values, including threshold crossings, still come from the current pass.
- The runtime groups compatible `Map` and `Digitize` knots into runs. A chain of 64 Q16
  `Digitize` knots took 63.3% less time at the high endpoint. At the midpoint, 64 parallel
  Q16 knots took 10.0% less time.
- The runtime collects `EmitCommand` results in one pass after the graph settles. Outbox
  order, trigger edges, random draws and the checkpoint format stay the same.

Building and binding the freight table took 0.9% longer with f32 and 2.5% longer with Q16.
Some small graphs also took longer: the shrine chamber's full host tick rose from 52 to 61 ns
with f32 and from 50 to 55 ns with Q16. One 13-row Q16 choice took 8.8% longer.

Divan percentages are median changes across eight alternating pairs of run medians on one
pinned x86-64 Intel Xeon CPU, using Rust 1.97.1 with release LTO. To compare `v0.9.0` and
`v0.10.0`, run the two `named_weave` commands [below](#080---2026-12-26) on each tag. The
[performance guide](docs/concepts/performance-model.md#measure-the-right-thing) also shows
how to measure the two `Digitize` workloads separately.

## 0.9.0 - 2026-12-26

Wyrd 0.9.0 speeds up repeated decisions on a bound graph. Update the core and Bevy adapter
together. The core selects the matching declaration compiler when you enable `declarations`.
Existing declarations need no edits. The minimum Rust versions remain 1.75 for the core and
compiler and 1.97.1 for Bevy.

- Named bindings write adjacent senses of the same type together. An invalid f32 level still
  stops the sample at that field, before `eval` settles the graph. Retry with a complete sample.
- Ordered choices test 32 rows at a time, starting with the last row. A matching zero still
  overrides an earlier value. Random draws and outbox entries keep their evaluation order.
- The runtime stores each knot's state together. Checkpoints keep their existing array format,
  including the length checks on restore.
- Validated weaves retain resolved thread endpoints for binding. Cloning a weave now copies
  those endpoints too. If builder IDs run out, creating another builder returns an error
  instead of reusing an ID that might still belong to a handle.

On the 32-row freight table, **100 evaluations on one binding took 37.7% less time with f32
and 32.2% less with Q16** than in 0.8.0. Building and binding the table took 28.7% and 30.6%
less time, respectively. Cloning a small weave and some isolated delay and square-root
benchmarks took longer.

These percentages are the median changes across eight alternating pairs of Divan run medians
on one pinned x86-64 Intel Xeon CPU, using Rust 1.97.1 and release LTO. To compare `v0.8.0`
and `v0.9.0`, run the two `named_weave` commands [below](#080---2026-12-26) on each tag.
The [performance guide](docs/concepts/performance-model.md#measure-the-right-thing) separates
the timed batch from graph construction and binding.

## 0.8.0 - 2026-12-26

The core, the new optional declaration compiler and the Bevy adapter share version 0.8.0.
Enable `declarations` on `wyrd-for-games` to use the compiler. The minimum Rust versions
remain 1.75 for the core and compiler and 1.97.1 for Bevy.

- Named `weave!` and `pattern!` modules declare typed senses, expressions, reusable patterns
  and outputs. [Bind once for independent `eval` calls](README.md#evaluate-several-candidates-on-one-tick)
  or choose `mode: persistent;` for explicit frames, timers and commands. The existing macro
  forms keep their default dependency set.
- `Composer::all` and `any` group Boolean wires. `last` and `last_from` select the last
  matching row in source order and expose a separate match bit. The generated graphs use
  the existing catalog, validation limits and runtime.
- `WeaveBuilder` reuses resolved knot indices during validation.
- Binding groups independent operations of the same kind and compiles eligible choices of
  3 to 512 rows into bit masks. This also works for hand-wired `Select` graphs. Outbox
  order, random draws, graph budgets and the checkpoint format stay the same.
- Reading a deferred choice intermediate with `get_port_checked` can allocate. Expose
  frequently read values through `SignalOut` instead. Checkpoints reconstruct port rows;
  `snapshot_into` can reuse the temporary storage.

The `named_weave` benchmark compares 0.8.0 with the
[first implementation of named declarations](https://github.com/bnomei/wyrd/commit/0d939dafb756a03066bbe712b7fb8a68284125af).
The released 0.7.0 had no named declarations. On the 32-row freight table, 100 decisions on
one binding took 78% less time in f32 and 78.5% less in Q16. Building and binding the table
took about 15% longer. Small graphs and chains that alternate operations can also take longer.
Reusing a checkpoint on a 64-knot `Not` chain took 2.6 times as long on both signal paths.

To repeat the measurements on each revision:

```bash
for mode in f32 i32; do
  cargo bench --locked -p wyrd-for-games --no-default-features \
    --features "std,signal-$mode,declarations" --bench named_weave -- \
    --timer os --threads 1 --sample-count 1200 --sample-size 1 eval_100
  cargo bench --locked -p wyrd-for-games --no-default-features \
    --features "std,signal-$mode,declarations" --bench named_weave -- \
    --timer os --threads 1 --sample-count 180 --sample-size 2 'build|bind'
  cargo bench --locked -p wyrd-for-games --no-default-features \
    --features "std,signal-$mode,declarations" --bench runtime_foundation -- \
    --timer os --threads 1 --sample-count 400 --sample-size 128 state_snapshot_reused_not_64
done
```

These are median changes between paired Divan run medians across eight alternating pairs
per signal path, using Rust 1.97.1 with release LTO on one pinned x86-64 Intel Xeon CPU.
The [performance guide](docs/concepts/performance-model.md#measure-the-right-thing) explains
what each benchmark includes.

## 0.7.0 - 2026-12-23

The core and Bevy adapter move to 0.7.0 together. Existing graphs and checkpoints need no
conversion. The minimum Rust versions remain 1.75 for the core and 1.97.1 for Bevy.

- `weave!` expands thread lists without one recursive macro call per thread. Large rooms
  can use the default Rust recursion limit, including rooms with pattern exports. A misspelled
  `in` or `out` now points to the offending word. Graph budgets still apply.
- `Runtime::loom` walks compiled steps in evaluation order. Most steps copy inputs directly,
  and constants and unwired inputs only need resetting after initialization, direct port
  writes or checkpoint restores. Evaluation order and outbox behavior are unchanged.
- Q16 division, Map and Digitize use narrower arithmetic when possible. Square roots avoid
  division while preserving the integer floor result.
- `PortWriter` checks sense domains in a compact table. Batches got faster, but acquiring
  a writer for just one checked write took 19% longer in f32 and 23% longer in Q16.

Elapsed time for 0.7.0 compared with `v0.6.0`, using Rust 1.97.1 with release LTO on
x86-64 Intel Xeon CPUs. These measurements exclude rendering and graph construction.

| Work per iteration | f32 | Q16 |
|---|---:|---:|
| Shrine chamber, one host tick | −28% | −33% |
| 32 parallel three-tick delays, one frame | −27% | −26% |
| 64 parallel square roots, one frame | −30% | −29% |
| 64 checked sense writes, no settle | −12% | −43% |
| One checked sense write, no settle | +19% | +23% |

The last two rows include acquiring a `PortWriter`. Reuse one writer for a batch of
inputs. To repeat the workloads on each version:

```bash
for mode in f32 i32; do
  cargo bench --locked -p wyrd-for-games --bench runtime_foundation \
    --no-default-features --features "std,signal-$mode" -- \
    --timer os --threads 1 --sample-count 300 \
    shrine_chamber_sample_loom_apply delay_parallel_rings_32 \
    numeric_sqrt_nonperfect_parallel_64 sense_checked_writes
done
```

For each pair, divide the 0.7.0 run median by the 0.6.0 run median, then subtract one.
The table reports the median percentage change over 12 pairs on each of two pinned CPUs,
alternating which version ran first. The delay row uses the three-tick case.

## 0.6.0 - 2026-12-11

The Bevy adapter targets Bevy 0.20 (starting at 0.20.1) and requires Rust 1.97.1 or later. Games staying on Bevy 0.19 should use Wyrd 0.5. The engine-neutral crate still supports Rust 1.75.

The optional `schema` feature now re-exports Schemars 1.x's `JsonSchema` and `schema_for!`. The macro returns `schemars::Schema` instead of `RootSchema`. Tools reading generated schemas should use JSON Schema draft 2020-12 and follow `#/$defs/…` references instead of `#/definitions/…`. Existing serialized graphs and checkpoints do not need conversion.

Graph binding reuses the validation walk and resolved endpoints. Frame evaluation spends less time gathering inputs and advancing delay rings. The checkpoint wire format and evaluation order are unchanged.

Selected benchmarks against the `v0.5.0` tag (time per operation; speedup is old time divided by new time):

| Workload | Signal mode | 0.5.0 | 0.6.0 | Speedup |
|---|---|---:|---:|---:|
| Restore a decoded checkpoint with a 128 KiB delay ring into an existing runtime | f32 | 13.90 µs | 4.21 µs | 3.30× |
| Bind a pre-cloned 128-stage Not chain | f32 | 54.99 µs | 24.60 µs | 2.24× |
| Bind the same chain | Q16 | 54.12 µs | 24.81 µs | 2.18× |
| Evaluate 32 parallel three-tick delay rings | Q16 | 191.35 ns | 95.98 ns | 1.99× |
| Sample inputs, evaluate the mixed shrine, and apply its outputs | f32 | 62.05 ns | 48.66 ns | 1.28× |
| Sample, evaluate, and apply the same shrine | Q16 | 64.41 ns | 46.36 ns | 1.39× |

These are medians of eight matched Divan run medians per version on an x86-64 Intel Xeon, using Rust 1.95.0, release LTO, and alternating run order on two pinned physical cores. All eight pairs improved in each row. The `bind` and `runtime_foundation` benches isolate these operations: the restore row excludes text decoding and the frame rows exclude rendering. They measure neither whole-game nor Playdate performance.

To rerun the workloads, use `cargo bench --locked -p wyrd-for-games --bench bind -- bind_not_chain_precloned` and `cargo bench --locked -p wyrd-for-games --bench runtime_foundation -- state_restore_delay delay_parallel_rings_32 shrine_chamber_sample_loom_apply`. Both default to f32; for Q16 add `--no-default-features --features std,signal-i32` before `--`. For the `v0.5.0` restore comparison, copy the new `state_restore_delay` benchmark into that checkout's `runtime_foundation.rs`; the other workloads already exist there.

## 0.5.0 - 2026-12-10

- Add `Weave::resolved_port_domains()` for tracers. It resolves Bool, Count and Level from wiring, leaves unwired unconstrained ports untyped, and needs only `alloc`. Bind and settle retain no domain table. The checkpoint format is unchanged.
- Add `CompiledWeave` to compile once and instantiate independent runtimes sharing the immutable plan.
- Advance the Bevy world tick after `loom_all`.

## 0.4.0 - 2026-07-14

Version 0.4.0 is the first crates.io release after 0.2.0 and includes the repository-only 0.3
milestones described below.

### Added

- Add opaque, versioned `RuntimeState` continuation snapshots with executable fingerprints,
  transactional restore validation, and reusable `snapshot_into` buffers.
- Add durable, versioned `RuntimeState` checkpoints with Serde plus optional RON/JSON codecs,
  fresh-runtime restore, and semantic inspection reports.
- Add authored-name `RuntimePreset` startup values for Flags, Counters, and held SignalIn values.
- Add a Tier D executable example covering checkpoint load boundaries and presets.

### Changed

- Replace the executable `wyrd::cookbook` API with human-readable, doctest-backed lessons under
  `wyrd::examples`, organized as an ordered Tier A through Tier D learning path.

### Performance

- Reduce immutable graph metadata retained by a bound runtime and cap emit-outbox reservation.

### Compatibility

- Establish 0.4.0 as the published public Rust API baseline for automated compatibility checks
  before later releases. Serialized graph definitions remain a versioned compatibility boundary
  rather than a stable cross-minor file format.

## 0.3.0 - 2026-07-12

The repository's `v0.3.1` tag did not change the Cargo package version and was not published to
crates.io. It is not a separate crate release.

### Breaking changes

- Add Bool, Level, and Count signal domains with graph-time compatibility validation; use explicit
  conversion knots to cross domains.

### Added

- Add declarative `weave!` recipe topology across the cookbook and Bevy door example, plus
  `pattern!` for reusable validated fragments with named inputs and outputs.
- Add `Recipe`, `RecipeInstance`, and contextual port-resolution errors so generic hosts resolve
  typed runtime handles once rather than carrying endpoint strings through their tick loop.
- Add closure-scoped `Scenario` frames and assertions for deterministic recipe examples and tests.
- Add `Weave::compose` and `Composer`: Bool, Level, and Count typed wires for generated topology,
  with full-catalog `WeaveBuilder` escape hatches.
- Add deterministic `RecipeManifest` endpoint summaries and the opt-in `schema` feature for
  `schemars::JsonSchema`; default and `no_std` builds do not include schema dependencies.
- Add `WyrdRecipePlugin<R>` and `WyrdRecipeInstance<R>` for generic Bevy recipe binding while
  retaining game-owned Sample and Apply systems.

### Changed

- Update the Bevy adapter to Bevy 0.19.

### Performance

- Optimize integer `Map` and `Sqrt` execution for constrained hosts such as Playdate.

## 0.2.0

### Breaking API redesign

- Split serde-facing `WeaveDef` / `PatternDef` from immutable, validated `Weave` / `Pattern` values.
- Replaced the consuming builder with owner-aware knot handles and direction-typed ports.
- Made `Runtime` consume its `Weave`; `loom()` is now graph-free and infallible after bind.
- Replaced the monolithic `WyrdError` and silent handle failures with contextual graph, codec,
  bind, and handle errors.
- Privatized dense ID fields and added the host-writable `SenseId` type.
- Added the declarative `weave!` graph and pattern authoring macro.

The 0.1 Rust API and serialized graph schema are not compatibility targets.

### Packaging

- Publish the engine-neutral API as `wyrd-for-games` (library target `wyrd`) and the Bevy adapter
  as `wyrd-for-games-bevy` (library target `wyrd_bevy`). The former internal crate split is not
  published and has no compatibility packages.

### Pedagogy

- **Tutorial ladder** (`wyrd::cookbook`): Tier A (5) → B (5) → C (10) runnable recipes;
  `tests/tutorial_ladder.rs`; `patterns_cookbook` thin-wraps Tier B; short rustdoc doctests

### Catalog (high + medium impact)

- **Select** — truthy `sel` → `b`, else `a`
- **Digitize** — quantize into `steps` bins over in→out ranges; `steps=0` or inverted in-range → `InvalidParam` (same inverted-range rule on **Map**)
- **Threshold** — level out + crossed_up/crossed_down; optional hysteresis
- **Random** — host `Seed` / `reseed`; optional rising gate; min/max ports; holds last sample
- **Sqrt** — core `f32::sqrt` (f32) / integer isqrt (i32); non-positive → 0
- **Xor** — truthy exclusive-or
- **FallingToZero** / **Change** — edge pulses
- **Clamp** — `[min, max]`; `min > max` → `InvalidParam`

### Host abstraction (`wyrd-for-games`)

- `Host` trait: `time`, `sample_into(PortWriter)`, `apply(Outbox)`
- `tick_once` — begin_frame → sample → loom → apply
- `HostCommand::{SetLevel, Emit}` (dense `HostPathId` / `CmdId`)
- `append_commands` / `outbox_to_commands`
- `NullHost`, `ScriptedHost` for headless / scripted replay

### Validate / budgets (`wyrd-for-games`)

- Soft + hard budget fields (knots, threads, chain depth, fan-out, delay path sum)
- Hard enforcement of chain depth, fan-out, delay path sum
- `validate_report` + `BudgetWarning` / `ValidateReport` (soft never fails bind)
- `BindOpts.budget` and `BindOpts.max_emits_per_tick` (default 8)
- **JSON codec** (`serde-json`): `from_json` / `to_json` with same numeric + validate gates as RON

### Loom

- EmitCommand **enable** port (unconnected = enabled)
- Emit-per-tick hard cap (silent drop)

### Bevy (`wyrd-for-games-bevy`)

- `Door` host component + `apply_signal_bool`
- `WyrdSignalConfirm` Message (confirmation only, not topology)
- `and_door` example applies to Door entity

### Pedagogy / docs

- Pattern cookbook: five CI recipes (`patterns_cookbook`)
- Root README: Host tick, first five Weaves, door-as-host-effect
- Local `docs/perf.md` with measured settle benches (gitignored `docs/`)

### Tests / perf

- `zero_alloc_loom` — outbox capacity + delay_buf length stability
- Divan suite **split**: `settle_chain`, `settle_catalog`, `settle_stateful`, `bind`
  (shared `benches/common.rs`; `autobenches = false`)
- Measured f32 + i32 tables in local `docs/perf.md`
- **P0 scaled chains**: Map / Digitize / Calc(Mul) / Sqrt / Delay×n (amortized arm cost)
- **P1**: stateful kit (Counter/Flag/Timers), emit storm, Calc(Div) chain
- **P2**: edges pack, Or/Xor/Select, Clamp/Neg chain, Compare chain, OnStart; completeness table
- **P3**: pattern expand/include bind benches; Bevy headless `host_tick`
- **Settle structural pass**: bind-time `KindTag` cache, CSR inbound, flat clear indices,
  hot port access, Sense skip in topo; Digitize bin path tweak; `settle_iso` isolation benches
- **Arm-math + residual structure**: Digitize/Map bind precompute (+ f32 Digitize
  `bin_scale`/`mul_add`); Sqrt via `f32::sqrt` + Newton isqrt (drop `libm`); sense seed
  list; Calc tags split by op; Compare const as `Signal`; Emit/Random wire flags at bind
- **Ranks 1–8 settle pass**: `div` by ONE identity; `CalcDivConst` when `b` is Constant;
  gather n=1/2 fast path; clear only unwired Ins; Delay power-of-two head mask; new
  `settle_iso` filters (div/clamp/compare/delay)
