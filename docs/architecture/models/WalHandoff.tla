----------------------------- MODULE WalHandoff -----------------------------
EXTENDS Naturals
CONSTANT Legacy
VARIABLES phase, wal, attempts, copies
vars == <<phase, wal, attempts, copies>>

Init == /\ phase = "pending" /\ wal = TRUE
        /\ attempts = 0 /\ copies = 0

Send == /\ phase = "pending" /\ attempts < 2
        /\ phase' = "sent" /\ attempts' = attempts + 1
        /\ UNCHANGED <<wal, copies>>

Store == /\ phase = "sent"
         /\ phase' = "stored" /\ copies' = copies + 1
         /\ UNCHANGED <<wal, attempts>>

Receive == /\ phase = "stored"
           /\ phase' = "confirmed"
           /\ UNCHANGED <<wal, attempts, copies>>

Retain == /\ phase \in {"sent", "stored", "confirmed"}
          /\ phase' = "pending"
          /\ UNCHANGED <<wal, attempts, copies>>

Remove == /\ IF Legacy THEN phase \in {"sent", "stored"} ELSE phase = "confirmed"
          /\ wal' = FALSE
          /\ UNCHANGED <<phase, attempts, copies>>

Next == \/ wal /\ (Send \/ Store \/ (~Legacy /\ Receive) \/ Retain \/ Remove)
        \/ (~wal \/ (phase = "pending" /\ attempts = 2)) /\ UNCHANGED vars

Bounds == /\ attempts \in 0..2 /\ copies \in 0..attempts
          /\ phase \in {"pending", "sent", "stored", "confirmed"} /\ wal \in BOOLEAN
NoLoss == wal \/ copies > 0
ConfirmedRemoval == wal \/ phase = "confirmed"
NoDuplicates == copies < 2
NeverRemoved == wal
=============================================================================
