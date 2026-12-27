import Std

namespace Forge.Scope

inductive OrganizationId where
  | first | second
  deriving DecidableEq

inductive AgentId where
  | first | second
  deriving DecidableEq

inductive UserId where
  | shared | firstMember
  deriving DecidableEq

inductive MemoryId where
  | first | second
  deriving DecidableEq

structure MemoryRow (Payload : Type) where
  owner : OrganizationId
  payload : Payload

abbrev Memory (Payload : Type) := MemoryId → MemoryRow Payload

def updateMemory (rows : Memory Payload) (org : OrganizationId)
    (id : MemoryId) (payload : Payload) : Option (MemoryId × Memory Payload) :=
  if (rows id).owner = org then
    some (id, fun rowId =>
      if rowId = id then { rows rowId with payload := payload } else rows rowId)
  else
    none

theorem updateMemory_correct (rows : Memory Payload) (org : OrganizationId)
    (id : MemoryId) (payload : Payload) (eligible : (rows id).owner = org) :
    ∃ updated, updateMemory rows org id payload = some (id, updated) ∧
      (updated id).payload = payload ∧
      (∀ rowId, (updated rowId).owner = (rows rowId).owner) ∧
      (∀ rowId, rowId ≠ id → updated rowId = rows rowId) := by
  refine ⟨fun rowId => if rowId = id then { rows rowId with payload := payload } else rows rowId,
    ?_, ?_, ?_, ?_⟩
  · simp [updateMemory, eligible]
  · simp
  · intro rowId
    by_cases same : rowId = id <;> simp [same]
  · intro rowId different
    simp [different]

abbrev AgentOwners := AgentId → OrganizationId

structure EventReference where
  organization : OrganizationId
  agent : AgentId

structure ParticipantReference where
  organization : OrganizationId
  agent : AgentId

def insertEvent (owners : AgentOwners) (org : OrganizationId) (agent : AgentId) :
    Option EventReference :=
  if owners agent = org then some ⟨org, agent⟩ else none

def insertParticipant (owners : AgentOwners) (org : OrganizationId) (agent : AgentId) :
    Option ParticipantReference :=
  if owners agent = org then some ⟨org, agent⟩ else none

theorem insertedEvent_joins (owners : AgentOwners) (org : OrganizationId)
    (agent : AgentId) (event : EventReference)
    (inserted : insertEvent owners org agent = some event) :
    event.agent = agent ∧ event.organization = org ∧
      owners event.agent = event.organization := by
  by_cases eligible : owners agent = org
  · simp [insertEvent, eligible] at inserted
    cases inserted
    exact ⟨rfl, rfl, eligible⟩
  · simp [insertEvent, eligible] at inserted

theorem insertedParticipant_joins (owners : AgentOwners) (org : OrganizationId)
    (agent : AgentId) (participant : ParticipantReference)
    (inserted : insertParticipant owners org agent = some participant) :
    participant.agent = agent ∧ participant.organization = org ∧
      owners participant.agent = participant.organization := by
  by_cases eligible : owners agent = org
  · simp [insertParticipant, eligible] at inserted
    cases inserted
    exact ⟨rfl, rfl, eligible⟩
  · simp [insertParticipant, eligible] at inserted

abbrev Membership := OrganizationId → UserId → Bool
abbrev Collaborators := AgentId → UserId → Prop

def consistent (owners : AgentOwners) (members : Membership) (stored : Collaborators) :
    Prop :=
  ∀ agent user, stored agent user → members (owners agent) user = true

def addCollaborator (owners : AgentOwners) (members : Membership)
    (stored : Collaborators) (org : OrganizationId) (agent : AgentId) (user : UserId) :
    Option Collaborators :=
  if owners agent = org ∧ members org user = true then
    some (fun otherAgent otherUser =>
      stored otherAgent otherUser ∨ (otherAgent = agent ∧ otherUser = user))
  else
    none

