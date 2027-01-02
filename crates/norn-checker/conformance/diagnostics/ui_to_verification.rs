use super::{CodeDecl, Severity, Tier};

decls! {
    "ui.action.missing_refusal_surface", T2, Error, "an action's refusal returns the page to rest with nothing that shows it: {detail}", "0.2.0";
    "ui.action.unwired", T2, Error, "an action node or placement is not wired to a declared action binding: {detail}", "0.2.0";
    "ui.authz.raw_cell_fetch", T2, Error, "a page commits to the cell or reads cell data outside a declared binding: {detail}", "0.2.0";
    "ui.chrome.nested_cards", T2, Error, "a container nests inside a container of its kind beyond the one allowed well: {detail}", "0.2.0";
    "ui.claim.unconfirmed_consume", T2, Error, "an action that consumes or cannot be undone lacks the confirmation its severity requires: {detail}", "0.2.0";
    "ui.copy.no_raw_ids", T2, Error, "user-facing text is a raw identifier instead of localized text: {detail}", "0.2.0";
    "ui.dup.fact", T2, Error, "one page presents the same fact more than once: {detail}", "0.2.0";
    "ui.empty.missing_state", T2, Error, "a list its page machine reads declares no loading, empty or unavailable state: {detail}", "0.2.0";
    "ui.ifc.unmasked_secret", T2, Error, "a marked property is rendered by a catalog component that does not declare it handles masked values: {detail}", "0.2.0";
    "ui.lint.hardcoded_locale_map", T2, Error, "a widget payload hardcodes per-locale text instead of resolving it from the label catalog: {detail}", "0.2.0";
    "ui.tier.custom_contract", T2, Error, "a custom catalog entry renders data without a declared contract: {detail}", "0.2.0";
    "v2.action.link_not_set", T3, Warning, "{action}: creates {binding} without its required link {link}, so every save is refused; set the link, or make it optional", "0.2.0";
    "v2.bound.refuted", T3, Error, "{rule}: returns {result}, outside {lo}..={hi}, on {inputs}", "0.2.0";
    "v2.bound.unknown", T3, Error, "{rule}: bound {lo}..={hi} is not proved ({reason}); declare a narrower output or simplify the body", "0.2.0";
    "v2.core.admit", T3, Error, "{rule}: core admission refused the v2 program: {reason}", "0.2.0";
    "v2.decision.marked", T3, Error, "{action}: a decision, count or authority check depends on a marked value: {reason}", "0.2.0";
    "v2.definition.unreadable", T3, Error, "{type}: the norn.v2 form of this type cannot be read in full: {reason}", "0.2.0";
    "v2.ifc.flow", T3, Error, "{rule}: {source} flows into {sink} without an approved, audited Norn.declassify", "0.2.0";
    "v2.match.non_exhaustive", T3, Error, "{rule}: a Norn.match may find no arm ({uncovered}); add a final P.any() arm or cover every value", "0.2.0";
    "v2.match.overlap", T3, Error, "{rule}: arms {arms} of a unique Norn.match both match some value", "0.2.0";
    "v2.mc.claim_fault", T3, Error, "{action}: its preconditions and lifecycle still admit it on {object} after it is consumed ({fault}): {trace}", "0.2.0";
    "v2.mc.deadlock", T3, Warning, "{type}: {object} can be stuck in non-terminal state {state} with no step that can ever move it: {trace}", "0.2.0";
    "v2.mc.law_violation", T3, Error, "{law}: modelled steps reach a state of {object} that violates it: {trace}", "0.2.0";
    "v2.mc.stranded_linear", T3, Error, "{type}: linear {object} can be left live with no step that can ever consume it: {trace}", "0.2.0";
    "v2.prose.no_editor", T3, Warning, "{field}: a role that should edit this T.prose field has no grant for it, or lacks a right that the edit needs", "0.2.0";
    "v2.reversal.refused", T2, Error, "the reversal contract does not hold: {detail}", "0.2.0";
    "verification.analysis.advisory", T3, Warning, "Static verification finding: {detail}", "0.2.0";
    "verification.analysis.refused", T3, Error, "A required verification pass could not complete: {detail}", "0.2.0";
    "verification.guard.ambiguous", T3, Warning, "Guards potentially overlap: {detail}", "0.2.0";
    "verification.guard.unsatisfiable", T3, Error, "The guard conjunction has no solution: {detail}", "0.2.0";
    "verification.upgrade.law_lock", T4, Error, "The candidate cannot preserve an installed law: {detail}", "0.2.0";
    "verification.upgrade.lifecycle", T4, Error, "The candidate cannot simulate an installed lifecycle: {detail}", "0.2.0";
}
