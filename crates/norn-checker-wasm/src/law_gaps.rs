use crate::analysis::parse_proof_context;
use crate::checker::{AbiError, envelopes_or_invalid, parse_array};
use norn_checker::{EntityArtifactSetContext, TenantLayer};

pub fn law_gaps_with_context_json(
    artifacts_json: &str,
    context_json: &str,
    limit: usize,
) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let context = parse_proof_context(context_json)?;
    let base = envelopes_or_invalid("context.base", &context.base)?;
    let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let set_context = EntityArtifactSetContext {
        registry: &context.registry,
        base: &base,
        tenant,
    };
    let report = norn_checker::v2_ext::law_gaps_with_context(&envelopes, &set_context, limit);
    Ok(crate::abi_json(report))
}
