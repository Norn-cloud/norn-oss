use super::{Guard, Inputs, Metadata, Path, Violation, policy};

pub(super) fn check_soundness_guard(
    id: Guard,
    root: &Path,
    files: &[crate::workspace_files::Entry],
) -> Result<Vec<Violation>, String> {
    if id == Guard::ActorLinkReadBoundary {
        crate::soundness_guards::check_actor_link_read_boundary(root, files)
    } else if id == Guard::NoPreconditionErrorCoercion {
        crate::soundness_guards::check_no_precondition_error_coercion(root)
    } else if id == Guard::ObligationsSubtypeWriterMatch {
        crate::soundness_guards::check_obligations_subtype_writer_match(root, files)
    } else if id == Guard::VerusManifest {
        crate::soundness_guards::check_verus_manifest(root, files)
    } else if id == Guard::V2ArtifactParity {
        crate::v2_artifact_parity::check(root)
    } else if id == Guard::NoHardcodedLocaleMaps {
        crate::locale_maps::check(root, files)
    } else if id == Guard::ProofPins {
        crate::proofs::check(root)
    } else if id == Guard::HegelOnlyProperties {
        crate::property_tools::check(root, files)
    } else {
        Ok(Vec::new())
    }
}

pub(super) fn check_zen_guard(
    id: Guard,
    root: &Path,
    inputs: &Inputs<'_>,
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let metadata = inputs.metadata;
    if id == Guard::ZenPin {
        let skip = metadata.is_none().then_some("resolved zen dependency");
        Ok((policy::zen_vendor(root, metadata)?, skip))
    } else {
        let skip = metadata.is_none().then_some("resolved zen consumers");
        Ok((
            policy::zen_provenance(root, inputs.members, metadata)?,
            skip,
        ))
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only resolved dependency guards reach this function"
)]
pub(super) fn check_dependencies(
    id: Guard,
    metadata: Option<&Metadata>,
    root: &Path,
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let Some(metadata) = metadata else {
        return match id {
            Guard::SkeletonDependencies => Ok((
                crate::check_declared_dependencies(root)?,
                Some("transitive dependency graph and resolved vendored paths"),
            )),
            _ => Ok((Vec::new(), Some("resolved dependency graph"))),
        };
    };
    let findings = match id {
        Guard::SkeletonDependencies => crate::check_dependencies(metadata),
        Guard::AscentNoClock => crate::ascent::check(metadata),
        Guard::Ring0Io => policy::ring0_io(metadata)?,
        _ => return Err("unknown dependency guard".to_owned()),
    };
    Ok((findings, None))
}
