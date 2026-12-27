# Verify the Forge models with Lean

Use [Lean 4](https://lean-lang.org/install/) with the version in [lean-toolchain](lean-toolchain).
Run these commands from the repository root. The models use only the Lean distribution.

```sh
cd docs/architecture/models/lean
lean --version
lean -j1 -DwarningAsError=true Release.lean
lean -j1 -DwarningAsError=true Projection.lean
lean -j1 -DwarningAsError=true Events.lean
lean -j1 -DwarningAsError=true WalHandoff.lean
lean -j1 -DwarningAsError=true Schema.lean
lean -j1 -DwarningAsError=true TaskWrites.lean
lean -j1 -DwarningAsError=true Delivery.lean
lean -j1 -DwarningAsError=true TaskStatus.lean
lean -j1 -DwarningAsError=true Browser.lean
lean -j1 -DwarningAsError=true Subjects.lean
lean -j1 -DwarningAsError=true Review.lean
lean -j1 -DwarningAsError=true Bounds.lean
lean -j1 -DwarningAsError=true Catalog.lean
lean -j1 -DwarningAsError=true Scope.lean
lean -j1 -DwarningAsError=true Results.lean
lean -j1 -DwarningAsError=true Transport.lean
lean -j1 -DwarningAsError=true Framing.lean
lean -j1 -DwarningAsError=true Feed.lean
```

Expect version 4.37.1 and a zero exit code. If a check fails, compare the first failed
theorem with its implementation and tests before changing the model.
A proof covers the stated transition rules. Check the linked implementation separately
after changing a rule.

## Release recovery

[Release.lean](Release.lean) checks the 13 [journal phases](../../../../scripts/lib/deploy-release/journal.js)
and the [recovery plan](../../../../scripts/lib/deploy-release/plan.js).
Recovering after any prefix of recovery writes leads to the same terminal
phase when the next recovery succeeds. A committed release reaches `done`.
An earlier release attempt reaches `rolled_back`. Both have empty recovery plans.

A failed [commit write](../../../../scripts/lib/deploy-release/engine.js) can leave
a new record visible without confirming durability. The result remains unknown
even when a reread shows `verified`. A later recovery follows the valid journal
it actually loads. The [migration check](../../../../scripts/lib/deploy-release/checks.js)
treats each checksum as an opaque value and requires a matching release entry.

The phase model assumes a valid journal and matching execution inputs.
Use the [simulator](../../../../tests/support/deploy-release/simulate.js) to check
effects on services, databases and helpers. An actual rollback still requires
deployment evidence.

## Public error messages

[Projection.lean](Projection.lean) compares [clone messages](../../../../rust/crates/api/src/domain/project_clone.rs)
for the same status and class with different stored text. It checks the four
[callback codes](../../../../rust/crates/api/src/domain/sso.rs) separately from a
[rejected query](../../../../rust/crates/api/src/routes/auth.rs).

The [billing message](../../../../rust/crates/api/src/domain/billing.rs) fits
300 Unicode scalar values when the prefix and fixed fallback together fit.
The [dependency logger](../../../../rust/crates/api/src/domain/dependency_error.rs)
takes at most 16,384 scalars into the transform and emits at most 1,024 in the
detail field. These bounds cover length. The filtering rules, HTTP responses
and serialized fields need implementation tests.

## Event stream and backlog samples

[Events.lean](Events.lean) checks the [stream settings](../../../../rust/bins/server/src/streams.rs),
the [startup decision](../../../../rust/bins/server/src/main.rs) and
[backlog sampling](../../../../rust/crates/jobs/src/event_consumer.rs).
Creating EVENTS and applying the settings again preserves an accepted record
and its sequence when the broker accepts the file settings and no records
expire or change concurrently. The model assumes a rejected storage change
leaves the memory stream intact. Check both cases with JetStream.

A successful sample with zero pending messages differs from no sample.
A failed read leaves the previous counts and timestamp alone. It cannot
make a stale observation fresh. Scrape and export behavior remain outside
the model.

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

## Browser forms and imports

[Browser.lean](Browser.lean) checks a single submission of the
[Task](../../../../src/app/features/board/TaskFormModal.tsx) and
[Agent](../../../../src/app/features/agents/CreateAgentModal.tsx) forms against
the [shared names](../../../../tests/support/fixtures/modal-name-cases.ts).
An empty Task title and a whitespace-only title both block creation but
reach different error paths. [Creating an Agent](../../../../src/app/entities/agent/model/agents.store.ts)
can succeed while the separate Container CLI start fails. In that case the
dialog stays open. Use the UI tests for focus, rendering and actual requests.

For resolved imports, each cross-layer edge accepted by the
[boundary check](../../../../scripts/check-fsd-boundaries.mjs) decreases layer
rank. A path with such an edge cannot form a cycle. Same-layer paths can
still cycle. File discovery, import extraction and resolution need the checker.

## Agent subject templates

[Subjects.lean](Subjects.lean) compares all four lists from the
[permission builder](../../../../rust/crates/api/src/services/auth_callout/perms.rs)
with the expected templates for each runtime kind. It checks which workload
entries carry the Agent ID and kind, which legacy entries stay available and
which entries are shared. IDs are distinct typed values. The proof covers
the template structure. UUID formatting and broker enforcement need separate tests.

## Review decisions

[Review.lean](Review.lean) starts after the [verdict checks](../../../../rust/crates/orchestrator/src/review/verdict.rs).
Approval completes the task and preserves prior comments. Rejection changes
both statuses and adds one comment with its actor and text and no file or line.
If the task update fails, the original rows and comments remain unchanged.

This assumes an atomic [transaction](../../../../rust/crates/orchestrator/src/review/store.rs)
and successful remaining operations. The append describes the new comment,
with no guarantee about SQL read order. The [database tests](../../../../rust/crates/orchestrator/tests/review_verdict_tx.rs)
exercise rollback. Concurrent edits and post-commit audit remain separate.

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

## Migration history and database observations

[Catalog.lean](Catalog.lean) checks a chain of accepted upgrades. Each step
must start from the previous observed ledger and complete the
[deployment checks](../../../../scripts/lib/deploy-release/checks.js).
Previously applied entries retain their checksums. Replacing a migration and
regenerating its [manifest](../../../../rust/crates/db/src/manifest.rs) can pass
the source comparison while failing preflight against the applied ledger.
Checksums are opaque values in this proof.

With an empty allowlist, every observed constraint must be validated.
The [PostgreSQL test](../../../../rust/crates/db/tests/schema_hardening_contract.rs)
checks the actual catalog before and after a validation probe.

## Repository writes

[Scope.lean](Scope.lean) assumes a fixed snapshot with unique IDs, stable
ownership and membership, and consistent initial collaborator records.
An eligible [memory update](../../../../rust/crates/api/src/repositories/memory.rs)
replaces the requested payload, preserves ownership and leaves other rows
unchanged. Successful [event](../../../../rust/crates/api/src/repositories/agent/event.rs)
and [participant](../../../../rust/crates/api/src/repositories/orchestration/mod.rs)
inserts join the requested Agent and organization. Adding an eligible
[collaborator](../../../../rust/crates/api/src/repositories/agent/mod.rs)
preserves the membership relation for existing entries.
The proofs assume the predicates. Test SQL bindings and concurrency separately.

## Rust test results

[Results.lean](Results.lean) models the [workspace summary](../../../../scripts/summarize-rust-tests.py)
from parsed inventory and JUnit records. An inventory identity pairs the binary ID with the test name.
A JUnit identity pairs `classname` with `name`.
The selection excludes ignored tests, and completed cases exclude skipped tests.

The summary counts missing and unexpected cases in opposite directions.
Lean proves that both counts can be zero only when every identity occurs the same number of times in both lists.
An accepted report also has zero failures and a positive passing count equal to the selected count.
Reordering either input preserves the admission decision.
`label_mismatch_witness` shows that the former count-only rule accepted a pass for an ignored test in place of a selected test.
The identity rule rejects that report.

The proof uses parsed fields and status flags. The Python summary tests cover field extraction and the exit status.

## HTTP retries and provider responses

[Transport.lean](Transport.lean) checks when the
[Platform CLI](../../../../rust/crates/cli/src/client/http.rs) retries a response.
Only GET and DELETE can retry. Each retry spends one unit from either the
three retries for 429 or the two shared by 502 and 503. Five retries are
possible on a single GET, even though neither counter alone reaches five.

For upstream HTTP failures, the model partitions numeric statuses and
compares [prompt](../../../../rust/crates/api/src/domain/prompt.rs) and
[knowledge](../../../../rust/crates/orchestrator/src/knowledge/handler.rs)
responses. A 429 with a parsed delay is the only case that returns
`Retry-After`. The output is between one and 300 seconds inclusive.
Keep the HTTP tests for header parsing, response encoding and transport errors.

## Stream boundaries and browser attention

[Framing.lean](Framing.lean) checks the [SSE reader](../../../../rust/crates/llm/src/sse_framer.rs).
For any partition of a byte list into successful chunks, removing carriage
returns and framing produces the same output. Two line feeds terminate a
frame. Both count toward the 4 MiB limit. With a full buffer, the next
non-carriage-return byte stops the stream with one error. The proof assumes a
deterministic complete-frame decoder. Test UTF-8 conversion and payload parsing
with the reader itself.

[Feed.lean](Feed.lean) checks the [attention list](../../../../src/app/entities/feed/model/feed.store.ts).
Appends retain the newest 100 items. Interleaving appends, removals and resets
preserves the bound and survivor order. With unique IDs, dismissal removes
exactly one matching item. This assumes fresh IDs, exact counter increments
and no counter reset while earlier IDs remain in use.

The [WebSocket handler](../../../../src/app/hooks/useWsDispatch.ts) model covers
six event kinds. Both permission spellings and blocked events request attention.
Text and token streams create neither activity nor attention. The projection
uses decoded flat fields and allows separate clock readings for activity and
attention. The decoder and browser rendering remain outside the proof.
