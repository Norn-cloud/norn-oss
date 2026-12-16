#![doc = " The v2 module scope: SDK import bindings, top-level `const` initializers,"]
#![doc = " closed-record readers and exact literal readers shared by every v2 pass."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::DecimalLiteral;
use norn_ir::v2::proof::SourceSpan;
use tsrs_ast::{Kind, Node, SourceFile, is_const_type_reference};
use tsrs_core::P;

use super::SDK_MODULE;
use crate::compiler::types::{
    CompileError, is_string_literal_like, relative_virtual_path, source_location_of,
};

const MAX_CONST_HOPS: usize = 64;
const MAX_EXACT_INTEGER: i64 = 9_007_199_254_740_991;

#[doc = " The SDK export a builder call goes through."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Namespace {
    Norn,
    Type,
    Expr,
    Pat,
    Agg,
}

#[doc = " What a local name imported from the SDK stands for."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Import {
    Namespace(Namespace),
    Marking,
    Collaborative,
}

#[doc = " A top-level definition builder."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Builder {
    Rule,
    Law,
    Affine,
    Domain,
    Object,
    Refusal,
    Action,
    Setting,
    Ledger,
    Access,
    NoOverlap,
    View,
    Lexicon,
}

#[doc = " The members of one closed object literal, in source order."]
pub(super) struct Record {
    node: P<Node>,
    members: Vec<(&'static str, P<Node>)>,
}

impl Record {
    pub(super) fn get(&self, key: &str) -> Option<P<Node>> {
        self.members
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    }

