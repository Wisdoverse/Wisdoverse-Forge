import Std

namespace Forge.Feed

abbrev AttentionId := Nat × Nat

structure Item where
  id : AttentionId
  timestamp : Nat
  deriving DecidableEq

def tail100 (items : List Item) : List Item :=
  items.drop (items.length - 100)

def add (items : List Item) (item : Item) : List Item :=
  tail100 (items ++ [item])

def dismiss (items : List Item) (id : AttentionId) : List Item :=
  items.filter (fun item => item.id != id)

theorem tail100_length (items : List Item) :
    (tail100 items).length = min 100 items.length := by
  simp only [tail100, List.length_drop]
  omega

theorem add_under_capacity (items : List Item) (item : Item)
    (room : items.length < 100) : add items item = items ++ [item] := by
  unfold add tail100
  have : (items ++ [item]).length - 100 = 0 := by simp; omega
  rw [this, List.drop_zero]

theorem add_at_capacity (items : List Item) (item : Item)
    (full : items.length = 100) : add items item = items.drop 1 ++ [item] := by
  have : 1 ≤ items.length := by omega
  simpa [add, tail100, full] using
    (List.drop_append_of_le_length (l₁ := items) (l₂ := [item]) this)

theorem add_latest (items : List Item) (item : Item) :
    add items item = items.drop (items.length + 1 - 100) ++ [item] := by
  have bounded : items.length + 1 - 100 ≤ items.length := by omega
  simpa [add, tail100] using
    (List.drop_append_of_le_length (l₁ := items) (l₂ := [item]) bounded)

theorem add_tail100 (history : List Item) (item : Item) :
    add (tail100 history) item = tail100 (history ++ [item]) := by
  change add (tail100 history) item = add history item
  rw [add_latest, add_latest, tail100_length]
  have offsets : history.length - 100 + (min 100 history.length + 1 - 100) =
      history.length + 1 - 100 := by omega
  unfold tail100
  rw [List.drop_drop, offsets]

theorem append_history_from (initial history : List Item) :
    history.foldl add (tail100 initial) = tail100 (initial ++ history) := by
  induction history generalizing initial with
  | nil => simp
  | cons item rest ih =>
      simp only [List.foldl_cons, add_tail100, ih, List.append_assoc, List.singleton_append]

theorem append_history (history : List Item) :
    history.foldl add [] = tail100 history :=
  append_history_from [] history

theorem same_time_distinct_ids (timestamp first second : Nat) (distinct : first ≠ second) :
    (timestamp, first) ≠ (timestamp, second) := by
  intro equal
  exact distinct (congrArg Prod.snd equal)

theorem counter_fresh (items : List Item) (timestamp sequence : Nat)
    (ahead : ∀ item ∈ items, item.id.2 < sequence) :
    (timestamp, sequence) ∉ items.map Item.id := by
  intro present
  obtain ⟨item, member, same⟩ := List.mem_map.mp present
  exact (Nat.ne_of_lt (ahead item member)) (congrArg Prod.snd same)

theorem add_unique (items : List Item) (item : Item)
    (unique : (items.map Item.id).Nodup) (fresh : item.id ∉ items.map Item.id) :
    ((add items item).map Item.id).Nodup := by
  apply ((List.drop_sublist _ (items ++ [item])).map Item.id).nodup
  rw [List.map_append, List.nodup_append]
  refine ⟨unique, by simp, ?_⟩
  intro id present other fromNew same
  simp only [List.map_cons, List.map_nil, List.mem_singleton] at fromNew
  exact fresh ((same.trans fromNew) ▸ present)

theorem dismiss_order (items : List Item) (id : AttentionId) :
    (dismiss items id).Sublist items :=
  List.filter_sublist

theorem dismiss_membership (items : List Item) (id : AttentionId) (item : Item) :
    item ∈ dismiss items id ↔ item ∈ items ∧ item.id ≠ id := by
  simp [dismiss, List.mem_filter]

