import Std

namespace Forge.Browser

def jsWhitespace (c : Char) : Bool :=
  let n := c.toNat
  (9 ≤ n && n ≤ 13) || n == 32 || n == 160 || n == 5760 ||
  (8192 ≤ n && n ≤ 8202) || n == 8232 || n == 8233 ||
  n == 8239 || n == 8287 || n == 12288 || n == 65279

def trim (s : String) : String :=
  String.ofList (((s.toList.dropWhile jsWhitespace).reverse.dropWhile jsWhitespace).reverse)

def nonempty (s : String) : Option String := if s == "" then none else some s
def cleaned (s : String) : Option String := nonempty (trim s)

instance {ε α : Type} [DecidableEq ε] [DecidableEq α] : DecidableEq (Except ε α)
  | .error a, .error b => decidable_of_iff (a = b) (by constructor <;> intro h <;> cases h <;> rfl)
  | .ok a, .ok b => decidable_of_iff (a = b) (by constructor <;> intro h <;> cases h <;> rfl)
  | .error _, .ok _ | .ok _, .error _ => isFalse (by intro h; cases h)

inductive Guidance where
  | taskTitleInline | taskTitleBanner | taskProject | taskWaitingPlace
  | taskAssignment | taskBrief | agentName | agentProject | addAIService | checkAIService
  deriving DecidableEq

structure TaskPayload where
  title : String
  projectId : String
  description : String
  priority : String
  assignedTo : String
  requiresApproval : Bool
  imageAttachmentIds : List String
  dependencyIds : Option (List String)
  deriving DecidableEq

def taskAttempt (form : TaskPayload) (waitingPlace agentEligible briefReady confirmed : Bool)
    (dependencies : List String) : Except Guidance TaskPayload :=
  if form.title == "" then .error .taskTitleInline
  else if trim form.title == "" then .error .taskTitleBanner
  else if form.projectId == "" then .error .taskProject
  else if !waitingPlace then .error .taskWaitingPlace
  else if form.assignedTo != "" && !agentEligible then .error .taskAssignment
  else if !briefReady && !confirmed then .error .taskBrief
  else .ok { form with title := trim form.title
                       dependencyIds := if dependencies.isEmpty then none else some dependencies }

theorem taskSubmitIff (form : TaskPayload) (place eligible ready confirmed : Bool)
    (deps : List String) (payload : TaskPayload) :
    taskAttempt form place eligible ready confirmed deps = .ok payload ↔
      form.title ≠ "" ∧ trim form.title ≠ "" ∧ form.projectId ≠ "" ∧
      place = true ∧ (form.assignedTo = "" ∨ eligible = true) ∧
      (ready = true ∨ confirmed = true) ∧
      { form with title := trim form.title
                  dependencyIds := if deps.isEmpty then none else some deps } = payload := by
  cases place <;> cases eligible <;> cases ready <;> cases confirmed <;>
    by_cases h : form.assignedTo = "" <;> by_cases ht : form.title = "" <;>
    by_cases hn : trim form.title = "" <;> by_cases hp : form.projectId = "" <;>
    simp [taskAttempt, h, ht, hn, hp]

structure Provider where
  key : String
  ready : Bool
  model : String

structure AgentForm where
  name : String
  cliTool : String
  cwd : String
  workspaceId : Option String
  projectId : Option String
  groupId : String
  model : Option String
  systemPrompt : String

inductive AgentKind where
  | cli | localCli | provider
  deriving DecidableEq

inductive AgentPayload where
  | cli (name cliTool : String) (cwd workspaceId projectId groupId : Option String)
  | enroll (name cliTool : String) (cwd workspaceId projectId : Option String)
  | provider (name key model : String) (workspaceId projectId systemPrompt : Option String)
  deriving DecidableEq

def selectedModel (selected : Provider) (form : AgentForm) : Option String :=
  (cleaned selected.model).orElse fun _ => cleaned (form.model.getD "")

def agentAttempt (form : AgentForm) (kind : AgentKind) (hasProject : Bool)
    (service : Option Provider) : Except Guidance AgentPayload :=
  match cleaned form.name with
  | none => .error .agentName
  | some name =>
    if kind != .provider && !hasProject then .error .agentProject
    else match kind with
    | .cli => .ok (.cli name form.cliTool (nonempty form.cwd) form.workspaceId form.projectId
        (nonempty form.groupId))
    | .localCli => .ok (.enroll name form.cliTool (cleaned form.cwd) form.workspaceId form.projectId)
    | .provider =>
      match service with
      | none => .error .addAIService
      | some selected =>
        if !selected.ready then .error .checkAIService
        else match selectedModel selected form with
        | none => .error .checkAIService
        | some model => .ok (.provider name selected.key model form.workspaceId form.projectId
            (cleaned form.systemPrompt))

