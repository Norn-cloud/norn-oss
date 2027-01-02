use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::envelope::EXTENSION_KEY;

#[derive(Clone)]
enum Field {
    Plain(String),
    Int(String, String),
    Count {
        root: String,
        lo: String,
        hi: String,
    },
    Decimal(Bounds),
    Quantity(Bounds),
    Text(u64),
    Prose(u64),
    Personal(u64),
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
    links: Fields,
    markings: BTreeMap<String, Vec<String>>,
    consumption: usize,
}

struct Action {
    local: String,
    ids: Vec<(String, String)>,
    input: Fields,
    refusals: BTreeMap<String, Fields>,
    consumes: Vec<String>,
    confirmation: usize,
    review_subject: Option<String>,
}

const CONSUMPTION: [&str; 3] = ["unrestricted", "affine", "linear"];

const CONFIRMATION: [&str; 3] = ["none", "click", "typed"];

struct View {
    fields: Fields,
    default_limit: u64,
    max_limit: u64,
}

const RESERVED: &str = "arguments await break case catch class const continue debugger default \
    delete do else enum eval export extends false finally for function if implements import in \
    instanceof interface let new null package private protected public return static super switch \
    this throw true try typeof var void while with yield";

const IMPORTED: &str =
    "actionCaller objectDecoder objectIdOf viewQuery CalendarDate Decimal Masked ObjectId RowCount";