theorem dismiss_exactly_one (before after : List Item) (item : Item)
    (unique : ((before ++ item :: after).map Item.id).Nodup) :
    dismiss (before ++ item :: after) item.id = before ++ after := by
  simp only [List.map_append, List.map_cons, List.nodup_append, List.nodup_cons,
    List.mem_cons] at unique
  have keepBefore : dismiss before item.id = before := by
    apply List.filter_eq_self.mpr
    intro x hx
    simpa using unique.2.2 x.id (List.mem_map_of_mem hx) item.id (Or.inl rfl)
  have keepAfter : dismiss after item.id = after := by
    apply List.filter_eq_self.mpr
    intro x hx
    have neq : x.id ≠ item.id := by
      intro eq
      exact unique.2.1.1 (eq ▸ List.mem_map_of_mem hx)
    simpa using neq
  have split : dismiss (before ++ item :: after) item.id =
      dismiss before item.id ++ dismiss after item.id := by
    simp [dismiss, List.filter_append]
  rw [split, keepBefore, keepAfter]

inductive Op where
  | append (item : Item)
  | remove (id : AttentionId)
  | reset

def step (items : List Item) : Op → List Item
  | .append item => add items item
  | .remove id => dismiss items id
  | .reset => []

def FreshTrace : List Item → List Op → Prop
  | _, [] => True
  | items, op :: rest =>
      (match op with
       | .append item => item.id ∉ items.map Item.id
       | _ => True) ∧ FreshTrace (step items op) rest

theorem trace_bound (initial : List Item) (ops : List Op) (bounded : initial.length ≤ 100) :
    (ops.foldl step initial).length ≤ 100 := by
  induction ops generalizing initial with
  | nil => exact bounded
  | cons op rest ih =>
      apply ih
      cases op with
      | append item => simpa only [step, add, tail100_length] using (Nat.min_le_left 100 (initial ++ [item]).length)
      | remove id => exact Nat.le_trans (dismiss_order initial id).length_le bounded
      | reset => simp [step]

theorem trace_unique (initial : List Item) (ops : List Op)
    (unique : (initial.map Item.id).Nodup) (fresh : FreshTrace initial ops) :
    ((ops.foldl step initial).map Item.id).Nodup := by
  induction ops generalizing initial with
  | nil => exact unique
  | cons op rest ih =>
      apply ih _ _ fresh.2
      cases op with
      | append item => exact add_unique initial item unique fresh.1
      | remove id => exact ((dismiss_order initial id).map Item.id).nodup unique
      | reset => simp [step]

def appended (ops : List Op) : List Item :=
  ops.filterMap fun
    | .append item => some item
    | _ => none

theorem trace_order (initial : List Item) (ops : List Op) :
    (ops.foldl step initial).Sublist (initial ++ appended ops) := by
  induction ops generalizing initial with
  | nil => simp [appended]
  | cons op rest ih =>
      apply (ih (step initial op)).trans
      cases op with
      | append item =>
          change ((add initial item) ++ appended rest).Sublist
            (initial ++ item :: appended rest)
          rw [← List.singleton_append, ← List.append_assoc]
          exact (List.drop_sublist _ _).append (List.Sublist.refl _)
      | remove id => exact (dismiss_order initial id).append (List.Sublist.refl _)
      | reset => exact List.sublist_append_right _ _

theorem dismissed_stays_absent (items : List Item) (id : AttentionId) (ops : List Op)
    (noReadd : ∀ item ∈ appended ops, item.id ≠ id) :
    id ∉ ((ops.foldl step (dismiss items id)).map Item.id) := by
  intro present
  obtain ⟨item, retained, sameId⟩ := List.mem_map.mp present
  rcases List.mem_append.mp ((trace_order (dismiss items id) ops).subset retained) with old | new
  · exact ((dismiss_membership items id item).mp old).2 sameId
  · exact noReadd item new sameId

def sampleItem (seq : Nat) : Item := ⟨(7, seq), 7⟩

