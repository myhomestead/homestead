//! Pure-Rust TSX/TS/JSX module compiler and import rewriter for Homestead web apps.
//!
//! Powered by `oxc` (zero Node.js dependency at runtime). Installed apps and
//! App Studio sandboxes can ship clean `.tsx`/`.ts`/`.jsx` source files that
//! import React, shadcn/ui components (`@homestead/ui`), Lucide icons
//! (`lucide-react`), and the Homestead SDK (`@homestead/sdk`). The hub compiles
//! each module once per bundle digest, caches the output in memory, and serves
//! standard browser ES modules over the app's isolated origin.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, RwLock};

use sha2::{Digest, Sha256};

use oxc::allocator::Allocator;
use oxc::ast::ast::{
    ExportAllDeclaration, Expression, ImportDeclaration, ImportExpression, StringLiteral,
};
use oxc::ast_visit::VisitMut;
use oxc::codegen::Codegen;
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::SourceType;
use oxc::transformer::{JsxOptions, JsxRuntime, TransformOptions, Transformer};

/// Returns true if a bundle file path should be compiled to browser JS.
pub fn needs_compile(path: &str) -> bool {
    matches!(
        path.rsplit('.').next().unwrap_or(""),
        "tsx" | "ts" | "jsx"
    )
}

/// Computes a content-based cache key for live compilation from disk so edits
/// to a `.tsx`/`.ts`/`.jsx` file or sibling imports invalidate immediately.
pub fn live_cache_key(source_bytes: &[u8], available_files: &BTreeSet<String>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_bytes);
    hasher.update([0]);
    for file in available_files {
        hasher.update(file.as_bytes());
        hasher.update(b"\n");
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Global content-addressed compilation cache keyed by `(content_key, path)`.
static GLOBAL_CACHE: std::sync::OnceLock<BundleCache> = std::sync::OnceLock::new();

pub fn compile_cached(
    bundle_digest: &str,
    path: &str,
    source: &str,
    available_files: &BTreeSet<String>,
) -> Result<Arc<str>, String> {
    GLOBAL_CACHE
        .get_or_init(BundleCache::new)
        .get_or_compile(bundle_digest, path, source, available_files)
}

/// Thread-safe in-memory cache of compiled ES modules, keyed by `(bundle_digest, path)`.
#[derive(Default)]
pub struct BundleCache {
    entries: RwLock<HashMap<(String, String), Arc<str>>>,
}

impl BundleCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_compile(
        &self,
        bundle_digest: &str,
        path: &str,
        source: &str,
        available_files: &BTreeSet<String>,
    ) -> Result<Arc<str>, String> {
        let key = (bundle_digest.to_string(), path.to_string());
        if let Ok(guard) = self.entries.read() {
            if let Some(hit) = guard.get(&key) {
                return Ok(Arc::clone(hit));
            }
        }
        let compiled: Arc<str> = compile_module(path, source, available_files)?.into();
        if let Ok(mut guard) = self.entries.write() {
            // Bound memory growth if many sandboxes/revisions are edited over time.
            if guard.len() > 2048 {
                guard.clear();
            }
            guard.insert(key, Arc::clone(&compiled));
        }
        Ok(compiled)
    }
}

/// Compiles a `.tsx`, `.ts`, or `.jsx` source file into a browser-ready ES module.
pub fn compile_module(
    path: &str,
    source: &str,
    available_files: &BTreeSet<String>,
) -> Result<String, String> {
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(path).unwrap_or_else(|_| SourceType::tsx());

    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msgs: Vec<String> = parsed.diagnostics.iter().map(|e| e.to_string()).collect();
        return Err(format!("Failed to parse {path}: {}", msgs.join("; ")));
    }
    let mut program = parsed.program;

    let semantic = SemanticBuilder::new().build(&program);
    if !semantic.diagnostics.is_empty() {
        let msgs: Vec<String> = semantic.diagnostics.iter().map(|e| e.to_string()).collect();
        return Err(format!("Semantic error in {path}: {}", msgs.join("; ")));
    }
    let scoping = semantic.semantic.into_scoping();

    let options = TransformOptions {
        jsx: JsxOptions {
            runtime: JsxRuntime::Automatic,
            import_source: Some("react".to_string()),
            development: false,
            ..JsxOptions::default()
        },
        ..TransformOptions::default()
    };

    let ret = Transformer::new(&allocator, Path::new(path), &options)
        .build_with_scoping(scoping, &mut program);
    if !ret.diagnostics.is_empty() {
        let msgs: Vec<String> = ret.diagnostics.iter().map(|e| e.to_string()).collect();
        return Err(format!("Transform error in {path}: {}", msgs.join("; ")));
    }

    let mut rewriter = ImportRewriter {
        allocator: &allocator,
        current_path: path,
        available_files,
    };
    rewriter.visit_program(&mut program);

    Ok(Codegen::new().build(&program).code)
}

struct ImportRewriter<'a> {
    allocator: &'a Allocator,
    current_path: &'a str,
    available_files: &'a BTreeSet<String>,
}

impl<'a> ImportRewriter<'a> {
    fn rewrite_literal(&self, lit: &mut StringLiteral<'a>) {
        if let Some(raw) = lit.value.as_str() {
            if let Some(mapped) = map_specifier(raw, self.current_path, self.available_files) {
                lit.value = self.allocator.alloc_str(&mapped).into();
                lit.raw = None;
            }
        }
    }
}