    pub(super) fn require(&self, key: &str) -> Result<P<Node>, CompileError> {
        self.get(key).ok_or_else(|| {
            CompileError::new(
                "NORN-V2-LITERAL",
                format!("missing member {key}"),
                self.node,
            )
        })
    }
}

#[doc = " One object-literal member: its name, its value node, and the property node."]
pub(super) type Entry = (&'static str, P<Node>, P<Node>);

#[doc = " The top-level `const` bindings of every file of a module graph, by virtual path."]
pub(super) type Exports = BTreeMap<String, BTreeMap<&'static str, P<Node>>>;

#[doc = " Bindings visible to every v2 pass of one module."]
pub(super) struct Scope {
    file: String,
    tool_root: String,
    imports: BTreeMap<&'static str, Import>,
    consts: BTreeMap<&'static str, P<Node>>,
    #[doc = " Bindings imported from sibling files: local name to declared name."]
    linked: BTreeMap<&'static str, &'static str>,
}

impl Scope {
    #[doc = " The scope of `source`; `exports` resolves its relative imports when it is one file of a module graph."]
    pub(super) fn new(
        source: P<SourceFile>,
        tool_root: &str,
        exports: Option<&Exports>,
    ) -> Result<Self, CompileError> {
        let mut scope = Self {
            file: relative_virtual_path(tool_root, source.file_name()),
            tool_root: tool_root.to_owned(),
            imports: BTreeMap::new(),
            consts: BTreeMap::new(),
            linked: BTreeMap::new(),
        };
        for &stmt in source.as_node().statements() {
            if stmt.kind() == Kind::ImportDeclaration {
                let specifier = stmt.as_import_declaration().module_specifier.text();
                if is_relative(specifier) {
                    scope.link(stmt, source.file_name(), exports)?;
                } else {
                    scope.import(stmt)?;
                }
            } else if stmt.kind() == Kind::VariableStatement {
                let list = stmt.as_variable_statement().declaration_list;
                for &decl in list.as_variable_declaration_list().declarations.nodes() {
                    let declaration = decl.as_variable_declaration();
                    if let Some(init) = declaration.initializer()
                        && declaration.name().kind() == Kind::Identifier
                    {
                        let name = declaration.name().text();
                        if scope.consts.insert(name, init).is_some() {
                            return Err(CompileError::new(
                                "NORN-V2-NAME",
                                format!("{name:?} is already imported or declared"),
                                decl,
                            ));
                        }
                    }
                }
            }
        }
        if !scope
            .imports
            .values()
            .any(|import| *import == Import::Namespace(Namespace::Norn))
        {
            return Err(CompileError::new(
                "NORN-V2-IMPORT",
                format!("a v2 authoring module imports {{ Norn }} from \"{SDK_MODULE}\""),
                source.as_node(),
            ));
        }
        Ok(scope)
    }

    #[doc = " `import { a, b as c } from \"./sibling\"`: const bindings of a sibling file of the module graph."]
    fn link(
        &mut self,
        stmt: P<Node>,
        from: &str,
        exports: Option<&Exports>,
    ) -> Result<(), CompileError> {
        let decl = stmt.as_import_declaration();
        let specifier = decl.module_specifier;
        let import_error =
            |node: P<Node>, message: String| CompileError::new("NORN-V2-IMPORT", message, node);
        let Some(exports) = exports else {
            return Err(import_error(
                specifier,
                format!(
                    "a single-file v2 module imports only from \"{SDK_MODULE}\"; compile a multi-file module as a module graph"
                ),
            ));
        };
        let Some(target) = resolve(from, specifier.text()).and_then(|path| exports.get(&path))
        else {
            return Err(import_error(
                specifier,
                format!("{:?} is not a file of this module graph", specifier.text()),
            ));
        };
        let named = decl
            .import_clause
            .filter(|clause| clause.as_import_clause().name().is_none() && !clause.is_type_only())
            .and_then(|clause| clause.as_import_clause().named_bindings())
            .filter(|bindings| bindings.kind() == Kind::NamedImports);
        let Some(named) = named else {
            return Err(import_error(
                stmt,
                "import sibling bindings by name: import { domain, Vault } from \"./vault\""
                    .to_owned(),
            ));
        };
        for &spec in named.as_named_imports().elements.nodes() {
            let specifier = spec.as_import_specifier();
            let local = specifier.name().text();
            let imported = specifier.property_name().map_or(local, |name| name.text());
            let Some((&name, &init)) = target
                .get_key_value(imported)
                .filter(|_| !specifier.is_type_only())
            else {
                return Err(import_error(
                    spec,
                    format!(
                        "{imported:?} is not a const binding of the imported file; share types through the SDK"
                    ),
                ));
            };
            if self.consts.insert(local, init).is_some() {
                return Err(import_error(spec, format!("{local:?} is imported twice")));
            }
            self.linked.insert(local, name);
        }
        Ok(())
    }

    #[doc = " The module-graph binding a top-level identifier names: a local `const`"]
    #[doc = " or the declared name of an imported one."]
    pub(super) fn symbol(&self, name: &'static str) -> Option<&'static str> {
        self.linked
            .get(name)
            .copied()
            .or_else(|| self.consts.contains_key(name).then_some(name))
    }

    fn import(&mut self, stmt: P<Node>) -> Result<(), CompileError> {
        let decl = stmt.as_import_declaration();
        let specifier = decl.module_specifier;
        if specifier.text() != SDK_MODULE {
            return Err(CompileError::new(
                "NORN-V2-IMPORT",
                format!("v2 authoring modules import only from \"{SDK_MODULE}\""),
                specifier,
            ));
        }
        let named = decl
            .import_clause
            .filter(|clause| clause.as_import_clause().name().is_none())
            .and_then(|clause| clause.as_import_clause().named_bindings())
            .filter(|bindings| bindings.kind() == Kind::NamedImports);
        let Some(named) = named else {
            return Err(CompileError::new(
                "NORN-V2-IMPORT",
                "import the SDK by name: import { Norn, T, E } from \"@norn/authoring/v2\"",
                stmt,
            ));
        };
        for &spec in named.as_named_imports().elements.nodes() {
            let specifier = spec.as_import_specifier();
            if specifier.is_type_only() {
                continue;
            }
            let local = specifier.name().text();
            let imported = specifier.property_name().map_or(local, |name| name.text());
            let import = match imported {
                "Norn" => Import::Namespace(Namespace::Norn),
                "T" => Import::Namespace(Namespace::Type),
                "E" => Import::Namespace(Namespace::Expr),
                "P" => Import::Namespace(Namespace::Pat),
                "Agg" => Import::Namespace(Namespace::Agg),
                "marking" => Import::Marking,
                "collaborative" => Import::Collaborative,
                _ => continue,
            };
            self.imports.insert(local, import);
        }
        Ok(())
    }

    pub(super) fn unwrap(mut expr: P<Node>) -> P<Node> {
        loop {
            let kind = expr.kind();
            if kind == Kind::ParenthesizedExpression {
                expr = expr.as_parenthesized_expression().expression();
            } else if kind == Kind::SatisfiesExpression {
                expr = expr.as_satisfies_expression().expression;
            } else if kind == Kind::AsExpression {
                let as_expr = expr.as_as_expression();
                if is_const_type_reference(as_expr.type_) {
                    expr = as_expr.expression;
                } else {
                    return expr;
                }
            } else {
                return expr;
            }
        }
    }

    #[doc = " Follows top-level `const` bindings to the expression they name."]
    pub(super) fn deref(&self, input: P<Node>) -> P<Node> {
        let mut node = Self::unwrap(input);
        for _ in 0..MAX_CONST_HOPS {
            if node.kind() != Kind::Identifier {
                return node;
            }
            let Some(&init) = self.consts.get(node.text()) else {
                return node;
            };
            node = Self::unwrap(init);
        }
        node
    }

    #[doc = " The SDK namespace, member name and call node of a builder call."]
    pub(super) fn builder_call(
        &self,
        input: P<Node>,
    ) -> Option<(Namespace, &'static str, P<Node>)> {
        let call = self.deref(input);
        if call.kind() != Kind::CallExpression {
            return None;
        }
        let callee = call.as_call_expression().expression();
        if callee.kind() != Kind::PropertyAccessExpression {
            return None;
        }
        let access = callee.as_property_access_expression();
        let receiver = access.expression();
        if receiver.kind() != Kind::Identifier {
            return None;
        }
        let Some(&Import::Namespace(namespace)) = self.imports.get(receiver.text()) else {
            return None;
        };
        Some((namespace, access.name().text(), call))
    }

    pub(super) fn definition_builder(&self, call: P<Node>) -> Option<Builder> {
        let (namespace, name, _) = self.builder_call(call)?;
        if namespace != Namespace::Norn {
            return None;
        }
        match name {
            "rule" => Some(Builder::Rule),
            "law" => Some(Builder::Law),
            "affine" => Some(Builder::Affine),
            "domain" => Some(Builder::Domain),
            "object" => Some(Builder::Object),
            "refusal" => Some(Builder::Refusal),
            "action" => Some(Builder::Action),
            "setting" => Some(Builder::Setting),
            "ledger" => Some(Builder::Ledger),
            "access" => Some(Builder::Access),
            "noOverlap" => Some(Builder::NoOverlap),
            "view" => Some(Builder::View),
            "lexicon" => Some(Builder::Lexicon),
            _ => None,
        }
    }

    #[doc = " The call node of an inline `marking(id, spec)` or `T.protected(id, spec)` wrapper."]
    pub(super) fn marking_call(&self, input: P<Node>) -> Option<P<Node>> {
        if let Some((Namespace::Type, "protected", call)) = self.builder_call(input) {
            return Some(call);
        }
        let call = self.deref(input);
        if call.kind() != Kind::CallExpression {
            return None;
        }
        let callee = Self::unwrap(call.as_call_expression().expression());
        (callee.kind() == Kind::Identifier
            && self.imports.get(callee.text()) == Some(&Import::Marking))
        .then_some(call)
    }

    #[doc = " The call node of an inline `collaborative(spec, options?)` or `T.collaborative(...)` wrapper."]
    pub(super) fn collaborative_call(&self, input: P<Node>) -> Option<P<Node>> {
        if let Some((Namespace::Type, "collaborative", call)) = self.builder_call(input) {
            return Some(call);
        }
        let call = self.deref(input);
        if call.kind() != Kind::CallExpression {
            return None;
        }
        let callee = Self::unwrap(call.as_call_expression().expression());
        (callee.kind() == Kind::Identifier
            && self.imports.get(callee.text()) == Some(&Import::Collaborative))
        .then_some(call)
    }

    #[doc = " The module file, relative to the tool root."]
    pub(super) fn file(&self) -> &str {
        &self.file
    }

    pub(super) fn origin_key(&self, binding: &str, member: &str) -> String {
        if member.is_empty() {
            format!("{}#{binding}", self.file)
        } else {
            format!("{}#{binding}.{member}", self.file)
        }
    }

    pub(super) fn span(&self, node: P<Node>) -> SourceSpan {
        let at = source_location_of(node, &self.tool_root);
        SourceSpan {
            file: at.file,
            line: at.line,
            column: at.column.unwrap_or(1),
        }
    }

    #[doc = " Every plain `name: value` member of an object literal."]
    pub(super) fn entries(&self, input: P<Node>) -> Result<Vec<Entry>, CompileError> {
        let object = self.deref(input);
        if object.kind() != Kind::ObjectLiteralExpression {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "expected an object literal",
                object,
            ));
        }
        let mut out: Vec<Entry> = Vec::new();
        let mut seen = BTreeSet::new();
        for &prop in object.as_object_literal_expression().properties.nodes() {
            let (name, value) = plain_member(prop)?;
            if !seen.insert(name) {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    format!("duplicate member {name}"),
                    prop,
                ));
            }
            out.push((name, value, prop));
        }
        Ok(out)
    }

    #[doc = " A closed object literal: unknown members and missing required members are refused."]
    pub(super) fn record(
        &self,
        input: P<Node>,
        allowed: &[&str],
        required: &[&str],
    ) -> Result<Record, CompileError> {
        let node = self.deref(input);
        let entries = self.entries(node)?;
        if let Some((name, _, prop)) = entries.iter().find(|(name, _, _)| !allowed.contains(name)) {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!(
                    "unknown member {name}; expected one of {}",
                    allowed.join(", ")
                ),
                *prop,
            ));
        }
        let members = entries
            .into_iter()
            .map(|(name, value, _)| (name, value))
            .collect();
        let record = Record { node, members };
        for key in required {
            record.require(key)?;
        }
        Ok(record)
    }

    pub(super) fn list(&self, input: P<Node>) -> Result<Vec<P<Node>>, CompileError> {
        let array = self.deref(input);
        if array.kind() != Kind::ArrayLiteralExpression {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "expected an array literal",
                array,
            ));
        }
        let mut out = Vec::new();
        for &element in array.as_array_literal_expression().elements.nodes() {
            if element.kind() == Kind::SpreadElement || element.kind() == Kind::OmittedExpression {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "array elements must be listed explicitly",
                    element,
                ));
            }
            out.push(element);
        }
        Ok(out)
    }

    pub(super) fn string(&self, input: P<Node>) -> Result<&'static str, CompileError> {
        let node = self.deref(input);
        if is_string_literal_like(node) {
            return Ok(node.text());
        }
        Err(CompileError::new(
            "NORN-V2-LITERAL",
            "expected a string literal",
            node,
        ))
    }

    pub(super) fn boolean(&self, input: P<Node>) -> Result<bool, CompileError> {
        let node = self.deref(input);
        if node.kind() == Kind::TrueKeyword {
            Ok(true)
        } else if node.kind() == Kind::FalseKeyword {
            Ok(false)
        } else {
            Err(CompileError::new(
                "NORN-V2-LITERAL",
                "expected true or false",
                node,
            ))
        }
    }

    #[doc = " An integer literal JavaScript represents exactly."]
    pub(super) fn integer(&self, input: P<Node>) -> Result<i64, CompileError> {
        let node = self.deref(input);
        let Some((negative, text)) = Self::numeric(node) else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "expected an integer literal",
                node,
            ));
        };
        if !is_plain_integer(text) {
            return Err(CompileError::new(
                "NORN-V2-NUMERIC",
                format!("{text} is not an exact integer literal"),
                node,
            ));
        }
        let Some(value) = text
            .parse::<i64>()
            .ok()
            .filter(|value| *value <= MAX_EXACT_INTEGER)
        else {
            return Err(CompileError::new(
                "NORN-V2-NUMERIC",
                format!("{text} is beyond the integers JavaScript represents exactly"),
                node,
            ));
        };
        Ok(if negative {
            value.saturating_neg()
        } else {
            value
        })
    }

    pub(super) fn unsigned<T: TryFrom<i64>>(&self, input: P<Node>) -> Result<T, CompileError> {
        let value = self.integer(input)?;
        T::try_from(value).ok().ok_or_else(|| {
            CompileError::new(
                "NORN-V2-NUMERIC",
                format!("{value} is out of range here"),
                self.deref(input),
            )
        })
    }

    #[doc = " An exact decimal string; a numeric literal is refused as a binary float."]
    pub(super) fn decimal(&self, input: P<Node>) -> Result<DecimalLiteral, CompileError> {
        let node = self.deref(input);
        if let Some((negative, text)) = Self::numeric(node) {
            let sign = if negative { "-" } else { "" };
            return Err(CompileError::new(
                "NORN-V2-NUMERIC",
                format!(
                    "{sign}{text} is an imprecise binary float; write the exact decimal string \"{sign}{text}\""
                ),
                node,
            ));
        }
        let text = self.string(node)?;
        if !is_decimal_literal(text) {
            return Err(CompileError::new(
                "NORN-V2-NUMERIC",
                format!("{text:?} is not an exact decimal string"),
                node,
            ));
        }
        Ok(DecimalLiteral(text.to_owned()))
    }

    #[doc = " The sign and digits of a (possibly negated) numeric literal."]
    pub(super) fn numeric(node: P<Node>) -> Option<(bool, &'static str)> {
        if node.kind() == Kind::NumericLiteral {
            return Some((false, node.text()));
        }
        if node.kind() == Kind::PrefixUnaryExpression {
            let prefix = node.as_prefix_unary_expression();
            let operand = Self::unwrap(prefix.operand);
            if prefix.operator == Kind::MinusToken && operand.kind() == Kind::NumericLiteral {
                return Some((true, operand.text()));
            }
        }
        None
    }
}

