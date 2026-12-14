use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use super::Pattern::{self, Exact, Prefix};
use crate::ScanError;
use crate::ci::cache::load_files;
use crate::workspace_policy::read;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exactness {
    Bytes,
    CanonicalBytes,
    TrimmedText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Anchor {
    RustTest(&'static str),
    Text(&'static str),
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cites {
    Basename,
    Text(&'static str),
}

pub(crate) struct Generator {
    pub(crate) name: &'static str,
    pub(crate) run: &'static str,
    pub(crate) owns: &'static [Pattern],
    pub(crate) oracle: &'static str,
    pub(crate) anchor: Anchor,
    pub(crate) cited_in: &'static str,
    pub(crate) cites: Cites,
    pub(crate) exactness: Exactness,
}

const CONSTITUTION_TEST: &str = "crates/norn-cell/tests/constitution.rs";
const CONSTITUTION: &str = "registry/core/src/constitution.rs";
const CLIENTS: &str = "scripts/ci/clients.sh";

#[rustfmt::skip]
pub(crate) const GENERATORS: &[Generator] = &[
    Generator {
        name: "norn-ir-function-schemas",
        run: "NORN_IR_UPDATE_PAYLOAD_SCHEMAS=1 cargo test -p norn-ir --test suites function_manifest",
        owns: &[
            Exact("crates/norn-ir/schema/function_manifest.schema.json"),
            Exact("crates/norn-ir/schema/function_invocation.schema.json"),
            Exact("crates/norn-ir/schema/function_receipt.schema.json"),
        ],
        oracle: "crates/norn-ir/tests/function_manifest.rs",
        anchor: Anchor::RustTest("function_manifest_schemas_are_checked_in_and_current"),
        cited_in: "crates/norn-ir/tests/function_manifest.rs",
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "norn-ir-mapping-schema",
        run: "NORN_IR_UPDATE_PAYLOAD_SCHEMAS=1 cargo test -p norn-ir --test suites mapping_ir",
        owns: &[Exact("crates/norn-ir/schema/mapping_ir.schema.json")],
        oracle: "crates/norn-ir/tests/mapping_ir.rs",
        anchor: Anchor::RustTest("mapping_ir_schema_is_checked_in_and_current"),
        cited_in: "crates/norn-ir/tests/mapping_ir.rs",
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "norn-ir-payload-schemas",
        run: "NORN_IR_UPDATE_PAYLOAD_SCHEMAS=1 cargo test -p norn-ir --test suites typed_payload_roots_schema",
        owns: &[Prefix("crates/norn-ir/schema/")],
        oracle: "crates/norn-ir/tests/typed_payload_roots_schema.rs",
        anchor: Anchor::RustTest("payload_root_schemas_are_checked_in_and_current"),
        cited_in: "crates/norn-ir/tests/typed_payload_roots_schema.rs",
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "norn-openapi",
        run: "norn openapi > sdks/openapi/norn-api.openapi.json",
        owns: &[Exact("sdks/openapi/norn-api.openapi.json")],
        oracle: CLIENTS,
        anchor: Anchor::Text("openapi > \"$upstream/norn-api.openapi.json\""),
        cited_in: CLIENTS,
        cites: Cites::Text("diff -u sdks/openapi/norn-api.openapi.json"),
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "norn-ir-sdk-envelope",
        run: "cp crates/norn-ir/schema/artifact_envelope.schema.json sdks/openapi/norn-ir.schemas.json",
        owns: &[Exact("sdks/openapi/norn-ir.schemas.json")],
        oracle: CLIENTS,
        anchor: Anchor::Text("cmp crates/norn-ir/schema/artifact_envelope.schema.json"),
        cited_in: CLIENTS,
        cites: Cites::Text("sdks/openapi/norn-ir.schemas.json"),
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "norn-cli-contract",
        run: "NORN_BLESS=1 cargo test -p norn-cli the_cli_contract_matches_its_snapshot",
        owns: &[Exact("crates/norn-cli/cli.contract.json")],
        oracle: "crates/norn-cli/src/cli_contract.rs",
        anchor: Anchor::RustTest("the_cli_contract_matches_its_snapshot"),
        cited_in: "crates/norn-cli/src/cli_contract.rs",
        cites: Cites::Basename,
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "norn-ts-diagnostics",
        run: "NORN_CHECKER_UPDATE_GOLDENS=1 cargo test -p norn-checker cli_diagnostics_match_the_compiled_registry",
        owns: &[Exact("tools/norn-ts/generated/diagnostics.json")],
        oracle: "crates/norn-checker/tests/code_registry.rs",
        anchor: Anchor::RustTest("cli_diagnostics_match_the_compiled_registry"),
        cited_in: "crates/norn-checker/tests/code_registry.rs",
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "norn-checker-completeness-schemas",
        run: "cargo run -p norn-checker --example completeness -- probe-schema|report-schema",
        owns: &[
            Exact("fixtures/completeness/probe.schema.json"),
            Exact("fixtures/completeness/report.schema.json"),
        ],
        oracle: "crates/norn-checker/tests/completeness.rs",
        anchor: Anchor::RustTest("generated_contract_and_permutation"),
        cited_in: "crates/norn-checker/tests/completeness.rs",
        cites: Cites::Text("fixtures/completeness/{name}.schema.json"),
        exactness: Exactness::TrimmedText,
    },
    Generator {
        name: "core-units",
        run: "NORN_CHECKER_UPDATE_GOLDENS=1 cargo test -p norn-checker core_units_is_the_exact_generated_admitted_catalog",
        owns: &[Exact("registry/core/artifacts/core.units.json")],
        oracle: "crates/norn-checker/tests/core_units.rs",
        anchor: Anchor::RustTest("core_units_is_the_exact_generated_admitted_catalog"),
        cited_in: "crates/norn-checker/tests/core_units.rs",
        cites: Cites::Basename,
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "core-authoring-artifacts",
        run: "bun scripts/dev/refresh-core-fixtures.ts",
        owns: &[
            Exact("registry/core/artifacts/identity.BusinessUnit.entity.json"),
            Exact("registry/core/artifacts/party.Brand.entity.json"),
        ],
        oracle: "tools/norn-ts/test/registry-packs.test.ts",
        anchor: Anchor::Text("test(\"checked-in core and REA artifacts are exactly the compiler's output\""),
        cited_in: "tools/norn-ts/test/registry-packs.test.ts",
        cites: Cites::Text("\"registry/core/artifacts\""),
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "core-constitution",
        run: "NORN_CORE_UPDATE_GOLDENS=1 cargo test -p norn-cell committed_constitution_artifacts_are_exactly_the_generated_ones",
        owns: &[
            Exact("registry/core/artifacts/core.Change.interface.json"),
            Exact("registry/core/artifacts/core.Evidence.interface.json"),
            Exact("registry/core/artifacts/core.Measure.interface.json"),
            Exact("registry/core/artifacts/core.Observation.interface.json"),
            Exact("registry/core/artifacts/core.Occurrence.interface.json"),
            Exact("registry/core/artifacts/core.Principal.interface.json"),
            Exact("registry/core/artifacts/core.Entitlement.entity.json"),
        ],
        oracle: CONSTITUTION_TEST,
        anchor: Anchor::RustTest("committed_constitution_artifacts_are_exactly_the_generated_ones"),
        cited_in: CONSTITUTION,
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "core-profiles",
        run: "NORN_CORE_UPDATE_GOLDENS=1 cargo test -p norn-cell committed_core_profile_pins_every_core_artifact",
        owns: &[
            Exact("registry/core/artifacts/core.profile.json"),
            Exact("registry/packs/rea/artifacts/rea.profile.json"),
            Exact("registry/packs/place/artifacts/place.profile.json"),
            Exact("registry/packs/time/artifacts/time.profile.json"),
            Exact("registry/packs/agreements/artifacts/agreements.profile.json"),
            Exact("registry/packs/goals/artifacts/goals.profile.json"),
            Exact("registry/packs/governance/artifacts/governance.profile.json"),
            Exact("registry/profiles/roles/roles.profile.json"),
            Exact("registry/profiles/lineage/lineage.profile.json"),
        ],
        oracle: CONSTITUTION_TEST,
        anchor: Anchor::RustTest("committed_core_profile_pins_every_core_artifact"),
        cited_in: CONSTITUTION,
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "privacy-markings",
        run: "NORN_PRIVACY_UPDATE=1 cargo test -p norn-cell --features native privacy_catalog_matches_typed_source",
        owns: &[Exact("registry/privacy/artifacts/privacy.markings.entity.json")],
        oracle: "crates/norn-cell/tests/path_equations.rs",
        anchor: Anchor::RustTest("privacy_catalog_matches_typed_source"),
        cited_in: "crates/norn-cell/tests/path_equations.rs",
        cites: Cites::Basename,
        exactness: Exactness::CanonicalBytes,
    },
    Generator {
        name: "company-commerce-pack",
        run: "python3 verification/ontology/scripts/build_company_commerce_pack.py",
        owns: &[Exact("verification/ontology/packs/company-commerce-v0/pack.json")],
        oracle: super::ontology::REGISTRY,
        anchor: Anchor::Pinned,
        cited_in: "verification/ontology/scripts/build_company_commerce_pack.py",
        cites: Cites::Text("\"pack.json\""),
        exactness: Exactness::Bytes,
    },
    Generator {
        name: "company-commerce-semantic-report",
        run: "python3 verification/ontology/scripts/semantic_check.py",
        owns: &[Exact("verification/ontology/packs/company-commerce-v0/semantic-check-report.json")],
        oracle: super::ontology::REGISTRY,
        anchor: Anchor::Pinned,
        cited_in: "verification/ontology/scripts/semantic_check.py",
        cites: Cites::Text("\"semantic-check-report.json\""),
        exactness: Exactness::Bytes,
    },
];

pub(crate) fn owner(path: &str) -> Option<&'static Generator> {
    GENERATORS
        .iter()
        .find(|generator| generator.owns.iter().any(|pattern| pattern.matches(path)))
}

#[derive(Default)]
struct Tests(BTreeSet<String>);

impl Visit<'_> for Tests {
    fn visit_item_fn(&mut self, item: &syn::ItemFn) {
        if item.attrs.iter().any(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "test")
        }) {
            self.0.insert(item.sig.ident.to_string());
        }
        syn::visit::visit_item_fn(self, item);
    }
}

#[derive(Serialize, Deserialize)]
struct Facts {
    version: u32,
    tests: BTreeSet<String>,
}

fn tests(text: &str) -> BTreeSet<String> {
    let mut tests = Tests::default();
    if let Ok(file) = syn::parse_file(text) {
        tests.visit_file(&file);
    }
    tests.0
}

pub(crate) fn prove(
    root: &Path,
    cache: Option<&Path>,
    jobs: Option<usize>,
    owned: &BTreeMap<&'static str, Vec<String>>,
    pinned: &BTreeSet<String>,
    fingerprint: &str,
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let mut sources: Vec<PathBuf> = Vec::new();
    for generator in GENERATORS {
        for file in [generator.oracle, generator.cited_in] {
            if !root.join(file).is_file() {
                problems.push(format!(
                    "{file}: missing oracle for generator {}",
                    generator.name
                ));
            } else if Path::new(file).extension().is_some_and(|ext| ext == "rs") {
                sources.push(root.join(file));
            }
        }
    }
    sources.sort();
    sources.dedup();
    let (facts, _) = load_files(
        root,
        &sources,
        cache.map(|dir| (dir, "json-")),
        &|_: &Path, text: &str| {
            Ok::<_, ScanError>(Facts {
                version: super::VERSION,
                tests: tests(text),
            })
        },
        &|facts: &Facts| facts.version == super::VERSION,
        &|_: &Path| format!("json/oracle-{fingerprint}"),
        jobs,
    )
    .map_err(|err| err.to_string())?;
    if !problems.is_empty() {
        return Ok(problems);
    }
    let mut texts = BTreeMap::new();
    for generator in GENERATORS {
        let name = generator.name;
        let oracle = generator.oracle;
        let files = owned.get(name).map_or(&[][..], Vec::as_slice);
        if files.is_empty() {
            problems.push(format!(
                "{oracle}: generator {name} owns no committed file; run {}",
                generator.run
            ));
        }
        let mut text = |file: &'static str| -> Result<String, String> {
            if let Some(text) = texts.get(file) {
                return Ok(String::clone(text));
            }
            let body = read(&root.join(file))?;
            texts.insert(file, body.clone());
            Ok(body)
        };
        let anchored = match generator.anchor {
            Anchor::RustTest(test_name) => facts
                .get(Path::new(oracle))
                .is_some_and(|facts| facts.tests.contains(test_name)),
            Anchor::Text(needle) => text(oracle)?.contains(needle),
            Anchor::Pinned => files.iter().all(|file| pinned.contains(file)),
        };
        if !anchored {
            problems.push(format!(
                "{oracle}: oracle for generator {name} is missing {:?}",
                generator.anchor
            ));
        }
        let cited = text(generator.cited_in)?;
        match generator.cites {
            Cites::Text(needle) if !cited.contains(needle) => problems.push(format!(
                "{}: generator {name} no longer cites {needle}",
                generator.cited_in
            )),
            Cites::Basename => {
                for file in files {
                    let base = file.rsplit('/').next().unwrap_or(file);
                    if !cited.contains(&format!("\"{base}\""))
                        && !cited.contains(&format!("/{base}\""))
                    {
                        problems.push(format!(
                            "{file}: {} does not name it for generator {name}",
                            generator.cited_in
                        ));
                    }
                }
            }
            Cites::Text(_) => {}
        }
    }
    Ok(problems)
}
