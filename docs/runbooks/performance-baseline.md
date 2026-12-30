# Performance baseline

Use this baseline to compare two revisions on the same workload. The figures cover individual paths in [the engineering roadmap](../../ROADMAP.md).

## Reference measurements

The three most recent successful `main` push runs sampled on December 1, 2026 used the `CI` workflow and `ubuntu-latest` runners. Durations exclude time waiting for a runner. The Rust job includes setup, cache restoration, formatting, Clippy, workspace tests, and cleanup.

| CI run                                                                                 | Revision   | Rust job (s) | Clippy (s) | Workspace tests (s) |
| -------------------------------------------------------------------------------------- | ---------- | -----------: | ---------: | ------------------: |
| [46686440039](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46686440039) | `6f3c05e6` |          634 |         57 |                 510 |
| [46676445027](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46676445027) | `e5d2d1af` |          856 |         85 |                 691 |
| [46450069994](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46450069994) | `56ce4565` |          753 |         61 |                 604 |
| Median                                                                                 | 3 runs     |          753 |         61 |                 604 |

Use the job duration when evaluating the 420-second CI target. Record the runner label, sample size, job duration, and individual steps for each comparison.

| Measurement                                                                     | Revision and workload                                                    | Result                                                                                                                             |
| ------------------------------------------------------------------------------- | ------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------- |
| Entry JavaScript                                                                | `6f3c05e6`, `client-dist` from run 46686440039, gzip level 9             | 1,555,906 bytes raw, 400,376 bytes gzip                                                                                            |
| HTML-linked JavaScript                                                          | Same artifact, entry and four module preloads, gzip each file separately | 494,324 bytes gzip total                                                                                                           |
| HTML-linked CSS                                                                 | Same artifact, one stylesheet                                            | 18,538 bytes gzip                                                                                                                  |
| Authenticated `/tasks` shell                                                    | `238c172f`, October 10 reference profile, 20 valid browser contexts      | 2,921 ms p75. See [browser setup and results](frontend-quality.md#local-validation-2026-10-10).                                    |
| Assignment enqueue to publish                                                   | `82703868`, 100 deliveries acknowledged on both JetStream subjects       | 5.304 ms p50 and 131.407 ms p99 through commit visibility. See [the assignment cohort](#hosted-assignment-sample-december-2-2026). |
| Ingest, JetStream consumer backlog, WebSocket shedding, database pool occupancy | Historical baseline, December 1, 2026                                    | Unmeasured in that baseline. See [current API instrumentation](observability-slo.md#event-processing-and-jetstream-backlog).       |

## Rust Tests and clone image overlap (F2), December 29, 2026

**Keep the serial build.** We ran a trial of clone image builds during workspace tests with and without a warm Rust cache.
The overlapping job was faster in three of five pairs in each group.
We required four wins in each group. Every pair also ran on different CPU models.

### How much time lies outside these steps?

The last five successful first attempts of Rust Tests on ordinary pushes to `main` through `c317811e` took a median of 977 seconds.
We excluded six cancelled jobs. Job durations exclude queue time.
Even subtracting workspace nextest execution and the entire clone step leaves more than 465 seconds in every job.
Reaching the 420-second target requires savings elsewhere too.

| Job                                                                                                    | Full job (s) | Workspace nextest (s) | Clone step (s) | Remaining (s) | JetStream step outside nextest (s) |
| ------------------------------------------------------------------------------------------------------ | -----------: | --------------------: | -------------: | ------------: | ---------------------------------: |
| [`e136ab08`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52235788564/job/161534130903) |          977 |               286.786 |            200 |       490.214 |                            263.214 |
| [`72728025`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52244408008/job/161561388190) |          799 |               167.271 |            166 |       465.729 |                            216.729 |
| [`74305ced`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52249166194/job/161576589666) |         1067 |               324.996 |            214 |       528.004 |                            291.004 |
| [`783b44d9`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52289234113/job/161709418340) |         1471 |               386.321 |            232 |       852.679 |                            485.679 |
| [`c317811e`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52293866937/job/161724192927) |          809 |               165.843 |            160 |       483.157 |                            211.157 |
| Median                                                                                                 |          977 |               286.786 |            200 |       490.214 |                            263.214 |

Use the start and completion times on each linked job for the job and step durations.
Read the workspace execution time from the root `time` attribute in `rust-nextest-junit.xml` in the `rust-nextest-results` artifact.

The clone step includes the image build and integration tests.
The final column shows the JetStream step duration minus workspace execution time.
This difference is part of the remaining time.
The difference includes Cargo builds, broker setup, doctests and other fixtures.

Clippy, Rust cache restore and the known-Agent test step took medians of 65, 61 and 51 seconds.
Each column has its own median. GitHub reports timestamps to the second. The decimals in the differences come from JUnit.

### Overlap trial method

In the [screening run](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52441999425), the warm job fell from 1,203 to 780 seconds.
The cold job fell from 1,461 to 1,216 seconds.
Both differences exceeded the serial image build times of 236.83 and 221.07 seconds, respectively.
This suggested that other factors affected the results. We excluded all four screening jobs.

The [paired run](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279) used [one trial workflow](https://github.com/Wisdoverse/Wisdoverse-Forge/blob/3999fe8d78a3bd9365ec829fc37b86b884e09299/.github/workflows/f2-clone-trial.yml) on top of `c317811e`.
Each warm job required an exact Rust cache hit. Cold jobs skipped this restore and still used the hosted runner image and installed toolchain.
We requested two runners together and waited for both jobs to finish before starting the next pair.
The workflow alternated which variant it listed first within each group. GitHub assigned runners and start times.

We set the decision rule before the paired run.
Each group needed five comparable pairs, at least four faster jobs and a median job saving of at least 5%.
That median had to exceed the median absolute deviation (MAD) of the paired percentages.
The median time saved on the two tasks also had to be positive.
A comparable pair required matching tests, outcomes, runner details and service images, with both jobs running at the same time.

### Results

The serial interval adds the elapsed times of `cargo nextest run` and `make build-clone`.
The overlap interval starts just before the build.
It ends after both commands finish and the test report copy completes.
Both intervals exclude `cargo nextest list` and clone integration tests.
Each job duration links to its run. Savings equal 100 × (serial − overlap) / serial.
A negative value means the overlapping job took longer.

| Pair | Cache |                                                                                   Serial job (s) |                                                                                  Overlap job (s) | Serial interval (s) | Overlap interval (s) | Paired savings (%) | CPU models (serial / overlap) |
| ---: | ----- | -----------------------------------------------------------------------------------------------: | -----------------------------------------------------------------------------------------------: | ------------------: | -------------------: | -----------------: | ----------------------------- |
|    1 | warm  |  [838](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162247674428) | [1102](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162247674129) |              336.02 |               501.67 |             -31.50 | Xeon 6975P-C / EPYC 7763      |
|    1 | cold  | [1120](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162255535619) |  [954](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162255535576) |              405.24 |               232.53 |              14.82 | EPYC 9V45 / Xeon 6975P-C      |
|    2 | warm  | [1203](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162263410826) |  [781](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162263410868) |              628.90 |               302.00 |              35.08 | EPYC 7763 / EPYC 9V45         |
|    2 | cold  | [1013](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162272033314) |  [930](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162272033183) |              375.25 |               233.59 |               8.19 | EPYC 9V45 / Xeon 6975P-C      |
|    3 | warm  |  [978](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162279295624) | [1058](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162279295658) |              460.34 |               459.58 |              -8.18 | Xeon 8573C / EPYC 9V74        |
|    3 | cold  | [1027](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162286802625) | [1478](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162286802518) |              326.05 |               527.39 |             -43.91 | Xeon 6975P-C / EPYC 7763      |
|    4 | warm  |  [800](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162297634761) |  [755](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162297634760) |              330.16 |               310.62 |               5.62 | Xeon 6975P-C / EPYC 9V45      |
|    4 | cold  | [1283](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162304533337) | [1312](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162304533259) |              480.30 |               390.76 |              -2.26 | EPYC 9V74 / Xeon 8573C        |
|    5 | warm  | [1126](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162314531588) |  [837](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162314531546) |              536.37 |               315.51 |              25.67 | Xeon 8573C / EPYC 9V45        |
|    5 | cold  | [1295](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162323333088) |  [923](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52448240279/job/162323333189) |              494.13 |               232.64 |              28.73 | EPYC 9V74 / Xeon 6975P-C      |

| Cache | Wins | Comparable pairs | Savings range (%) | Median savings (%) | MAD (percentage points) | Median interval gain (s) |
| ----- | ---: | ---------------: | ----------------: | -----------------: | ----------------------: | -----------------------: |
| warm  |    3 |                0 |   -31.50 to 35.08 |               5.62 |                   20.04 |                    19.54 |
| cold  |    3 |                0 |   -43.91 to 28.73 |               8.19 |                   10.45 |                   141.66 |

The summaries include all five pairs per group. Neither group met the decision rule.
In cold pair 3 the overlapping job took 451 seconds longer, including 212.62 seconds of extra time before either task started.
We cannot attribute the full difference to scheduling the two tasks together.

All 20 jobs used four reported CPUs, the same runner image, Rust toolchain, nextest version and PostgreSQL, Redis and NATS image digests.
Each workspace run passed the same 3,213 tests and ignored the same 18.
The separate fixtures and doctests passed 15 more tests and ignored five doctests in every job.

GitHub retains the trial artifacts for seven days.
Follow these steps to reproduce an interval.

1. Open the paired run.
2. Download the archive for the pair, cache and variant.
3. In the first column of `trial-window.txt`, subtract the first uptime value from the second.
4. For serial jobs, add the duration in `trial-clone-seconds.txt`.
5. Before you interpret differences, compare `trial-limits.txt`, `trial-fixtures.txt` and the nextest inventories.

## Rust CI timing trial (F2), December 25, 2026

The first five distinct successful Rust Tests jobs on `main` pushes after
#1440 had a median duration of **1,308 seconds** against a 420-second target.
The trial compared the current CI sequence with building the clone image's
OpenSSH stage during Clippy. Job durations exclude runner queue time.

| Cold pair |                                                                              Current sequence (s) |                                                                        Prebuild during Clippy (s) |
| --------- | ------------------------------------------------------------------------------------------------: | ------------------------------------------------------------------------------------------------: |
| 1         | [1,664](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51834148746/job/160249603581) | [1,324](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51834148587/job/160249602383) |
| 2         | [1,114](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51838966846/job/160265039461) | [1,339](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51838966694/job/160265037385) |
| 3         | [1,083](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51843659972/job/160280026171) | [1,038](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51843660232/job/160280026830) |

Each pair used matching runner images, toolchains and service images for
PostgreSQL, Redis and NATS. Test names and outcomes matched in the workspace
and the separate doctest and integration suites. Nextest executed 3,120 tests
across 159 binaries, with 17 ignored.

The repeats missed the Rust cache even with a cache seed uploaded on the same
branch under the same key. The candidate ranged from 340 seconds faster to 225
seconds slower across the three cold pairs. Keep the current workflow based on
these results.

## Filtered Rust fixture execution (F2), December 26, 2026

The #1406 trial compared standalone Cargo commands with filtered nextest for
the clone image and Redis presence steps on `c278bcab`. Both pairs used
`ubuntu-26.04`, runner image `20261214.36`, Rust 1.101.0, pinned nextest
0.9.80, and matching PostgreSQL, Redis, and NATS image digests. Job times
exclude runner queue time.

| Cache        |          Control job (s) |          Filtered job (s) | Clone image, control → filtered (s) | Redis presence, control → filtered (s) |
| ------------ | -----------------------: | ------------------------: | ----------------------------------: | -------------------------------------: |
| Cold         | [1,529][f2-cold-control] | [1,066][f2-cold-filtered] |                           249 → 153 |                                 57 → 2 |
| Matched warm | [1,000][f2-warm-control] |   [827][f2-warm-filtered] |                           207 → 162 |                                 14 → 2 |

[f2-cold-control]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51876239797/job/160384734339
[f2-cold-filtered]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51876240246/job/160384734715
[f2-warm-control]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51876239797/job/160399517955
[f2-warm-filtered]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51880828657/job/160399536669

The cold control was attempt 1 and seeded cache entry `12765636628`. The warm
control was attempt 2 of the same run. Both warm arms restored that exact
immutable entry, whose metadata remained unchanged. Both filtered jobs were
attempt 1 of their respective runs.

Both pairs matched the workspace test inventory and outcomes (3,166
discovered, 3,149 passed, 17 ignored), doctests (3 passed, 5 ignored), and
the names and passing outcomes of both clone image cases and all five Redis
presence cases. The clone image was built and both fixtures ran against real
services.

The two changed steps together took 151 seconds less in the cold pair and
57 seconds less in the matched warm pair. Total job time fell by 463 and 173
seconds, respectively. Timing also varied in other steps, including the
workspace test step. One pair per cache condition gives no stable estimate
of job savings. The 420-second main-branch median target remains open.

## Rust test threads and SQLx migrator trials (F2), December 26, 2026

Keep the existing Rust CI settings. For the six-thread trial, open the paired
Rust jobs below with read access to GitHub Actions. Both cold jobs used frozen
source `889c9a96`, matching four-core Linux runners, toolchains and service
images. The candidate added only `--test-threads 6`. Job times exclude queue
time.

| Cold job                                 | Nextest execution (s) | Full Rust job (s) | Workspace outcomes       |
| ---------------------------------------- | --------------------: | ----------------: | ------------------------ |
| [Control][f2-threads-cold-control]       |               377.653 |             1,630 | 3,173 passed, 18 ignored |
| [Six threads][f2-threads-cold-candidate] |               368.204 |             1,595 | 3,173 passed, 18 ignored |

[f2-threads-cold-control]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51907584133/job/160492959765
[f2-threads-cold-candidate]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51907583865/job/160494204131

Both cold jobs matched case by case, including workspace JUnit outcomes,
doctests and documented opt-in suites. In this pair the six-thread arm ran
nextest 9.449 seconds faster and the whole Rust job 35 seconds faster. The
unchanged clone-image integration step alone took 262 seconds in the control
and 229 seconds in the candidate.
The [warm control][f2-threads-warm-control] and
[warm candidate][f2-threads-warm-candidate] both stopped at the immutable-cache
guard before restoration, tests or timing. Both logs reported
`F2 seed tuple changed or the trial ref contains an exact-key cache`.
The original seed and exact branch caches were absent at the follow-up check.

[f2-threads-warm-control]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51917501863/job/160528019978
[f2-threads-warm-candidate]: https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/51917501550/job/160525751584

Adoption requires both nextest execution and full Rust job time to improve in
matched cold and warm pairs. Within each pair, verify the run, head, branch
and attempt, the successful CI graph, matching runner, toolchain and fixtures,
and identical case and opt-in outcomes. Both warm arms must restore the same
verified immutable seed. One pair per cache condition is directional, and
differences consistent with runner or cache transfer noise are inconclusive.
Record this warm comparison as inconclusive without reseeding or retrying.

In the separate local `agentforge-api::project_clone_worker` pilot, both the
original and single shared SQLx migrator passed the same 30 cases on fresh
PostgreSQL 18.7 databases. With the original built first, compiling and linking the test target
took 49.1039 seconds for the original and 28.1270 for the shared migrator
(20.9769 seconds faster). With the shared migrator built first, it took 52.7975
seconds versus 27.3127 for the original (25.4848 seconds slower). The opposite
orders leave the linked-build effect inconclusive. The pilot measured a single
target with cached dependencies and has no ordinary full Rust job timing.

## Rust cache retention (F2), December 27, 2026

Five successful ordinary Rust Tests jobs on `main` after [#1536](https://github.com/Wisdoverse/Wisdoverse-Forge/pull/1536)
had a median duration of 1,256 seconds against the 420-second target.
The Rust Tests job at `e9423a59` passed before its workflow was cancelled.
All five jobs missed the same primary cache key and each uploaded about 1.53 GB.
The median save step took 24 seconds. See the [five-job sample](https://github.com/Wisdoverse/Wisdoverse-Forge/issues/1406#issuecomment-8113051408).

A separate snapshot found four Rust cache entries on two PR merge refs, totaling 3,645,512,822 bytes.
These entries can serve only reruns of their own PRs. See [GitHub cache scope](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching#restrictions-for-accessing-a-cache).
The snapshot measures retained bytes. The cause of the `main` misses and their relation to cache quota remain unknown.

On pull requests, Rust Tests, E2E Smoke, and the five native CLI matrix jobs use restore-only Rust caches.
Saves remain eligible on `main` pushes and on calls from the manually triggered Release workflow.
A rerun of the same PR can spend more time rebuilding after a miss.
The native CLI workflow gets no regular `main` push to seed its caches.

From [#1595](https://github.com/Wisdoverse/Wisdoverse-Forge/pull/1595) through
`63282a9c`, ten ordinary pushes to `main` produced five successful Rust Tests
jobs and five cancellations on the first attempt. The [five completed jobs](https://github.com/Wisdoverse/Wisdoverse-Forge/issues/1406#issuecomment-8119673307)
took 1,414, 945, 1,204, 959 and 755 seconds, measured from job start to finish.
The first saved its cache. Each of the next four restored the same primary key
and skipped the upload. The median fell from 1,256 to 959 seconds. The commits
and runner conditions differed, so the cache policy's contribution is unknown.

The 420-second target remains open. In four jobs, workspace test execution
plus the later clone image step alone exceeded 420 seconds. The median of
those five sums was 494 seconds. To repeat the calculation, take the elapsed
time from the workspace nextest summary in each job, add that job's full
clone image step duration, then take the median. This excludes the workspace
test build, Clippy and other steps.

With read access to GitHub Actions, open a completed PR run that includes CI and CLI Platforms.
In each affected job, confirm the restore step attempts a lookup.
Expect the post-job step to omit `Saving cache`.
On a later `main` push, look for `Saving cache` after a miss in each successful affected job.

## Sidecar WAL acknowledgement timing (F2), December 29, 2026

The [missing acknowledgement case](../../rust/bins/sidecar/src/unix_socket_listener.rs) took a median of 5.009 seconds in the last five successful first attempts of Rust Tests on main through `c317811e`.
In five local pairs, advancing the test clock saved a median of 5.007 seconds in this case and 4.682 seconds across the sidecar suite.
Each saving is the median of the five differences in elapsed time. We did not measure the effect on the hosted job.

| Pair   | First     | Baseline case (s) | Candidate case (s) | Baseline suite (s) | Candidate suite (s) |
| ------ | --------- | ----------------: | -----------------: | -----------------: | ------------------: |
| 1      | Baseline  |             5.056 |              0.049 |             11.330 |               6.755 |
| 2      | Candidate |             5.056 |              0.029 |             11.015 |               6.333 |
| 3      | Baseline  |             5.050 |              0.092 |             10.646 |               6.085 |
| 4      | Candidate |             5.046 |              0.085 |             11.720 |               6.261 |
| 5      | Baseline  |             5.044 |              0.025 |             11.556 |               6.692 |
| Median |           |             5.050 |              0.049 |             11.330 |               6.333 |

Both binaries listed the same 96 tests. Each suite run passed the same 93 tests and left three for a separate JetStream run.
The candidate passed 30 more runs of the single case.
In a separate control, extending the inner wait to 30 seconds made the unchanged ten-second watchdog fail.

The controlled publisher waits for a signal before acknowledging an aged write-ahead log (WAL) record.
The test reads the pending file and verifies both pending counts.
It then advances the current Tokio clock five seconds for the missing reply.
A rejection must also keep the record. Only a positive reply may remove it.
At `5ccc3d42`, the two tests that sent valid event frames over Unix sockets still used real time.

An earlier run exhausted disk space in the second suite pair. We discarded that series and repeated both measurements from warmup on tmpfs.

To reproduce the timing, use Linux with Rust 1.99.0 and jq.
Set `TMPDIR` to a writable directory on tmpfs.
Use separate clean worktrees and target directories for `c317811e` and `5ccc3d42`.
In each `rust/` directory, build once with these settings.

```sh
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
binary=$(cargo test --locked -p agentforge-sidecar --no-run --message-format json |
  jq -er 'select(.reason=="compiler-artifact" and .target.name=="agentforge-sidecar" and .profile.test and .executable!=null) | .executable')
cd bins/sidecar
time "$binary" --test-threads=2 --exact unix_socket_listener::tests::prop_concurrency_timing_wal_drain_requires_broker_ack
time "$binary" --test-threads=2
```

Expect one passing case.
In the suite run, expect 93 passes and three ignored broker tests.
Run the [JetStream tests](../../rust/README.md#jetstream-integration-tests) separately with a disposable broker.

For each measurement, warm both binaries once.
Alternate which binary runs first over five pairs.
Time each process from launch to exit. Exclude compilation.

## Relay events without a broker reply (F2), December 30, 2026

Two [relay tests](../../rust/bins/sidecar/src/unix_socket_listener.rs) now advance the Tokio clock after the last frame reaches the write-ahead log.
The socket reads and file writes still run in real time.
Each test advances the clock by the five-second acknowledgement timeout, resumes it, and waits for the connection to close.

The table shows wall time in seconds for five alternating pairs on a shared Linux host.
The last column gives the median of the five paired differences.

| Scope                   | Baseline median | Candidate median | Paired saving |
| ----------------------- | --------------: | ---------------: | ------------: |
| Single connection       |           5.021 |            0.011 |         5.004 |
| Three concurrent frames |           5.040 |            0.022 |         5.009 |
| Sidecar suite           |           6.855 |            1.779 |         4.176 |

All five pairs improved in each scope. The suite savings ranged from 2.186 to 5.738 seconds.
Every suite run passed the same 93 cases and left the same three for the separate JetStream run.
Each revised test passed 30 more runs.
As a control, we deleted records on a missing acknowledgement. The tests found zero files instead of one and zero payloads instead of three.

The two test cases overlapped by 4.926 to 4.985 seconds in the last five successful first attempts of Rust Tests on main through `a8323396`.
Use the timestamps and durations in each workspace JUnit report to calculate the overlap.
Adding the two savings would overstate the effect. The local results do not establish a hosted job saving.

Repeat the [sidecar timing procedure](#sidecar-wal-acknowledgement-timing-f2-december-29-2026) with `a8323396` and this revision.
In each worktree, use the following two commands in place of the single-case command.

```sh
time "$binary" --test-threads=2 --exact unix_socket_listener::tests::handle_connection_keeps_wal_record_without_broker_ack
time "$binary" --test-threads=2 --exact unix_socket_listener::tests::prop_contract_drift_relay_listener_persists_framed_events
```

## Rust Tests baseline through `1cf259b8` (F2), December 27, 2026

Eleven distinct first-attempt CI runs on ordinary `main` pushes from `18d45899` through `1cf259b8` yielded five successful Rust Tests jobs.
The sample excludes six cancellations. All five jobs used the `ubuntu-latest` runner label.
The median job duration was **1,134 seconds** against the 420-second target.
The oldest two jobs also appear in the cache retention sample above.

| Rust Tests job                                                                                          | Revision   | Job (s) | Workspace nextest (s) | Clone image step (s) | OpenSSH `dpkg-buildpackage` interval (s) |
| ------------------------------------------------------------------------------------------------------- | ---------- | ------: | --------------------: | -------------------: | ---------------------------------------: |
| [52097844212](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52097844212/job/161092401485) | `18d45899` |     959 |               290.019 |                  204 |                                   148.79 |
| [52100602757](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52100602757/job/161102418291) | `63282a9c` |     755 |               172.589 |                  159 |                                   120.59 |
| [52110842682](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52110842682/job/161133720885) | `65694c0f` |   1,134 |               379.141 |                  231 |                                   178.08 |
| [52116254138](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52116254138/job/161150830113) | `1df63f58` |   1,134 |               383.805 |                  233 |                                   180.21 |
| [52119841792](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52119841792/job/161162274081) | `1cf259b8` |   1,176 |               391.680 |                  239 |                                   182.31 |
| Median                                                                                                  | 5 jobs     |   1,134 |               379.141 |                  231 |                                   178.08 |

With GitHub Actions read access, substitute each linked run ID for `RUN_ID`.
Use the job and `Run clone image integration tests` step timestamps to calculate elapsed seconds.
The job timestamps exclude runner queue time.

```sh
gh api 'repos/Wisdoverse/Wisdoverse-Forge/actions/runs/RUN_ID/attempts/1/jobs?per_page=100' --jq '.jobs[] | select(.name == "Rust Tests") | {head_sha,conclusion,labels,started_at,completed_at,steps:[.steps[] | select(.name == "Run clone image integration tests")]}'
gh run download RUN_ID -n rust-nextest-results -D RUN_ID
```

Read `testsuites/@time` in `rust-nextest-junit.xml` for workspace nextest seconds.
In each clone step log, find the `openssh-builder 4/4` stage.
Subtract the BuildKit elapsed value at `dpkg-buildpackage: info: source package openssh` from the value at `dpkg-buildpackage: info: binary-only upload`.
All five workspace runs reported 3,199 passes and 18 ignored cases. Each clone step reported two passes.

The two `agentforge-api::websocket_authz_test` cases took 25.83 to 27.28 seconds each across the five JUnit reports.
Read `testcase/@time` for `revoked_websocket_reconnect_is_denied_and_open_connection_closes` and `team_removal_closes_websocket_and_refresh_reconnects_without_team`.
Both cases wait for the established socket to close after membership removal. The gateway checks membership every 25 seconds.
That interval gives #1411 a specific fixture wait to shorten. Case execution overlaps, and the sample leaves job savings and the causes of job variation unknown.

The next [successful main job at `fdf4ce71`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52208565913/job/161452634966) took 981 seconds before this fixture change.
The five most recent successful first attempts through that commit took 755, 1,134, 1,134, 1,176 and 981 seconds, in order.
The rolling median remained 1,134 seconds. This window excludes 13 cancellations.

### Local WebSocket fixture timing

In five local pairs on `1cf259b8` with Tokio 1.54.2, median nextest execution fell from 39.690 seconds to 10.563 seconds, a difference of 29.127 seconds.
The paired median reduction was 28.897 seconds.
Each run passed the same two cases with two test threads, so case times overlap.

| Pair   | First run | `1cf259b8` (s) | Fixture change (s) |
| ------ | --------- | -------------: | -----------------: |
| 1      | Baseline  |         34.518 |              9.810 |
| 2      | Candidate |         38.848 |              9.141 |
| 3      | Baseline  |         41.270 |             12.373 |
| 4      | Candidate |         42.552 |             10.563 |
| 5      | Baseline  |         39.690 |             12.430 |
| Median |           |         39.690 |             10.563 |

Both variants ran on a shared Linux host with Rust 1.99.0, debug information disabled, and cargo-nextest 0.9.80.
SQLx created disposable test databases on PostgreSQL 18.7 backed by tmpfs.
The candidate changed only `websocket_authz_test.rs`. Each variant reused its own prebuilt binary with the same build settings.
Timed pairs exclude warmups, setup probes, and controls.

The gateway still checks membership every 25 seconds.
After the reconnect denial, the fixture advances the Tokio clock by 25 seconds and allows seven real seconds for the established socket to close.
A one-second advance made both cases fail at the close deadline.
A separate control advanced a full interval while membership was current. Both sockets stayed open for two real seconds and closed after membership removal.

#### Replay with Tokio 1.55.0

The replay used `a3350f78784b0ff76b5538458279b85b27adef03` with the same local setup and newly built binaries.
The fixture diff was identical to the earlier trial. Both cases passed in all ten measured runs.

| Pair   | First run | Baseline (s) | Fixture change (s) |
| ------ | --------- | -----------: | -----------------: |
| 1      | Baseline  |       34.687 |             10.943 |
| 2      | Candidate |       34.771 |             15.022 |
| 3      | Baseline  |       37.996 |             12.061 |
| 4      | Candidate |       37.810 |             13.914 |
| 5      | Baseline  |       40.487 |             16.536 |
| Median |           |       37.810 |             13.914 |

Every replay pair improved. The difference between medians was 23.896 seconds, larger than the 5.800-second baseline range and the 5.593-second candidate range.
Both cases again failed at the close deadline with a one-second advance.
With membership intact, both sockets again stayed open across a full interval and two real seconds, then closed after membership removal.

#### Rerun the timing

Install Rust and cargo-nextest. Set `DATABASE_URL` to a disposable PostgreSQL server where SQLx can create and remove test databases.
For each trial, use two worktrees at the same revision. Apply only the `websocket_authz_test.rs` diff to the candidate worktree.
Run the build commands from `rust/` in each worktree. Give each worktree its own target directory so each metadata file points to a separate binary.

```sh
export CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
mkdir -p target
cargo metadata --format-version 1 --locked \
  --filter-platform "$(rustc -vV | sed -n 's/^host: //p')" > target/websocket-cargo.json
cargo nextest list --profile ci --test websocket_authz_test -p agentforge-api \
  --locked --list-type binaries-only --message-format json > target/websocket-binaries.json
```

Run the prebuilt binary once per variant as a warmup and discard its timing.
Then run the two variants sequentially in the order shown for each pair.
Set `report` to a unique filename for each run.

```sh
report=pair1-baseline.xml
cargo nextest run --profile ci --test-threads 2 --no-fail-fast \
  --cargo-metadata target/websocket-cargo.json --binaries-metadata target/websocket-binaries.json &&
  cp target/nextest/ci/junit.xml "$report"
```

Expect two passes per run. Read `testsuites/@time` in each JUnit report for elapsed nextest execution, which excludes builds.
Each shared-host trial measures only this test binary.

The hosted Rust Tests job at merged `main` commit `e3544412` took 908 seconds, with 3,209 passes and 18 ignored cases.
`revoked_websocket_reconnect_is_denied_and_open_connection_closes` took 1.481 seconds. `team_removal_closes_websocket_and_refresh_reconnects_without_team` took 1.317 seconds.
The five-job rolling median was 1,134 seconds against the 420-second target. [GitHub Actions job](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52223611830/job/161495407074)

## Stalled worker announcements (F2), December 29, 2026

The [worker test](../../rust/crates/api/src/services/self_fix_pr_worker.rs) waits for two broadcasts to time out.
It took a median of 7.689 seconds across the last five successful first attempts of Rust Tests on main through `c317811e`.
The test clock saved a median of 6.788 seconds across five local pairs.
Each saving is the difference within one pair. PostgreSQL setup and shared host load varied across runs.

| Pair   | First     | Baseline (s) | Candidate (s) |
| ------ | --------- | -----------: | ------------: |
| 1      | Baseline  |       18.831 |         5.632 |
| 2      | Candidate |       13.846 |         6.767 |
| 3      | Baseline  |       12.591 |         7.661 |
| 4      | Candidate |       11.356 |         8.380 |
| 5      | Baseline  |       12.918 |         6.131 |
| Median |           |       12.918 |         6.767 |

Both binaries listed the same 1,504 API library tests. The selected case passed in every measured run.
Five separate changes to a temporary copy each made this case fail.
They removed the timeout, skipped either announcement, or changed the timeout to one or six seconds.
All seven worker tests passed on the candidate.

The local pairs ran on Linux with Rust 1.99.0 and PostgreSQL 18.7 backed by tmpfs. We did not measure the effect on the hosted job.

The worker has three seconds to announce a result.
The test pauses Tokio only inside the stalled broadcast future and restores the clock when the worker drops that future.
The test requires each worker call with a stalled announcement to take at least three seconds on the test clock.
Each call must take less than five seconds on that clock.
The test covers both an opened pull request and a delivery failure.
The original five-second wall time limit and the PostgreSQL checks still apply.

Install the repository Rust toolchain and jq on Linux.
Set `DATABASE_URL` to a disposable PostgreSQL 18 instance where the test role can create and drop databases.
Use separate clean worktrees for `c317811e` and this revision.
Use a separate target directory for each worktree.
In each worktree, start in `rust/`.

```sh
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
binary=$(cargo test --locked -p agentforge-api --lib --no-run --message-format json |
  jq -er 'select(.reason=="compiler-artifact" and .target.name=="agentforge_api" and .profile.test and .executable!=null) | .executable')
cd crates/api
time "$binary" services::self_fix_pr_worker::tests::a_stalled_announcement_does_not_block_later_jobs --exact --test-threads=1
```

Expect one passing test.
Warm both binaries once.
Alternate which binary runs first over five pairs.
Time each process from start to exit, including SQLx setup and teardown. Exclude compilation.

## Local PostgreSQL fixture timing (F2), December 28, 2026

Keep per-test migrations as the default. A pre-migrated template reduced wall time for `project_clone_worker` and changed the initial database state.
The trial prebuilt the 30 cases at `fdf4ce71` with Rust 1.99.0 on a shared Linux host.
Both arms used the same binary, PostgreSQL 18.7 on tmpfs, SQLx 0.8.6, and cargo-nextest 0.9.80 with four test threads.

Two diagnostic runs attributed 339.453 of 530.824 seconds (63.9%) and 419.432 of 630.061 seconds (66.6%) of summed case time to SQLx migration execution.
Case times overlap at four threads. The respective wall times were 139.874 and 167.655 seconds.
SQLx records `_sqlx_migrations.execution_time` in nanoseconds through migration commit. The interval excludes the update that records the elapsed value.
Each diagnostic found all 114 migration rows marked successful in each of the 30 databases.

Each arm used a fresh disposable PostgreSQL container. The template arm migrated its own `template1` before nextest.
The template total includes preparation. Both totals exclude builds, container startup, and post-run checks.
The five pairs ran sequentially in alternating order. The table excludes one warmup per arm.

| Pair | First arm | Baseline total (s) | Template total (s) | Included template prep (s) |
| ---- | --------- | -----------------: | -----------------: | -------------------------: |
| 1    | Baseline  |            128.255 |             37.086 |                      6.675 |
| 2    | Template  |            124.255 |             39.041 |                      6.208 |
| 3    | Baseline  |            100.141 |             32.912 |                      5.270 |
| 4    | Template  |            150.424 |             37.158 |                      4.464 |
| 5    | Baseline  |            175.513 |             67.910 |                     10.251 |

Median wall time fell from 128.255 to 37.158 seconds, a difference of 91.097 seconds.
The median paired reduction was 91.169 seconds. The median of the five baseline-to-template ratios was 3.183, with a range of 2.584 to 4.048.
Baseline times ranged from 100.141 to 175.513 seconds. Template times ranged from 32.912 to 67.910 seconds.
All 12 runs passed the same 30 cases. Each run created 30 distinct SQLx databases and left no test databases or SQLx registry entries.

Two extra databases in each warmup exposed a behavior change.
The observed timestamps were `context_usage_analytics_refreshes.last_refreshed_at` from migration 058 and `task_start_measurement.coverage_since` from migration 106.
Both timestamps differed across the baseline databases and matched across the template copies.

Under `rust/crates`, 25 cases disable automatic migrations with `#[sqlx::test(migrations = false)]`.
In a separate check, each arm used one new database in its own fresh disposable container.
The check ran only the first SQL statement of `legacy_table_without_ledger_survives_migration_027`.
The statement created `public.team_invites` on the blank database and returned `42P07` on the template copy, where the table already existed.

Hosted CI and production timings for the PostgreSQL fixture remain unmeasured.

### Rerun the PostgreSQL timing

Use an isolated checkout at `fdf4ce71`. Install Rust 1.99.0, the workspace build prerequisites, and cargo-nextest 0.9.80.
Start a disposable local PostgreSQL 18.7 server with a blank template.
Set `DATABASE_URL` to the control database as its owner with permission to create and drop test databases.
Run these commands from `rust/`.

```sh
mkdir -p target
cargo +1.99.0 metadata --locked --format-version 1 \
  --filter-platform "$(rustc +1.99.0 -vV | sed -n 's/^host: //p')" > target/clone-cargo.json
SQLX_OFFLINE=true cargo +1.99.0 nextest list --locked -p agentforge-api --test project_clone_worker \
  --list-type binaries-only --message-format json > target/clone-binaries.json
cargo +1.99.0 nextest run --profile ci --test-threads 4 --no-fail-fast --no-tests=fail \
  --cargo-metadata target/clone-cargo.json --binaries-metadata target/clone-binaries.json
```

For a diagnostic build, record the case name, database identity, successful migration count, and summed `execution_time` before `seed` inserts rows.
Deduplicate repeated seed calls before comparing migration time with summed nextest case time.
For paired timing, start a fresh Docker container with tmpfs storage for each arm.
Reuse the saved metadata and uninstrumented binary in every arm.
Use a private test-only fixture to prepare `template1` only on the fresh disposable server for the template arm.
Verify the disposable server's identity through the fixture connection before you run the same SQLx migrator.
Start the wall timer after container setup, before template preparation in the template arm.
Stop the timer when nextest exits.
Expect 30 passes and 30 distinct database creations per arm. Verify that the database inventory and SQLx registry are clean after each run.

## Hosted shell and database sample, December 1, 2026

[CI run 46704263624](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46704263624) exercised the production client, a debug Rust API, and disposable PostgreSQL 18. The measurement head was `0c7d232e`, based on `9b247816`. The runner used the fixed [browser profile](frontend-quality.md#run-the-measurement) with Chromium 156.0.8078.4 and a seeded account.

| Path                         |                                Observations | Result                                                               |
| ---------------------------- | ------------------------------------------: | -------------------------------------------------------------------- |
| Authenticated `/tasks` shell |             20 cold contexts, zero failures | 987 ms p75                                                           |
| `GET /api/v1/me` at the API  | 21 requests, including one additional probe | 23.75 ms p95, 24.75 ms p99, both estimates in the first 25 ms bucket |

The database statistics window started immediately before the browser workload and ended before the closing metrics scrape. It includes concurrent background work in the same disposable database. The top-20 query returned 19 distinct fingerprints. Times below are cumulative execution milliseconds, rounded to two decimals. The ranking applies to this fixture only.

|      Query fingerprint | Calls | Total ms |
| ---------------------: | ----: | -------: |
| `-3370125285239932149` |    40 |    12.81 |
| `-5159881449449342240` |   122 |     9.14 |
| `-4925916330800434317` |    20 |     2.13 |
|   `548893263963134093` |    20 |     1.51 |
|  `5822303905798945883` |    20 |     1.14 |
|   `-47435075752521258` |    20 |     0.98 |
|  `8753558660994420292` |    20 |     0.69 |
|  `-828049480296357582` |     1 |     0.55 |
| `-4802552512492053008` |    20 |     0.45 |
|  `8005530442268061270` |     2 |     0.11 |
|  `1903350068986015551` |    20 |     0.06 |
| `-3808727439411052263` |     2 |     0.06 |
|  `1440638084417724061` |     2 |     0.06 |
| `-7450392373786268755` |     2 |     0.06 |
|   `661881094084026386` |     2 |     0.05 |
| `-2135640582655366661` |     2 |     0.05 |
| `-1766915664974411800` |     2 |     0.03 |
| `-1595458489907276210` |     2 |     0.03 |
| `-2492770239226757681` |     2 |     0.02 |

## Hosted assignment sample, December 2, 2026

[Hosted run 46787747703](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46787747703) sampled revision `82703868fd6faecdfae5268f3d139fa7f9a61d9a` with PostgreSQL 18.7, NATS 2.12.7, and one publisher. See the [raw sample artifact](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46787747703/artifacts/15561064671).

| Interval                                                                   | Observations |      p50 |        p99 |
| -------------------------------------------------------------------------- | -----------: | -------: | ---------: |
| Monotonic time from enqueue to observation of the committed publish marker |          100 | 5.304 ms | 131.407 ms |
| PostgreSQL transaction timestamps from `created_at` to `published_at`      |          100 | 1.731 ms |  50.065 ms |

All 100 measured deliveries were acknowledged on both JetStream subjects. Both the measured cohort and its organization had zero unpublished rows. The percentiles exclude eight warmups, one stale retirement, and one delivery through the polling fallback. The [earlier paired run](runtime-validation.md#hosted-measurement-on-2026-12-01) recorded a 6.637 ms committed-marker p99 after the wakeup change. This repeat measured 131.407 ms against the 100 ms F5 target. The two samples show run-to-run variation in commit visibility. Use the monotonic interval to evaluate F5.

## Hosted assignment ABBA trial (F5), December 27, 2026

The [hosted job](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52062086859/job/160977224809)
used source `7395f396` and ran original, instrumented, instrumented, and original cohorts in that order.
Each cohort had eight warmups and 100 measured deliveries, with zero pending rows in the cohort and fixture organization.
The percentiles exclude the warmups, polling fallback, and stale retirement.

| Cohort         | Committed-marker p50 (ms) | Committed-marker p99 (ms) |
| -------------- | ------------------------: | ------------------------: |
| Original 1     |                     4.836 |                     6.478 |
| Instrumented 1 |                     4.880 |                     6.543 |
| Instrumented 2 |                     5.024 |                     7.205 |
| Original 2     |                     4.978 |                     6.437 |

The trial did not reproduce the earlier 131.407 ms p99. Its cause remains unknown.

## Repeat the CI and bundle measurements

Use GitHub CLI with read access to Actions. Select a completed `main` push run and replace `RUN_ID` below.

```sh
gh api 'repos/Wisdoverse/Wisdoverse-Forge/actions/workflows/ci.yml/runs?branch=main&event=push&status=success&per_page=5' --jq '.workflow_runs[] | [.id,.head_sha] | @tsv'
gh api 'repos/Wisdoverse/Wisdoverse-Forge/actions/runs/RUN_ID/jobs' --jq '.jobs[] | select(.name == "Rust Tests") | {started_at,completed_at,steps:[.steps[]|{name,started_at,completed_at}]}'
gh run download RUN_ID -n client-dist -D baseline-dist
```

Open `baseline-dist/index.html` to identify the entry script and its module preloads. Use Python 3 to measure each referenced file. Replace `FILENAME` with the asset name.

```sh
python3 -c "import gzip,pathlib; print(len(gzip.compress(pathlib.Path('baseline-dist/assets/FILENAME').read_bytes(),compresslevel=9,mtime=0)))"
```

The reference used Python 3.14.6 with zlib 1.3.2. Use an empty destination directory for each artifact.

## Task-list and detail SQL sample, December 2, 2026

A local HTTP comparison of `4eda78f1` and the queue-estimate change on that revision used disposable PostgreSQL 18, 11 tasks across two organizations, and 30 measured requests in each of eight cases. PostgreSQL statement statistics showed the following total SQL calls per request.

| Request                                                                        | Before | After |
| ------------------------------------------------------------------------------ | -----: | ----: |
| Group list containing queued and non-queued tasks                              |      4 |     4 |
| Group list containing only non-queued tasks, with queued work in another group |      4 |     2 |
| Global completed-task list or completed-task detail, with other queued work    |      3 |     1 |
| Queued-task detail                                                             |      4 |     4 |
| List or detail in an organization with an empty queue                          |      2 |     1 |
| Group list after all queues drained                                            |      3 |     2 |

The mixed list retained the same queue positions in the shared and assigned-Agent lanes. The non-queued responses omitted the estimate. HTTP tails varied on the shared runner, including a queued-detail p99 of 98.014 ms before and 164.012 ms after. Use the statement counts to compare database work in this fixture.

### Completed-task detail as the queue grows

A separate run used the same authenticated detail endpoint with 0, 1,000, or 10,000 queued tasks in another group in the same organization. All queued tasks were assigned to one Agent. The completed task was unassigned. Each version had five warmup requests and 30 timed requests per scale, with alternating version order across scales. All 180 timed responses returned the completed task without a wait estimate.

| Queued tasks | p50 before → after |  p99 before → after | SQL calls per request | SQL rows returned per request |
| -----------: | -----------------: | ------------------: | --------------------: | ----------------------------: |
|            0 |   2.252 → 1.949 ms |   7.468 → 13.657 ms |                 2 → 1 |                         1 → 1 |
|        1,000 |  32.120 → 2.129 ms |   84.723 → 7.777 ms |                 3 → 1 |                     1,002 → 1 |
|       10,000 | 160.403 → 1.825 ms | 288.056 → 15.312 ms |                 3 → 1 |                    10,002 → 1 |

The empty-queue p99 increased. With 30 observations, the nearest-rank p99 is the maximum. These timings describe one shared-host run against disposable PostgreSQL 18.7.

## Queued-task position projection (F7), December 26, 2026

Use two local Rust API builds, one disposable PostgreSQL 18.7 fixture per
scale, and a seeded local account. Use identical fixture rows, requests, and
database settings in both arms. The reference compared builds from
`c994346a` with and without the position projection, using local
authentication and no production credentials or traffic. These are timings
from the measurement revision. Use the checked-in query and the same workload
when measuring a later revision.

The timer starts before the authenticated task request and ends after the
client parses the JSON body. It covers the API's task lookup, names and
counts, eligible wait estimation, response serialization, transfer, and
client parsing. Each workload used five warmup pairs and 30 alternating
baseline/candidate pairs. The repeat reversed which arm started. At 10,000
extra queued tasks, the candidate was faster in every measured pair for all
seven queued workloads in the first run and all three queued workloads in
the repeat.

| Extra queued tasks | Run      | Request                           | Before p50 / p95 / max (ms) | After p50 / p95 / max (ms) |
| -----------------: | -------- | --------------------------------- | --------------------------: | -------------------------: |
|                  0 | First    | Dense group list                  |    301.88 / 866.73 / 969.66 |   313.15 / 638.86 / 913.74 |
|                  0 | Reversed | Dense group list                  |    136.24 / 323.26 / 491.78 |   111.43 / 304.38 / 366.77 |
|                  0 | First    | Dense paginated organization list |    199.45 / 626.75 / 643.60 |   204.63 / 576.69 / 590.96 |
|                  0 | Reversed | Dense paginated organization list |     99.79 / 165.28 / 299.26 |    94.52 / 187.72 / 230.88 |
|              1,000 | First    | Dense group list                  |    476.75 / 903.10 / 931.34 |   243.55 / 652.97 / 738.51 |
|              1,000 | Reversed | Dense group list                  |    151.04 / 510.96 / 517.65 |   108.37 / 516.54 / 769.08 |
|             10,000 | First    | Sparse group list                 |  886.45 / 2074.17 / 2644.02 |    78.09 / 201.60 / 241.56 |
|             10,000 | First    | Assigned-task detail              |  925.30 / 1880.60 / 1911.18 |   101.77 / 487.78 / 500.31 |
|             10,000 | Reversed | Assigned-task detail              |  671.41 / 1914.58 / 2311.16 |    79.39 / 233.81 / 294.16 |
|             10,000 | First    | Dense group list                  | 1213.17 / 2627.93 / 3175.45 |  431.61 / 781.60 / 1010.18 |
|             10,000 | Reversed | Dense group list                  |  956.76 / 2011.58 / 2992.36 |   179.40 / 500.69 / 698.47 |
|             10,000 | First    | Dense paginated organization list | 1469.29 / 2817.97 / 3481.87 |   200.76 / 591.74 / 625.95 |
|             10,000 | Reversed | Dense paginated organization list |  862.95 / 2753.04 / 2907.06 |   273.83 / 693.09 / 826.26 |

Zero extra rows still includes a 199-task dense group. The dense list
medians rose slightly in the first zero-extra run and fell on reversal.
At 1,000 extra rows the empty-group p95 rose in both runs. In the 10,000-row
repeat, non-queued detail had a maximum of 265.19 ms after the change,
compared with 95.33 ms before. Both controls bypass position lookup. The
earlier completed-detail change (#1452) also recorded an empty-queue p99
increase from 7.468 to 13.657 ms. The shared host showed substantial
run-to-run variation. These local samples describe the measured requests
and do not establish production latency, throughput, or SLOs.

PostgreSQL ranks current queued rows within the requesting organization,
with one lane per assigned Agent and one shared lane for unassigned tasks.
The ranking query returns only requested IDs, and a task missing from the
current queue has no estimate. If no requested task is still queued, the API
skips the median lookup. Equal-priority tasks with equal creation timestamps
receive distinct consecutive positions. Which peer receives which position
is unspecified. Response comparisons allowed this peer assignment and the
resulting difference in estimated seconds.

A separate SQL sample with 10,000 extra queued rows and two requested IDs
reduced driver-received rows from 10,011 to 2 and prepared response bytes
from 1,231,245 to 188. The database still sorts the tenant's queued rows.
Separate `EXPLAIN ANALYZE` samples showed server execution rising from
27.72 to 36.50 ms for one requested task in a large lane and from 27.09 to
31.84 ms for the dense list. No sort spilled in the 10,000-row sample.
Record queue size, lane sizes, request sizes, and database sort behavior when
repeating the comparison under a different load.

### Requested-lane filtering trial

Keep the position projection at `66278204`. A follow-up tried resolving
the requested lanes inside the ranking query and sorting just those lanes.
The prepared SQL comparison used PostgreSQL 18.7 with all 114 migrations
and a synthetic fixture. Each workload used five warmup pairs and 30
alternating timed pairs through driver receipt. A second fixture reversed
the starting order. The large fixture had 10,000 extra queued rows.

| Distribution   | Rank lookup for             | First p50 (ms) | Reversed p50 (ms) |     Rows sorted |
| -------------- | --------------------------- | -------------: | ----------------: | --------------: |
| 3 lanes, X hot | Shared detail               |  72.05 → 19.79 |      27.21 → 5.37 |      10,210 → 7 |
| 3 lanes, X hot | Assigned detail in X        |  63.17 → 82.45 |     33.20 → 37.95 | 10,210 → 10,003 |
| 3 lanes, X hot | Sparse group including X    |  43.17 → 37.47 |     40.54 → 41.98 | 10,210 → 10,010 |
| 3 lanes, X hot | Dense group in Y            |   43.19 → 8.24 |     56.98 → 18.60 |    10,210 → 200 |
| 3 lanes, X hot | Paginated organization list |  67.91 → 79.91 |     41.14 → 42.09 | 10,210 → 10,210 |
| 3 lanes, Y hot | Assigned detail in X        |  44.73 → 10.11 |      25.30 → 4.86 |      10,210 → 3 |
| 3 lanes, Y hot | Sparse group excluding Y    |   40.65 → 6.01 |      26.27 → 4.62 |     10,210 → 10 |
| 33 lanes       | Assigned detail in X        |  67.42 → 15.27 |      32.10 → 9.65 |    10,210 → 316 |
| 33 lanes       | Paginated organization list |  49.63 → 49.49 |     51.52 → 55.61 | 10,210 → 10,210 |
| No extra rows  | Dense group in Y            |    5.79 → 4.04 |       7.42 → 9.56 |       210 → 200 |

All 770 warmup and timed pairs returned identical ordered rank rows.
Measured response byte counts matched. One duplicate-ID probe swapped the
two equal-time shared-lane peers at positions 4 and 5, which the ordering
allows. Status and assignment checks agreed after the eligibility snapshot.
The organization list in the spread fixture requested all 33 lanes.

The hot assigned detail regressed at p50 by 30.5% and 14.3% on the two
fixtures, even though detail lookups got faster when most rows were in
other lanes. The hot detail still sorted 10,003 of 10,210 rows and added a
requested-lane lookup and membership filter. Its p95 rose from 106.59 to
202.53 ms and from 66.47 to 70.63 ms. The SQL screen ended the experiment
before authenticated HTTP measurement.

### Single-task rank lookup trial

Keep the current queue rank query. A candidate at `0924f4d7` looked up one
queued task by index, scanned the tenant queue to count its predecessors,
and collected an array whose size grew with the number of equal-priority,
equal-time peers. The multi-ID query was unchanged. With 10,000 extra queued
rows, the current query sorted and ranked 10,210 rows for the hot and spread
assigned detail cases. The candidate removed the sort and window calculation.

Each trial order used a fresh synthetic PostgreSQL 18.7 fixture with all 114
migrations, five warmup pairs and 30 alternating timed pairs per workload.
The second order reversed the starting arm. Across both orders, all 2,800
workload responses succeeded and matched after allowing the documented peer
positions and their derived wait estimates.

| Assigned task detail | Measurement | First p50 (ms) | Reversed p50 (ms) |
| -------------------- | ----------- | -------------: | ----------------: |
| Hot lane             | SQL         |  23.18 → 11.11 |     23.68 → 10.22 |
| Spread across lanes  | SQL         |   22.75 → 3.83 |      19.64 → 3.62 |
| Hot lane             | HTTP        |  64.17 → 43.92 |     63.86 → 61.79 |
| Spread across lanes  | HTTP        |  87.64 → 61.28 |    103.79 → 84.57 |
| 10,000 equal peers   | HTTP        |  69.63 → 81.16 |   108.13 → 116.85 |

The 10,000-peer HTTP p95 also rose in both orders, from 155.89 to 212.87 ms
and from 246.40 to 252.35 ms. The small dense multi-ID control had higher p95
in both orders with the same query. The shared-host timing varied substantially,
so the cause of the peer regression remains unverified. HTTP timing included
JSON parsing. Browser rendering, concurrent throughput, and production latency
were outside the trial.

### Partial index for queued-task ranks

Keep the current schema. Both arms ran the unchanged rank query, which matched
`0924f4d7` and `8e401c71`. The candidate added a partial B-tree for queued rows over organization,
assigned Agent, priority order, and creation time, with `id` included. The PostgreSQL 18.7 screen used matching synthetic data and all 114
migrations, with five warmup pairs and 30 alternating timed pairs per workload
in each order. Rank checks passed, including stale targets and equal peers.

PostgreSQL chose plans automatically. All 20 comparisons used the same plan
nodes and row counts. Small queues used a sequential scan and larger
queues used the existing organization index. Both still sorted and ranked the
queue, and the added index was unused. Median paired savings for hot assigned
detail were +0.73 and −1.15 ms. For spread assigned detail they were −2.00 and
−1.34 ms. With shared-host variation and the same plans, the samples show no
repeatable read gain. The trial ended at the SQL screen, before HTTP measurement.

The index used 1,605,632 bytes after loading the hot fixture and 6,119,424
bytes after reassignments and writes with autovacuum off. In both orders,
direct queued inserts and backlog-to-queued updates added a median 120 WAL
bytes per sampled row. One update added 4,208 bytes in each order. Claim WAL
matched and write timings varied in both directions. A plain index build
blocks writes during the build. A concurrent build adds scans, I/O, waits,
and possible invalid-index cleanup. The trial measured neither concurrent
build costs nor dispatch throughput.

## Measure HTTP latency

Use Node.js 24.15 or later and platform-admin access to the Rust API. Use a disposable CI runner for live measurements while [#1353](https://github.com/Wisdoverse/Wisdoverse-Forge/issues/1353) remains open.

1. Warm each selected route once on one API instance.
2. Save its authenticated `/metrics` response to a private file named `before.prom`.
3. Run the fixed workload and record request counts, statuses, and the revision.
4. Save a second successful response from the same API process to `after.prom`.
5. From the repository root, run the following command.

```sh
node scripts/measure-api-latency.mjs before.prom after.prom
```

Each row reports the method, matched route, observation count, and estimated p95 and p99 in milliseconds. The estimator interpolates within cumulative histogram buckets. The first bucket spans zero to 25 ms. A null estimate can indicate zero observations, an incompatible interval, or a percentile above the largest finite bucket. Read the row status before comparing results. Discard both snapshots after a restart, even if the counters now exceed their old values. Keep raw scrapes private.

## Measure event processing and JetStream backlog

Use a disposable environment for a baseline run. Scrape the same API process
before and after a fixed event workload, and scrape periodically during the run
to capture backlog. Record the revision, workload and interval, the number of
completed delivery attempts from the histogram `_count` delta, p95 and p99
from the bucket deltas, and the peak fresh pending and acknowledgement-pending
counts. Include the sampling interval and any gaps in fresh data. A run with
zero completed attempts has no processing percentile.

The [metric definitions and freshness check](observability-slo.md#event-processing-and-jetstream-backlog)
cover the `EVENTS/event-processor` durable. Before the workload, a successful
idle probe should report zero for both backlog counts. The histogram measures
individual completed attempts and excludes time spent waiting for delivery.
Compare runs with the same delivery and retry mix. Preserve the scrapes so
operators can check apparent tail changes against attempt count and backlog.

To verify the instrumentation, start a disposable JetStream broker and set
`NATS_TEST_URL` to its client URL. The test removes the `event-processor`
durable and must run alone against that broker. It needs no database fixture.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p agentforge-jobs \
  --test event_consumer_contract event_ingest_metrics_observe_a_stalled_delivery_and_broker_sample_loss \
  -- --exact --ignored
```

The disposable-broker test checks backlog during a stalled attempt, backlog
after draining, and a stale observation after the durable is removed. The
regular Rust test suite verifies that a completed delivery is counted and that
the API's Prometheus configuration exports duration buckets.

[#1506](https://github.com/Wisdoverse/Wisdoverse-Forge/pull/1506) completed F1
instrumentation. Fresh backlog samples show messages waiting for delivery or
acknowledgement, while `agentforge_event_ingest_attempt_duration_seconds` measures
completed attempts through the worker's local ACK/NAK call. On the same timeline,
record the change in rejected WebSocket frames (`agentforge_ws_outbound_shed_total`)
and the API pool's open, idle and maximum connection counts. See
[API WebSocket and database pool metrics](observability-slo.md#api-websocket-and-database-pool).
F6 remains conditional on measured lag under a representative workload. Compare
fresh backlog, completed-attempt counts and duration together to see whether
delivery is falling behind.

## Measure live use before retiring legacy routes (D6)

Use complete live request records for every deployment that served the API,
such as retained, unsampled request logs. Cover every ingress and direct API
entry point for the full window, including ones added or retired mid-window.
From the repository root, list the
four namespaces in the [route golden](../../rust/crates/api/tests/fixtures/http-route-inventory.txt):

```sh
awk '$1 ~ "^/api/v1/(licenses|tiles|favorites|pools)(/|$)"' \
  rust/crates/api/tests/fixtures/http-route-inventory.txt
```

The golden lists 10 route templates and 20 method/path pairs including HEAD.
For one continuous 30-day UTC window, count requests under those exact
namespaces on every entry point. Apply the ingress path mapping and strip the
query string, then match the namespace at the end of the path or a slash
boundary. Count every method and status, including failed requests and
requests rejected at ingress. Record the UTC start and end, deployment and
entry-point coverage, any gaps, and counts by method, route and status.
Retire only after verified zero live use across the full window. Any request
or coverage gap keeps the decision open.

Use `http_requests_total` by matched route template as a cross-check.
The first request can create a series at one, so a zero increase can
miss it. For a missing series, new series or counter reset, corroborate
the count with complete live evidence for the affected interval, such as
unsampled request logs. Route tests establish what is served. Only complete
live evidence establishes zero use.

The D6 retirement follows the separate [#1333](https://github.com/Wisdoverse/Wisdoverse-Forge/pull/1333)
voice and Git deprecation window. Those routes stay callable through February 20,
2027, with removal allowed in the first release on or after February 21, 2027.
Each published API operation also follows its own
[90-day deprecation window](../versioning.md#deprecation-window), starting when
its replacement lands or when the deprecation is published in the CHANGELOG
if there is no replacement.

## Measure queue and database work

For assignment latency, use isolated PostgreSQL and JetStream with one publisher.
Set `DATABASE_URL` and `NATS_URL` to those fixtures.
Run the benchmark from the repository root:

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p agentforge-jobs \
  --test orchestration_durable_delivery_test measure_assignment_outbox_latency \
  -- --exact --ignored --nocapture
```

The benchmark requires receipt of each measured delivery on both JetStream subjects and confirms both consumer acknowledgments.
After the batch, one SQL query selects those 100 delivery IDs and reports row count, pending count, and `percentile_cont` p50 and p99.
The SQL cohort excludes warmups, the retired control, and the fallback control.
The benchmark also requires zero unpublished rows in the fixture organization.

The `assignment_outbox_db` result measures `created_at` to `published_at` using PostgreSQL transaction-start timestamps.
It therefore ends at the publisher transaction's start.
The separate `assignment_outbox` result uses a monotonic timer through visibility of the committed marker.
The JetStream publish histogram measures the two broker publish acknowledgments.

For SQL rankings, use an isolated PostgreSQL instance with `pg_stat_statements` preloaded and the extension installed in the application database. Start a fresh statistics window for each workload. Limit public results to fingerprints, call counts, and execution times. Keep SQL text and private production data out of reports.

```sql
SELECT queryid, sum(calls) AS calls, round(sum(total_exec_time)::numeric, 2) AS total_ms
FROM pg_stat_statements
WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
  AND toplevel AND queryid IS NOT NULL
GROUP BY queryid
ORDER BY sum(total_exec_time) DESC, queryid
LIMIT 20;
```

Record the PostgreSQL major version, statistics window, fixture, and request count with the ranking. Compare only equivalent workloads. Select the slowest measured path for the next change.

## Rust scope check timing (F2), December 29, 2026

The two full-tree [scope checks](../../rust/crates/auth/tests/scope_construction_allowlist_test.rs) took a median of 8.522 and 8.104 seconds in the five qualifying main jobs through `c317811e`.
The [script](../../scripts/check-scope-construction.sh) now reads the allowlist once and reuses the tab separator.
It still parses each production file and matches whole paths or function names.

Each local pair ran both scripts on the same `c317811e` tree.
The shorter list comes from `guard_sees_real_request_constructors_when_not_allowlisted`.
That case expects exit 1 and diagnostics. The default list expects exit 0.
Exit status, standard output and standard error matched byte for byte within each mode.

| List    | Original wall seconds, median (range) | Revised wall seconds, median (range) | Median paired saving (s) | Median CPU seconds, original / revised |
| ------- | ------------------------------------: | -----------------------------------: | -----------------------: | -------------------------------------: |
| Default |                19.542 (11.340–81.640) |                14.076 (9.010–36.645) |                    5.119 |                          7.683 / 5.427 |
| Shorter |                 19.225 (9.497–94.191) |                12.298 (6.357–20.444) |                    4.387 |                          7.274 / 5.306 |

Wall and CPU time fell in all ten pairs per list. Load varied on the shared Linux host.
The paired column takes the median of the ten differences. These script timings do not predict savings for a whole Rust job.

### Repeat the comparison

Use Git, a POSIX shell and the Rust build tools. From the repository root, run the eight existing checks first.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p agentforge-auth --test scope_construction_allowlist_test
```

For timings, use a clean checkout of `c317811e` as the working directory for both scripts.
Run `sh scripts/check-scope-construction.sh` with the default list.
Run `sh /absolute/path/to/revised/scripts/check-scope-construction.sh` with the default list.
Set `SCOPE_CONSTRUCTION_ALLOWLIST` to the absolute path of a file with the two lines from the shorter list test.
Repeat both commands.

For each list, warm up both scripts.
Run five pairs, with a different script first in each successive pair.
Repeat the warmup.
Run five pairs in alternating order again, with the opposite script first.

Time each process through exit.
Add its user and system time for CPU seconds.
Before you include a pair, compare the exit status with the expected status.
Before you include the pair, compare both output streams.

## Rust Tests baseline, linker and PostgreSQL measurements (F2), December 30, 2026

The five most recent successful first attempts of Rust Tests on ordinary pushes to `main` through `a8323396` took a median of **912 seconds** against the **420-second** target.
Each job restored the same exact 2,980,074,947-byte Rust dependency cache. The jobs reported 3,215 to 3,216 passes and 18 ignored cases each.

| Rust Tests job                                                                                         | Job (s) | Initial workspace inventory Cargo build (s) | Workspace nextest JUnit (s) | Remainder (s) |
| ------------------------------------------------------------------------------------------------------ | ------: | ------------------------------------------: | --------------------------: | ------------: |
| [`8f6dc892`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52564920173/job/162642063588) |     812 |                                         198 |                     165.458 |       448.542 |
| [`2be855b3`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52570022979/job/162659995857) |   1,154 |                                         283 |                     309.796 |       561.204 |
| [`a2fedcdf`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52575584341/job/162679435432) |   1,016 |                                         233 |                     290.475 |       492.525 |
| [`bf4f00ea`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52580309950/job/162695915183) |     912 |                                         216 |                     252.107 |       443.893 |
| [`a8323396`](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52585139530/job/162712679520) |     815 |                                         199 |                     162.150 |       453.850 |
| Median                                                                                                 |     912 |                                         216 |                     252.107 |       453.850 |

Subtract both intervals within each job before taking the median. Even eliminating both leaves **453.850 seconds** at the median and keeps every row above 420 seconds.
This arithmetic holds all other work fixed. GitHub job timestamps have one-second resolution, and Cargo rounds the longer durations.

### Reproduce the baseline

With Actions read access, open attempt 1 of each linked job. Subtract the job start time from its completion time to exclude queue time.
Find the fourth of ten Cargo `Finished` profile lines in the job log. It reports the build for `cargo nextest list`, following Clippy, the sidecar WAL test and the CLI build.
Download `rust-nextest-results` from the linked runs. Read the root `time` attribute in `rust-nextest-junit.xml` for workspace execution.
Use the inventory and JUnit to check selected case identities and outcomes. Use the job log for separately run fixtures.

Sum Cargo lines 2, 3, 5, 6, 7, 9 and 10 for the seven shorter builds. They cover the WAL test, CLI, workspace rerun, doctests, default sidecar, clone and Redis.
Together they occupy 16.57 to 24.84 seconds per job, or 1.95% to 2.15%. Clippy and the feature-specific known-Agent build have their own Cargo intervals.
To isolate OpenSSH compilation, subtract the BuildKit elapsed time at `debian/rules override_dh_auto_build-arch` from the time at
`debian/rules override_dh_auto_test-arch` within `openssh-builder 4/4` in the clone step.
The two `make -j2` calls compile the package and regression binaries within that interval of 20.55 to 28.66 seconds, or 2.25% to 2.58% of the job.
If the seven builds and OpenSSH compilation took zero time, the maximum time reduction would range from 4.30% to 4.64% across the five jobs.
This calculation holds all remaining durations fixed.
Package setup, execution of package tests and image assembly lie outside the `-j2` interval.

### Hosted linker observation

A single instrumented job used application revision `a8323396`, an exact cache hit and disabled cache writes.
The baseline and the diagnostic matched on the workspace inventory of 162 binaries, JUnit outcomes with 3,216 passes, 18 ignored cases and separate fixtures.
[Hosted job](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52671761071/job/163004476044), [workflow at the measured revision](https://github.com/Wisdoverse/Wisdoverse-Forge/blob/80f9948efadf05bb4a4c20e31e06c25116082502/.github/workflows/workspace-link-sampling.yml)

The Ubuntu 26 runner used Rust 1.101.0 and mold 2.40.4. Four CPUs were available by affinity, the visible cgroup quota was unlimited, and host tick counts implied 3.993 CPUs.
The sampler grouped mold parents and workers into distinct links and collected 1,909 samples at a nominal 100 ms cadence over 190.851 seconds.
The first observation followed launch by 0.000617 seconds. The final 0.050481 seconds use the last observed occupancy and fall outside the pressure calculation.
There were zero missed samples, the largest sample gap was 0.115 seconds, and the observer used 1.323% of one CPU.

Linkers were active for 107.843 seconds. The 461 competing intervals spanned 46.068 seconds, or 24.14% of the command.
A competing sample has two or more distinct invocations with at least one runnable thread each and more than four runnable linker threads in total.
Cgroup CPU pressure stall information (PSI) reported some waiting for CPU during 82.94% of competing time and 39.38% of other measured time.
The competing intervals accumulated 38,209,050 µs of CPU pressure over 46.068167285 seconds.
The other intervals accumulated 56,990,559 µs over 144.731337330 seconds.
To recalculate from the `workspace-link-sampling` artifact, group the `linkers.csv` rows by sample ID. Sum runnable threads across distinct invocations in each sample.
Weight each observation by the time until the next `samples.csv` timestamp. Use command exit from `summary.json` for the last observation.
For CPU pressure, use only observations with a following sample. Assign each interval to the group of its first sample.
In each group, sum the increases in `cgroup_cpu_pressure_us` between adjacent samples. Divide by 1,000,000 to convert the sum to seconds.
Divide that result by the total elapsed seconds for the same intervals.

The preset screen required at least 20% overlap, repeated above-capacity demand, corroborating pressure and known CPU capacity.
It allowed at most 5% of wall time in gaps longer than 0.30 seconds and at most 3% of one CPU for observation. The run met this screen.
CPU pressure includes other work in the same cgroup. The sample leaves the effect on build and job time unmeasured.

A follow-up pair used one four-CPU runner and a Cargo target seed captured after the CLI build. Each arm started from an independently verified fresh restore at the same path.
Arm B ran first and passed `--threads=1` to mold. Arm A ran second with the ordinary linker arguments.
Each arm linked the same 165 outputs, including 162 workspace test binaries, and compiled the same 20 packages. [Hosted job](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52676117278/job/163018709171), [workflow at the measured revision](https://github.com/Wisdoverse/Wisdoverse-Forge/blob/86a8e0537701ec5fd63f23ddb99124f0536122c2/.github/workflows/workspace-link-pair.yml)

Cargo build time fell from 205 seconds in A to 186 seconds in B, a **9.268%** reduction.
Inventory wall time fell from 209.387 seconds in A to 189.902 seconds in B, a **9.306%** reduction.
A reverse-order pair required both reductions to reach **20.505%**.
That threshold is the median of `0.05 × job time / initial build time` across the five ordinary jobs, with values from 20.39% to 21.80%.
Both reductions fell short. The screen stopped before the reverse-order pair. Keep the ordinary linker arguments in CI.
The timings exclude seed preparation and restore. The effects on a flag-specific cache and full job time remain unknown.
The workspace tests and subsequent fixtures ran once, after the final A inventory. Workspace JUnit matched the baseline outcomes with 3,216 passes and 18 ignored cases.

With Actions read access, download `workspace-link-pair`. Read `cargo_seconds` and `wall_seconds` for `arms.BA-A` and `arms.BA-B` in `summary.json`.
For each timing, divide `(A - B)` by `A`. Multiply by 100 for the percentage reduction. [Paired screen artifact](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52676117278/artifacts/18211177685)

### PostgreSQL transport in workspace nextest

A local screen ran 30 SQLx cases from the prebuilt `project_clone_worker` test binary at `a8323396`.
The nextest `ci` profile used four threads and zero retries. Both transports used PostgreSQL 18.7 on tmpfs with SCRAM.
The local measurement covered nextest execution and normal SQLx migrations on one host. It excluded builds, database startup and cleanup.

| Pair | First transport | TCP wall (s) | Socket wall (s) |
| ---: | --------------- | -----------: | --------------: |
|    1 | TCP             |    57.580931 |       43.823107 |
|    2 | Unix socket     |    63.795375 |       34.994288 |
|    3 | TCP             |    53.022122 |       46.203558 |
|    4 | Unix socket     |    54.733289 |       56.622926 |
|    5 | TCP             |    48.929293 |       33.878780 |

Only the five timed pairs counted. All ten runs matched case identities and database inventories, with verified transport and no failures or retries.
The screen required at least four socket wins and a median reduction of at least 5% that exceeded the median absolute deviation.
The Unix socket won four of five pairs. The median wall-time reduction was 23.893%, with a median absolute deviation of 11.033 percentage points.

A single four-CPU GitHub-hosted runner at application revision `a8323396` ran both transports with the same workspace binaries.
All 12 arms passed. Each matched the baseline inventory and JUnit outcomes with 3,216 passes and 18 ignored cases.
Binary metadata matched across the 12 arms. [Hosted job](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52664088741/job/162979292244), [workflow at the measured revision](https://github.com/Wisdoverse/Wisdoverse-Forge/blob/8c191f44c9c62a3e09839b2b0c0e406eb2916352/.github/workflows/nextest-socket-trial.yml)

| Pair | First transport | TCP wall (s) | Socket wall (s) | TCP JUnit (s) | Socket JUnit (s) |
| ---: | --------------- | -----------: | --------------: | ------------: | ---------------: |
|    1 | TCP             |      379.902 |         345.056 |       378.188 |          343.353 |
|    2 | Unix socket     |      381.378 |         336.031 |       379.664 |          334.313 |
|    3 | TCP             |      384.854 |         342.192 |       383.107 |          340.479 |
|    4 | Unix socket     |      384.310 |         339.339 |       382.567 |          337.633 |
|    5 | TCP             |      379.860 |         338.114 |       378.155 |          336.406 |

The socket won all five timed pairs. The median paired wall-time reduction was **11.085%**, with a median absolute deviation of **0.616 percentage points**.
The median reduction from the separate JUnit times was 11.127%. Both calculations exclude the two diagnostic warmups.

The workflow starts fresh PostgreSQL, Redis and NATS services before each arm. The job log confirms tmpfs and zero public tables in `template1` for all 12 arms.
The warmups recorded 2,396 TCP SQLx connections and 2,672 Unix socket connections, each exclusively on its assigned transport.
Timed arm records omit container IDs and connection histograms.

Wall time covers `cargo nextest run`. The workspace inventory build, service setup and separate WAL fixture fall outside that interval.
Applying the median JUnit reduction to the ordinary workspace JUnit intervals above projects a median **2.987%** job reduction with all other time fixed.
The five hosted pairs met the numeric workspace timing screen. The follow-up full-job comparison was inconclusive.
Both legs restored the same exact warm Rust cache and used matching PostgreSQL and Redis images.
The workflow rejected both legs because the runner CPU models differed. Ordinary Rust tests were `NOT_RUN`, so the effect on full job time remains unknown.
Keep TCP for workspace nextest in ordinary CI. [Full-job trial run](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52678426646), [workflow at the measured revision](https://github.com/Wisdoverse/Wisdoverse-Forge/blob/3d50c0a05a1a2c63a3d8743ccd2bb8fb970bdc83/.github/workflows/workspace-transport-pair.yml)

With Actions read access, download `nextest-socket-trial-1`. Use the `pair-*` rows in `timings.tsv` for the five pairs.
For each pair, divide the TCP minus socket `wall_ns` by TCP `wall_ns`. Take the median of those five reductions.
Take the median of the five absolute deviations from that reduction. Read the root `time` attribute in each `junit.xml` separately. [Timing artifact](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/52664088741/artifacts/18210250072)

For the full-job trial, compare `environment.cpu_model` in the `metadata.json` files from the two `workspace-transport-environment-1-*` artifacts.
Read `rust_tests` in each `outcome.json` from the two `workspace-transport-evidence-1-*` artifacts. Both report `not-run`.

## Known-Agent CI fixture build, December 26, 2026

Keep the package-scoped Cargo invocation for the known-Agent NATS fixture.
On the frozen #1536 source (`65409e96`), Cargo's unit graphs showed
`test-support` on the fixture target in both builds. The workspace build also
enabled `alloc`, `default`, `fast`, `pem`, and `pkcs8` on
`ed25519-dalek`, and `alloc` and `precomputed-tables` on
`curve25519-dalek`. Reusing the workspace binary would drop coverage of the
package-scoped dependency configuration.

The pinned nextest selector and summary pipeline passed a local probe with
exactly one ordinary test and returned failure for empty and failing
selections. The earlier #1536 hosted measurements cover clone and Redis.
The known-Agent proposal stopped at the feature comparison, before any
cold or warm timing runs.