theorem addCollaborator_preservesMembership (owners : AgentOwners) (members : Membership)
    (stored : Collaborators) (org : OrganizationId) (agent : AgentId) (user : UserId)
    (initial : consistent owners members stored)
    (eligibleAgent : owners agent = org) (eligibleMember : members org user = true) :
    ∃ updated, addCollaborator owners members stored org agent user = some updated ∧
      updated agent user ∧
      (∀ otherAgent otherUser, stored otherAgent otherUser → updated otherAgent otherUser) ∧
      consistent owners members updated := by
  refine ⟨fun otherAgent otherUser =>
    stored otherAgent otherUser ∨ (otherAgent = agent ∧ otherUser = user),
    ?_, Or.inr ⟨rfl, rfl⟩, ?_, ?_⟩
  · simp [addCollaborator, eligibleAgent, eligibleMember]
  · intro otherAgent otherUser present
    exact Or.inl present
  · intro otherAgent otherUser present
    rcases present with old | ⟨rfl, rfl⟩
    · exact initial otherAgent otherUser old
    · simpa [eligibleAgent] using eligibleMember

def memoryRows : Memory Nat
  | .first => ⟨.first, 7⟩
  | .second => ⟨.second, 11⟩

def firstMemoryUpdate : Memory Nat
  | .first => ⟨.first, 17⟩
  | .second => ⟨.second, 11⟩

def secondMemoryUpdate : Memory Nat
  | .first => ⟨.first, 7⟩
  | .second => ⟨.second, 29⟩

def agentOwners : AgentOwners
  | .first => .first
  | .second => .second

def memberships : Membership
  | _, .shared => true
  | .first, .firstMember => true
  | .second, .firstMember => false

def initialCollaborators : Collaborators :=
  fun agent user => agent = .first ∧ user = .firstMember

theorem memoryExamples :
    updateMemory memoryRows .first .first 17 = some (.first, firstMemoryUpdate) ∧
    updateMemory memoryRows .second .second 29 = some (.second, secondMemoryUpdate) := by
  constructor <;> apply congrArg some <;> apply congrArg (Prod.mk _) <;>
    funext rowId <;> cases rowId <;> rfl

theorem eventExamples :
    insertEvent agentOwners .first .first = some ⟨.first, .first⟩ ∧
    insertEvent agentOwners .second .second = some ⟨.second, .second⟩ := by
  exact ⟨rfl, rfl⟩

theorem participantExamples :
    insertParticipant agentOwners .first .first = some ⟨.first, .first⟩ ∧
    insertParticipant agentOwners .second .second = some ⟨.second, .second⟩ := by
  exact ⟨rfl, rfl⟩

theorem collaboratorExamples :
    ∃ first second,
      addCollaborator agentOwners memberships initialCollaborators .first .first .shared =
        some first ∧
      addCollaborator agentOwners memberships first .second .second .shared = some second ∧
      second .first .firstMember ∧ second .first .shared ∧ second .second .shared ∧
      consistent agentOwners memberships second := by
  have initial : consistent agentOwners memberships initialCollaborators := by
    intro agent user present
    rcases present with ⟨rfl, rfl⟩
    rfl
  obtain ⟨first, insertedFirst, presentFirst, keptFirst, consistentFirst⟩ :=
    addCollaborator_preservesMembership agentOwners memberships initialCollaborators
      .first .first .shared initial rfl rfl
  obtain ⟨second, insertedSecond, presentSecond, keptSecond, consistentSecond⟩ :=
    addCollaborator_preservesMembership agentOwners memberships first
      .second .second .shared consistentFirst rfl rfl
  exact ⟨first, second, insertedFirst, insertedSecond,
    keptSecond .first .firstMember (keptFirst .first .firstMember ⟨rfl, rfl⟩),
    keptSecond .first .shared presentFirst, presentSecond, consistentSecond⟩

end Forge.Scope
