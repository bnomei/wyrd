//! Entry points for [`pattern!`](crate::pattern), [`weave!`](crate::weave) and [`view!`](crate::view).
//!
//! Named modules require `declarations`. The expression forms build a
//! pattern or weave directly, without the procedural macro dependency.

/// Declare a typed, read-only projection of an existing [`CompiledWeave`](crate::CompiledWeave).
///
/// Enable `declarations`. Call the generated module's `bind(&plan)` once,
/// then `reader.read(&runtime)` or `reader.read(checked_state)` for any
/// instance or checked checkpoint of that plan. Reading does not advance the
/// graph, restore state or consume outputs.
///
/// Write `tick;` or `selector(name) -> field;`. An identifier doubles as the
/// default field name. Exact string names and `_` need an explicit field name.
/// Each `_` adds a borrowed string to `Names`, passed as a second argument to
/// `bind`. The reader does not retain those strings.
///
/// `held`, `signal` and `sink` require `: Bool`, `: Count` or `: Level` for
/// `bool`, `i32` or raw [`Signal`](crate::Signal). A new sample updates held
/// inputs immediately. Outputs keep their previous levels until the next settle.
///
/// | Selector | What it reads |
/// | --- | --- |
/// | `tick` | Last host tick (`u64`), not the number of settles |
/// | `held(x)` | Current `SignalIn` value |
/// | `signal(x)` / `sink(x)` | `SignalOut` by unique host path / by authored knot name |
/// | `latched(x)` / `completed(x)` | Stored flag / whether `OnStart` fired (`bool`) |
/// | `count(x)` | Exact counter memory (`i32`), even if the output rounds on f32 |
/// | `remaining(x)` | Timer ticks left (`u16`), possibly zero on the last active frame |
/// | `previous(x)` / `last_sample(x)` | Edge detector's last input / random knot's cached draw (`Signal`) |
/// | `queue(x)` | Delay samples in playback order, next output first |
///
/// Group selectors require aliases and include all matching knots in the plan.
/// `any(held(*))` and `any(previous(*))` test for nonzero values, returning
/// `false` for empty groups. `min(count(*))` returns `None` without counters.
/// `previous(*)` and `queue(*)` iterate by knot name. Queues and both named
/// traces borrow the reader and source; other fields are copied.
///
/// Binding rejects missing or ambiguous names, wrong knot kinds and domain
/// mismatches. Rebind after recompiling, even with an identical fingerprint.
/// Reads allocate nothing. Validate a checkpoint once with
/// [`checked_state`](crate::CompiledWeave::checked_state) before reading it.
///
/// ```
/// # #[cfg(feature = "declarations")] {
/// wyrd::view! {
///     mod sample {
///         tick;
///         held(enabled): Bool;
///         signal("output.active") -> active: Bool;
///         remaining(_) -> left;
///     }
/// }
/// # let graph = wyrd::Weave::compose("pulse", |c| {
/// #     let input = c.bool_input("enabled")?;
/// #     let output = c.pulse_hold("cooldown", 3, &input)?;
/// #     c.signal_out("lamp", "output.active", &output)?;
/// #     Ok(())
/// # }).unwrap();
/// # let mut runtime = wyrd::Runtime::bind(graph, Default::default()).unwrap();
/// # let enabled = runtime.required_sense("enabled").unwrap();
/// # runtime.begin_frame(wyrd::HostTime { tick: 8 });
/// # runtime.port_writer().set_sense(enabled, wyrd::ONE).unwrap();
/// # runtime.loom();
/// # let save = runtime.snapshot();
/// let plan = runtime.compiled();
/// let reader = sample::bind(&plan, sample::Names { left: "cooldown" }).unwrap();
/// let saved = reader.read(plan.checked_state(&save).unwrap()).unwrap();
/// assert_eq!(saved, reader.read(&runtime).unwrap());
/// assert_eq!((saved.tick, saved.enabled, saved.active, saved.left), (8, true, true, 2));
/// # }
/// ```
#[macro_export]
macro_rules! view {
    { $vis:vis mod $name:ident { $($body:tt)* } } => {
        $crate::__declare! { $crate view $vis mod $name { $($body)* } }
    };
}

// A dependency's features aren't visible to `cfg` in its caller. Choose the
// derive here so declarations containing raw signals implement Eq only on Q16.
#[cfg(all(feature = "declarations", feature = "signal-i32"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __derive_signal_eq {
    ($item:item) => {
        #[derive(Eq)]
        $item
    };
}

#[cfg(all(feature = "declarations", not(feature = "signal-i32")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __derive_signal_eq {
    ($item:item) => {
        $item
    };
}