#[doc = " Whether an import specifier names a sibling file (`./vault`, `../shared/types.ts`)."]
pub(super) fn is_relative(specifier: &str) -> bool {
    specifier.starts_with("./") || specifier.starts_with("../")
}

#[doc = " The virtual path a relative specifier names from the file at `from`; `.ts` is implied."]
pub(super) fn resolve(from: &str, specifier: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    parts.pop()?;
    for segment in specifier.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let mut path = format!("/{}", parts.join("/"));
    if std::path::Path::new(&path)
        .extension()
        .is_none_or(|extension| extension != "ts")
    {
        path.push_str(".ts");
    }
    Some(path)
}

fn plain_member(prop: P<Node>) -> Result<(&'static str, P<Node>), CompileError> {
    if prop.kind() == Kind::PropertyAssignment {
        let assignment = prop.as_property_assignment();
        let name = assignment.name();
        if name.kind() == Kind::Identifier || name.kind() == Kind::StringLiteral {
            return Ok((name.text(), assignment.initializer()));
        }
    } else if prop.kind() == Kind::ShorthandPropertyAssignment {
        let name = prop.as_shorthand_property_assignment().name();
        return Ok((name.text(), name));
    }
    Err(CompileError::new(
        "NORN-V2-LITERAL",
        "expected plain name: value members",
        prop,
    ))
}

