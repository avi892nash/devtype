//! Reading a `.fli` back into the [`Interface`] data model.
//!
//! This reuses the shared Flint parser via
//! [`flint_syntax::parse_interface`] — there is no second grammar. The parsed
//! [`flint_syntax::File`] is projected back into the structural [`Interface`]
//! (header path, seal bit, canonical import/decl lines) by re-printing each
//! node with the canonical printer, which is exactly what round-trip needs:
//! `render(parse_interface(render(x))) == render(x)`.

use flint_base::{FileId, Interner};

use super::{render_interface_decl, Interface};

/// An error reading a `.fli`: the shared parser reported diagnostics.
#[derive(Debug)]
pub struct InterfaceParseError {
    pub messages: Vec<String>,
}

impl std::fmt::Display for InterfaceParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "interface parse error: {}", self.messages.join("; "))
    }
}

/// Parse `.fli` text into an [`Interface`]. The `interner` is used to resolve
/// symbols while re-printing; it need not be the one that produced the text.
pub fn parse_interface(text: &str, interner: &Interner) -> Result<Interface, InterfaceParseError> {
    let file_id = FileId(0);
    let (result, sealed) = flint_syntax::parse_interface(text, interner, file_id);
    if !result.diags.is_empty() {
        return Err(InterfaceParseError {
            messages: result.diags.into_iter().map(|d| d.message).collect(),
        });
    }
    let ast = &result.ast;
    let file = &result.root;

    let module_path = file
        .module_path
        .iter()
        .map(|s| interner.resolve(s.name).to_string())
        .collect();

    let imports = file
        .imports
        .iter()
        .map(|imp| {
            let mut p = flint_syntax::printer::Printer::new(ast, interner);
            p.write_import_pub(imp);
            p.finish()
        })
        .collect();

    let mut decls = Vec::new();
    for &id in &file.decls {
        // Re-render each declaration with the SAME interface renderer the
        // deriver uses, guaranteeing byte-exact round-trip.
        if let Some(line) = render_interface_decl(ast, interner, id) {
            decls.push(line);
        }
    }

    Ok(Interface {
        module_path,
        sealed,
        imports,
        decls,
    })
}