/// Declares a reusable graph fragment.
///
/// # Named pattern
///
/// With `declarations`, `pattern! { mod route { ... } }` generates a module
/// with typed `Inputs`, `Outputs` and `compose`. Declare `id`, `senses`, optional
/// `patterns`, `knots` and `exports`. A named weave supplies wires for the senses
/// and uses the exported wires directly, without an extra runtime or host ports.
/// Each instance name prefixes its knots. If `route` exports `ready`, later
/// expressions can read `inland.ready` from `inland = route { ... };`.
///
/// # Expression form
///
/// The expression form builds a [`Pattern`](crate::Pattern) without any extra
/// feature. Its order is `id`, optional `numeric`, `knots`, `exports`, then
/// `threads`. Exports name input and output ports that the enclosing
/// [`weave!`](crate::weave) can connect through `in(name)` and `out(name)`.
/// Knot aliases control the authored ids used by exports and threads.
///
/// The macro evaluates expressions once in source order and returns a
/// `Result<Pattern, BuildError>`. Required inputs may remain unwired only
/// if the pattern exports them to the parent.
///
/// ```
/// use wyrd::{pattern, KnotKind, Pattern};
///
/// fn pulse() -> Result<Pattern, wyrd::BuildError> {
///     pattern! {
///         id: "pulse";
///         knots {
///             edge as "edge.detect" = KnotKind::rising_from_zero();
///             timer = KnotKind::timer(wyrd::TimerMode::PulseHold, 2);
///         }
///         exports {
///             input start = edge.in;
///             output active = timer.active;
///         }
///         threads {
///             edge.out -> timer.start;
///         }
///     }
/// }
/// ```
#[cfg_attr(
    feature = "declarations",
    doc = "See [E01](crate::examples::tier_e::e01_rescue_dispatch) for a named pattern with two instances."
)]
#[macro_export]
macro_rules! pattern {
    { $vis:vis mod $name:ident { $($body:tt)* } } => {
        $crate::__declare! { $crate pattern $vis mod $name { $($body)* } }
    };

    {
        id: $id:expr;
        numeric: $numeric:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        exports {
            $( input $input_name:ident = $input_knot:ident . $input_port:ident; )*
            $( output $output_name:ident = $output_knot:ident . $output_port:ident; )*
        }
        threads {
            $( $from:ident . $from_port:ident -> $to:ident . $to_port:ident; )*
        }
    } => {
        $crate::__pattern_expand! {
            id: $id;
            numeric: $numeric;
            knots { $( $knot $(as $alias)? = $kind; )* }
            exports {
                $( input $input_name = $input_knot . $input_port; )*
                $( output $output_name = $output_knot . $output_port; )*
            }
            threads { $( $from . $from_port -> $to . $to_port; )* }
        }
    };

    {
        id: $id:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        exports {
            $( input $input_name:ident = $input_knot:ident . $input_port:ident; )*
            $( output $output_name:ident = $output_knot:ident . $output_port:ident; )*
        }
        threads {
            $( $from:ident . $from_port:ident -> $to:ident . $to_port:ident; )*
        }
    } => {
        $crate::__pattern_expand! {
            id: $id;
            numeric: $crate::NumericPath::compiled();
            knots { $( $knot $(as $alias)? = $kind; )* }
            exports {
                $( input $input_name = $input_knot . $input_port; )*
                $( output $output_name = $output_knot . $output_port; )*
            }
            threads { $( $from . $from_port -> $to . $to_port; )* }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __pattern_expand {
    {
        id: $id:expr;
        numeric: $numeric:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        exports {
            $( input $input_name:ident = $input_knot:ident . $input_port:ident; )*
            $( output $output_name:ident = $output_knot:ident . $output_port:ident; )*
        }
        threads {
            $( $from:ident . $from_port:ident -> $to:ident . $to_port:ident; )*
        }
    } => {{
        (|| -> ::core::result::Result<$crate::Pattern, $crate::BuildError> {
            // Duplicate bindings become duplicate struct fields, which makes
            // this authoring mistake a compile error instead of shadowing.
            #[allow(dead_code, non_camel_case_types)]
            struct __PatternBindingNames {
                $( $knot: (), )*
            }

            $( let $knot = $crate::__weave_author_id!($knot $(as $alias)?); )*
            let __id: $crate::__private::String = ($id).into();
            let mut __inner_id = __id.clone();
            __inner_id.push_str(".inner");
            let __numeric = $numeric;
            Ok(<$crate::Pattern as ::core::convert::TryFrom<$crate::PatternDef>>::try_from(
                $crate::PatternDef {
                    id: __id.clone(),
                    inner: $crate::WeaveDef {
                        id: __inner_id,
                        numeric: __numeric,
                        knots: $crate::__private::Vec::from([
                            $( $crate::KnotDef {
                                id: $knot.into(),
                                kind: $kind,
                            }, )*
                        ]),
                        threads: $crate::__private::Vec::from([
                            $( $crate::ThreadDef {
                                from: $crate::PortRefDef::new($from, ::core::stringify!($from_port)),
                                to: $crate::PortRefDef::new($to, ::core::stringify!($to_port)),
                            }, )*
                        ]),
                    },
                    inputs: $crate::__private::Vec::from([
                        $( $crate::PatternExportDef::new(
                            ::core::stringify!($input_name),
                            $input_knot,
                            ::core::stringify!($input_port),
                        ), )*
                    ]),
                    outputs: $crate::__private::Vec::from([
                        $( $crate::PatternExportDef::new(
                            ::core::stringify!($output_name),
                            $output_knot,
                            ::core::stringify!($output_port),
                        ), )*
                    ]),
                },
            )?)
        })()
    }};
}

/// Declares a [`Weave`](crate::Weave) with the typed graph API.
///
/// # Named weave
///
/// With `declarations`, `weave! { pub mod director { ... } }` generates
/// `director::bind()` and typed `Senses` and `Signals`. Declare `id`, optional
/// `mode: persistent;`, `senses`, optional `patterns`, `knots` and `threads`.
/// Declare wires before referencing them. Both arms of `if` and every row
/// of [`last`](crate::Composer::last) are graph inputs, not Rust control flow.
/// Read `.matched` to distinguish a match from an equal-valued fallback.
///
/// Use `director::weave()` to inspect the graph before binding. Reuse the
/// result of `director::bind()` or `director::bind_with(opts)` across calls to
/// `eval(time, &senses)`, even for several candidates on the same tick.
/// Persistent graphs expose `sample`, `loom` and `signals` instead. Connect
/// explicit `KnotKind` ports in `threads` and apply commands from the outbox
/// before the next sample clears it.
///
/// After `threads`, a persistent weave may declare `view { ... }` to read
/// state with `bound.view()` and inspect a checkpoint with `bound.view_at(&save)`.
/// Use the selectors of [`view!`](crate::view) with identifiers only: `held`
/// names a sense and `signal` a declared output, both with inferred domains.
/// Other named selectors refer to explicit catalog knots; `sink` still needs
/// a domain. Binding checks knot kinds without changing the graph.
///
/// # Expression form
///
/// This form needs no additional feature. Declare `id`, optional `numeric`,
/// `knots`, optional `patterns`, then `threads`. Knot ports use identifier
/// syntax (`source.out`), while pattern exports use `out(expr)` and `in(expr)`.
///
/// The macro evaluates expressions once in source order until the first
/// error. It returns a `Result<Weave, BuildError>` after validating the
/// expanded graph, or an earlier construction error.
///
/// ```
/// use wyrd::{weave, BuildError, KnotKind, SignalDomain, Weave};
///
/// fn graph() -> Result<Weave, BuildError> {
///     weave! {
///         id: "inverter";
///         knots {
///             source = KnotKind::signal_in(SignalDomain::Bool);
///             invert = KnotKind::not();
///             sink as "debug.inverted" = KnotKind::signal_out("debug.inverted", SignalDomain::Bool);
///         }
///         threads {
///             source.out -> invert.in;
///             invert.out -> sink.in;
///         }
///     }
/// }
/// ```
#[cfg_attr(
    feature = "declarations",
    doc = "See [Tier E](crate::examples::tier_e) for named declarations and runnable examples."
)]
#[macro_export]
macro_rules! weave {
    { $vis:vis mod $name:ident { $($body:tt)* } } => {
        $crate::__declare! { $crate weave $vis mod $name { $($body)* } }
    };

    {
        id: $id:expr;
        numeric: $numeric:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        patterns {
            $( $pattern_binding:ident = ($instance_id:expr, $pattern:expr); )*
        }
        threads { $($threads:tt)* }
    } => {
        $crate::__weave_expand! {
            id: $id;
            numeric: [$numeric];
            knots { $( $knot $(as $alias)? = $kind; )* }
            patterns { $( $pattern_binding = ($instance_id, $pattern); )* }
            threads { $($threads)* }
        }
    };

    {
        id: $id:expr;
        numeric: $numeric:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        threads { $($threads:tt)* }
    } => {
        $crate::__weave_expand! {
            id: $id;
            numeric: [$numeric];
            knots { $( $knot $(as $alias)? = $kind; )* }
            patterns { }
            threads { $($threads)* }
        }
    };

    {
        id: $id:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        patterns {
            $( $pattern_binding:ident = ($instance_id:expr, $pattern:expr); )*
        }
        threads { $($threads:tt)* }
    } => {
        $crate::__weave_expand! {
            id: $id;
            numeric: [];
            knots { $( $knot $(as $alias)? = $kind; )* }
            patterns { $( $pattern_binding = ($instance_id, $pattern); )* }
            threads { $($threads)* }
        }
    };

    {
        id: $id:expr;
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        threads { $($threads:tt)* }
    } => {
        $crate::__weave_expand! {
            id: $id;
            numeric: [];
            knots { $( $knot $(as $alias)? = $kind; )* }
            patterns { }
            threads { $($threads)* }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __weave_expand {
    {
        id: $id:expr;
        numeric: [$($numeric:expr)?];
        knots {
            $( $knot:ident $(as $alias:literal)? = $kind:expr; )*
        }
        patterns {
            $( $pattern_binding:ident = ($instance_id:expr, $pattern:expr); )*
        }
        threads { $($threads:tt)* }
    } => {{
        (|| -> ::core::result::Result<$crate::Weave, $crate::BuildError> {
            // Duplicate bindings become duplicate struct fields, which makes
            // this authoring mistake a compile error instead of shadowing.
            #[allow(dead_code, non_camel_case_types)]
            struct __WeaveBindingNames {
                $( $knot: (), )*
                $( $pattern_binding: (), )*
            }

            let mut __builder = $crate::WeaveBuilder::new($id)?;
            $( __builder.set_numeric($numeric)?; )?
            $(
                let $knot = $crate::__weave_try!(__builder.knot(
                    $crate::__weave_author_id!($knot $(as $alias)?),
                    $kind,
                ));
            )*
            $(
                let $pattern_binding = $crate::__weave_try!(__builder.include($instance_id, $pattern));
            )*
            $crate::__weave_threads!(__builder; $($threads)*);
            Ok(__builder.build()?)
        })()
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __weave_author_id {
    ($binding:ident as $alias:literal) => {
        $alias
    };
    ($binding:ident) => {
        ::core::stringify!($binding)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __weave_threads {
    ($builder:ident;
        $( $from:ident . $from_port:ident -> $to:ident . $to_port:ident; )*
    ) => {
        $crate::__weave_try!($builder.__threads(&[
            $( (
                &$from,
                ::core::stringify!($from_port),
                &$to,
                ::core::stringify!($to_port),
            ), )*
        ]));
    };

    ($builder:ident;
        $(
            $from:ident . $from_port:tt $(($from_export:expr))? ->
            $to:ident . $to_port:tt $(($to_export:expr))?;
        )*
    ) => {
        $(
            $crate::__weave_thread!($builder;
                $from [$($from_export)?] $from_port -> $to [$($to_export)?] $to_port);
        )*
    };
}

/// Empty brackets mark knot ports. An export expression in brackets requires
/// a literal `out` on the source or `in` on the destination.
#[doc(hidden)]
#[macro_export]
macro_rules! __weave_thread {
    ($builder:ident; $from:ident [$from_export:expr] out -> $to:ident [$to_export:expr] in) => {
        let __from = $crate::__weave_try!($from.output($from_export));
        let __to = $crate::__weave_try!($to.input($to_export));
        $crate::__weave_try!($builder.connect(__from, __to));
    };

    ($builder:ident; $from:ident [$from_export:expr] out -> $to:ident [] $to_port:ident) => {
        let __from = $crate::__weave_try!($from.output($from_export));
        let __to = $crate::__weave_try!($builder.input(&$to, ::core::stringify!($to_port)));
        $crate::__weave_try!($builder.connect(__from, __to));
    };

    ($builder:ident; $from:ident [] $from_port:ident -> $to:ident [$to_export:expr] in) => {
        let __from = $crate::__weave_try!($builder.output(&$from, ::core::stringify!($from_port)));
        let __to = $crate::__weave_try!($to.input($to_export));
        $crate::__weave_try!($builder.connect(__from, __to));
    };

    ($builder:ident; $from:ident [] $from_port:ident -> $to:ident [] $to_port:ident) => {
        $crate::__weave_threads!($builder; $from . $from_port -> $to . $to_port;);
    };
}

/// Propagate `BuildError` from the expansion's closure without converting it.
#[doc(hidden)]
#[macro_export]
macro_rules! __weave_try {
    ($result:expr) => {
        match $result {
            ::core::result::Result::Ok(__value) => __value,
            ::core::result::Result::Err(__error) => return ::core::result::Result::Err(__error),
        }
    };
}