theorem fileAgentSubmitIff (form : AgentForm) (project : Bool) (service : Option Provider)
    (payload : AgentPayload) (localCli : Bool) :
    agentAttempt form (if localCli then .localCli else .cli) project service = .ok payload ↔
      ∃ name, cleaned form.name = some name ∧ project = true ∧
        (if localCli then AgentPayload.enroll name form.cliTool (cleaned form.cwd)
            form.workspaceId form.projectId
          else AgentPayload.cli name form.cliTool (nonempty form.cwd) form.workspaceId
            form.projectId (nonempty form.groupId)) = payload := by
  cases h : cleaned form.name <;> cases project <;> cases localCli <;> simp [agentAttempt, h]

theorem providerSubmitIff (form : AgentForm) (project : Bool) (service : Option Provider)
    (payload : AgentPayload) :
    agentAttempt form .provider project service = .ok payload ↔
      ∃ name selected model, cleaned form.name = some name ∧ service = some selected ∧
        selected.ready = true ∧ selectedModel selected form = some model ∧
        AgentPayload.provider name selected.key model form.workspaceId form.projectId
          (cleaned form.systemPrompt) = payload := by
  cases h : cleaned form.name <;> cases service with
  | none => all_goals simp [agentAttempt, h]
  | some selected =>
    all_goals
      cases hr : selected.ready <;> cases hm : selectedModel selected form <;>
        simp [agentAttempt, h, hr, hm]

theorem missingModel (form : AgentForm) (selected : Provider) (project : Bool)
    (name : String) (h : cleaned form.name = some name)
    (configured : cleaned selected.model = none) (fallback : cleaned (form.model.getD "") = none) :
    agentAttempt form .provider project (some selected) = .error .checkAIService := by
  cases hr : selected.ready <;> simp [agentAttempt, h, hr, selectedModel, configured, fallback]

def calls (attempt : Except Guidance α) : List α :=
  match attempt with
  | .error _ => []
  | .ok payload => [payload]

def closes (attempt : Except Guidance α) (success : Bool) (closeOnSuccess : α → Bool) : Bool :=
  (calls attempt).any fun payload => success && closeOnSuccess payload

def agentClosesOnSuccess : AgentPayload → Bool
  | .enroll .. => false
  | _ => true

theorem singleAttempt (attempt : Except Guidance α) (success : Bool) (closesAfter : α → Bool) :
    (calls attempt).length ≤ 1 ∧
    (closes attempt success closesAfter = true ↔
      ∃ payload, attempt = .ok payload ∧ success = true ∧ closesAfter payload = true) := by
  cases attempt <;> simp [calls, closes]

def nameFixtures : List (String × Option String) :=
  [("", none), ("   ", none), ("\u00a0\u00a0", none), (" \u00a0 ", none),
   ("Ship the fix", some "Ship the fix"), ("  Ship the fix  ", some "Ship the fix"),
   ("\u00a0修正 计划 \u00a0", some "修正 计划")]

def taskFixture (title : String) : TaskPayload :=
  ⟨title, "project", "brief", "normal", "", false, [], none⟩

def agentFixture (name : String) : AgentForm :=
  ⟨name, "codex", "/workspace", some "workspace", some "project", "", none, ""⟩

theorem fixtureClose :
    (nameFixtures.map fun (name, _) =>
      closes (taskAttempt (taskFixture name) true false true false []) true (fun _ => true)) =
      [false, false, false, false, true, true, true] ∧
    (nameFixtures.map fun (name, _) =>
      closes (agentAttempt (agentFixture name) .cli true none) true agentClosesOnSuccess) =
      [false, false, false, false, true, true, true] ∧
    closes (agentAttempt (agentFixture "Local Worker") .localCli true none) true
      agentClosesOnSuccess = false := by
  decide

theorem trimFixtures : nameFixtures.map (fun (input, _) => cleaned input) = nameFixtures.map Prod.snd := by
  decide

theorem taskFixtures : nameFixtures.map (fun (input, _) =>
      taskAttempt (taskFixture input) true false true false []) =
    [.error .taskTitleInline, .error .taskTitleBanner, .error .taskTitleBanner,
     .error .taskTitleBanner, .ok (taskFixture "Ship the fix"), .ok (taskFixture "Ship the fix"),
     .ok (taskFixture "修正 计划")] := by
  decide

theorem agentFixtures : nameFixtures.map (fun (input, _) =>
      agentAttempt (agentFixture input) .cli true none) = nameFixtures.map (fun (_, expected) =>
    match expected with
    | none => .error .agentName
    | some name => .ok (.cli name "codex" (some "/workspace") (some "workspace") (some "project") none)) ∧
    agentAttempt (agentFixture "Provider Worker") .provider true
      (some ⟨"anthropic", true, ""⟩) = .error .checkAIService := by
  decide

