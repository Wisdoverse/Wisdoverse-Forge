----------------------------- MODULE PromptGuard -----------------------------
EXTENDS Naturals
CONSTANT Legacy
VARIABLES admitted, sender, interrupted, closed, cleaned
vars == <<admitted, sender, interrupted, closed, cleaned>>

Init == /\ admitted = 0 /\ sender = 0
        /\ interrupted = {} /\ closed = {} /\ cleaned = {}

Admit == /\ sender = 0 /\ admitted < 3
         /\ admitted' = admitted + 1 /\ sender' = admitted'
         /\ UNCHANGED <<interrupted, closed, cleaned>>

RejectBusy == sender # 0 /\ UNCHANGED vars

Interrupt == /\ sender # 0
             /\ interrupted' = interrupted \cup {sender} /\ sender' = 0
             /\ UNCHANGED <<admitted, closed, cleaned>>

Close(id) == /\ id \notin closed
             /\ closed' = closed \cup {id}
             /\ UNCHANGED <<admitted, sender, interrupted, cleaned>>

Cleanup(id) == /\ id \in closed \ cleaned
               /\ cleaned' = cleaned \cup {id}
               /\ sender' = IF Legacy \/ sender \in closed THEN 0 ELSE sender
               /\ UNCHANGED <<admitted, interrupted, closed>>

Done == /\ admitted = 3 /\ sender = 0 /\ cleaned = 1..admitted
        /\ UNCHANGED vars

Next == \/ Admit \/ RejectBusy \/ Interrupt \/ Done
        \/ \E id \in 1..admitted : Close(id) \/ Cleanup(id)

WellFormed == /\ admitted \in 0..3 /\ sender \in 0..admitted
              /\ interrupted \subseteq 1..admitted /\ closed \subseteq 1..admitted
              /\ cleaned \subseteq closed /\ sender \notin interrupted \cup cleaned

LiveHasSender == \A id \in (1..admitted) \ (closed \cup interrupted) : sender = id
=============================================================================
