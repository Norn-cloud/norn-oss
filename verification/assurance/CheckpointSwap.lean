import Adaptive
import Checkpoint

namespace Norn.Assurance.Persistence

theorem all_interactions_legal (client : List Response → Option Command)
    (fuel : Nat) (start : Cell × Index) (seen : List Response) :
    AdaptiveLegal systemAPI client fuel start seen := by
  induction fuel generalizing start seen with
  | zero => trivial
  | succ fuel ih =>
      cases choice : client seen with
      | none => simp [AdaptiveLegal, choice]
      | some command =>
          simp only [AdaptiveLegal, choice]
          exact ⟨True.intro, ih _ _⟩

theorem checkpoint_replaces_journal (k : Nat) (log : Journal)
    (initial : Checkpoint) (represents : checkpointRepresents k initial (replay log))
    (client : List Response → Option Command) (fuel : Nat) (seen : List Response) :
    let i := index (replay log)
    let before := runAdaptive (connect journal authorize) client fuel (log, i) seen
    let after := runAdaptive (connect (checkpoint k) authorize) client fuel (initial, i) seen
    before.outputs = after.outputs ∧ before.halted = after.halted ∧
      checkpointRepresents k after.state.1 (replay before.state.1) ∧ before.state.2 = after.state.2 := by
  let i := index (replay log)
  have legal := all_interactions_legal client fuel (replay log, i) seen
  have previous := connect_domains journal_implements_storage
    (api_models_itself policyAPI) storage_policy_compatible
  have replacement := connect_domains (checkpoint_implements_storage k)
    (api_models_itself policyAPI) storage_policy_compatible
  obtain ⟨out, halt, same, equalIndex, _⟩ :=
    adaptive_implementation_replacement previous client fuel (log, i) (replay log, i) seen
      ⟨rfl, rfl, rfl⟩ legal
  obtain ⟨out', halt', current, currentIndex, _⟩ :=
    adaptive_implementation_replacement replacement client fuel (initial, i) (replay log, i) seen
      ⟨represents, rfl, rfl⟩ legal
  exact ⟨out.trans out'.symm, halt.trans halt'.symm, ⟨current.1.trans (Eq.symm same),
    current.2⟩, equalIndex.trans currentIndex.symm⟩

def followCommit : List Response → Option Command
  | [] => some (.put 0 granted)
  | [.committed 1] => some (.read intended)
  | _ => none

theorem compact_every_write_preserves_read_but_lost_write_is_observable :
    let initial : Checkpoint × Index := (⟨none, []⟩, none)
    let good := runAdaptive (connect (checkpoint 0) authorize) followCommit 3 initial []
    let bad := runAdaptive (connect faultyDropCheckpoint authorize) followCommit 3 initial []
    good.outputs = [.committed 1, .value 101] ∧ good.halted = true ∧
    bad.outputs = [.committed 1, .refused] ∧ bad.halted = true := by
  decide

end Norn.Assurance.Persistence
