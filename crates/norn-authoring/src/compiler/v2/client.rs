//! Typed client codegen: renders the signed `generated/norn.ts` module behind
//! `@norn/authoring/client` (`createNornClient`) from compiled v2 envelopes.
//! It is byte-for-byte the output of `tools/norn-ts/src/codegen/v2.ts`: one
//! row type (marked properties say so in their `JSDoc`), branded id codec and
//! row decoder per object type, one typed caller and refusal union per
//! action, and one row type and `view.<name>` query per view, all read from
//! each envelope's v2 extension slot.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::envelope::EXTENSION_KEY;

/// One decoded client field (`FieldSchema` in `@norn/authoring/client`).
#[derive(Clone)]
enum Field {
    Plain(String),
    Int(i64, i64),
    Decimal(Bounds),
    Quantity(Bounds),
    Text(u64),
    Enum(Vec<String>),
    Option(Box<Field>),
    List(Box<Field>, u64),
    Record(BTreeMap<String, Field>),
    Link(String, String),
}

#[derive(Clone)]
struct Bounds {
    scale: u64,
    lo: String,
    hi: String,
}

type Fields = BTreeMap<String, Field>;

struct Object {
    fields: Fields,
    markings: BTreeMap<String, Vec<String>>,
}

struct Action {
    ids: Vec<(String, String)>,
    input: Fields,
    refusals: BTreeMap<String, Fields>,
}

struct View {
    fields: Fields,
    default_limit: u64,
    max_limit: u64,
}

/// JavaScript reserved words and strict-mode restricted names, which no
/// generated export may take.
const RESERVED: &str = "arguments await break case catch class const continue debugger default \
    delete do else enum eval export extends false finally for function if implements import in \
    instanceof interface let new null package private protected public return static super switch \
    this throw true try typeof var void while with yield";

/// The names the module imports, which no generated export may shadow.
const IMPORTED: &str =
    "actionCaller objectDecoder objectIdOf viewQuery CalendarDate Decimal ObjectId";

