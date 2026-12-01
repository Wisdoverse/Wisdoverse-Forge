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

| Measurement                                                                     | Revision and workload                                                    | Result                                                                                          |
| ------------------------------------------------------------------------------- | ------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------- |
| Entry JavaScript                                                                | `6f3c05e6`, `client-dist` from run 46686440039, gzip level 9             | 1,555,906 bytes raw, 400,376 bytes gzip                                                         |
| HTML-linked JavaScript                                                          | Same artifact, entry and four module preloads, gzip each file separately | 494,324 bytes gzip total                                                                        |
| HTML-linked CSS                                                                 | Same artifact, one stylesheet                                            | 18,538 bytes gzip                                                                               |
| Authenticated `/tasks` shell                                                    | `238c172f`, October 10 reference profile, 20 valid browser contexts      | 2,921 ms p75. See [browser setup and results](frontend-quality.md#local-validation-2026-10-10). |
| Assignment enqueue to publish                                                   | The CI smoke workload sends no assignments to JetStream                  | Unmeasured. Use the assignment cohort below.                                                    |
| Ingest, JetStream consumer backlog, WebSocket shedding, database pool occupancy | December 1, before the F1 instrumentation phase                          | Unmeasured, blocked by F1. See [SLI coverage](observability-slo.md#not-implemented-indicators). |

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

## Measure queue and database work

For assignment latency, use an isolated workload with one publisher and a fixed count of valid assignment rows. Wait for the publisher to acknowledge every delivery. Record the number of submitted rows, remaining unpublished rows, and change in the retirement counter. A nonzero retirement count invalidates the publish cohort because retired rows also receive `published_at`.

Run the following read-only query on the disposable database containing only this assignment cohort.

```sql
SELECT count(*) AS submitted,
       count(*) FILTER (WHERE published_at IS NULL) AS pending,
       percentile_cont(ARRAY[0.5, 0.99]) WITHIN GROUP
         (ORDER BY extract(epoch FROM published_at - created_at) * 1000) AS p50_p99_ms
FROM orchestration_outbox
WHERE event_type = 'assignment';
```

The timestamps use PostgreSQL transaction time. This measures the recorded row interval. The JetStream publish histogram times only the two broker acknowledgements.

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

The `main` CI job does not retain SQL statistics or HTTP histogram snapshots. The reference collection uses a disposable seeded runner for the authenticated shell. Its results require the workflow revision and the reported request count.
