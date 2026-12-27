//! Check declaration syntax and diagnostics before Rust type-checks the expansion.

use super::{declaration, Parser};

#[test]
fn views_accept_fixed_dynamic_and_grouped_selectors() {
    let groups = "any(held(*)) -> active; any(previous(*)) -> changed; min(count(*)) -> least;
                  previous(*) -> edges; queue(*) -> queues;";
    for source in [
        "engine view mod clock { tick; }".to_owned(),
        format!(
            "engine view pub mod sample {{
                held(a): Bool; count(b); tick; remaining(c) -> left; latched(\"d.e\") -> flag;
                signal(\"x.y\") -> out: Count; sink(_) -> level: Level; completed(_) -> done;
                previous(f); last_sample(g); queue(h); {groups}
            }}"
        ),
        format!(
            "engine weave mod sample {{ id: \"test\"; mode: persistent;
                senses {{ r#input: Level; }} knots {{ x = KnotKind::counter(); }}
                threads {{ input -> output: Level; }}
                view {{ held(input); signal(r#output); count(r#x); sink(x) -> port: Bool; {groups} }}
            }}"
        ),
    ] {
        let items = declaration.parse_str(&source).unwrap();
        syn::parse2::<syn::ItemMod>(items).unwrap();
    }
}

#[test]
fn rejects_ambiguous_fields_and_unsupported_view_selectors() {
    for (body, message) in [
        ("", "at least one"),
        ("tick; tick;", "duplicate view field"),
        ("latched(x); count(y) -> r#x;", "duplicate view field"),
        ("tick();", "takes no arguments"),
        ("tick: Count;", "domain"),
        ("unknown(x);", "unknown view selector"),
        ("unknown(_);", "unknown view selector"),
        ("count(x, y);", "unexpected"),
        ("count(\"x\");", "alias"),
        ("queue(_);", "alias"),
        ("held(x);", "domain"),
        ("signal(x);", "domain"),
        ("sink(x);", "domain"),
        ("held(x): Float;", "Bool, Count or Level"),
        ("count(x): Count;", "domain"),
        ("any(held(*)) -> any: Bool;", "domain"),
        ("held(*) -> values: Bool;", "unsupported"),
        ("count(*) -> counts;", "unsupported"),
        ("any(count(*)) -> any;", "unsupported"),
        ("min(previous(*)) -> least;", "unsupported"),
        ("any(held(x)) -> any;", "expected `*`"),
        ("any(held(*, x)) -> any;", "unexpected"),
        ("queue(*, x) -> queues;", "unexpected"),
        ("previous(*);", "alias"),
        ("min(count(*));", "alias"),
    ] {
        let source = format!("engine view mod sample {{ {body} }}");
        let error = declaration.parse_str(&source).unwrap_err();
        assert!(error.to_string().contains(message), "{source}: {error}");
    }
}

#[test]
fn inline_views_require_a_persistent_weave_and_declared_names() {
    for head in ["weave", "pattern"] {
        let section = if head == "weave" {
            "threads"
        } else {
            "exports"
        };
        let source = format!(
            "engine {head} mod sample {{ id: \"test\"; senses {{}} knots {{}} {section} {{}} view {{ tick; }} }}"
        );
        let error = declaration.parse_str(&source).unwrap_err();
        assert!(
            error.to_string().contains("persistent"),
            "{source}: {error}"
        );
    }
    for (body, message) in [
        ("held(\"a\") -> x;", "identifier"),
        ("count(_) -> x;", "identifier"),
        ("held(a): Bool;", "domain"),
        ("signal(out): Bool;", "domain"),
        ("held(out);", "unknown sense"),
        ("signal(a);", "unknown output"),
        ("unknown(a);", "unknown view selector"),
        ("sink(b);", "domain"),
        ("remaining(a);", "explicit catalog knot"),
        ("count(missing);", "unknown graph binding"),
    ] {
        let source = format!(
            "engine weave mod sample {{ id: \"test\"; mode: persistent;
                senses {{ a: Bool; }} knots {{ b = KnotKind::counter(); }}
                threads {{ a -> out: Bool; }} view {{ {body} }}
            }}"
        );
        let error = declaration.parse_str(&source).unwrap_err();
        assert!(error.to_string().contains(message), "{source}: {error}");
    }
}

#[test]
fn rejects_ambiguous_bindings_and_effects_in_stateless_graphs() {
    for (body, message) in [
        ("input {}", "expected `senses`"),
        ("senses { a: Float; }", "Bool, Count or Level"),
        ("senses { a, a: Count; }", "duplicate graph binding"),
        ("senses {} knots { a = missing; }", "unknown graph binding"),
        ("senses {} knots { a = KnotKind::OnStart; }", "persistent"),
        ("senses { a: Bool; } knots {} threads { a -> a.in; }", "explicit catalog knot"),
        ("senses { a: Bool; } knots {} threads { a -> go: Bool; a -> go: Bool; }", "duplicate output"),
        ("mode: persistent; senses {} knots { a = KnotKind::OnStart; b = !a.out; }", "connect catalog ports"),
        ("mode: persistent; senses {} knots { a = KnotKind::OnStart; } threads { a -> go: Bool; }", "catalog output port"),
    ] {
        let source = format!("wyrd weave mod demo {{ id: \"test\"; {body} }}");
        let error = declaration.parse_str(&source).unwrap_err();
        assert!(error.to_string().contains(message), "{source}: {error}");
    }
}

#[test]
fn rejects_non_graph_expressions_and_malformed_choices() {
    for (expr, message) in [
        ("a.0", "named port"),
        ("a.enabled", "unknown output port"),
        ("a.b.c", "graph binding"),
        ("world::lookup()", "graph binding"),
        ("read(a)", "`all` or `any`"),
        ("*a", "`!` or `-`"),
        ("a << 1", "unsupported graph operator"),
        ("a[0]", "unsupported graph expression"),
        ("\"high\"", "boolean or numeric literal"),
        ("if a { 1 }", "`else` value"),
        ("if a { inspect(); 1 } else { 0 }", "one graph expression"),
        ("last { x: a => 1; x: a => 2; } else 0", "duplicate branch"),
        (
            "last { a => 1; } else 0; b = result",
            "select a named output",
        ),
        ("last from T { Unbound => a; } else 0", "qualified fact"),
    ] {
        let source = format!("wyrd weave mod demo {{ id: \"test\"; senses {{ a: Bool; }} knots {{ result = {expr}; }} threads {{}} }}");
        let error = declaration.parse_str(&source).unwrap_err();
        assert!(error.to_string().contains(message), "{expr}: {error}");
    }
}