impl<'a> VisitMut<'a> for ImportRewriter<'a> {
    fn visit_import_declaration(&mut self, it: &mut ImportDeclaration<'a>) {
        self.rewrite_literal(&mut it.source);
    }

    fn visit_export_all_declaration(&mut self, it: &mut ExportAllDeclaration<'a>) {
        self.rewrite_literal(&mut it.source);
    }

    fn visit_import_expression(&mut self, it: &mut ImportExpression<'a>) {
        if let Expression::StringLiteral(lit) = &mut it.source {
            self.rewrite_literal(lit);
        }
    }
}

/// Maps bare platform specifiers and extensionless relative imports to browser URLs.
fn map_specifier(
    specifier: &str,
    current_path: &str,
    available_files: &BTreeSet<String>,
) -> Option<String> {
    // 1. Platform shared runtime modules hosted by the hub on every app origin
    match specifier {
        "react"
        | "react/jsx-runtime"
        | "react/jsx-dev-runtime"
        | "react-dom"
        | "react-dom/client" => return Some("/_homestead/react.js".to_string()),
        "@homestead/ui" | "sonner" => return Some("/_homestead/ui.js".to_string()),
        "@homestead/sdk" => return Some("/_homestead/sdk.js".to_string()),
        "lucide-react" => return Some("/_homestead/icons.js".to_string()),
        _ => {}
    }

    // 2. Relative imports within the app bundle
    if !specifier.starts_with("./") && !specifier.starts_with("../") {
        return None;
    }

    let base_dir = current_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let resolved = normalize_rel_path(base_dir, specifier)?;

    // Exact match already exists in bundle
    if available_files.contains(&resolved) {
        return Some(format!("/{resolved}"));
    }

    // Try standard TS/JS extensions and index files
    for suffix in [
        ".tsx",
        ".ts",
        ".jsx",
        ".js",
        "/index.tsx",
        "/index.ts",
        "/index.jsx",
        "/index.js",
    ] {
        let candidate = format!("{resolved}{suffix}");
        if available_files.contains(&candidate) {
            return Some(format!("/{candidate}"));
        }
    }

    None
}

fn normalize_rel_path(base_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_tsx_and_rewrites_platform_and_relative_imports() {
        let mut files = BTreeSet::new();
        files.insert("main.tsx".into());
        files.insert("App.tsx".into());
        files.insert("lib/parser.ts".into());

        let src = r#"
            import { useState } from "react";
            import { Button, Card, toast } from "@homestead/ui";
            import { Plus } from "lucide-react";
            import { connect } from "@homestead/sdk";
            import { App } from "./App";
            import { parse } from "./lib/parser";

            interface Props { title: string; count?: number; }
            export function Demo({ title, count = 0 }: Props) {
                const [n, setN] = useState<number>(count);
                return (
                    <Card>
                        <Button onClick={() => { setN(n + 1); toast.success(title); }}>
                            <Plus /> {title} ({n})
                        </Button>
                    </Card>
                );
            }
            export { App, parse, connect };
        "#;

        let out = compile_module("main.tsx", src, &files).expect("compile failed");
        assert!(out.contains("/_homestead/react.js"), "expected react runtime import:\n{out}");
        assert!(out.contains("/_homestead/ui.js"), "expected ui runtime import:\n{out}");
        assert!(out.contains("/_homestead/icons.js"), "expected icons runtime import:\n{out}");
        assert!(out.contains("/_homestead/sdk.js"), "expected sdk runtime import:\n{out}");
        assert!(out.contains("/App.tsx"), "expected relative ./App resolved to /App.tsx:\n{out}");
        assert!(out.contains("/lib/parser.ts"), "expected relative ./lib/parser resolved:\n{out}");
        assert!(!out.contains("interface Props"), "TypeScript interface should be stripped:\n{out}");
        assert!(!out.contains("<Card>"), "JSX should be compiled:\n{out}");
    }

    #[test]
    fn reports_clear_error_on_invalid_tsx() {
        let files = BTreeSet::new();
        let err = compile_module("broken.tsx", "export function Bad( { return <div }", &files)
            .expect_err("expected parse error");
        assert!(err.contains("Failed to parse broken.tsx"), "{err}");
    }

    #[test]
    fn compiles_all_six_bundled_examples_cleanly() {
        let mut by_app: HashMap<&str, BTreeSet<String>> = HashMap::new();
        for &(app_id, path, _) in homestead_core::examples::EXAMPLES {
            by_app.entry(app_id).or_default().insert(path.to_string());
        }
        assert_eq!(by_app.len(), 6);
        let mut compiled_count = 0usize;
        for &(app_id, path, content) in homestead_core::examples::EXAMPLES {
            if !needs_compile(path) {
                continue;
            }
            let available = &by_app[app_id];
            let js = compile_module(path, content, available)
                .unwrap_or_else(|e| panic!("failed to compile {app_id}/{path}: {e}"));
            assert!(!js.is_empty(), "empty output for {app_id}/{path}");
            assert!(
                !js.contains("from \"@homestead/"),
                "unrewritten @homestead/* import in {app_id}/{path}"
            );
            assert!(
                !js.contains("from \"lucide-react\""),
                "unrewritten lucide-react import in {app_id}/{path}"
            );
            compiled_count += 1;
        }
        assert!(compiled_count >= 12, "expected >= 12 TS/TSX files across 6 examples, got {compiled_count}");
    }
}
