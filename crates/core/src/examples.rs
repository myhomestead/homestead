//! Generated from `examples/`; `tests/api.rs` checks it stays in step.

/// The example apps in `examples/`, built in so agents can start from them.
pub const EXAMPLES: &[(&str, &str, &str)] = &[
    (
        "documents",
        "App.tsx",
        include_str!("../../../examples/documents/App.tsx"),
    ),
    (
        "documents",
        "handlers/classify.js",
        include_str!("../../../examples/documents/handlers/classify.js"),
    ),
    (
        "documents",
        "handlers/inbox.js",
        include_str!("../../../examples/documents/handlers/inbox.js"),
    ),
    (
        "documents",
        "handlers/intake.js",
        include_str!("../../../examples/documents/handlers/intake.js"),
    ),
    (
        "documents",
        "handlers/radar.js",
        include_str!("../../../examples/documents/handlers/radar.js"),
    ),
    (
        "documents",
        "handlers/suggest-links.js",
        include_str!("../../../examples/documents/handlers/suggest-links.js"),
    ),
    (
        "documents",
        "index.html",
        include_str!("../../../examples/documents/index.html"),
    ),
    (
        "documents",
        "main.tsx",
        include_str!("../../../examples/documents/main.tsx"),
    ),
    (
        "documents",
        "manifest.json",
        include_str!("../../../examples/documents/manifest.json"),
    ),
    (
        "documents",
        "packet.html",
        include_str!("../../../examples/documents/packet.html"),
    ),
    (
        "grocery-list",
        "App.tsx",
        include_str!("../../../examples/grocery-list/App.tsx"),
    ),
    (
        "grocery-list",
        "confetti.css",
        include_str!("../../../examples/grocery-list/confetti.css"),
    ),
    (
        "grocery-list",
        "constants.ts",
        include_str!("../../../examples/grocery-list/constants.ts"),
    ),
    (
        "grocery-list",
        "handlers/categorize.js",
        include_str!("../../../examples/grocery-list/handlers/categorize.js"),
    ),
    (
        "grocery-list",
        "handlers/inbox.js",
        include_str!("../../../examples/grocery-list/handlers/inbox.js"),
    ),
    (
        "grocery-list",
        "index.html",
        include_str!("../../../examples/grocery-list/index.html"),
    ),
    (
        "grocery-list",
        "main.tsx",
        include_str!("../../../examples/grocery-list/main.tsx"),
    ),
    (
        "grocery-list",
        "manifest.json",
        include_str!("../../../examples/grocery-list/manifest.json"),
    ),
    (
        "people",
        "App.tsx",
        include_str!("../../../examples/people/App.tsx"),
    ),
    (
        "people",
        "csv.ts",
        include_str!("../../../examples/people/csv.ts"),
    ),
    (
        "people",
        "index.html",
        include_str!("../../../examples/people/index.html"),
    ),
    (
        "people",
        "main.tsx",
        include_str!("../../../examples/people/main.tsx"),
    ),
    (
        "people",
        "manifest.json",
        include_str!("../../../examples/people/manifest.json"),
    ),
    (
        "people",
        "types.ts",
        include_str!("../../../examples/people/types.ts"),
    ),
    (
        "receipt-tagger",
        "App.tsx",
        include_str!("../../../examples/receipt-tagger/App.tsx"),
    ),
    (
        "receipt-tagger",
        "handlers/retag.js",
        include_str!("../../../examples/receipt-tagger/handlers/retag.js"),
    ),
    (
        "receipt-tagger",
        "handlers/tag.js",
        include_str!("../../../examples/receipt-tagger/handlers/tag.js"),
    ),
    (
        "receipt-tagger",
        "index.html",
        include_str!("../../../examples/receipt-tagger/index.html"),
    ),
    (
        "receipt-tagger",
        "main.tsx",
        include_str!("../../../examples/receipt-tagger/main.tsx"),
    ),
    (
        "receipt-tagger",
        "manifest.json",
        include_str!("../../../examples/receipt-tagger/manifest.json"),
    ),
    (
        "receipts",
        "App.tsx",
        include_str!("../../../examples/receipts/App.tsx"),
    ),
    (
        "receipts",
        "handlers/from-document.js",
        include_str!("../../../examples/receipts/handlers/from-document.js"),
    ),
    (
        "receipts",
        "handlers/sync-documents.js",
        include_str!("../../../examples/receipts/handlers/sync-documents.js"),
    ),
    (
        "receipts",
        "index.html",
        include_str!("../../../examples/receipts/index.html"),
    ),
    (
        "receipts",
        "main.tsx",
        include_str!("../../../examples/receipts/main.tsx"),
    ),
    (
        "receipts",
        "manifest.json",
        include_str!("../../../examples/receipts/manifest.json"),
    ),
    (
        "receipts",
        "types.ts",
        include_str!("../../../examples/receipts/types.ts"),
    ),
    (
        "recipes",
        "App.tsx",
        include_str!("../../../examples/recipes/App.tsx"),
    ),
    (
        "recipes",
        "handlers/add-to-groceries.js",
        include_str!("../../../examples/recipes/handlers/add-to-groceries.js"),
    ),
    (
        "recipes",
        "handlers/extract.js",
        include_str!("../../../examples/recipes/handlers/extract.js"),
    ),
    (
        "recipes",
        "handlers/inbox.js",
        include_str!("../../../examples/recipes/handlers/inbox.js"),
    ),
    (
        "recipes",
        "index.html",
        include_str!("../../../examples/recipes/index.html"),
    ),
    (
        "recipes",
        "main.tsx",
        include_str!("../../../examples/recipes/main.tsx"),
    ),
    (
        "recipes",
        "manifest.json",
        include_str!("../../../examples/recipes/manifest.json"),
    ),
    (
        "recipes",
        "parser.ts",
        include_str!("../../../examples/recipes/parser.ts"),
    ),
    (
        "recipes",
        "types.ts",
        include_str!("../../../examples/recipes/types.ts"),
    ),
];

