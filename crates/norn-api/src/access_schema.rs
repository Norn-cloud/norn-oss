use std::collections::BTreeMap;
use std::sync::Arc;

use norn_ir::access::AccessIr;
use norn_ir::{ActionRoot, InterfaceDef, ObjectTypeDef, PropertyTypeDef};
use norn_kernel::authz::cedar_projection::{
    CedarAttribute, CedarPrincipalAttribute, CedarSchemaProjection,
    project_cedar_schema_with_catalog, project_cedar_schema_with_catalog_and_principal_attributes,
    project_host_access_schema,
};
use norn_kernel::authz::{AuthzError, AuthzSchema};

pub(crate) type ScalarAttributes = BTreeMap<String, BTreeMap<String, CedarAttribute>>;
type PrincipalAttributes = BTreeMap<String, CedarPrincipalAttribute>;

pub(crate) struct ProjectedSchema {
    pub(crate) projection: CedarSchemaProjection,
    pub(crate) schema: AuthzSchema,
    pub(crate) scalars: Arc<ScalarAttributes>,
}

pub(crate) struct AccessSchemas<'a> {
    types: &'a [ObjectTypeDef],
    interfaces: &'a [InterfaceDef],
    property_types: &'a [PropertyTypeDef],
    actions: &'a [ActionRoot],
    plain: CedarSchemaProjection,
    scalars: Arc<ScalarAttributes>,
    host: String,
    by_principal: BTreeMap<PrincipalAttributes, Arc<ProjectedSchema>>,
}

impl<'a> AccessSchemas<'a> {
    pub(crate) fn new(
        types: &'a [ObjectTypeDef],
        interfaces: &'a [InterfaceDef],
        property_types: &'a [PropertyTypeDef],
        actions: &'a [ActionRoot],
    ) -> Self {
        let plain = project_cedar_schema_with_catalog(types, interfaces, property_types, actions);
        Self {
            types,
            interfaces,
            property_types,
            actions,
            scalars: Arc::new(scalar_attributes(&plain)),
            plain,
            host: project_host_access_schema(types),
            by_principal: BTreeMap::new(),
        }
    }

    pub(crate) const fn plain(&self) -> &CedarSchemaProjection {
        &self.plain
    }

    pub(crate) fn scalars(&self) -> Arc<ScalarAttributes> {
        Arc::clone(&self.scalars)
    }

    pub(crate) fn for_principal(
        &mut self,
        principal: &PrincipalAttributes,
    ) -> Result<Arc<ProjectedSchema>, AuthzError> {
        if let Some(shared) = self.by_principal.get(principal) {
            return Ok(Arc::clone(shared));
        }
        let (projection, scalars) = if principal.is_empty() {
            (self.plain.clone(), Arc::clone(&self.scalars))
        } else {
            let projection = project_cedar_schema_with_catalog_and_principal_attributes(
                self.types,
                self.interfaces,
                self.property_types,
                self.actions,
                principal,
            );
            let scalars = Arc::new(scalar_attributes(&projection));
            (projection, scalars)
        };
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &self.host])?;
        let shared = Arc::new(ProjectedSchema {
            projection,
            schema,
            scalars,
        });
        self.by_principal
            .insert(principal.clone(), Arc::clone(&shared));
        Ok(shared)
    }
}

type Compile<'a, T, E> = fn(&mut AccessSchemas<'a>, &[AccessIr]) -> Result<T, E>;

pub(crate) struct RulesOnce<'s, 'a, T, E> {
    schemas: &'s mut AccessSchemas<'a>,
    compile: Compile<'a, T, E>,
    compiled: Vec<(Vec<AccessIr>, Arc<T>)>,
}

impl<'s, 'a, T, E> RulesOnce<'s, 'a, T, E> {
    pub(crate) const fn over(
        schemas: &'s mut AccessSchemas<'a>,
        compile: Compile<'a, T, E>,
    ) -> Self {
        Self {
            schemas,
            compile,
            compiled: Vec::new(),
        }
    }

    pub(crate) fn compile(&mut self, rules: Vec<AccessIr>) -> Result<Arc<T>, E> {
        if let Some((_, same)) = self.compiled.iter().find(|(known, _)| *known == rules) {
            return Ok(Arc::clone(same));
        }
        let compiled = Arc::new((self.compile)(self.schemas, &rules)?);
        self.compiled.push((rules, Arc::clone(&compiled)));
        Ok(compiled)
    }
}

fn scalar_attributes(projection: &CedarSchemaProjection) -> ScalarAttributes {
    projection
        .attributes
        .iter()
        .map(|(object_type, attributes)| {
            let scalar = attributes
                .iter()
                .filter(|(_, kind)| {
                    matches!(
                        kind,
                        CedarAttribute::Bool | CedarAttribute::Long | CedarAttribute::String
                    )
                })
                .map(|(name, kind)| (name.clone(), *kind))
                .collect();
            (object_type.clone(), scalar)
        })
        .collect()
}
