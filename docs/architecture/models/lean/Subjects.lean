import Std

namespace Forge.Subjects

structure AgentId where
  value : Fin (2 ^ 128)
  deriving DecidableEq, Repr

inductive RuntimeKind where
  | container | cli | api
  deriving DecidableEq, Repr

inductive Token where
  | literal (value : String)
  | uuid (owner : AgentId)
  | durable (stem : String) (owner : AgentId)
  | runtime (kind : RuntimeKind)
  deriving DecidableEq, Repr

abbrev Subject := List Token

inductive Permission where
  | publishAllow | publishDeny | subscribeAllow | subscribeDeny
  deriving DecidableEq, Repr

def kindSlug : RuntimeKind → String
  | .container => "container"
  | .cli => "cli"
  | .api => "api"

def literals (parts : List String) : Subject := parts.map Token.literal

def qualified (stem : List String) (kind : Option RuntimeKind) (id : AgentId) : Subject :=
  literals stem ++ kind.toList.map Token.runtime ++ [.uuid id]

def assignment (kind : Option RuntimeKind) (id : AgentId) : Subject :=
  qualified ["orchestration", "assigned"] kind id

def consumer (stem : List String) (id : AgentId) : Subject :=
  literals (stem ++ ["ORCHESTRATION_ASSIGNMENTS"]) ++ [.durable "orch-assignment-" id]

def consumerApi (operation : List String) (id : AgentId) : Subject :=
  consumer (["$JS", "API", "CONSUMER"] ++ operation) id

def inbox : Subject := literals ["_INBOX", ">"]

def commonDenies : List Subject :=
  [literals ["$SYS", ">"], literals ["$SRV", ">"], literals ["broadcast", ">"]]

def build (id : AgentId) (kind : RuntimeKind) : Permission → List Subject
  | .publishAllow =>
      [qualified ["events", "ingest"] (some kind) id,
       qualified ["events", "ingest"] none id,
       [.literal "sidecar", .uuid id, .literal "heartbeat"],
       qualified ["orchestration", "result"] (some kind) id,
       qualified ["orchestration", "result"] none id,
       [.literal "creds", .uuid id],
       consumerApi ["CREATE"] id ++ assignment none id,
       consumerApi ["CREATE"] id ++ assignment (some kind) id,
       consumerApi ["INFO"] id,
       consumerApi ["MSG", "NEXT"] id,
       consumer ["$JS", "ACK"] id ++ [.literal ">"],
       inbox]
  | .publishDeny => commonDenies ++ [literals ["orchestration", "assigned", ">"]]
  | .subscribeAllow => [[.literal "sidecar", .uuid id, .literal "cmd"], assignment none id, inbox]
  | .subscribeDeny => commonDenies

def expected (u : AgentId) (k : RuntimeKind) : Permission → List Subject
  | .publishAllow =>
      [[.literal "events", .literal "ingest", .runtime k, .uuid u],
       [.literal "events", .literal "ingest", .uuid u],
       [.literal "sidecar", .uuid u, .literal "heartbeat"],
       [.literal "orchestration", .literal "result", .runtime k, .uuid u],
       [.literal "orchestration", .literal "result", .uuid u],
       [.literal "creds", .uuid u],
       [.literal "$JS", .literal "API", .literal "CONSUMER", .literal "CREATE",
        .literal "ORCHESTRATION_ASSIGNMENTS", .durable "orch-assignment-" u,
        .literal "orchestration", .literal "assigned", .uuid u],
       [.literal "$JS", .literal "API", .literal "CONSUMER", .literal "CREATE",
        .literal "ORCHESTRATION_ASSIGNMENTS", .durable "orch-assignment-" u,
        .literal "orchestration", .literal "assigned", .runtime k, .uuid u],
       [.literal "$JS", .literal "API", .literal "CONSUMER", .literal "INFO",
        .literal "ORCHESTRATION_ASSIGNMENTS", .durable "orch-assignment-" u],
       [.literal "$JS", .literal "API", .literal "CONSUMER", .literal "MSG", .literal "NEXT",
        .literal "ORCHESTRATION_ASSIGNMENTS", .durable "orch-assignment-" u],
       [.literal "$JS", .literal "ACK", .literal "ORCHESTRATION_ASSIGNMENTS",
        .durable "orch-assignment-" u, .literal ">"],
       [.literal "_INBOX", .literal ">"]]
  | .publishDeny =>
      [[.literal "$SYS", .literal ">"], [.literal "$SRV", .literal ">"],
       [.literal "broadcast", .literal ">"], [.literal "orchestration", .literal "assigned", .literal ">"]]
  | .subscribeAllow =>
      [[.literal "sidecar", .uuid u, .literal "cmd"],
       [.literal "orchestration", .literal "assigned", .uuid u], [.literal "_INBOX", .literal ">"]]
  | .subscribeDeny =>
      [[.literal "$SYS", .literal ">"], [.literal "$SRV", .literal ">"], [.literal "broadcast", .literal ">"]]

theorem exact_configuration (id : AgentId) (kind : RuntimeKind) (permission : Permission) :
    build id kind permission = expected id kind permission := by
  cases permission <;> rfl

def owner : Token → Option AgentId
  | .uuid id | .durable _ id => some id
  | _ => none

def runtime : Token → Option String
  | .runtime kind => some (kindSlug kind)
  | _ => none

def projections (subject : Subject) : List AgentId × List String :=
  (subject.filterMap owner, subject.filterMap runtime)

def expectedProjections (id : AgentId) (slug : String) : Permission → List (List AgentId × List String)
  | .publishAllow =>
      [([id], [slug]), ([id], []), ([id], []), ([id], [slug]), ([id], []), ([id], []),
       ([id, id], []), ([id, id], [slug]), ([id], []), ([id], []), ([id], []), ([], [])]
  | .publishDeny => [([], []), ([], []), ([], []), ([], [])]
  | .subscribeAllow => [([id], []), ([id], []), ([], [])]
  | .subscribeDeny => [([], []), ([], []), ([], [])]

theorem configuration_projections (id : AgentId) (kind : RuntimeKind) (permission : Permission) :
    (build id kind permission).map projections = expectedProjections id (kindSlug kind) permission := by
  cases permission <;> rfl

theorem runtime_slugs :
    [RuntimeKind.container, .cli, .api].map kindSlug = ["container", "cli", "api"] := rfl

def sampleId : AgentId := ⟨0⟩

def eraseOwner : Token → Token
  | .uuid _ => .uuid sampleId
  | .durable stem _ => .durable stem sampleId
  | token => token

theorem erase_owners (id : AgentId) (kind : RuntimeKind) (permission : Permission) :
    (build id kind permission).map (List.map eraseOwner) = build sampleId kind permission := by
  cases permission <;> rfl

theorem distinct_configuration (id : AgentId) (kind : RuntimeKind) (permission : Permission) :
    (build id kind permission).Nodup := by
  have erased : ((build id kind permission).map (List.map eraseOwner)).Nodup := by
    rw [erase_owners]
    cases permission <;> cases kind <;> decide
  exact (List.pairwise_map.mp erased).imp (fun h eq => h (congrArg (List.map eraseOwner) eq))

end Forge.Subjects
