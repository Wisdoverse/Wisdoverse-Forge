import Std

namespace Forge.Catalog

abbrev Lookup (Key Value : Type) := Key → Option Value
abbrev Ledger (Checksum : Type) := Lookup Int (Bool × Checksum)

structure Release (Body ManifestChecksum : Type) where
  disk : Lookup String Body
  embedded : Lookup String Body
  manifest : Lookup String ManifestChecksum
  filename : Lookup Int String

def ManifestMatches {Body Checksum : Type} (checksum : Body → Checksum)
    (manifest : Lookup String Checksum) (source : Lookup String Body) : Prop :=
  (∃ file value, manifest file = some value) ∧
  ∀ file, manifest file = (source file).map checksum

def Corresponds {Body Checksum : Type} (checksum : Body → Checksum)
    (release : Release Body Checksum) : Prop :=
  ManifestMatches checksum release.manifest release.embedded ∧
  ∀ file, release.disk file = release.embedded file

def Target {Body ManifestChecksum LedgerChecksum : Type}
    (checksum : Body → LedgerChecksum) (release : Release Body ManifestChecksum) :
    Lookup Int LedgerChecksum :=
  fun version => ((release.filename version).bind release.disk).map checksum

def Preflight {Checksum : Type} (before : Ledger Checksum)
    (target : Lookup Int Checksum) : Prop :=
  ∀ version success checksum, before version = some (success, checksum) →
    success = true ∧ target version = some checksum

def Complete {Checksum : Type} (after : Ledger Checksum)
    (target : Lookup Int Checksum) : Prop :=
  ∀ version, after version = (target version).map (fun checksum => (true, checksum))

structure Update {Body ManifestChecksum LedgerChecksum : Type}
    (manifestChecksum : Body → ManifestChecksum) (ledgerChecksum : Body → LedgerChecksum)
    (before : Ledger LedgerChecksum) (release : Release Body ManifestChecksum)
    (after : Ledger LedgerChecksum) : Prop where
  correspondence : Corresponds manifestChecksum release
  preflight : Preflight before (Target ledgerChecksum release)
  complete : Complete after (Target ledgerChecksum release)

inductive UpdateChain {Body ManifestChecksum LedgerChecksum : Type}
    (manifestChecksum : Body → ManifestChecksum) (ledgerChecksum : Body → LedgerChecksum) :
    Ledger LedgerChecksum → Ledger LedgerChecksum → Prop where
  | start (ledger) : UpdateChain manifestChecksum ledgerChecksum ledger ledger
  | append {initial before release after} :
      UpdateChain manifestChecksum ledgerChecksum initial before →
      Update manifestChecksum ledgerChecksum before release after →
      UpdateChain manifestChecksum ledgerChecksum initial after

theorem chain_preserves_applied_rows {Body ManifestChecksum LedgerChecksum : Type}
    {manifestChecksum : Body → ManifestChecksum} {ledgerChecksum : Body → LedgerChecksum}
    {initial after : Ledger LedgerChecksum}
    (chain : UpdateChain manifestChecksum ledgerChecksum initial after)
    {version success checksum} (row : initial version = some (success, checksum)) :
    after version = some (success, checksum) := by
  induction chain with
  | start => exact row
  | append _ update ih =>
    obtain ⟨successful, same⟩ := update.preflight version success checksum ih
    simpa [same, successful] using update.complete version

theorem later_release_keeps_applied_checksum_in_embedded_sources
    {Body ManifestChecksum LedgerChecksum : Type}
    {manifestChecksum : Body → ManifestChecksum} {ledgerChecksum : Body → LedgerChecksum}
    {initial before after : Ledger LedgerChecksum} {release : Release Body ManifestChecksum}
    (chain : UpdateChain manifestChecksum ledgerChecksum initial before)
    (update : Update manifestChecksum ledgerChecksum before release after)
    {version success checksum} (row : initial version = some (success, checksum)) :
    ∃ file body, release.filename version = some file ∧ release.embedded file = some body ∧
      release.manifest file = some (manifestChecksum body) ∧ ledgerChecksum body = checksum := by
  have kept := chain_preserves_applied_rows chain row
  have matched := (update.preflight version success checksum kept).2
  unfold Target at matched
  cases fileLookup : release.filename version with
  | none => simp [fileLookup] at matched
  | some file =>
    have same := update.correspondence.2 file
    cases bodyLookup : release.embedded file with
    | none => simp [fileLookup, same, bodyLookup] at matched
    | some body =>
      refine ⟨file, body, rfl, bodyLookup, ?_, ?_⟩
      · simpa [bodyLookup] using update.correspondence.1.2 file
      · simpa [fileLookup, same, bodyLookup] using matched

def single (key : Key) [DecidableEq Key] (value : Value) : Lookup Key Value :=
  fun query => if query = key then some value else none

def candidate (body : Bool) : Release Bool Bool :=
  ⟨single "1_init.sql" body, single "1_init.sql" body,
   single "1_init.sql" body, single 1 "1_init.sql"⟩

theorem regenerated_manifest_can_pass_while_preflight_refuses :
    Corresponds id (candidate false) ∧
    Complete (single 1 (true, false)) (Target id (candidate false)) ∧
    Corresponds id (candidate true) ∧
    ¬ Preflight (single 1 (true, false)) (Target id (candidate true)) := by
  have correspondence (body : Bool) : Corresponds id (candidate body) := by
    refine ⟨⟨⟨"1_init.sql", body, by simp [candidate, single]⟩, ?_⟩, fun _ => rfl⟩
    intro file
    by_cases h : file = "1_init.sql" <;> simp [candidate, single, h]
  refine ⟨correspondence false, ?_, correspondence true, ?_⟩
  · intro version
    by_cases h : version = 1 <;> simp [Target, candidate, single, h]
  · intro preflight
    have rejected := (preflight 1 true false (by simp [single])).2
    simp [Target, candidate, single] at rejected

def Unvalidated (catalog : List (String × Bool)) : List String :=
  (catalog.filter (fun entry => !entry.2)).map Prod.fst

theorem empty_allowlist_iff_all_catalog_rows_validated (catalog : List (String × Bool)) :
    Unvalidated catalog = [] ↔ ∀ row ∈ catalog, row.2 = true := by
  simp [Unvalidated]

theorem catalog_probe_changes_empty_allowlist_result (catalog : List (String × Bool))
    (probe : String) (clean : Unvalidated catalog = []) :
    Unvalidated ((probe, false) :: catalog) = [probe] ∧
    Unvalidated ((probe, true) :: catalog) = [] := by
  simp [Unvalidated] at clean ⊢
  simp [clean]

end Forge.Catalog
