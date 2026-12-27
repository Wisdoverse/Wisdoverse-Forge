import Std

namespace Forge.Projection

inductive CloneStatus where
  | queued | cloning | ready | failed | cancelled | other

inductive CloneClass where
  | auth | notFound | network | timeout | tooLarge | internal

inductive StoredClass where
  | known (kind : CloneClass) | missing | unknown

def cloneSummary : CloneClass → String
  | .auth => "The code host rejected Forge's access to this repository. Check the saved code access in Settings, then retry the clone."
  | .notFound => "Forge could not find this repository. Check the project's code link, then retry the clone."
  | .network => "Forge could not reach the code host. Check the project's code link and the server's network, then retry the clone."
  | .timeout => "The code host took too long to respond. Wait a few minutes, then retry the clone."
  | .tooLarge => "This repository is larger than the server's clone size limit. Ask an administrator about the limit, then retry the clone."
  | .internal => "The clone failed inside Forge. Retry the clone; if it keeps failing, ask an administrator to check the server logs."

def classSummary : StoredClass → String
  | .known kind => cloneSummary kind
  | .missing | .unknown => cloneSummary .internal

def cancelledSummary : String :=
  "The clone was cancelled because the project was deleted or renamed before it finished."

def cloneMessage (status : CloneStatus) (kind : StoredClass) (_storedText : Option String) :
    Option String :=
  match status with
  | .failed => some (classSummary kind)
  | .cancelled => some cancelledSummary
  | _ => none

def failureEventMessage (kind : StoredClass) : String := classSummary kind

def auditMessage (isCloneFailed : Bool) (kind : StoredClass) (field : Option String) :
    Option String :=
  if isCloneFailed then field.map (fun _ => classSummary kind) else field

theorem failedKnown (kind : CloneClass) (text : Option String) :
    cloneMessage .failed (.known kind) text = some (cloneSummary kind) := rfl

theorem failedFallback (text : Option String) :
    cloneMessage .failed .missing text = some (cloneSummary .internal) ∧
    cloneMessage .failed .unknown text = some (cloneSummary .internal) := ⟨rfl, rfl⟩

theorem cancelledAndOther (kind : StoredClass) (text : Option String) :
    cloneMessage .cancelled kind text = some cancelledSummary ∧
    cloneMessage .queued kind text = none ∧ cloneMessage .cloning kind text = none ∧
    cloneMessage .ready kind text = none ∧ cloneMessage .other kind text = none :=
  ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem cloneTextIndependent (status : CloneStatus) (kind : StoredClass) (a b : Option String) :
    cloneMessage status kind a = cloneMessage status kind b := by cases status <;> rfl

theorem failureSurfacesAgree (kind : StoredClass) (apiText : Option String) (auditText : String) :
    cloneMessage .failed kind apiText = some (failureEventMessage kind) ∧
    auditMessage true kind (some auditText) = some (failureEventMessage kind) :=
  ⟨rfl, rfl⟩

theorem auditPreservation (kind : StoredClass) (field : Option String) :
    auditMessage true kind none = none ∧ auditMessage false kind field = field := ⟨rfl, rfl⟩

inductive SsoCode where
  | accessDenied | invalidRequest | accountNotAllowed | failed

def ssoCodeText : SsoCode → String
  | .accessDenied => "access_denied"
  | .invalidRequest => "sso_invalid_request"
  | .accountNotAllowed => "sso_account_not_allowed"
  | .failed => "sso_failed"

inductive CallbackFailure where
  | queryRejected | handler (code : SsoCode)

def callbackResponse : CallbackFailure → Nat × Option String
  | .queryRejected => (400, none)
  | .handler code => (303, some (ssoCodeText code))

theorem callbackHandlerCodes (code : SsoCode) :
    (callbackResponse (.handler code)).1 = 303 ∧
    (callbackResponse (.handler code)).2 ∈
      [some "access_denied", some "sso_invalid_request", some "sso_account_not_allowed", some "sso_failed"] := by
  cases code <;> decide

theorem rejectedQueryCategory : callbackResponse .queryRejected = (400, none) := rfl

def cardProjection (header reduced : List Char) : List Char :=
  header ++ reduced.take (300 - header.length)

theorem cardScalarLengthExact (header reduced : List Char) (fits : header.length ≤ 300) :
    (cardProjection header reduced).length = min 300 (header.length + reduced.length) := by
  simp only [cardProjection, List.length_append, List.length_take]
  omega

theorem cardScalarBound (header reduced : List Char) (fits : header.length ≤ 300) :
    (cardProjection header reduced).length ≤ 300 := by
  rw [cardScalarLengthExact header reduced fits]
  exact Nat.min_le_left _ _

inductive BillingBody where
  | card | fixed

def billingBody (kind : BillingBody) (header fixed reduced : List Char) : List Char :=
  match kind with
  | .fixed => header ++ fixed
  | .card =>
    let body := reduced.take (300 - header.length)
    if body.isEmpty then header ++ fixed else cardProjection header reduced

theorem fixedBillingBody (header fixed a b : List Char) :
    billingBody .fixed header fixed a = header ++ fixed ∧
    billingBody .fixed header fixed a = billingBody .fixed header fixed b := ⟨rfl, rfl⟩

theorem billingScalarBound (kind : BillingBody) (header fixed reduced : List Char)
    (fixedFits : header.length + fixed.length ≤ 300) :
    (billingBody kind header fixed reduced).length ≤ 300 := by
  have prefixFits : header.length ≤ 300 := by omega
  cases kind with
  | fixed => simpa [billingBody] using fixedFits
  | card =>
    simp only [billingBody]
    split
    · simpa using fixedFits
    · exact cardScalarBound header reduced prefixFits

def dependencyScanInput (formatted : List Char) : List Char :=
  formatted.take (16 * 1024)

def dependencyLog (redact : List Char → List Char) (formatted : List Char) :
    String × List Char :=
  ("upstream dependency call failed", (redact (dependencyScanInput formatted)).take 1024)

theorem dependencyInputBound (formatted : List Char) :
    (dependencyScanInput formatted).length ≤ 16384 := by
  simp only [dependencyScanInput, List.length_take]
  exact Nat.min_le_left _ _

theorem dependencyLogCategoryAndBound (redact : List Char → List Char) (formatted : List Char) :
    (dependencyLog redact formatted).1 = "upstream dependency call failed" ∧
    (dependencyLog redact formatted).2.length ≤ 1024 := by
  constructor
  · rfl
  · simp only [dependencyLog, List.length_take]
    exact Nat.min_le_left _ _

end Forge.Projection