fn is_plain_integer(text: &str) -> bool {
    text == "0"
        || (text.starts_with(|c: char| c.is_ascii_digit() && c != '0')
            && text.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn is_decimal_literal(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    is_plain_integer(whole)
        && fraction
            .is_none_or(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

#[doc = " Fraction digits of an exact decimal string."]
pub(super) fn decimal_scale(text: &str) -> usize {
    text.split_once('.')
        .map_or(0, |(_, fraction)| fraction.len())
}

#[doc = " `^[a-z][a-z0-9_]*$`."]
pub(super) fn is_member_id(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[doc = " Dot-separated member ids, at least `min_segments` of them."]
pub(super) fn is_dotted_id(text: &str, min_segments: usize) -> bool {
    text.split('.').count() >= min_segments && text.split('.').all(is_member_id)
}

#[doc = " `namespace.Type`: lower-case dotted segments, then one `PascalCase` name."]
pub(super) fn is_object_type_name(text: &str) -> bool {
    let Some((namespace, name)) = text.rsplit_once('.') else {
        return false;
    };
    is_dotted_id(namespace, 1)
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[doc = " Core binds names structurally. Operator and literal spellings are ordinary"]
#[doc = " member names here. Keep the slice root reserved."]
pub(super) fn is_core_identifier(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && text != "slice"
}
