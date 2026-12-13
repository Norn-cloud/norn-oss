use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, CallExpression, Expression, IdentifierReference, ImportDeclaration, ImportExpression,
    StringLiteral, TemplateLiteral, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};

use super::{Facts, Read, Target, data_file};

const READ_CALLS: [&str; 10] = [
    "readFileSync",
    "readFile",
    "readTextFile",
    "readTextFileSync",
    "file",
    "open",
    "openSync",
    "createReadStream",
    "require",
    "load",
];

#[derive(Default)]
struct Targets {
    found: Vec<Target>,
}

impl<'a> Visit<'a> for Targets {
    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if let Some(value) = it.value.as_str()
            && data_file(value)
        {
            self.found.push(Target::Literal(value.to_owned()));
        }
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        if let Some(tail) = it.quasis.last()
            && data_file(&tail.value.raw)
        {
            self.found.push(Target::Literal(tail.value.raw.to_string()));
        }
        walk::walk_template_literal(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.found.push(Target::Name(vec![it.name.to_string()]));
    }
}

struct Scan<'s> {
    text: &'s str,
    bindings: BTreeMap<String, Vec<Target>>,
    pending: Vec<(usize, Vec<Target>)>,
}

impl Scan<'_> {
    fn line(&self, span: Span) -> usize {
        let end = usize::try_from(span.start).unwrap_or(usize::MAX);
        self.text
            .get(..end)
            .map_or(0, |prefix| prefix.matches('\n').count())
            .saturating_add(1)
    }

    fn record(&mut self, span: Span, found: Vec<Target>) {
        let line = self.line(span);
        self.pending.push((line, found));
    }
}

fn callee(expr: &Expression<'_>) -> Option<String> {
    if let Expression::Identifier(id) = expr {
        Some(id.name.to_string())
    } else if let Expression::StaticMemberExpression(member) = expr {
        Some(member.property.name.to_string())
    } else {
        None
    }
}

impl<'a> Visit<'a> for Scan<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (Some(id), Some(init)) = (it.id.get_binding_identifier(), &it.init) {
            let mut targets = Targets::default();
            targets.visit_expression(init);
            self.bindings
                .entry(id.name.to_string())
                .or_default()
                .extend(targets.found);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if callee(&it.callee).is_some_and(|name| READ_CALLS.contains(&name.as_str())) {
            let mut targets = Targets::default();
            for argument in &it.arguments {
                if let Argument::SpreadElement(spread) = argument {
                    targets.visit_expression(&spread.argument);
                } else if let Some(expr) = argument.as_expression() {
                    targets.visit_expression(expr);
                }
            }
            self.record(it.span, targets.found);
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let mut targets = Targets::default();
        targets.visit_expression(&it.source);
        self.record(it.span, targets.found);
        walk::walk_import_expression(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        if let Some(value) = it.source.value.as_str()
            && data_file(value)
        {
            self.record(it.span(), vec![Target::Literal(value.to_owned())]);
        }
    }
}

fn expand(
    name: &str,
    bindings: &BTreeMap<String, Vec<Target>>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<Target>,
) {
    if !seen.insert(name.to_owned()) {
        return;
    }
    for target in bindings.get(name).into_iter().flatten() {
        match target {
            Target::Literal(_) => out.push(target.clone()),
            Target::Name(path) => {
                if let Some(next) = path.first() {
                    expand(next, bindings, seen, out);
                }
            }
        }
    }
}

pub(super) fn scan(path: &Path, text: &str) -> Facts {
    let Ok(source_type) = SourceType::from_path(path) else {
        return Facts::failed(format!("{}: unknown script kind", path.display()));
    };
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, source_type).parse();
    if parsed.fatal_error
        && let Some(error) = parsed.diagnostics.errors().next()
    {
        return Facts::failed(error.to_string());
    }
    let mut scan = Scan {
        text,
        bindings: BTreeMap::new(),
        pending: Vec::new(),
    };
    scan.visit_program(&parsed.program);
    let mut reads = Vec::new();
    for (line, targets) in &scan.pending {
        let mut out = Vec::new();
        for target in targets {
            match target {
                Target::Literal(_) => out.push(target.clone()),
                Target::Name(path) => {
                    if let Some(name) = path.first() {
                        expand(name, &scan.bindings, &mut BTreeSet::new(), &mut out);
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        reads.extend(out.into_iter().map(|target| Read {
            line: *line,
            target,
        }));
    }
    Facts {
        reads,
        ..Facts::default()
    }
}
