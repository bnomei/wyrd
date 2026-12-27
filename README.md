# Wyrd

[![Crates.io Version](https://img.shields.io/crates/v/wyrd-for-games)](https://crates.io/crates/wyrd-for-games)
[![Crates.io Downloads](https://img.shields.io/crates/d/wyrd-for-games)](https://crates.io/crates/wyrd-for-games)
[![CI](https://img.shields.io/github/actions/workflow/status/bnomei/wyrd/ci.yml?branch=main&label=CI)](https://github.com/bnomei/wyrd/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Discord](https://flat.badgen.net/badge/discord/bnomei?color=7289da&icon=discord&label)](https://discordapp.com/users/bnomei)
[![Buymecoffee](https://flat.badgen.net/badge/icon/donate?icon=buymeacoffee&color=FF813F&label)](https://www.buymeacoffee.com/bnomei)

Wyrd is a Rust library for composing game behavior as validated signal graphs. You author a
`Weave`, bind it once into dense runtime state, sample host inputs, settle the graph, and apply
its outputs back to your game.

**Status:** Wyrd 0.10 is a pre-1.0 release line. CI checks the engine-neutral crate, optional
declaration compiler, Bevy adapter, feature matrix, public Rustdoc and package manifests.
The publish workflow cross-checks the packaged crates. Minor 0.x releases may make breaking public-API
changes; patch releases preserve the public Rust API unless the changelog calls out a required
correction.

**Engine-neutral** · **`no_std` + `alloc`** · **`f32` or Q16 `i32` signals** · **Bevy 0.20 adapter**

## When Wyrd fits

Use Wyrd when you want game logic that is:

- authored as a closed catalog of typed knots and ports;
- validated before execution for cycles, fan-in, required inputs, numeric compatibility, and
  budgets;
- independent from engine entities, components, and world access;
- executed through dense handles without string lookup on the tick path; and
- portable between desktop `f32` builds and Q16 `i32` hosts.

Wyrd does not own doors, cameras, entities, or other game state. Your host samples that state
into the runtime and applies the resulting signal levels and commands.

## From a knot to a puzzle world

Wyrd is for more than a single switch. Its small unit is a typed knot and its useful unit is a
readable piece of game behaviour: a latched gate, a timed bridge, a multi-object puzzle, or a
one-shot transition request. Compose those machines into rooms; let the host compose rooms into a
game.

```text
Host queries world state
        │
        ▼
active room Weave(s) ── SignalOut / EmitCommand ──► host moves, opens, persists, or transitions
        ▲                                                        │
        └──────────── host samples saved / next-room state ─────┘
```

This division is deliberate. Wyrd has no `Door`, `Room`, `Warp`, `Entity`, or physics knot.
Instead, a host turns "crate is on the sun pad" into a `SignalIn`, and interprets
`"shrine.gate.open"`, `"bridge.target"`, or `"world.request_transition"` as its own effects.
That keeps a puzzle rule portable between engines and makes world ownership explicit.

- Start with a single signal path in the [quickstart](#quickstart).
- [Evaluate several candidates on one tick](#evaluate-several-candidates-on-one-tick) with a named `weave!`.
- [Read a frame without advancing it](#read-a-frame-without-advancing-it) with a state view.
- Learn the intended scope, multi-room handoff, and the Zelda-/Game Builder Garage-inspired
  composition model in the [vision and scope guide](docs/concepts/vision-and-scope.md).
- Choose a tested puzzle shape—including the chamber-scale capstone—in the
  [tiered `wyrd::examples` lessons](https://docs.rs/wyrd-for-games/latest/wyrd/examples/).
- Read the [performance model](docs/concepts/performance-model.md) before tuning a per-frame
  integration.

## Quickstart

### Prerequisites

- Rust 1.75 or later
- Rust 1.97.1 or later when using the Bevy adapter

Add the engine-neutral package under the `wyrd` crate name:

```bash
cargo add wyrd-for-games --rename wyrd
```

This writes the following dependency entry:

```toml
[dependencies]
wyrd = { package = "wyrd-for-games", version = "0.10.0" }
```

To verify a checkout with a small end-to-end test:

```bash
cargo test -p wyrd-for-games --test hello_and_door
```

Expected result excerpt:

```text
test result: ok. 2 passed; 0 failed; ...
```

### Core API example

The test above exercises the same author → bind → sample → loom → outbox flow shown here. In an
application, the core API looks like this:

```rust
use std::error::Error;

use wyrd::{
    is_truthy, weave, BindOpts, HostTime, KnotKind, Runtime, SignalDomain, ONE,
};

fn main() -> Result<(), Box<dyn Error>> {
    let weave = weave! {
        id: "hello";
        knots {
            source = KnotKind::signal_in(SignalDomain::Bool);
            invert = KnotKind::not();
            sink = KnotKind::signal_out("debug.inverted", SignalDomain::Bool);
        }
        threads {
            source.out -> invert.in;
            invert.out -> sink.in;
        }
    }?;

    let mut runtime = Runtime::bind(weave, BindOpts::default())?;
    let source = runtime.required_sense("source")?;
    let output = runtime.required_path("debug.inverted")?;

    runtime.begin_frame(HostTime { tick: 0 });
    runtime.port_writer().set_sense(source, ONE)?;
    runtime.loom();

    let sample = runtime.outbox().signals()[0];
    assert_eq!(sample.path, output);
    assert!(!is_truthy(sample.value));

    Ok(())
}
```

`Runtime::bind` consumes the validated `Weave`. The resulting `Runtime` is the sole executable
artifact, and `loom()` is infallible after a successful bind.

### Evaluate several candidates on one tick

Enable `features = ["declarations"]` on `wyrd` to generate a typed binding. Here a patrol
can speed up to chase a target, but an obstacle always wins. The host sets the speed to zero
for a blocked patrol and leaves it alone when no rule matches.

```rust
use wyrd::{weave, HostTime};

weave! {
    mod director {
        id: "patrol";
        senses { patrol, chase, blocked: Bool; }
        knots {
            pace = last {
                patrol  => 2;
                chase   => 5;
                blocked => 0;
            } else 0;
        }
        threads {
            pace.out     -> speed: Count;
            pace.matched -> update: Bool;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use director::Senses;

    let mut director = director::bind()?;
    let time = HostTime { tick: 42 };
    let scout = Senses { patrol: true, chase: true, blocked: false };
    assert_eq!(director.eval(time, &scout)?.speed, 5);
    let stop = director.eval(time, &Senses { blocked: true, ..scout })?;
    let idle = director.eval(time, &Senses { patrol: false, chase: false, ..scout })?;
    assert_eq!((stop.speed, stop.update), (0, true));
    assert_eq!((idle.speed, idle.update), (0, false));
    Ok(())
}
```

`last` picks the last matching row in source order. Each `eval` supplies a complete sample
and reuses the same graph. [Tier E](https://docs.rs/wyrd-for-games/latest/wyrd/examples/tier_e/)
shows how to share a pattern, read rows from a table and keep a timer across ticks.

### Read a frame without advancing it

In this checkout, resolve a single output once with `runtime.required_output(path)?`
and read its level with `runtime.signal(handle)?`. The outbox records ordered effects
instead. Restoring a save clears the outbox but preserves the saved level.

For several facts, enable `declarations` and put a `view` after `threads` in a persistent
weave. A lamp can still be on when its timer reaches zero. Read both facts directly:

```rust
use wyrd::{weave, HostTime, TimerMode};

weave! {
    mod lamp {
        id: "lamp";
        mode: persistent;
        senses { pressed: Bool; }
        knots { flash = KnotKind::timer(TimerMode::PulseHold, 2); }
        threads {
            pressed      -> flash.start;
            flash.active -> lit: Bool;
        }
        view {
            tick;
            signal(lit);
            remaining(flash) -> left;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lamp = lamp::bind()?;
    for (tick, pressed) in [(1, true), (2, false)] {
        lamp.sample(HostTime { tick }, &lamp::Senses { pressed })?;
        lamp.loom();
    }
    let now = lamp.view()?;
    assert_eq!((now.tick, now.lit, now.left), (2, true, 0));
    Ok(())
}
```

`view()` reads the live frame. `view_at(&save)` checks and reads a checkpoint without
restoring it. Both leave effects alone and allocate nothing. For a graph built elsewhere, bind a
standalone `view!` to its compiled plan. See [E04: Preview and retry a frame](crates/wyrd-for-games/src/examples/tier_e/e04_state_views.rs).

## How a host tick works

```text
Host world
   │ sample_into(PortWriter) using SenseId
   ▼
Runtime::begin_frame → Runtime::loom
   │
   ├─ SignalOutSample { path: HostPathId, value }
   └─ Emit { cmd: CmdId, payload }
   ▼
Host applies effects to its own world
```

Resolve `SenseId`, `HostPathId`, and `CmdId` once during setup. These handles are owned by the
runtime that created them; using one with another runtime returns `HandleError::ForeignRuntime`.

You can implement `Host` and call `tick_once`, use
`NullHost` or `ScriptedHost` for headless execution, or schedule sample and apply systems around
the Bevy adapter.

## Choose a package

| Package | Use it for |
| --- | --- |
| [`wyrd-for-games`](https://crates.io/crates/wyrd-for-games) | The engine-neutral `wyrd` crate: signals, authoring, validation, binding, runtime, and headless hosts |
| [`wyrd-for-games-bevy`](https://crates.io/crates/wyrd-for-games-bevy) | The `wyrd_bevy` crate: Bevy 0.20 scheduling and host-integration helpers for the `f32` path |

The dependency direction stays one-way. The optional compiler runs on the build host:

```text
wyrd-for-games-bevy → wyrd-for-games → wyrd-for-games-macros (declarations only)
```

## Author graphs

Choose the authoring surface by how much topology is known up front:

- Use `weave!` for a fixed, readable graph. It supports explicit author IDs, numeric-path
  selection, pattern instances, and knot-to-pattern connections while lowering through the same
  checked builder API.
- Use `pattern!` when that fixed topology is a reusable fragment with named inputs and outputs.
  It lowers to the same validated `Pattern` model, so a pattern can be included by a weave or
  builder without a second runtime representation.
- Enable `declarations` for [named weaves and patterns](crates/wyrd-for-games/src/examples/tier_e/).
  Write typed `senses`, reusable `patterns`, expressions and ordered choices. `director::bind()`
  resolves the handles once. Call `eval` for independent decisions or use `mode: persistent;`
  for explicit sampling and settling.
- Implement `Recipe` when a graph is reusable by a host. Its associated `Ports` type resolves the
  recipe's `SenseId`, `HostPathId`, and `CmdId` handles once after bind; `RecipeInstance` keeps
  them tied to the runtime that created them.
- Use `Scenario::<MyRecipe>::run` for deterministic, closure-scoped recipe frames and typed
  assertions. It is a test and example helper; applications can still drive `Runtime` directly.
- Use `Weave::compose` for generated topology. `Composer` has Bool, Level, and Count wire helpers
  for common operations, while `knot`, `input`, `output`, and `thread` retain the complete
  `WeaveBuilder` catalog as an escape hatch.

`Recipe::manifest` derives a deterministic endpoint summary from the validated weave. With the
optional `schema` feature, the serializable graph and recipe manifest types also implement
`schemars::JsonSchema`; this feature enables `std` and `serde` and is intentionally absent from
the default and `no_std` dependency sets.

Use `WeaveDef` and `PatternDef` for editable or serialized data. Converting a definition into an
immutable `Weave` or `Pattern` performs structural validation. The optional RON and JSON codecs
also validate while loading.

See the [`wyrd` package guide](crates/wyrd-for-games/README.md) for the public API and authoring
overview, then follow the [tiered examples](https://docs.rs/wyrd-for-games/latest/wyrd/examples/)
for complete, compile-checked lessons.

## Integrate with Bevy

`wyrd-for-games-bevy` configures three ordered system sets:

```text
WyrdSet::Sample → WyrdSet::Loom → WyrdSet::Apply
```

Add both published packages under their library target names:

```toml
[dependencies]
wyrd = { package = "wyrd-for-games", version = "0.10.0" }
wyrd_bevy = { package = "wyrd-for-games-bevy", version = "0.10.0" }
```

Use the adapter through `wyrd_bevy` alongside the engine-neutral `wyrd` API.

The plugin owns only the loom step. Your systems read components during `Sample` and mutate
components during `Apply`. Bevy messages such as `WyrdSignalConfirm` confirm applied host effects;
they are not graph threads.

Run the headless two-plate door example:

```bash
cargo run -p wyrd-for-games-bevy --example and_door
```

The example samples two plate states, settles an `And` knot, applies `SignalOut("door.open")` to a
host-owned `Door` component, and emits confirmations when the component changes. See the
[`wyrd_bevy` guide](crates/wyrd-for-games-bevy/README.md) for the exact ownership boundary.

## Learn through tiered examples

[`wyrd::examples`](https://docs.rs/wyrd-for-games/latest/wyrd/examples/) presents ordered,
executable lessons. Each lesson is a complete Rustdoc example checked as a doctest.

| Tier | Focus | Lessons |
| --- | --- | --- |
| **A** | Foundations | Not, two-input And, bind/sample/loom, `tick_once`, validation failure |
| **B** | Reusable Weaves | Monostable Pattern, two-plate door, Flag, Counter threshold, Delay |
| **C** | Game-logic patterns | Latches, timers, cooldowns, Threshold, Map, Digitize, OnStart, Emit, Or, typed Composer |
| **D** | Chamber-scale composition | Multi-object latch, moving-host target, room-transition request, checkpoints and presets |
| **E** | Named declarations | [Rescue dispatch](crates/wyrd-for-games/src/examples/tier_e/e01_rescue_dispatch.rs), [delivery rates](crates/wyrd-for-games/src/examples/tier_e/e02_delivery_table.rs), [timed lock](crates/wyrd-for-games/src/examples/tier_e/e03_canal_lock.rs), [state views and retries](crates/wyrd-for-games/src/examples/tier_e/e04_state_views.rs) |

Check the complete ladder with the same features used by docs.rs:

```bash
cargo test -p wyrd-for-games --doc --no-default-features \
  --features "std,signal-f32,serde-ron,serde-json,schema,declarations" --locked
```

Start at Tier A and work forward, or choose the smallest lesson matching the rule you need. The
Tier D capstone is deliberately engine-neutral: it proves the rule circuit while leaving spatial
queries, movement, persistence, and room loading to the host.

## Features and numeric paths

Enable exactly one of `signal-f32` and `signal-i32`.

| Feature | Crates | Behavior |
| --- | --- | --- |
| `std` (default) | `wyrd-for-games` | Desktop/test support through `no-std-compat` |
| `alloc` | `wyrd-for-games` | Heap-backed graph/runtime storage without `std` |
| `signal-f32` (default) | `wyrd-for-games` | Floating-point signal path; uses `libm` for `no_std` square root |
| `signal-i32` | `wyrd-for-games` | Q16 integer signal path for constrained hosts |
| `declarations` | `wyrd-for-games` | Named `weave!`, `pattern!` and `view!` modules with typed bindings, including `no_std` + `alloc` hosts |
| `serde` | `wyrd-for-games` | Serde derives for author definitions |
| `serde-ron` | `wyrd-for-games` | RON load/save with validation on load |
| `serde-json` | `wyrd-for-games` | JSON load/save with validation on load |
| `schema` | `wyrd-for-games` | Opt-in `std` + `serde` JSON Schema support for graph and recipe manifests |
| `bevy_log` | `wyrd-for-games-bevy` | Forwards Bevy's `bevy_log` feature |

`wyrd-for-games-bevy` always uses `signal-f32`. Use `wyrd-for-games` directly for `signal-i32`
hosts.

CI verifies both numeric paths, codecs, runtime `no_std` builds, and Bevy.

## Stability and saved state

The public Rust API follows [Cargo's SemVer compatibility rules](https://doc.rust-lang.org/cargo/reference/semver.html).
Before a release, CI compares the current API with the latest published packages and builds the
configured docs.rs feature surfaces. The publish workflow verifies the package artifacts before
publishing the optional compiler, core and Bevy adapter in dependency order.

`WeaveDef` and `PatternDef` are validated authoring formats, but their serialized representation is
not yet a cross-minor compatibility promise. [`RuntimeState`](crates/wyrd-for-games/src/runtime_impl/runtime_state.rs)
is opaque in Rust but has a versioned optional-Serde checkpoint format. Capture it only after graph
evaluation and host apply, before the next frame; outbox effects are never restored. A restore checks its
format version, executable fingerprint, and buffer shape before mutating a runtime. Wrap game
progress in a host-owned save format and use `RuntimeState` only when both runtimes use the same
bound executable contract.

## Playdate / constrained hosts

Use `wyrd-for-games` directly rather than the Bevy adapter, selecting the integer signal
path and the allocator supplied by the host application:

```toml
[dependencies]
wyrd = { package = "wyrd-for-games", version = "0.10.0", default-features = false, features = ["alloc", "signal-i32"] }
```

Bind a Weave when loading a room or scene, resolve its dense sense/path handles
once, then call `begin_frame` → write senses → `loom` once per host tick. Keep
buttons and counts as integers; quantize continuous host input at the boundary.

Use the Playdate Rust toolchain's device build (for example,
[`cargo-playdate`](https://github.com/boozook/playdate)'s `cargo playdate run --device`)
to validate a consuming game. The simulator is useful for iteration, but profile
representative Map/Sqrt-heavy Weaves on physical hardware before making a frame-time
claim.

## Performance

Bind once and measure the work your game repeats. On a 32-row freight table, Wyrd 0.10.0
evaluated **100 candidates in 3.31 µs with f32 and 2.96 µs with Q16**. Each `eval` call
wrote one candidate's inputs, settled the graph and read two outputs at the same host tick.
Building and binding the table took 115 µs and 116 µs respectively, outside the timed batch.

These are medians of eight Divan run medians on one x86-64 Intel Xeon CPU with Rust 1.97.1
and release LTO. Some small and stateful graphs took longer than in 0.9.0.
See the [0.10.0 changelog](CHANGELOG.md#0100---2026-12-27) for the comparison and
the [performance model](docs/concepts/performance-model.md) for the Q16 command and setup costs.

```bash
cargo bench -p wyrd-for-games --features declarations --bench named_weave -- eval_100
```

## Validate changes

Run the same primary checks used during development:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run the local performance suite, including the named declarations benchmark:

```bash
cargo bench --workspace --features wyrd-for-games/declarations
```

Divan runs the runtime and Bevy benchmarks locally.

CI enforces the numeric/codec matrix, Bevy builds, runtime `no_std` checks, warnings as errors,
and line-coverage gates.

## Reference and next steps

- [`wyrd` authoring, runtime, and tiered examples](crates/wyrd-for-games/README.md)
- [`wyrd_bevy` integration boundary](crates/wyrd-for-games-bevy/README.md)
- [Vision, scope, and game-scale composition](docs/concepts/vision-and-scope.md)
- [Tiered executable examples](https://docs.rs/wyrd-for-games/latest/wyrd/examples/)
- [Performance model and measurement guidance](docs/concepts/performance-model.md)
- [`wyrd` API reference](https://docs.rs/wyrd-for-games)
- [`wyrd_bevy` API reference](https://docs.rs/wyrd-for-games-bevy)
- [Changelog](CHANGELOG.md)

## License

MIT
