//! Filter one `fork_evidence.rs` on stdin. Only declaration tokens are edited.
//! Resolve a direct `CellId` import. Aliased consumers and re-exports
//! refer to the same definitions and need no spelling changes.
use std::io::{self, Read, Write};

fn cell_id_import(item: &syn::Item) -> Option<String> {
    let syn::Item::Use(import) = item else {
        return None;
    };
    let mut tree = &import.tree;
    for segment in ["norn_ir", "cell_id"] {
        let syn::UseTree::Path(path) = tree else {
            return None;
        };
        if path.ident != segment {
            return None;
        }
        tree = &path.tree;
    }
    if let syn::UseTree::Rename(alias) = tree {
        return (alias.ident == "CellId").then(|| alias.rename.to_string());
    }
    matches!(tree, syn::UseTree::Name(name) if name.ident == "CellId").then(|| "CellId".to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut source = String::new();
    io::stdin().read_to_string(&mut source)?;
    let file = syn::parse_file(&source)?;
    let names: Vec<_> = file.items.iter().filter_map(cell_id_import).collect();
    let [name] = names.as_slice() else {
        return Err("expected one direct CellId import".into());
    };
    if matches!(name.as_str(), "String" | "_") {
        return Err("ambiguous CellId import".into());
    }
    let mut edits = Vec::new();
    for target in ["ForkCommitEvidence", "SimulatedDecisionCardEvidence"] {
        let mut fields = file
            .items
            .iter()
            .filter_map(|item| {
                let syn::Item::Struct(s) = item else {
                    return None;
                };
                (s.ident == target).then_some(s)
            })
            .flat_map(|s| &s.fields)
            .filter(|f| f.ident.as_ref().is_some_and(|id| id == "cell_id"));
        let field = fields.next().ok_or("missing evidence field")?;
        if fields.next().is_some() {
            return Err("ambiguous evidence field".into());
        }
        let syn::Type::Path(ty) = &field.ty else {
            return Err("unsupported identity type".into());
        };
        let id = ty.path.get_ident().ok_or("expected bare identity type")?;
        if id == "String" {
            edits.push(id.span().byte_range());
        } else if id != name.as_str() {
            return Err("unknown identity type".into());
        }
    }
    edits.sort_by_key(|range| range.start);
    for range in edits.into_iter().rev() {
        if source.get(range.clone()) != Some("String") {
            return Err("unexpected source span".into());
        }
        source.replace_range(range, name);
    }
    io::stdout().write_all(source.as_bytes())?;
    Ok(())
}
