# Redis Connection Recovery

This runbook restores API access to the configured Redis state store. It covers Container CLI authorization state and the API readiness probe. It does not qualify every Redis-backed feature.

## Before You Start

- Use an authorized operator account.
- Use the existing `dev@example.com` account for an authorized login.
- Confirm that the existing `agentforge-server` image is available locally.
- Confirm that `docker/.env` names the intended external Redis instance.
- Confirm that you own the API service and the Redis instance for this operation.
- For a state-retention drill, use isolated Redis with AOF and its same data volume after restart.
- Do not stop a shared Redis service.
- Do not change another Compose stack.
- Keep Redis URLs, bearer tokens, authorization URLs, PKCE state, and callback data private.

Read the [external-service deployment guide](../guides/deployment.md#external-service-production).
Read the [configuration guide](../guides/configuration.md) for `REQUIRE_EXTERNAL_STATE`.

## Enable Redis Readiness

Set `REQUIRE_EXTERNAL_STATE=true` in the existing `docker/.env` file.
Keep the existing `REDIS_URL` value private.
This setting runs Redis write and consume operations during readiness.

From the repository root, recreate only the API service:

```bash
docker compose --env-file docker/.env \
  -f docker/compose.yml \
  -f docker/compose.external.yml \
  --profile external up -d --no-build --no-deps --force-recreate agentforge-server
```

This command uses the canonical base and external Compose files.
It uses the existing image and does not recreate dependent services.
Use `make prod-ext` only when you need to start or reconcile the full stack.

## Confirm Redis Operations

Use an authenticated API session for the target organization.
Send requests to `http://127.0.0.1:4003/api/v1` when the API uses its default loopback port.
Use your configured loopback port when it differs.

Readiness must return HTTP 200:

```bash
curl --fail --silent --show-error http://127.0.0.1:4003/api/health
```

`/health` reports process liveness only. Use `/api/health` to confirm Redis readiness.

Send an authenticated `POST /cli-auth-proxy/openai/authorize` request.
The response must contain `ok: true` and a URL.
Do not open the authorization URL.
Do not include the authorization URL in public logs.
The request stores PKCE state in Redis for 300 seconds.

Use an approved Redis client to run `EXISTS` and `TTL` for the returned state key.
The key prefix is `cli-auth-proxy:state:`.
The expected results are `1` and a remaining TTL from 1 through 300 seconds.
Do not run `GET`.
Do not copy the state value into a report.

To confirm single-use behavior, submit that state to the wrong provider's
`POST /cli-auth-proxy/claude/complete-manual` endpoint.
Use a dummy callback code and the returned state in `input` as `code#state`.
The API must return HTTP 400 for the provider mismatch.
Repeat the same request to the original provider's
`POST /cli-auth-proxy/openai/complete-manual` endpoint.
The API must return HTTP 400 because the first request consumed the state.
Do not use a real callback code.
Do not complete a provider login.

Clear temporary shell variables when the requests finish.
Remove any temporary response files that contain an authorization URL.
Keep only status codes, TTL ranges, and pass or fail results in the run record.

## Recover After Redis Returns

Restore Redis through its approved service procedure.
The API reconnects by itself within 8 seconds after Redis is reachable, also when Redis was unreachable at API startup.
This also holds when the old connection went silent without closing, for example behind a firewall that drops packets.
If a Redis user was disabled and is enabled again, the API logs in again by itself.
When Redis answers a fresh `PING` but then times out on commands, the API alternates between usable and down, logging two lines and opening one connection per cycle, at most a few per second per replica.
That pattern in the log means Redis is overloaded, not that the network is down.
The API log shows `Redis connection lost` when the outage began and `Redis connection restored` with `down_for_ms` when it ended.
The [configuration guide](../guides/configuration.md#redis-availability) explains the bound.

Query `http://127.0.0.1:4003/api/health` again.
Send a new authenticated authorize request only when readiness returns HTTP 200.
Confirm the new state has a 300-second TTL and the API returns `ok: true`.
An authorize or callback request that failed during the outage must be started again.

If readiness still fails 30 seconds after Redis is healthy, check the Redis URL, password, and write access first.
Restart only the API service as a last resort:

```bash
docker compose --env-file docker/.env \
  -f docker/compose.yml \
  -f docker/compose.external.yml \
  --profile external restart agentforge-server
```

An API restart interrupts active requests.
Repeat readiness and authorize requests after the API restarts.
An unexpired state can remain usable when Redis retains its data volume.
Use isolated Redis with AOF enabled for the state-retention proof.
Record only metadata and a controlled mismatch request as state-retention evidence.
Do not finish the OAuth flow during this recovery procedure.

## Expected Results And Limits

The local qualification on 2026-10-11 passed `make prod-ext` with the required state flag. An authenticated authorize request stored state with a 300-second TTL. The wrong-provider request returned HTTP 400 and consumed the state. The replay request returned HTTP 400.

On that date, Redis restoration alone did not restore API operations or readiness; restarting the API did. Since #1359 the API reconnects by itself; automated tests stop and restart an in-process Redis under a running client. The unexpired control state remained available after API recovery with Redis AOF and the same data volume.

The Temporal gate completed in 0.142 seconds. An anonymous Temporal workflow creation request returned HTTP 401. A Temporal workflow status request for another organization returned HTTP 404. These Temporal results do not establish CLI OAuth tenant isolation. We did not run model execution or provider login.

This result does not qualify production Redis or power-loss recovery. It does not prove complete OAuth or provider login, and the 2026-10-11 run predates automatic reconnection. It does not qualify presence state or multi-replica behavior. The [runtime validation guide](runtime-validation.md) tracks other runtime evidence.

## Local Redis recovery property

Use the repository's Rust toolchain. Run the property from the repository root.
It starts its own Redis fixture on a loopback port.

```bash
(
  cd rust
  cargo test --locked -p agentforge-infra \
    redis_client::tests::prop_concurrency_timing_redis_recovers_across_availability_changes -- --exact
)
```

Expect one passing test. One case starts with Redis available and restarts it
twice. The other starts with Redis stopped, starts it, then restarts it. The
test checks that the health probe fails during an outage and that the same
client can write and consume a key after each recovery.

A narrow historical comparison used the Redis client source and locked
dependency versions from each revision. Both cases failed to recover at
`7acb223ed39fb01901cc40a9d3e620be74521899`. Both passed at
`89790d902711bdc43943cc57e7b7b6f40c532703` and
`d448bb8ca30adaa697a34b1a59ac2bdb1a575e87`.

## Local GETDEL deadline test

Run from the repository root with its Rust toolchain.

```bash
(cd rust && cargo test --locked -p agentforge-infra late_reply_after_the_deadline_is_a_failure_and_never_replayed)
```

The test uses an in-process Redis fixture over a local TCP socket. The fixture
applies `GETDEL` and holds its reply until the client reports a timeout and
becomes unavailable. The server then attempts the late write. A passing test
confirms that the recovered client reads the key as absent and the server
records one `GETDEL`.

## Source References

- [`RedisClient`](../../rust/crates/infra/src/redis_client.rs) runs the Redis `SET` and `GETDEL` readiness probe and reconnects after an outage.
- [`cli_auth_proxy`](../../rust/crates/api/src/services/cli_auth_proxy/mod.rs) stores state with a 300-second TTL and consumes it with `GETDEL`.
- [`CLI auth proxy routes`](../../rust/crates/api/src/routes/cli_auth_proxy.rs) require authenticated requests.
- [`API readiness`](../../rust/crates/api/src/health.rs) calls the probe when the service requires external state.
- [`API startup`](../../rust/bins/server/src/main.rs) runs the probe when the service requires external state.