/// Built-in one-way Source plugins embedded from `sources/`.
pub const BUILTIN_SOURCES: &[(&str, &str, &str)] = &[
    (
        "folder-watcher",
        "handlers/ingest.js",
        include_str!("../../../sources/folder-watcher/handlers/ingest.js"),
    ),
    (
        "folder-watcher",
        "manifest.json",
        include_str!("../../../sources/folder-watcher/manifest.json"),
    ),
    (
        "gmail",
        "handlers/sync.js",
        include_str!("../../../sources/gmail/handlers/sync.js"),
    ),
    (
        "gmail",
        "manifest.json",
        include_str!("../../../sources/gmail/manifest.json"),
    ),
    (
        "quick-drop",
        "handlers/receive.js",
        include_str!("../../../sources/quick-drop/handlers/receive.js"),
    ),
    (
        "quick-drop",
        "manifest.json",
        include_str!("../../../sources/quick-drop/manifest.json"),
    ),
];

/// Returns all files for a built-in Source plugin ID (`folder-watcher`, `gmail`, `quick-drop`).
pub fn source_example_files(id: &str) -> Option<crate::app::Files> {
    let mut files = crate::app::Files::new();
    for &(src_id, path, content) in BUILTIN_SOURCES {
        if src_id == id {
            files.insert(path.to_string(), content.as_bytes().to_vec());
        }
    }
    if files.is_empty() {
        None
    } else {
        Some(files)
    }
}

/// Summaries of all built-in Source plugins for catalog UIs and CLI helpers.
pub fn list_source_examples() -> Vec<serde_json::Value> {
    let mut ids = std::collections::BTreeSet::new();
    for &(src_id, _, _) in BUILTIN_SOURCES {
        ids.insert(src_id);
    }
    let mut out = Vec::new();
    for id in ids {
        if let Some(files) = source_example_files(id) {
            if let Ok(m) = crate::ingest::parse_and_validate_source_bundle(&files) {
                out.push(serde_json::json!({
                    "id": m.id,
                    "display_name": m.display_name,
                    "version": m.version,
                    "description": m.description,
                    "emits": m.emits,
                    "capabilities": m.capabilities,
                    "capability_summary": m.capability_summary(),
                    "config": m.config,
                }));
            }
        }
    }
    out
}