#[allow(
    clippy::too_many_lines,
    reason = "existing v2 client renderer preserved intact"
)]
pub fn render_client(artifacts: &[Value], from: &str) -> Result<String, String> {
    if from.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err("client schema: the module name holds a line terminator".to_owned());
    }
    let mut objects: BTreeMap<String, Object> = BTreeMap::new();
    let mut actions: BTreeMap<String, Action> = BTreeMap::new();
    let mut views: BTreeMap<String, View> = BTreeMap::new();
    let personal = personal_properties(artifacts)?;
    for artifact in artifacts {
        let Some(payload) = artifact.get("payload") else {
            continue;
        };
        let Some(extension) = payload
            .get("extensions")
            .and_then(|extensions| extensions.get(EXTENSION_KEY))
        else {
            continue;
        };
        for view in extension["views"].as_array().map_or(&[][..], Vec::as_slice) {
            let mut fields = Fields::new();
            for column in view["select"].as_array().map_or(&[][..], Vec::as_slice) {
                let mut ty = field(&column["ty"])?;
                if column.get("value").is_some_and(|value| {
                    value.get("kind").and_then(Value::as_str) == Some("aggregate")
                        && value.get("fun").and_then(Value::as_str) == Some("count")
                }) {
                    let Field::Int(lo, hi) = ty else {
                        return Err("client schema: row count must be an integer".to_owned());
                    };
                    ty = Field::Count {
                        root: text(&view["from"], "the counted object type")?,
                        lo,
                        hi,
                    };
                }
                let of = column
                    .pointer("/value/path/property")
                    .and_then(Value::as_str);
                if let Some(max) = view["from"]
                    .as_str()
                    .zip(of)
                    .and_then(|(from, property)| personal.get(&(from, property)))
                {
                    ty = Field::Personal(*max);
                }
                fields.insert(text(&column["name"], "a view column")?, ty);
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
                let mut ty = field(&property["type"])?;
                if property["prose"] == true {
                    ty = prose(ty);
                }
                if let Some(max) = personal.get(&(name.as_str(), id.as_str())) {
                    ty = Field::Personal(*max);
                }
                fields.insert(id.clone(), ty);
                let marks = strings(&property["markings"], "a marking")?;
                if !marks.is_empty() {
                    markings.insert(id.clone(), marks);
                }
            }
            let mut links = Fields::new();
            for (id, link) in entries(&object["links"]) {
                links.insert(id.clone(), link_field(link)?);
            }
            let consumption = object["consumption"]
                .as_str()
                .map_or(Ok(0), consumption_rank)?;
            objects.insert(
                name,
                Object {
                    fields,
                    links,
                    markings,
                    consumption,
                },
            );
        } else if let Some(action) = extension.get("action") {
            let contract = &action["contract"];
            let bindings = contract["bindings"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            let mut ids = Vec::new();
            let mut consumes = Vec::new();
            for mode in ["consume", "pin", "produce"] {
                for binding in bindings.iter().filter(|binding| binding["mode"] == mode) {
                    let name = text(&binding["name"], "a binding")?;
                    let object_type = text(&binding["objectType"], "a binding type")?;
                    if mode == "consume" {
                        consumes.push(object_type.clone());
                    }
                    ids.push((name, object_type));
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
            let effects = non_empty(&extension["quantityEffects"])
                || non_empty(&action["commands"])
                || has_money(action)
                || has_money(payload);
            let typed = is_typed_ui(action) || is_typed_ui(payload);
            let id = text(&contract["actionId"], "an action id")?;
            let local = ids
                .first()
                .filter(|_| extension.get("proseEdit").is_some())
                .and_then(|(_, object_type)| object_type.rsplit_once('.'))
                .and_then(|(namespace, _)| id.strip_prefix(namespace)?.strip_prefix('.'))
                .unwrap_or_else(|| local_name(&id))
                .to_owned();
            actions.insert(
                id,
                Action {
                    local,
                    ids,
                    input,
                    refusals,
                    consumes,
                    review_subject: action
                        .pointer("/review/subjectType")
                        .map(|v| text(v, "review subject"))
                        .transpose()?,
                    confirmation: if typed { 2 } else { usize::from(effects) },
                },
            );
        }
    }
    let mut exports = BTreeSet::new();
    for name in objects.keys() {
        let local = pascal(local_name(checked(name)?));
        exports_once(&mut exports, [format!("{local}Row"), local])?;
    }
    for (id, action) in &actions {
        checked(id)?;
        let local = action.local.as_str();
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
    let mut docs = Vec::new();
    for (name, object) in &objects {
        let local = pascal(local_name(name));
        docs.push(format!(
            "  readonly {local}Row: \"A decoded `{name}` row.\""
        ));
        for (field, marks) in &object.markings {
            let path = quote(&format!("{local}Row.{field}"));
            let labels = marks
                .iter()
                .map(|mark| format!("`{mark}`"))
                .collect::<Vec<_>>()
                .join(", ");
            docs.push(format!(
                "  readonly {path}: \"Marked {labels}: masked unless the caller may reveal it.\""
            ));
        }
        docs.push(format!(
            "  readonly {local}: \"`{name}`: its branded id codec and row decoder.\""
        ));
        sections.push(render_object(name, object, &mut uses));
    }
    for (id, action) in &actions {
        let local = pascal(&action.local);
        let name = camel(&action.local);
        docs.push(format!("  readonly {local}Call: \"A `{id}` call: the id of every bound object and the checked input.\""));
        docs.push(format!(
            "  readonly {local}Refusal: \"Every refusal `{id}` may raise, with its typed payload.\""
        ));
        docs.push(format!("  readonly {name}: \"The typed caller of `{id}`; `{name}.refused(refusal)` narrows a refusal to `{local}Refusal`.\""));
        sections.push(render_action(id, action, &objects, &mut uses));
    }
    for (id, view) in &views {
        docs.push(format!(
            "  readonly {}ViewRow: \"A row of view `{id}`.\"",
            pascal(local_name(id))
        ));
        sections.push(format!(
            "export interface {}ViewRow {{\n{}\n}}",
            pascal(local_name(id)),
            shape(&view.fields, &mut uses, "  ")
        ));
    }
    if !views.is_empty() {
        docs.push(
            "  readonly view: \"Every view's typed query: `view.<name>({ limit })`.\"".to_owned(),
        );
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
            "export const view = {{\n{}\n}} as const",
            queries.join("\n")
        ));
    }
    if !docs.is_empty() {
        sections.insert(
            0,
            format!("export type $NornDocs = {{\n{}\n}}", docs.join("\n")),
        );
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
    let header = quote(&format!(
        "@generated by norn-ts codegen v2 from {from}; regenerate, do not edit. sha256:{digest:x}"
    ));
    Ok(format!("export type $NornGenerated = {header}\n{body}"))
}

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

fn consumption_rank(mode: &str) -> Result<usize, String> {
    CONSUMPTION
        .iter()
        .position(|known| *known == mode)
        .ok_or_else(|| format!("client schema: unknown consumption mode {mode:?}"))
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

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
        "int" => {
            let norn_ir::v2::ty::CoreType::Int(range) = serde_json::from_value(ty.clone())
                .map_err(|error| format!("client schema integer bounds: {error}"))?
            else {
                return Err("client schema requires an integer".to_owned());
            };
            if range.lo > range.hi {
                return Err("client schema integer bounds are inverted".to_owned());
            }
            Field::Int(ty["lo"].to_string(), ty["hi"].to_string())
        }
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

fn personal_properties(artifacts: &[Value]) -> Result<BTreeMap<(&str, &str), u64>, String> {
    let mut out = BTreeMap::new();
    for artifact in artifacts {
        let Some(object) = artifact
            .get("payload")
            .and_then(|payload| payload.get("extensions")?.get(EXTENSION_KEY)?.get("object"))
        else {
            continue;
        };
        for (id, property) in entries(&object["properties"]) {
            let Some(stated) = property.get("personal") else {
                continue;
            };
            let name = object["name"]
                .as_str()
                .ok_or("client schema: an object name must be text")?;
            let max = stated["maxBytes"]
                .as_u64()
                .ok_or("client schema: personal text needs its maxBytes")?;
            out.insert((name, id.as_str()), max);
        }
    }
    Ok(out)
}

fn prose(field: Field) -> Field {
    match field {
        Field::Text(max) => Field::Prose(max),
        Field::Option(inner) => Field::Option(Box::new(prose(*inner))),
        other @ (Field::Plain(_)
        | Field::Int(..)
        | Field::Count { .. }
        | Field::Decimal(_)
        | Field::Quantity(_)
        | Field::Prose(_)
        | Field::Personal(_)
        | Field::Enum(_)
        | Field::List(..)
        | Field::Record(_)
        | Field::Link(..)) => other,
    }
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

fn quote(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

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
        Field::Count { root, lo, hi } => format!(
            "{{\"kind\":\"int\",\"lo\":{lo},\"hi\":{hi},\"rowType\":{}}}",
            quote(root)
        ),
        Field::Decimal(b) => format!("{{\"kind\":\"decimal\",{}}}", bounds(b)),
        Field::Quantity(b) => format!("{{\"kind\":\"quantity\",\"amount\":{{{}}}}}", bounds(b)),
        Field::Text(max) => format!("{{\"kind\":\"text\",\"maxBytes\":{max}}}"),
        Field::Prose(max) => {
            format!("{{\"kind\":\"text\",\"maxBytes\":{max},\"prose\":true}}")
        }
        Field::Personal(max) => format!("{{\"kind\":\"personal\",\"maxBytes\":{max}}}"),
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
        Field::Count { root, .. } => {
            uses.insert("RowCount");
            format!("RowCount<{}>", quote(root))
        }
        Field::Decimal(_) | Field::Quantity(_) => {
            uses.insert("Decimal");
            "Decimal".to_owned()
        }
        Field::Text(_) | Field::Prose(_) => "string".to_owned(),
        Field::Personal(_) => {
            uses.insert("PersonalText");
            "PersonalText".to_owned()
        }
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

fn marked_shape(
    fields: &Fields,
    markings: &BTreeMap<String, Vec<String>>,
    uses: &mut BTreeSet<&'static str>,
    indent: &str,
) -> String {
    let lines: Vec<String> = fields
        .iter()
        .map(|(name, field)| {
            let ty = type_of(field, uses);
            if !markings.contains_key(name) {
                return format!("{indent}readonly {}: {ty}", key(name));
            }
            uses.insert("Masked");
            format!("{indent}readonly {}: Masked<{ty}>", key(name))
        })
        .collect();
    lines.join("\n")
}

fn render_object(name: &str, object: &Object, uses: &mut BTreeSet<&'static str>) -> String {
    let local = pascal(local_name(name));
    let type_name = quote(name);
    let row = format!(
        "export interface {local}Row {{\n{}\n}}\n\n",
        marked_shape(&object.fields, &object.markings, uses, "  ")
    );
    let marked: Vec<String> = object
        .markings
        .iter()
        .map(|(property, marks)| {
            let marks: Vec<String> = marks.iter().map(|mark| quote(mark)).collect();
            format!("{}:[{}]", quote(property), marks.join(","))
        })
        .collect();
    let markings = if marked.is_empty() {
        String::new()
    } else {
        format!(", {{{}}}", marked.join(","))
    };
    let links = if object.links.is_empty() {
        String::new()
    } else {
        format!("\n  links: {},", fields_literal(&object.links))
    };
    let codec = format!(
        "export const {local} = {{\n  id: objectIdOf({type_name}),{links}\n  decoder: objectDecoder<{local}Row, {type_name}>({type_name}, {}{markings}),\n}} as const",
        fields_literal(&object.fields)
    );
    row + &codec
}

fn render_refusals(action: &Action, uses: &mut BTreeSet<&'static str>) -> String {
    let local = pascal(&action.local);
    let doc = format!("export type {local}Refusal =");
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

fn action_meta(action: &Action, objects: &BTreeMap<String, Object>) -> String {
    let consumption = action
        .consumes
        .iter()
        .filter_map(|object_type| objects.get(object_type))
        .map(|object| object.consumption)
        .max()
        .unwrap_or_default();
    let confirmation = if consumption > 0 {
        action.confirmation.max(1)
    } else {
        action.confirmation
    };
    let review = action
        .review_subject
        .as_ref()
        .map_or_default(|name| format!(",\"reviewSubject\":{}", quote(name)));
    format!(
        "{{\"consumption\":{},\"requiredConfirmation\":{}{review}}}",
        quote(CONSUMPTION.get(consumption).copied().unwrap_or_default()),
        quote(CONFIRMATION.get(confirmation).copied().unwrap_or_default())
    )
}

fn render_action(
    id: &str,
    action: &Action,
    objects: &BTreeMap<String, Object>,
    uses: &mut BTreeSet<&'static str>,
) -> String {
    let local = pascal(&action.local);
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
        "export interface {local}Call {{\n  readonly ids: {{\n{}\n  }}\n  readonly input: {{\n{}\n  }}\n}}\n\n",
        shape(&ids, uses, "    "),
        shape(&action.input, uses, "    "),
    );
    let refusals = render_refusals(action, uses);
    let payloads: Vec<String> = action
        .refusals
        .iter()
        .map(|(code, payload)| format!("{}:{}", quote(code), fields_literal(payload)))
        .collect();
    let name = camel(&action.local);
    let caller = format!(
        "export const {name} = actionCaller<{local}Call, unknown, {action_quoted}, {local}Refusal>({action_quoted}, {{{}}}, {}, {{{}}}, {})",
        ids_literal.join(","),
        fields_literal(&action.input),
        payloads.join(","),
        action_meta(action, objects),
    );
    format!("{call}{refusals}\n\n{caller}")
}

fn local_name(qualified: &str) -> &str {
    qualified
        .rsplit_once('.')
        .map_or(qualified, |(_, local)| local)
}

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

fn non_empty(value: &Value) -> bool {
    value.as_array().is_some_and(|items| !items.is_empty())
}

fn has_money(root: &Value) -> bool {
    let Some(ui) = root.get("uiEffects") else {
        return false;
    };
    ui.get("money").is_some_and(non_empty)
}

fn is_typed_ui(root: &Value) -> bool {
    let Some(ui) = root.get("uiEffects") else {
        return false;
    };
    if ui.get("destructive") == Some(&Value::Bool(true))
        || ui.get("irreversible") == Some(&Value::Bool(true))
    {
        return true;
    }
    ui.as_array().is_some_and(|items| {
        items
            .iter()
            .any(|e| e == "destructive" || e == "irreversible")
    })
}

fn key(name: &str) -> String {
    let mut chars = name.chars();
    let ident = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident { name.to_owned() } else { quote(name) }
}

#[cfg(test)]
#[test]
fn render_client_refuses_unsafe_names_renders_an_empty_module_and_types_refusals() {
    use norn_testkit::hegel::{Database, Hegel, Settings, generators as gs};
    Hegel::new(|tc| {
        let generated = tc.draw(gs::from_regex("module[a-z]{3,8}[.]ts").fullmatch(true));
        let consumed: [bool; 4] = tc.draw(gs::arrays(gs::booleans()));
        let slot = |body: Value| serde_json::json!({"payload": {"extensions": {"norn.v2/1.0.0": body}}});
        for (object, action, from, refused) in [("a.Item", "a.item.close", "m.ts", false), ("a.b.Item", "a.b.close_item", "m.ts", false), ("a.Item", "b.item", "m.ts", false), ("a.It*/em", "a.close", "m.ts", true), ("a.Item", "a.delete", "m.ts", true), ("a.ItemCall", "b.item", "m.ts", true), ("a.Decimal", "a.close", "m.ts", true), ("a.Item", "a.close", "m\u{2028}.ts", true), ("a.ItemRefusal", "b.item", "m.ts", true)] {
            assert!(render_client(&[slot(serde_json::json!({"object": {"name": object}})), slot(serde_json::json!({"action": {"contract": {"actionId": action}}}))], &from.replace("m.ts",&generated)).map_or(refused, |m| !refused && !m.contains("export interface B.") && m.contains("export interface ItemRow")), "{object} {action}");
        }
        assert!(render_client(&[], "m.ts").is_ok_and(|module| module.ends_with("\nexport {}\n")) && render_client(&[slot(serde_json::json!({"action": {"contract": {"actionId": "a.close"}, "refusals": ["a.busy", "a.short"]}, "refusals": [{"code": "a.short", "payload": {"qty": {"kind": "int", "lo": 0, "hi": 9}}}]}))], "m.ts").is_ok_and(|m| m.contains("export type CloseRefusal =\n  | { readonly code: \"a.busy\" }\n  | { readonly code: \"a.short\"; readonly payload: { readonly qty: number } }\n")));
        let objects = [("a.Plain", "unrestricted"), ("a.Token", "affine"), ("a.Seal", "linear"), ("a.Odd", "shared")].map(|(name, consumption)| slot(serde_json::json!({"object": {"name": name, "consumption": consumption, "properties": {"cost": {"type": {"kind": "int", "lo": 0, "hi": 9}, "markings": ["a.secret"]}}}})));
        let bindings: Vec<_> = ["a.Plain", "a.Token", "a.Seal", "a.Missing"].into_iter().zip(consumed).enumerate()
            .map(|(i,(ty,take))| serde_json::json!({"name":format!("b{i}"),"mode":if take {"consume"} else {"pin"},"objectType":ty})).collect();
        let [_, affine, linear, _] = consumed;
        let consumption = if linear {"linear"} else if affine {"affine"} else {"unrestricted"};
        for effect in 0..8 {
            let mut doc = slot(serde_json::json!({"action":{"contract":{"actionId":"a.act","bindings":bindings}}}));
            let extension = &mut doc["payload"]["extensions"]["norn.v2/1.0.0"];
            match effect {
                1 => extension["action"]["commands"] = serde_json::json!([{}]),
                2 => extension["quantityEffects"] = serde_json::json!([{}]),
                3 => extension["action"]["uiEffects"] = serde_json::json!({"money":["EGP"]}),
                4 => doc["payload"]["uiEffects"] = serde_json::json!({"money":["EGP"]}),
                5 => extension["action"]["uiEffects"] = serde_json::json!({"destructive":true}),
                6 => extension["action"]["uiEffects"] = serde_json::json!(["irreversible"]),
                7 => doc["payload"]["uiEffects"] = serde_json::json!({"destructive":true}),
                _ => {}
            }
            let confirmation = if effect>=5 {"typed"} else if effect>0 || linear || affine {"click"} else {"none"};
            let docs = objects.iter().take(3).cloned().chain([doc]).collect::<Vec<_>>();
            assert!(render_client(&docs,&generated).is_ok_and(|m| m.ends_with(&format!(", {{\"consumption\":\"{consumption}\",\"requiredConfirmation\":\"{confirmation}\"}})\n")) && m.contains(", type Masked") && m.contains(r#"readonly "PlainRow.cost": "Marked `a.secret`:"#) && !m.contains("/**") && !m.starts_with("//") && m.contains("  readonly cost: Masked<number>\n") && m.contains(r#", {"cost":["a.secret"]}),"#)), "{bindings:?} {effect}");
        }
        assert!(render_client(&objects[3..], "m.ts").is_err_and(|error| error.contains("unknown consumption mode")));
    })
    .settings(Settings::new().test_cases(16).database(Database::Disabled))
    .run();
}
