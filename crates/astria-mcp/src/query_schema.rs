use serde_json::{json, Value};

pub(super) fn output_schema() -> Value {
    let mut schema = json!({"type": "object", "required": ["route","nodeCount","edgeCount","nextCursor","graphGeneration","freshness","renderedTokens"],
    "properties": {
         "nodeCount": {"type": "integer"}, "edgeCount": {"type": "integer"},
        "nextCursor": {"type": ["integer", "null"]}, "graphGeneration": {"type": ["string", "null"]},
        "graphBuiltAt": {"type": ["string", "null"]},
        "nodes": {"type": "array", "items": {"type": "object", "required": ["id", "label", "fileType", "sourceFile", "sourceLine"], "properties": {
            "id": {"type": "string"}, "label": {"type": "string"}, "fileType": {"type": "string"},
            "sourceFile": {"type": "string"}, "sourceLine": {"type": ["integer", "null"]},
            "matchLine": {"type": ["integer", "null"]}, "retrievalReason": {"type": "string"},
            "community": {"type": ["integer", "null"]}, "signature": {"type": ["string", "null"]}, "summary": {"type": ["string", "null"]}
        }}},
        "edges": {"type": "array", "items": {"type": "object", "required": ["source", "target", "relation", "confidence", "sourceFile", "sourceLine"], "properties": {
            "source": {"type": "string"}, "target": {"type": "string"}, "relation": {"type": "string"},
            "confidence": {"type": "string"}, "confidenceScore": {"type": ["number", "null"]},
            "sourceFile": {"type": "string"}, "sourceLine": {"type": ["integer", "null"]}
        }}},
        "freshness": {"type": ["object", "null"], "properties": {
            "status": {"type": "string"}, "added": {"type": "integer"}, "modified": {"type": "integer"},
            "deleted": {"type": "integer"}, "filesChecked": {"type": "integer"},
            "sourceChangesKnown": {"type": "boolean"}, "versionWarning": {"type": ["string", "null"]},
            "extractionHashVersion": {"type": ["string", "null"]}, "currentExtractionHashVersion": {"type": "string"},
            "extractionOutdated": {"type": "boolean"}, "artifactsChecked": {"type": "boolean"},
            "artifactsConsistent": {"type": ["boolean", "null"]}, "graphGeneration": {"type": ["string", "null"]},
            "graphBuiltAt": {"type": ["string", "null"]}, "staleExternalIndexes": {"type": "array", "items": {"type": "string"}},
            "manifestMilliseconds": {"type": "integer"},
            "discoveryMilliseconds": {"type": "integer"},
            "readHashMilliseconds": {"type": "integer"},
            "artifactMilliseconds": {"type": "integer"},
            "checkMilliseconds": {"type": "integer"}, "checkPhase": {"enum": ["first", "repeat", "afterEdit"]},
            "error": {"type": ["string", "null"]}
        }},
        "renderedTokens": {"type": "integer"}, "elapsedMilliseconds": {"type": "integer"}, "snapshotEstimatedBytes": {"type": "integer"},
        "ambiguousSeeds": {"type": "array", "items": {"type": "object", "required": ["seed", "candidates"], "properties": {
            "seed": {"type": "string"}, "candidates": {"type": "array", "items": {"type": "object", "required": ["id", "label", "sourceFile", "sourceLine", "repo"], "properties": {
                "id": {"type": "string"}, "label": {"type": "string"}, "sourceFile": {"type": "string"},
                "sourceLine": {"type": ["integer", "null"]}, "repo": {"type": ["string", "null"]}
            }}}
        }}},
        "unresolvedSeeds": {"type": "array", "items": {"type": "string"}}
    }});
    let props = &mut schema["properties"];
    props["unresolvedCount"] = json!({"type":"integer"});
    props["ambiguousCount"] = json!({"type":"integer"});
    props["route"] = json!({"type":"string"});
    props["snippetRefs"] = json!({"type":"array","items":{"type":"string"}});
    props["suppressedLines"] = json!({"type":"integer"});
    props["rankingMilliseconds"] = json!({"type":"integer"});
    props["renderMilliseconds"] = json!({"type":"integer"});
    schema
}
