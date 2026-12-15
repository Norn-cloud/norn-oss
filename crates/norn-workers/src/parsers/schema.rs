use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlparser::{ast::Statement, dialect::GenericDialect, parser::Parser};

use crate::{LossKind, Parsed, Result, ResultExt as _, invalid, limit_input, loss};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchemaFormat {
    SqlDdl,
    OpenApiJson,
    OpenApiYaml,
    JsonSchema,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceSchemaIr {
    pub dialect: String,
    pub definitions: Vec<SourceDefinition>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceDefinition {
    pub name: String,
    pub shape: Value,
}

/// Read schema definitions without resolving network references or executing DDL.
pub fn parse(bytes: &[u8], format: SchemaFormat) -> Result<Parsed<SourceSchemaIr>> {
    limit_input(bytes)?;
    let input = std::str::from_utf8(bytes).or_invalid("schema UTF-8")?;
    let mut losses = Vec::new();
    let (dialect, definitions) = match format {
        SchemaFormat::SqlDdl => {
            let statements = Parser::parse_sql(&GenericDialect {}, input).or_invalid("SQL DDL")?;
            let mut definitions = Vec::new();
            for statement in statements {
                if let Statement::CreateTable(table) = statement {
                    let name = table.name.to_string();
                    let columns = table.columns.iter().map(|column| serde_json::json!({
                        "name": column.name.to_string(),
                        "type": column.data_type.to_string(),
                        "options": column.options.iter().map(ToString::to_string).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>();
                    definitions.push(SourceDefinition {
                        name,
                        shape: serde_json::json!({
                            "columns": columns, "ddl": Statement::CreateTable(table).to_string()
                        }),
                    });
                } else {
                    losses.push(loss(
                        LossKind::UnsupportedContent,
                        "SQL DDL",
                        "only CREATE TABLE statements are lowered",
                    ));
                }
            }
            ("sql", definitions)
        }
        SchemaFormat::OpenApiJson | SchemaFormat::OpenApiYaml => {
            let shape: Value = if format == SchemaFormat::OpenApiJson {
                serde_json::from_str(input).or_invalid("OpenAPI JSON")?
            } else {
                yaml_serde::from_str(input).or_invalid("OpenAPI YAML")?
            };
            oas3::Spec::deserialize(&shape).or_invalid("OpenAPI")?;
            (
                "openapi",
                vec![SourceDefinition {
                    name: "openapi".into(),
                    shape,
                }],
            )
        }
        SchemaFormat::JsonSchema => {
            let shape: Value = serde_json::from_str(input).or_invalid("JSON Schema")?;
            if !shape.is_object() && !shape.is_boolean() {
                return Err(invalid(
                    "JSON Schema",
                    "expected an object or boolean schema",
                ));
            }
            (
                "json-schema",
                vec![SourceDefinition {
                    name: "$".into(),
                    shape,
                }],
            )
        }
    };
    Ok(Parsed::new(
        bytes,
        SourceSchemaIr {
            dialect: dialect.to_owned(),
            definitions,
        },
        losses,
    ))
}
