use std::sync::Arc;

use super::{CompiledPack, CompiledPackRegistry, PackSources, eviction};
use norn_cell::{InstalledDefinitionSet, Model};
use norn_testkit::finite;

fn oracle(rows: &[eviction::Row], incoming: usize, budget: usize) -> Option<usize> {
    let mut feasible = false;
    let mut prefix = None;
    for mask in 0..1_usize << rows.len() {
        let eligible = rows
            .iter()
            .enumerate()
            .all(|(i, row)| mask & (1 << i) == 0 || row.owners == 0);
        let retained = rows
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) == 0)
            .try_fold(incoming, |total, (_, row)| total.checked_add(row.charge));
        if eligible && retained.is_some_and(|cost| cost <= budget) {
            feasible = true;
            let end = usize::try_from(usize::BITS.saturating_sub(mask.leading_zeros()))
                .expect("prefix length");
            if rows
                .iter()
                .take(end)
                .enumerate()
                .all(|(i, row)| row.owners != 0 || mask & (1 << i) != 0)
            {
                prefix = Some(prefix.map_or(end, |old: usize| old.min(end)));
            }
        }
    }
    assert_eq!(prefix.is_some(), feasible);
    prefix
}

#[test]
fn the_shortest_eligible_prefix_matches_all_victim_subsets() {
    let values = [0_usize, 1, 3, usize::MAX];
    finite::check_property(0_u32..=3, |len| {
        for mut digits in 0..12_usize.pow(len) {
            let rows: Vec<_> = (0..len)
                .map(|_| {
                    let charge = *values.get(digits % 4).expect("digit");
                    let owners = digits / 4 % 3;
                    digits /= 12;
                    eviction::Row { charge, owners }
                })
                .collect();
            for w in values {
                for budget in values {
                    assert_eq!(eviction::plan(&rows, w, budget), oracle(&rows, w, budget));
                }
            }
        }
    });
}

fn active(model: &Model, receipt: &str) -> InstalledDefinitionSet {
    InstalledDefinitionSet {
        version: 1,
        receipt_sha256: receipt.to_owned(),
        canonical_set: "[]".into(),
        registry: vec![receipt.to_owned()],
        admission_receipt: Some("{}".into()),
        model_hash: model.model_hash().to_owned(),
        ddl_hash: model.ddl_hash().to_owned(),
        installed_at: 1,
        commit_seq: 1,
        layout: None,
        layout_revision: 0,
    }
}

fn build(receipt: &str, charge: usize) -> Arc<CompiledPack> {
    let model = Model::from_definitions(&[], &[]).expect("empty model");
    let source = active(&model, receipt);
    let mut pack = CompiledPack::compile(model, PackSources::from(&source), &[]);
    pack.estimated_bytes = charge;
    Arc::new(pack)
}

fn order(pool: &CompiledPackRegistry) -> Vec<String> {
    pool.pool()
        .lru
        .iter()
        .map(|p| p.receipt_sha256().to_owned())
        .collect()
}

