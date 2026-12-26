//! Entry points for [`pattern!`](crate::pattern) and [`weave!`](crate::weave).
//!
//! A leading `mod` selects the optional declarations compiler. Expression
//! forms expand here by repetition, so a longer thread list does not consume
//! the caller's macro recursion budget.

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
/// Rust evaluates each expression once in source order. The result is a
/// `Result<Pattern, BuildError>` after [`Pattern::try_from`](crate::Pattern)
/// checks the graph and its exports.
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

/// Implementation detail for [`pattern!`](crate::pattern).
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
/// Write knots in dependency order. Expressions build wires, so both arms of
/// `if` settle and every row of [`last`](crate::Composer::last) participates.
/// Read `.matched` separately from `.out` to distinguish a zero-valued match
/// from a zero fallback.
///
/// Use `director::weave()` to inspect the graph before binding. Reuse the
/// result of `director::bind()` or `director::bind_with(opts)` across calls to
/// `eval(time, &senses)`, even for several candidates on the same tick.
/// Persistent graphs expose `sample`, `loom` and `signals` instead. Connect
/// explicit `KnotKind` ports in `threads` and apply commands from the outbox
/// before the next sample clears it.
///
/// # Expression form
///
/// This form needs no additional feature. Declare `id`, optional `numeric`,
/// `knots`, optional `patterns`, then `threads`. Knot ports use identifier
/// syntax (`source.out`), while pattern exports use `out(expr)` and `in(expr)`.
///
/// Rust evaluates each expression once in source order. The result is a
/// `Result<Weave, BuildError>` after [`WeaveBuilder`](crate::WeaveBuilder)
/// checks the endpoints and graph structure.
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

/// Implementation detail for [`weave!`](crate::weave).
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

/// Implementation detail for [`weave!`](crate::weave).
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

/// Implementation detail for [`weave!`](crate::weave).
#[doc(hidden)]
#[macro_export]
macro_rules! __weave_threads {
    // Plain threads become data for one call, so each adds no control flow to compile.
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

/// Implementation detail for [`weave!`](crate::weave).
///
/// Brackets hold a pattern endpoint's export and are empty for a knot port. The port word
/// comes last and arrives as a raw token, so rustc reports a misspelled `in` or `out` at
/// that word instead of at the whole room.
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

/// Implementation detail for [`weave!`](crate::weave): `?` without the error conversion,
/// which costs more compile time per knot and thread than the match.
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