/// The signed `generated/norn.ts` of the v2 envelopes in `artifacts`; `from`
/// names the authoring module in the header.
///
/// # Errors
///
/// Returns a message when an envelope's v2 extension is malformed, `from`
/// holds a line terminator, an object or action name is not dot-separated
/// ASCII identifiers, or two exports would share a name or take a reserved
/// one.
pub fn render_client(artifacts: &[Value], from: &str) -> Result<String, String> {
    if from.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err("client schema: the module name holds a line terminator".to_owned());
    }
    let mut objects: BTreeMap<String, Object> = BTreeMap::new();
    let mut actions: BTreeMap<String, Action> = BTreeMap::new();
    let mut views: BTreeMap<String, View> = BTreeMap::new();
    for artifact in artifacts {
        let Some(extension) = artifact
            .get("payload")
            .and_then(|payload| payload.get("extensions"))
            .and_then(|extensions| extensions.get(EXTENSION_KEY))
        else {
            continue;
        };
        for view in extension["views"].as_array().map_or(&[][..], Vec::as_slice) {
            let mut fields = Fields::new();
            for column in view["select"].as_array().map_or(&[][..], Vec::as_slice) {
                fields.insert(
                    text(&column["name"], "a view column")?,
                    field(&column["ty"])?,
                );
            }
            views.insert(
                text(&view["viewId"], "a view id")?,
                View {
                    fields,
                    default_limit: number(&view["defaultLimit"]),
                    max_limit: number(&view["maxLimit"]),
                },
            );
        }
        if let Some(object) = extension.get("object") {
            let name = text(&object["name"], "an object name")?;
            let mut fields = Fields::new();
            let mut markings = BTreeMap::new();
            for (id, property) in entries(&object["properties"]) {
                fields.insert(id.clone(), field(&property["type"])?);
                let marks = strings(&property["markings"], "a marking")?;
                if !marks.is_empty() {
                    markings.insert(id.clone(), marks);
                }
            }
            for (id, link) in entries(&object["links"]) {
                fields.insert(id.clone(), link_field(link)?);
            }
            objects.insert(name, Object { fields, markings });
        } else if let Some(action) = extension.get("action") {
            let contract = &action["contract"];
            let bindings = contract["bindings"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            let mut ids = Vec::new();
            for mode in ["consume", "pin", "produce"] {
                for binding in bindings.iter().filter(|binding| binding["mode"] == mode) {
                    ids.push((
                        text(&binding["name"], "a binding")?,
                        text(&binding["objectType"], "a binding type")?,
                    ));
                }
            }
            let mut input = Fields::new();
            for (name, ty) in entries(&action["inputSchema"]) {
                input.insert(name.clone(), field(ty)?);
            }
            let mut refusals = BTreeMap::new();
            for code in strings(&action["refusals"], "a refusal code")? {
                refusals.insert(code, Fields::new());
            }
            let declared = extension["refusals"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            for refusal in declared {
                let mut payload = Fields::new();
                for (name, ty) in entries(&refusal["payload"]) {
                    payload.insert(name.clone(), field(ty)?);
                }
                refusals.insert(text(&refusal["code"], "a refusal code")?, payload);
            }
            actions.insert(
                text(&contract["actionId"], "an action id")?,
                Action {
                    ids,
                    input,
                    refusals,
                },
            );
        }
    }
    let mut exports = BTreeSet::new();
    for name in objects.keys() {
        let local = pascal(local_name(checked(name)?));
        exports_once(&mut exports, [format!("{local}Row"), local])?;
    }
    for id in actions.keys() {
        let local = local_name(checked(id)?);
        exports_once(
            &mut exports,
            [
                format!("{}Call", pascal(local)),
                format!("{}Refusal", pascal(local)),
                camel(local),
            ],
        )?;
    }
    for id in views.keys() {
        let local = local_name(checked(id)?);
        exports_once(
            &mut exports,
            [
                format!("{}ViewRow", pascal(local)),
                format!("view.{}", camel(local)),
            ],
        )?;
    }
    if !views.is_empty() {
        exports_once(&mut exports, ["view".to_owned()])?;
    }
    for object in objects.values() {
        for marking in object.markings.values().flatten() {
            checked(marking)?;
        }
    }
    for action in actions.values() {
        for code in action.refusals.keys() {
            checked(code)?;
        }
    }
    let mut uses = BTreeSet::new();
    let mut sections = Vec::new();
    for (name, object) in &objects {
        sections.push(render_object(name, object, &mut uses));
    }
    for (id, action) in &actions {
        sections.push(render_action(id, action, &mut uses));
    }
    for (id, view) in &views {
        sections.push(format!(
            "/** A row of view `{id}`. */\nexport interface {}ViewRow {{\n{}\n}}",
            pascal(local_name(id)),
            shape(&view.fields, &mut uses, "  ")
        ));
    }
    if !views.is_empty() {
        let queries: Vec<String> = views
            .iter()
            .map(|(id, view)| {
                format!(
                    "  {}: viewQuery<{}ViewRow, {}>({}, {}, {}, {}),",
                    camel(local_name(id)),
                    pascal(local_name(id)),
                    quote(id),
                    quote(id),
                    fields_literal(&view.fields),
                    view.default_limit,
                    view.max_limit
                )
            })
            .collect();
        sections.push(format!(
            "/** Every view's typed query: `view.<name>({{ limit }})`. */\nexport const view = {{\n{}\n}} as const",
            queries.join("\n")
        ));
    }
    let mut values = Vec::new();
    if !actions.is_empty() {
        values.push("actionCaller".to_owned());
    }
    if !objects.is_empty() {
        values.extend(["objectDecoder".to_owned(), "objectIdOf".to_owned()]);
    }
    if !views.is_empty() {
        values.push("viewQuery".to_owned());
    }
    values.extend(uses.iter().map(|name| format!("type {name}")));
    let body = if values.is_empty() {
        "export {}\n".to_owned()
    } else {
        format!(
            "import {{ {} }} from \"@norn/authoring/client\"\n\n{}\n",
            values.join(", "),
            sections.join("\n\n"),
        )
    };
    let digest = Sha256::digest(body.as_bytes());
    Ok(format!(
        "// @generated by norn-ts codegen v2 from {from}; regenerate, do not edit. sha256:{digest:x}\n{body}"
    ))
}

/// `name` when it is dot-separated ASCII identifiers, so it can neither
/// close the `JSDoc` comment it is quoted in nor form a malformed export.
fn checked(name: &str) -> Result<&str, String> {
    let identifier = |segment: &str| {
        let mut chars = segment.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if name.split('.').all(identifier) {
        Ok(name)
    } else {
        Err(format!(
            "client schema: {name:?} is not a dotted ASCII identifier"
        ))
    }
}

/// Record `names` as exports, refusing a duplicate, an imported or a
/// reserved name.
fn exports_once(
    exports: &mut BTreeSet<String>,
    names: impl IntoIterator<Item = String>,
) -> Result<(), String> {
    for name in names {
        if RESERVED
            .split_whitespace()
            .chain(IMPORTED.split_whitespace())
            .any(|word| word == name)
        {
            return Err(format!("client schema: export {name:?} is a reserved name"));
        }
        if !exports.insert(name.clone()) {
            return Err(format!("client schema: export {name:?} is declared twice"));
        }
    }
    Ok(())
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn strings(value: &Value, what: &str) -> Result<Vec<String>, String> {
    value
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|item| text(item, what))
        .collect()
}

fn text(value: &Value, what: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("client schema: {what} must be a string"))
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

/// The client field of one serialized `CoreType`.
fn field(ty: &Value) -> Result<Field, String> {
    let bounds = |spec: &Value| -> Result<Bounds, String> {
        Ok(Bounds {
            scale: number(&spec["scale"]),
            lo: text(&spec["lo"], "lo")?,
            hi: text(&spec["hi"], "hi")?,
        })
    };
    let kind = text(&ty["kind"], "a core type kind")?;
    Ok(match kind.as_str() {
        "bool" | "currency" | "instant" | "date" | "duration" | "json-ext" => Field::Plain(kind),
        "int" => Field::Int(
            ty["lo"].as_i64().unwrap_or_default(),
            ty["hi"].as_i64().unwrap_or_default(),
        ),
        "decimal" => Field::Decimal(bounds(ty)?),
        "quantity" => Field::Quantity(bounds(&ty["amount"])?),
        "text" => Field::Text(number(&ty["maxBytes"])),
        "enum" => {
            let values = ty["values"].as_array().map_or(&[][..], Vec::as_slice);
            Field::Enum(
                values
                    .iter()
                    .map(|value| text(value, "an enum value"))
                    .collect::<Result<_, _>>()?,
            )
        }
        "option" => Field::Option(Box::new(field(&ty["inner"])?)),
        "list" => Field::List(Box::new(field(&ty["elem"])?), number(&ty["maxLen"])),
        "record" => {
            let mut members = Fields::new();
            for (name, member) in entries(&ty["members"]) {
                members.insert(name.clone(), field(member)?);
            }
            Field::Record(members)
        }
        other => return Err(format!("client schema: unknown core type kind {other:?}")),
    })
}

fn link_field(link: &Value) -> Result<Field, String> {
    let target = text(&link["target"], "a link target")?;
    let cardinality = &link["cardinality"];
    Ok(if cardinality["to"] == "many" {
        Field::Link("links".to_owned(), target)
    } else if cardinality["required"] == true {
        Field::Link("link".to_owned(), target)
    } else {
        Field::Option(Box::new(Field::Link("link".to_owned(), target)))
    })
}

/// `JSON.stringify` of a string.
fn quote(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// `JSON.stringify` of one field, members in the client's key order.
fn literal(field: &Field) -> String {
    let bounds = |b: &Bounds| {
        format!(
            "\"scale\":{},\"lo\":{},\"hi\":{}",
            b.scale,
            quote(&b.lo),
            quote(&b.hi)
        )
    };
    match field {
        Field::Plain(kind) => format!("{{\"kind\":{}}}", quote(kind)),
        Field::Int(lo, hi) => format!("{{\"kind\":\"int\",\"lo\":{lo},\"hi\":{hi}}}"),
        Field::Decimal(b) => format!("{{\"kind\":\"decimal\",{}}}", bounds(b)),
        Field::Quantity(b) => format!("{{\"kind\":\"quantity\",\"amount\":{{{}}}}}", bounds(b)),
        Field::Text(max) => format!("{{\"kind\":\"text\",\"maxBytes\":{max}}}"),
        Field::Enum(values) => {
            let values: Vec<String> = values.iter().map(|value| quote(value)).collect();
            format!("{{\"kind\":\"enum\",\"values\":[{}]}}", values.join(","))
        }
        Field::Option(inner) => format!("{{\"kind\":\"option\",\"inner\":{}}}", literal(inner)),
        Field::List(elem, max) => {
            format!(
                "{{\"kind\":\"list\",\"elem\":{},\"maxLen\":{max}}}",
                literal(elem)
            )
        }
        Field::Record(members) => {
            format!(
                "{{\"kind\":\"record\",\"members\":{}}}",
                fields_literal(members)
            )
        }
        Field::Link(kind, target) => {
            format!("{{\"kind\":{},\"target\":{}}}", quote(kind), quote(target))
        }
    }
}

fn fields_literal(fields: &Fields) -> String {
    let members: Vec<String> = fields
        .iter()
        .map(|(name, field)| format!("{}:{}", quote(name), literal(field)))
        .collect();
    format!("{{{}}}", members.join(","))
}

/// The TypeScript type of a decoded field; records the brand types it needs.
fn type_of(field: &Field, uses: &mut BTreeSet<&'static str>) -> String {
    match field {
        Field::Plain(kind) => match kind.as_str() {
            "bool" => "boolean".to_owned(),
            "date" => {
                uses.insert("CalendarDate");
                "CalendarDate".to_owned()
            }
            "json-ext" => "unknown".to_owned(),
            _ => "string".to_owned(),
        },
        Field::Int(..) => "number".to_owned(),
        Field::Decimal(_) | Field::Quantity(_) => {
            uses.insert("Decimal");
            "Decimal".to_owned()
        }
        Field::Text(_) => "string".to_owned(),
        Field::Enum(values) if values.is_empty() => "never".to_owned(),
        Field::Enum(values) => {
            let sorted: BTreeSet<String> = values.iter().map(|value| quote(value)).collect();
            sorted.into_iter().collect::<Vec<_>>().join(" | ")
        }
        Field::Option(inner) => format!("{} | null", type_of(inner, uses)),
        Field::List(elem, _) => format!("ReadonlyArray<{}>", type_of(elem, uses)),
        Field::Record(members) => {
            let members: Vec<String> = members
                .iter()
                .map(|(name, member)| format!("readonly {}: {}", key(name), type_of(member, uses)))
                .collect();
            format!("{{ {} }}", members.join("; "))
        }
        Field::Link(kind, target) => {
            uses.insert("ObjectId");
            if kind == "links" {
                format!("ReadonlyArray<ObjectId<{}>>", quote(target))
            } else {
                format!("ObjectId<{}>", quote(target))
            }
        }
    }
}

fn shape(fields: &Fields, uses: &mut BTreeSet<&'static str>, indent: &str) -> String {
    marked_shape(fields, &BTreeMap::new(), uses, indent)
}

/// The members of `fields`, each marked one preceded by a `JSDoc` line naming its markings.
fn marked_shape(
    fields: &Fields,
    markings: &BTreeMap<String, Vec<String>>,
    uses: &mut BTreeSet<&'static str>,
    indent: &str,
) -> String {
    let lines: Vec<String> = fields
        .iter()
        .map(|(name, field)| {
            let member = format!("{indent}readonly {}: {}", key(name), type_of(field, uses));
            match markings.get(name) {
                Some(marks) => {
                    let marks: Vec<String> = marks.iter().map(|mark| format!("`{mark}`")).collect();
                    format!(
                        "{indent}/** Marked {}: masked unless the caller may reveal it. */\n{member}",
                        marks.join(", ")
                    )
                }
                None => member,
            }
        })
        .collect();
    lines.join("\n")
}

fn render_object(name: &str, object: &Object, uses: &mut BTreeSet<&'static str>) -> String {
    let local = pascal(local_name(name));
    let type_name = quote(name);
    let row = format!(
        "/** A decoded `{name}` row. */\nexport interface {local}Row {{\n{}\n}}\n\n",
        marked_shape(&object.fields, &object.markings, uses, "  ")
    );
    let codec = format!(
        "/** `{name}`: its branded id codec and row decoder. */\nexport const {local} = {{\n  id: objectIdOf({type_name}),\n  decoder: objectDecoder<{local}Row, {type_name}>({type_name}, {}),\n}} as const",
        fields_literal(&object.fields)
    );
    row + &codec
}

/// The union of every refusal `id` may raise, each with its typed payload.
fn render_refusals(id: &str, action: &Action, uses: &mut BTreeSet<&'static str>) -> String {
    let local = pascal(local_name(id));
    let doc = format!(
        "/** Every refusal `{id}` may raise, with its typed payload. */\nexport type {local}Refusal ="
    );
    if action.refusals.is_empty() {
        return format!("{doc} never");
    }
    let arms: Vec<String> = action
        .refusals
        .iter()
        .map(|(code, payload)| {
            if payload.is_empty() {
                format!("  | {{ readonly code: {} }}", quote(code))
            } else {
                let members = type_of(&Field::Record(payload.clone()), uses);
                format!(
                    "  | {{ readonly code: {}; readonly payload: {members} }}",
                    quote(code)
                )
            }
        })
        .collect();
    format!("{doc}\n{}", arms.join("\n"))
}

fn render_action(id: &str, action: &Action, uses: &mut BTreeSet<&'static str>) -> String {
    let local = pascal(local_name(id));
    let ids: Fields = action
        .ids
        .iter()
        .map(|(name, target)| (name.clone(), Field::Link("link".to_owned(), target.clone())))
        .collect();
    let ids_literal: Vec<String> = action
        .ids
        .iter()
        .map(|(name, target)| format!("{}:{}", quote(name), quote(target)))
        .collect();
    let action_quoted = quote(id);
    let call = format!(
        "/** A `{id}` call: the id of every bound object and the checked input. */\nexport interface {local}Call {{\n  readonly ids: {{\n{}\n  }}\n  readonly input: {{\n{}\n  }}\n}}\n\n",
        shape(&ids, uses, "    "),
        shape(&action.input, uses, "    "),
    );
    let refusals = render_refusals(id, action, uses);
    let payloads: Vec<String> = action
        .refusals
        .iter()
        .map(|(code, payload)| format!("{}:{}", quote(code), fields_literal(payload)))
        .collect();
    let name = camel(local_name(id));
    let caller = format!(
        "/** The typed caller of `{id}`; `{name}.refused(refusal)` narrows a refusal to `{local}Refusal`. */\nexport const {name} = actionCaller<{local}Call, unknown, {action_quoted}, {local}Refusal>({action_quoted}, {{{}}}, {}, {{{}}})",
        ids_literal.join(","),
        fields_literal(&action.input),
        payloads.join(","),
    );
    format!("{call}{refusals}\n\n{caller}")
}

fn local_name(qualified: &str) -> &str {
    qualified
        .rsplit_once('.')
        .map_or(qualified, |(_, local)| local)
}

/// `name` with each leading, `_`- or `.`-led ASCII alphanumeric capitalized and its separator dropped.
fn pascal(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars().peekable();
    let lead = |c: char| c.is_ascii_alphanumeric();
    if let Some(&first) = chars.peek()
        && lead(first)
    {
        out.push(first.to_ascii_uppercase());
        chars.next();
    }
    while let Some(c) = chars.next() {
        if let Some(&next) = chars.peek()
            && (c == '_' || c == '.')
            && lead(next)
        {
            out.push(next.to_ascii_uppercase());
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

fn camel(name: &str) -> String {
    let out = pascal(name);
    let mut chars = out.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_lowercase().to_string() + chars.as_str()
    })
}

/// A bare property key when `name` is an identifier, else its JSON string.
fn key(name: &str) -> String {
    let mut chars = name.chars();
    let ident = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident { name.to_owned() } else { quote(name) }
}

#[cfg(test)]
#[rustfmt::skip]
#[test]
fn render_client_refuses_unsafe_names_renders_an_empty_module_and_types_refusals() {
    let slot = |body: Value| serde_json::json!({"payload": {"extensions": {"norn.v2/1.0.0": body}}});
    for (object, action, from, refused) in [("a.Item", "a.item.close", "m.ts", false), ("a.b.Item", "a.b.close_item", "m.ts", false), ("a.Item", "b.item", "m.ts", false), ("a.It*/em", "a.close", "m.ts", true), ("a.Item", "a.delete", "m.ts", true), ("a.ItemCall", "b.item", "m.ts", true), ("a.Decimal", "a.close", "m.ts", true), ("a.Item", "a.close", "m\u{2028}.ts", true), ("a.ItemRefusal", "b.item", "m.ts", true)] {
        assert!(render_client(&[slot(serde_json::json!({"object": {"name": object}})), slot(serde_json::json!({"action": {"contract": {"actionId": action}}}))], from).map_or(refused, |m| !refused && !m.contains("export interface B.") && m.contains("export interface ItemRow")), "{object} {action}");
    }
    assert!(render_client(&[], "m.ts").is_ok_and(|module| module.ends_with("\nexport {}\n")) && render_client(&[slot(serde_json::json!({"action": {"contract": {"actionId": "a.close"}, "refusals": ["a.busy", "a.short"]}, "refusals": [{"code": "a.short", "payload": {"qty": {"kind": "int", "lo": 0, "hi": 9}}}]}))], "m.ts").is_ok_and(|m| m.contains("export type CloseRefusal =\n  | { readonly code: \"a.busy\" }\n  | { readonly code: \"a.short\"; readonly payload: { readonly qty: number } }\n")));
}
