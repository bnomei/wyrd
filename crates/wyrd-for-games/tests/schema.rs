//! Feature-gated JSON Schema contracts for recipe tooling.

#![cfg(feature = "schema")]

use wyrd::{schema_for, PatternDef, RecipeManifest, WeaveDef};

#[test]
fn recipe_manifest_schema_describes_stable_endpoint_contracts() {
    let schema = schema_for!(RecipeManifest);
    let doc = schema.as_value();
    assert_eq!(
        doc["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    let properties = &doc["properties"];
    assert!(properties.get("weave_id").is_some());
    assert!(properties.get("numeric").is_some());
    for (field, definition) in [
        ("signal_inputs", "SignalInManifest"),
        ("signal_outputs", "SignalOutManifest"),
        ("emit_commands", "EmitCommandManifest"),
    ] {
        assert_eq!(
            properties[field]["items"]["$ref"],
            format!("#/$defs/{definition}")
        );
        assert!(doc["$defs"][definition].is_object());
    }
}

#[test]
fn authoring_definition_schemas_expose_graph_and_pattern_shape() {
    let weave = schema_for!(WeaveDef);
    let weave = weave.as_value();
    for field in ["id", "knots", "threads"] {
        assert!(weave["properties"].get(field).is_some());
    }
    assert!(weave["$defs"]["KnotDef"].is_object());
    assert!(weave["$defs"]["ThreadDef"].is_object());

    let pattern = schema_for!(PatternDef);
    let pattern = pattern.as_value();
    for field in ["inner", "inputs", "outputs"] {
        assert!(pattern["properties"].get(field).is_some());
    }
    assert!(pattern["$defs"]["PatternExportDef"].is_object());
}
