//! Diagnostics that should point at the authoring mistake, before Rust ever
//! type-checks the generated graph construction code.

use super::{declaration, Parser};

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
