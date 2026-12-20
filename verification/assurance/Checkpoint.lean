import StorageLink

namespace Norn.Assurance.Persistence

structure Checkpoint where
  anchor : Cell
  pending : Journal
  deriving DecidableEq

def checkpointReplay (state : Checkpoint) : Cell :=
  state.pending.foldl (fun _ snapshot => snapshot) state.anchor

def checkpointRepresents (k : Nat) (state : Checkpoint) (model : Cell) : Prop :=
  checkpointReplay state = model ∧ state.pending.length ≤ k

def checkpointAdvance (k : Nat) (state : Checkpoint) (next : Cell) : Checkpoint :=
  if state.pending.length < k then
    { state with pending := state.pending ++ [next] }
  else
    { anchor := next, pending := [] }

def checkpoint (k : Nat) : Machine Checkpoint Command Handoff := fun state command =>
  let result := storage (checkpointReplay state) command
  (checkpointAdvance k state result.1, result.2)

theorem checkpointAdvance_represents (k : Nat) (state : Checkpoint) (next : Cell) :
    checkpointRepresents k (checkpointAdvance k state next) next := by
  unfold checkpointRepresents checkpointAdvance checkpointReplay
  split
  · rename_i smaller
    exact ⟨by simp, by simpa using Nat.succ_le_of_lt smaller⟩
  · exact ⟨rfl, Nat.zero_le _⟩

theorem checkpoint_implements_storage (k : Nat) :
    Implements storageAPI (checkpoint k) (checkpointRepresents k) := by
  intro state model represented input _
  obtain ⟨same, _⟩ := represented
  subst model
  exact ⟨rfl, checkpointAdvance_represents k state (storage (checkpointReplay state) input).1⟩

def faultyDropCheckpoint : Machine Checkpoint Command Handoff := fun state command =>
  let result := storage (checkpointReplay state) command
  (state, result.2)

theorem dropped_acknowledged_write_makes_later_read_refused :
    history (connect faultyDropCheckpoint authorize) (⟨none, []⟩, none)
      [.put 0 granted, .read intended] = [.committed 1, .refused] := by
  decide

end Norn.Assurance.Persistence
