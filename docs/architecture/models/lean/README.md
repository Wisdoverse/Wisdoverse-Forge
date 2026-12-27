# Verify the Forge models with Lean

Use [Lean 4](https://lean-lang.org/install/) with the version in [lean-toolchain](lean-toolchain).
Run these commands from the repository root. The models use only the Lean distribution.

```sh
cd docs/architecture/models/lean
lean --version
lean -j1 -DwarningAsError=true WalHandoff.lean
lean -j1 -DwarningAsError=true Schema.lean
lean -j1 -DwarningAsError=true TaskWrites.lean
lean -j1 -DwarningAsError=true Delivery.lean
lean -j1 -DwarningAsError=true TaskStatus.lean
lean -j1 -DwarningAsError=true Bounds.lean
```

Expect version 4.37.1 and a zero exit code. If a check fails, compare the first failed
theorem with its implementation and tests before changing the model.
A proof covers the stated transition rules. Check the linked implementation separately
after changing a rule.

## Sidecar delivery

[WalHandoff.lean](WalHandoff.lean) starts when the sidecar appends one event
to the write-ahead log (WAL). Induction covers any finite number of sequential
attempts, including retries after a timeout, lost reply or failed file removal.

- `noLoss` and `confirmedRemoval` prove that either the record remains buffered or
  the broker has accepted it, and that deletion requires a positive reply.
- `copiesBounded` and `copyBoundAttained` prove the upper bound of one accepted
  copy per attempt. Every attempt can succeed even if every reply is lost.
- `healthyRemoval`, `duplicateAcceptance` and `legacyPrematureRemoval` exhibit
  successful cleanup, duplicate delivery and the previous loss after a local flush.

The [live and replay paths](../../../../rust/bins/sidecar/src/unix_socket_listener.rs)
share `attempt_durable_publish`. It returns `Ack` only after
[`publish_and_wait_for_ack`](../../../../rust/bins/sidecar/src/publisher.rs) receives
the JetStream reply. Both paths then call [`Wal::acknowledge`](../../../../rust/bins/sidecar/src/wal.rs).
The [broker test and TLC run](../../overview.md#check-the-sidecar-wal-handoff)
exercise this boundary and the two-attempt model.

The proof assumes a stable file until deletion, retained stream copies and
a reply tied to the current attempt. It excludes overlapping attempts, late
broker actions, pre-append failure and stream expiry. A trace can keep retrying
forever. Eventual delivery and exactly-once delivery do not follow.

## Stored values and concurrent writes

[Schema.lean](Schema.lean) compares the [database constraints](../../../../rust/crates/db/migrations)
with the [Rust status types](../../../../rust/crates/core/src/types.rs) and
[queue writes](../../../../rust/crates/jobs/src/queue.rs). Completing a job deletes
its row. It also checks Agent runtime fields, clone projections, live directory
uniqueness, nullable review status and the shape of Agent lifecycle receipts.
The sequence check assumes inputs already fit a PostgreSQL bigint.

[TaskWrites.lean](TaskWrites.lean) models the [task repository](../../../../rust/crates/api/src/repositories/orchestration/mod.rs).
A batch can retire only selected tasks still eligible when locked. The proof
assumes a common cutoff and the same ID for each pair of row observations.
A direct guarded PATCH must match both the observed status and the row version.
Even a sequence that returns to the original status conflicts if every committed
update advances the version. Metadata-only updates skip this guard.

## Event receipts and participant release

[Delivery.lean](Delivery.lean) models the [ingest transaction](../../../../rust/crates/jobs/src/event_consumer.rs).
A receipt with an event ID and a missing generation could pass migration 095
because a SQL check accepts an unknown result. [Migration 098](../../../../rust/crates/db/migrations/098_require_event_receipt_generation.sql)
requires a generation for new receipts. [Migration 099](../../../../rust/crates/db/migrations/099_validate_event_receipt_generation.sql)
checks existing rows. The model preserves uniqueness for indexed receipts and
active dispatches. Repeating a committed receipt leaves database effects unchanged
under atomic processing and serialized decisions for that key. Legacy receipts
without IDs are outside this guarantee.

In the [task service](../../../../rust/crates/api/src/services/orchestration.rs),
a terminal or quota-block write must commit before its participant can be
released. The proof orders steps by their position in the execution.
[Lease recovery](../../../../rust/crates/jobs/src/participant_liveness.rs)
can keep a participant busy when it still owns another working task.
Acknowledgements, age and the number of newer messages on a subject all
affect [queue retention](../../../../rust/bins/server/src/streams.rs).

Use the database and broker tests to check installed constraints, locking,
commit behavior, stream limits and actual worker progress.

## Task transitions and retry

[TaskStatus.lean](TaskStatus.lean) compares all 49 pairs in the
[Rust move table](../../../../rust/crates/core/src/types.rs) and
[migration 114](../../../../rust/crates/db/migrations/114_orchestration_task_status_transitions.sql).
The two agree on every status change. The trigger skips updates with equal statuses.
Rust rejects three of those self-moves, for working, completed and failed tasks.

Only completed tasks must stay in the same state through every finite sequence of
allowed writes. Failed and canceled tasks can reopen. All seven states are reachable
from backlog in this graph.

The [retry policy](../../../../rust/crates/api/src/domain/orchestration.rs) checks
approval before accepting a retry. The proof groups reasons by the two strings the
policy compares, with one class for all other inputs. Each admitted retry can reset
to the [initial lane](../../../../rust/crates/core/src/orchestration_view.rs)
under both write policies, across all 16 combinations of missing input, approval,
parent and dependency flags. Run the [database tests](../../../../rust/crates/api/tests/orchestration_blocked_reasons_test/retry.rs)
to check stored metadata, conflicting writes and dispatch.

## Integer limits

[Bounds.lean](Bounds.lean) checks these rules using exact arithmetic.

- The [replay window](../../../../rust/crates/jobs/src/replay_window.rs) includes both
  300-second endpoints. Even opposite signed 64-bit extremes fit an unsigned difference.
- The [Docker stop timeout](../../../../rust/crates/platform/src/container.rs) must fit a
  signed 32-bit integer. The [terminal input cap](../../../../rust/crates/api/src/gateway/ws.rs)
  rejects a 65,537-byte payload even though that size fits the WebSocket cap.
  Encoded frame size and transport behavior need separate tests.
- Given a baseline, the [gzip check](../../../../scripts/check-bundle-budget.mjs)
  allows the smaller of the [absolute budget](../../../../scripts/bundle-budget.json)
  and 105% of the baseline rounded down to whole bytes. This assumes exact sums and products.
- With positive totals, passing both [extension thresholds](../../../../tests/vitest.config.ts)
  implies passing the lower one on pooled counts. For each of the four metrics, a
  pooled result can pass even the higher threshold while TypeScript misses its own.

The coverage result models integer hundredths of a percentage point. It excludes
empty groups, zero totals and floating-point rounding. For example, `@vitest/istanbul-lib-coverage` 2.1.1
reports 71.47% for 7,147,000,004,191 hits out of 10,000,000,005,864. The exact
ratio falls just below the floor. Keep the actual coverage run as the CI check.
