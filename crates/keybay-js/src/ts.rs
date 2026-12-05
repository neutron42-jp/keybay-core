use std::path::Path;

use anyhow::{Result, bail};
use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};

/// Strips TypeScript syntax into standard ES2022 JavaScript in-process using `oxc`,
/// so `.ts` plugins hot-reload immediately without external `esbuild` or `tsc`.
pub fn transpile_typescript_to_js(path: &Path, source: &str) -> Result<String> {
    let source_type = SourceType::from_path(path).unwrap_or_else(|_| SourceType::ts());
    if !source_type.is_typescript() {
        return Ok(source.to_string());
    }

    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msgs: Vec<String> = parsed.diagnostics.iter().map(|e| e.to_string()).collect();
        bail!(
            "TypeScript parse error in {}: {}",
            path.display(),
            msgs.join("; ")
        );
    }

    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().build(&program);
    if !semantic.diagnostics.is_empty() {
        let msgs: Vec<String> = semantic.diagnostics.iter().map(|e| e.to_string()).collect();
        bail!(
            "TypeScript semantic error in {}: {}",
            path.display(),
            msgs.join("; ")
        );
    }

    let scoping = semantic.semantic.into_scoping();
    let transform_opts = TransformOptions::default();
    let ret = Transformer::new(&allocator, path, &transform_opts)
        .build_with_scoping(scoping, &mut program);
    if !ret.diagnostics.is_empty() {
        let msgs: Vec<String> = ret.diagnostics.iter().map(|e| e.to_string()).collect();
        bail!(
            "TypeScript transform error in {}: {}",
            path.display(),
            msgs.join("; ")
        );
    }

    Ok(Codegen::new().build(&program).code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ts_types_and_preserves_esm() {
        let src = r#"
            import type { Context } from 'keybay';
            export const manifest = { id: 'demo', slots: ['keymap'] as const };
            export function apply(ctx: Context): { handleKey: (k: number) => number } {
                const x: number = 42;
                return { handleKey: (k: number) => k + x };
            }
        "#;
        let js = transpile_typescript_to_js(Path::new("demo.ts"), src).unwrap();
        assert!(!js.contains("import type"));
        assert!(!js.contains(": number"));
        assert!(!js.contains("as const"));
        assert!(js.contains("export const manifest"));
        assert!(js.contains("export function apply"));
    }
}