#[test]
fn ownership_survives_pressure_and_releasing_a_handle_does_not_refresh_it() {
    finite::check_property([1_usize, 2, 5], |unit| {
        let two = unit.saturating_mul(2);
        let three = unit.saturating_mul(3);
        let four = unit.saturating_mul(4);
        let pool = CompiledPackRegistry::with_max_bytes(four);
        let first = pool.intern(build("a", unit));
        let held = pool.intern(build("b", unit));
        let model = held.model().clone();
        pool.retire(held);
        let third = pool.intern(build("c", unit));
        let policy = third.policy_snapshot();
        drop(third);
        drop(pool.intern(build("d", unit)));
        drop(first);
        let skipped = pool.intern(build("large", three));
        assert_eq!(order(&pool), ["a", "b", "c", "d"], "partial eviction");
        assert_eq!(pool.live_bypass_charge(), three);
        assert!(Arc::ptr_eq(&skipped, &pool.intern(build("large", three))));
        drop(skipped);
        drop(policy);
        let admitted = pool.intern(build("e", two));
        assert_eq!(order(&pool), ["b", "d", "e"], "interleaved pins");
        assert_eq!(pool.resident_charge(), four);
        drop(model);
        drop(pool.intern(build("d", unit)));
        assert_eq!(order(&pool), ["b", "e", "d"], "refresh hit");
        drop(pool.intern(build("f", unit)));
        assert_eq!(order(&pool), ["e", "d", "f"], "released pin");
        let extra = Arc::clone(&admitted);
        pool.retire(admitted);
        assert_eq!(pool.resident_charge(), four, "retire in use");
        pool.retire(extra);
        assert_eq!(pool.resident_charge(), two);
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_components_prevent_retirement_and_eviction() {
    finite::check_property(
        [
            "policy", "views", "markings", "world", "labels", "weak", "actions", "source",
            "catalog",
        ],
        |component| {
            let pool = CompiledPackRegistry::with_max_bytes(1);
            let pack = if component == "actions" {
                let canonical = include_str!("../../tests/fixtures/v2_confidential_treasury.json");
                let artifacts =
                    crate::kernel_set::retained_artifacts(canonical).expect("definitions");
                let model = crate::kernel_set::serving_model(&artifacts).expect("model");
                let mut source = active(&model, "held");
                source.canonical_set = canonical.into();
                let mut compiled =
                    CompiledPack::compile(model, PackSources::from(&source), &artifacts);
                compiled.estimated_bytes = 1;
                pool.intern(Arc::new(compiled))
            } else {
                pool.intern(build("held", 1))
            };
            let held: Box<dyn std::any::Any> = match component {
                "policy" => Box::new(pack.policy_snapshot()),
                "views" => Box::new(pack.views()),
                "markings" => Box::new(pack.markings()),
                "world" => Box::new(Arc::clone(&pack.world)),
                "source" => Box::new(pack.world.canonical.clone()),
                "catalog" => Box::new(pack.model().type_catalog().definition_work()),
                "weak" => Box::new(Arc::downgrade(&pack)),
                "actions" => Box::new(pack.v2_pack().expect("actions")),
                _ => {
                    let template =
                        crate::label_routes::resolve_template_from_canonical_set("[]", "en")
                            .expect("labels");
                    let mut too_big = template.clone();
                    too_big
                        .required_locales
                        .push("x".repeat(super::label_reserve(2)));
                    pack.cache_labels("fr".into(), too_big);
                    assert!(pack.cached_labels("fr").is_none(), "oversized locale");
                    pack.cache_labels("en".into(), template);
                    let pinned = pack.cached_labels("en").expect("label");
                    for index in 0..=super::MAX_CACHED_LOCALES_PER_PACK {
                        pack.cache_labels(format!("z{index}"), (*pinned).clone());
                    }
                    assert!(pack.cached_labels("en").is_some(), "lost pinned locale");
                    Box::new(pinned)
                }
            };
            pool.retire(pack);
            assert_eq!(order(&pool), ["held"], "retired live {component}");
            let other = pool.intern(build("other", 1));
            assert_eq!(order(&pool), ["held"], "evicted live {component}");
            drop(other);
            drop(held);
            assert_eq!(pool.live_bypass_charge(), 0);
            drop(pool.intern(build("other", 1)));
            assert_eq!(order(&pool), ["other"]);
        },
    );
}

#[test]
fn an_installation_binds_both_source_and_revision() {
    finite::check_property([1_u64, 42], |version| {
        let held = build("a", 1);
        let mut set = active(held.model(), "a");
        set.version = version;
        let installed = super::InstalledPack::bind(&held, &set, held.model()).expect("binding");
        assert!(Arc::ptr_eq(
            &installed.at(version, "a").expect("hit"),
            &held
        ));
        assert!(
            installed.at(version.saturating_add(1), "a").is_none(),
            "obsolete binding"
        );
        assert!(installed.at(version, "other").is_none());
        set.canonical_set = "[ ]".into();
        assert!(
            super::InstalledPack::bind(&held, &set, held.model()).is_none(),
            "wrong source"
        );
    });
}

#[test]
fn exact_sources_select_the_overlay_even_when_the_selector_collides() {
    finite::check_property([0_usize, 1, 2], |case| {
        let pool = CompiledPackRegistry::with_max_bytes(usize::MAX);
        let held = pool.intern(build("a", 1));
        drop(pool.intern(build("z", 1)));
        let mut set = active(held.model(), "a");
        assert!(Arc::ptr_eq(&held, &pool.installed(&set).expect("hit")));
        match case {
            0 => set.canonical_set = "[ ]".into(),
            1 => set.registry.push("quantity".into()),
            _ => set.receipt_sha256 = "b".into(),
        }
        assert!(pool.installed(&set).is_none(), "wrong overlay");
        assert_eq!(
            pool.projection(&set).is_some(),
            case == 2,
            "wrong projection"
        );
        if case == 2 {
            let separate = Model::from_definitions(&[], &[]).expect("builder");
            let prepared = pool.prepare(PackSources::from(&set), &separate, &[]);
            assert!(
                Arc::ptr_eq(&held.world, &prepared.world),
                "duplicate preparation"
            );
        }
        let other = pool.get_or_compile(held.model().clone(), &set, &[]);
        assert!(!Arc::ptr_eq(&held, &other));
        assert_eq!(Arc::ptr_eq(&held.world, &other.world), case == 2);
        assert!(!Arc::ptr_eq(
            &held.policy_snapshot(),
            &other.policy_snapshot()
        ));
        assert!(other.is_of(&set, held.model()));
        assert!(Arc::ptr_eq(
            &other,
            &pool.installed(&set).expect("live bypass")
        ));
        assert_eq!(pool.resident_charge(), 2);
        assert_eq!(order(&pool), ["a", "z"], "bypass reordered residents");
        set.admission_receipt = None;
        assert!(pool.installed(&set).is_none());
        assert!(pool.projection(&set).is_none());
    });
}

#[test]
fn separate_receipts_racing_to_publish_share_only_the_world() {
    finite::check_property([false, true], |retain_builder| {
        let pool = CompiledPackRegistry::with_max_bytes(2);
        let barrier = std::sync::Barrier::new(2);
        let race = |receipt: &str| {
            let model = Model::from_definitions(&[], &[]).expect("model");
            let mut source = active(&model, "same");
            source.receipt_sha256 = receipt.to_owned();
            let mut built = CompiledPack::compile(model, PackSources::from(&source), &[]);
            built.estimated_bytes = 1;
            let built = Arc::new(built);
            let held = retain_builder.then(|| Arc::clone(&built));
            barrier.wait();
            let result = pool.intern(built);
            drop(held);
            result
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(|| race("first"));
            let second = race("second");
            let first = other.join().expect("builder");
            assert!(Arc::ptr_eq(&first.world, &second.world), "split world");
            assert_ne!(first.receipt_sha256(), second.receipt_sha256());
            assert!(!Arc::ptr_eq(
                &first.policy_snapshot(),
                &second.policy_snapshot()
            ));
            assert_eq!(pool.resident_charge(), 1);
            assert_eq!(pool.live_bypass_charge(), 1);
        });
    });
}

#[test]
fn concurrent_builders_share_the_winner_even_on_bypass() {
    finite::check_property([0_usize, 1], |budget| {
        let pool = CompiledPackRegistry::with_max_bytes(budget);
        let barrier = std::sync::Barrier::new(2);
        let race = || {
            let built = build("pack", 1);
            barrier.wait();
            pool.intern(built)
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(race);
            let pack = race();
            assert!(Arc::ptr_eq(&pack, &other.join().expect("builder")));
            assert_eq!(pool.resident_charge(), budget);
            assert_eq!(pool.live_bypass_charge(), 1_usize.saturating_sub(budget));
        });
    });
}