theorem capacity_witness :
    let history := (List.range 101).map sampleItem
    (add (history.take 98) (sampleItem 98)).length = 99 ∧
    (add (history.take 99) (sampleItem 99)).length = 100 ∧
    add (history.take 100) (sampleItem 100) = history.drop 1 := by
  decide

theorem burst_dismiss_witness :
    let items := List.range 5 |>.map sampleItem
    (items.map Item.id).Nodup ∧
    dismiss items (7, 2) = [sampleItem 0, sampleItem 1, sampleItem 3, sampleItem 4] := by
  decide

inductive EventKind where
  | preToolUse
  | permissionRequest
  | permissionPrompt
  | blocked
  | textStream
  | tokenUpdate
  deriving DecidableEq

inductive AttentionReason where
  | permission
  | blocked
  deriving DecidableEq

structure EventData where
  tool : Option String
  cliTool : Option String
  timestamp : Option Nat

structure EventFrame where
  kind : EventKind
  flat : EventData
  embeddedKind : Option EventKind
  nested : Option (EventKind × EventData)

structure ActivityProjection where
  kind : EventKind
  actor : String
  tool : Option String
  timestamp : Nat
  deriving DecidableEq

structure AttentionProjection where
  actor : String
  task : String
  reason : AttentionReason
  timestamp : Nat
  deriving DecidableEq

abbrev Projection := Option ActivityProjection × Option AttentionProjection

def project (activityTime attentionTime : Nat) (frame : Option EventFrame) : Projection :=
  match frame with
  | none => (none, none)
  | some event =>
      if event.kind == .textStream || event.kind == .tokenUpdate then (none, none)
      else
        let actor := event.flat.cliTool.getD "The agent"
        let activity := some ⟨event.kind, actor, event.flat.tool, event.flat.timestamp.getD activityTime⟩
        let permission := event.kind == .permissionRequest || event.kind == .permissionPrompt
        let attention :=
          if permission || event.kind == .blocked then
            some ⟨actor, event.flat.tool.getD "Task", if permission then .permission else .blocked, attentionTime⟩
          else none
        (activity, attention)

def expectedRoute : EventKind → Bool × Option AttentionReason
  | .preToolUse => (true, none)
  | .permissionRequest | .permissionPrompt => (true, some .permission)
  | .blocked => (true, some .blocked)
  | .textStream | .tokenUpdate => (false, none)

theorem projection_categories (activityTime attentionTime : Nat) (kind : EventKind) (flat : EventData)
    (embeddedKind : Option EventKind) (nested : Option (EventKind × EventData)) :
    let result := project activityTime attentionTime (some ⟨kind, flat, embeddedKind, nested⟩)
    (result.1.isSome, result.2.map AttentionProjection.reason) = expectedRoute kind := by
  cases kind <;> rfl

theorem projection_ignores_decoys (activityTime attentionTime : Nat) (kind : EventKind) (flat : EventData)
    (embedded first : Option EventKind) (nested second : Option (EventKind × EventData)) :
    project activityTime attentionTime (some ⟨kind, flat, embedded, nested⟩) =
      project activityTime attentionTime (some ⟨kind, flat, first, second⟩) :=
  rfl

theorem projection_rejected (activityTime attentionTime : Nat) :
    project activityTime attentionTime none = (none, none) :=
  rfl

theorem projection_witness :
    project 41 42 (some ⟨.permissionRequest, ⟨none, none, some 11⟩,
      some .tokenUpdate, some (.blocked, ⟨some "Bash", some "gemini", some 1⟩)⟩) =
        (some ⟨.permissionRequest, "The agent", none, 11⟩,
          some ⟨"The agent", "Task", .permission, 42⟩) ∧
    project 41 42 (some ⟨.blocked, ⟨none, none, none⟩, none, none⟩) =
        (some ⟨.blocked, "The agent", none, 41⟩,
          some ⟨"The agent", "Task", .blocked, 42⟩) ∧
    project 41 42 (some ⟨.tokenUpdate, ⟨some "Edit", some "codex", none⟩,
      some .permissionRequest, none⟩) = (none, none) := by
  decide

end Forge.Feed