inductive Layer where
  | shared | entities | features | widgets | pages | app
  deriving DecidableEq

def Layer.rank : Layer → Nat
  | .shared => 0
  | .entities => 1
  | .features => 2
  | .widgets => 3
  | .pages => 4
  | .app => 5

def Layer.sliced : Layer → Prop
  | .entities | .features | .widgets | .pages => True
  | _ => False

instance (l : Layer) : Decidable l.sliced := by cases l <;> unfold Layer.sliced <;> infer_instance

structure Module where
  layer : Layer
  slice : String
  barrel : Bool

def routeExempt (route : String) : Prop :=
  route ∈ ["__root.tsx", "__root.ts", "landing.ts", "public-auth.ts"]

def routeRule (s t : Module) (route : Option String) (names : Option (List String)) : Prop :=
  ∀ file, route = some file → s.layer = .app → s.slice = "routes" → ¬routeExempt file →
    t.layer ≠ .features ∧ t.layer ≠ .widgets ∧
      (t.layer = .pages → ∀ ns, names = some ns → ∀ n ∈ ns, n.endsWith "Page" = true)

def layerRule (s t : Module) : Prop :=
  t.layer.rank ≤ s.layer.rank ∧
    (s.layer = t.layer → s.layer.sliced → s.slice = t.slice ∧ t.barrel = false) ∧
    (s.layer ≠ t.layer → t.layer.sliced → t.barrel = true)

def admitted (s t : Module) (route : Option String) (names : Option (List String)) : Prop :=
  routeRule s t route names ∧ layerRule s t

theorem sameLayerIff (s t : Module) (h : s.layer = t.layer) :
    layerRule s t ↔ (s.layer.sliced → s.slice = t.slice ∧ t.barrel = false) := by
  simp [layerRule, h]

theorem otherLayerIff (s t : Module) (h : s.layer ≠ t.layer) :
    layerRule s t ↔ t.layer.rank < s.layer.rank ∧ (t.layer.sliced → t.barrel = true) := by
  have hr : t.layer.rank ≠ s.layer.rank := by
    intro equal
    apply h
    revert equal
    generalize s.layer = source
    generalize t.layer = target
    cases source <;> cases target <;> decide
  simp [layerRule, h, Nat.lt_iff_le_and_ne, hr]

theorem routeException (s t : Module) (file : String) (names : Option (List String))
    (h : routeExempt file) : admitted s t (some file) names ↔ layerRule s t := by
  simp [admitted, routeRule, h]

theorem dynamicPage (s t : Module) (file : String) (h : t.layer = .pages) :
    admitted s t (some file) none ↔ layerRule s t := by
  simp [admitted, routeRule, h]

inductive Resolved where
  | package | externalShared | rejected | inside (target : Option Module)

def allowedReference (source : Module) (resolved : Resolved) (route : Option String)
    (names : Option (List String)) : Prop :=
  match resolved with
  | .package | .externalShared => True
  | .rejected | .inside none => False
  | .inside (some target) => admitted source target route names

theorem resolverExceptions (s : Module) (route : Option String) (names : Option (List String)) :
    allowedReference s .package route names ∧ allowedReference s .externalShared route names ∧
    ¬allowedReference s .rejected route names ∧ ¬allowedReference s (.inside none) route names := by
  simp [allowedReference]

inductive Path : Module → Module → Bool → Prop where
  | nil : Path s s false
  | step : admitted s m route names → Path m t descends →
      Path s t (decide (s.layer ≠ m.layer) || descends)

theorem pathRank {s t : Module} {descends : Bool} (path : Path s t descends) :
    t.layer.rank ≤ s.layer.rank ∧ (descends = true → t.layer.rank < s.layer.rank) := by
  induction path with
  | nil => simp
  | @step s m route names t descends edge tail ih =>
    refine ⟨Nat.le_trans ih.1 edge.2.1, ?_⟩
    intro strict
    by_cases h : s.layer = m.layer
    · exact Nat.lt_of_lt_of_le (ih.2 (by simpa [h] using strict)) edge.2.1
    · exact Nat.lt_of_le_of_lt ih.1 ((otherLayerIff s m h).mp edge.2).1

theorem noInterLayerCycle (m : Module) : ¬Path m m true := by
  intro path
  exact Nat.lt_irrefl _ ((pathRank path).2 rfl)

theorem sameLayerCyclesPassLayerRules (l : Layer) (left right : String)
    (h : l.sliced → left = right) :
    layerRule ⟨l, left, false⟩ ⟨l, right, false⟩ ∧
    layerRule ⟨l, right, false⟩ ⟨l, left, false⟩ := by
  simpa [layerRule] using And.intro h (fun hs => (h hs).symm)

end Forge.Browser
