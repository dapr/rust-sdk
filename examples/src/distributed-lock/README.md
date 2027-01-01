# Dapr Distributed Lock (alpha) Example with the Rust-SDK

This example uses `Client::try_lock` and `Client::unlock` with a local Redis
lock store (`lock.redis`, defined in [`./config/lockstore.yaml`](./config/lockstore.yaml)).
Worker A holds a lock while worker B gets `success=false` (ordinary contention)
and cannot release it (`LOCK_BELONGS_TO_OTHERS`). Once A releases it, B acquires
it with a fresh owner ID. A second lock with a 1 second expiry is left
unreleased until it expires, then acquired again with a fresh owner ID.

Each run uses a unique resource ID and a fresh owner ID per acquisition
attempt, so repeated runs do not collide. Every lock is released before the
app exits. The API is alpha, and by default Dapr scopes lock resource IDs to
the calling app ID.

## Prerequisites

- Rust 1.88 or later, installed with [rustup](https://rustup.rs/).
- [Dapr CLI](https://docs.dapr.io/getting-started/install-dapr-cli/) installed
  and initialized with `dapr init`. The default `dapr init` requires
  [Docker](https://docs.dapr.io/getting-started/install-dapr-selfhost/#docker)
  and starts Redis on `localhost:6379`, which the lock store uses.
  Alternatively, with the Dapr CLI and runtime already installed, use a
  compatible standalone Redis already available at `localhost:6379`.

The commands below work on Linux, macOS and Windows. Run them from this
directory (`examples/src/distributed-lock`).

## Run the example

1. Build the example:

<!-- STEP
name: Build
background: false
timeout_seconds: 600
-->

```bash
cargo build --example distributed-lock
```

<!-- END_STEP -->

2. Run the example with the Dapr CLI. The app exits when it finishes, which
   stops the sidecar:

<!-- STEP
name: Run distributed lock example
output_match_mode: substring
match_order: sequential
expected_stdout_lines:
  - 'lock acquired by worker A'
  - 'lock contended for worker B: success=false'
  - 'unlock by worker B rejected: status 2 (LOCK_BELONGS_TO_OTHERS)'
  - 'unlock by worker A: status 0 (SUCCESS)'
  - 'lock acquired by worker B with a fresh owner ID'
  - 'unlock by worker B: status 0 (SUCCESS)'
  - 'short-lease lock acquired with a 1s expiry'
  - 'short-lease lock expired and was acquired with a fresh owner ID'
  - 'unlock after expiry: status 0 (SUCCESS)'
  - 'distributed lock example complete'
background: false
timeout_seconds: 120
-->

```bash
dapr run --app-id distributed-lock --resources-path ./config -- cargo run --example distributed-lock
```

<!-- END_STEP -->

## Result

The app output includes these lines, in order:

```
lock acquired by worker A
lock contended for worker B: success=false
unlock by worker B rejected: status 2 (LOCK_BELONGS_TO_OTHERS)
unlock by worker A: status 0 (SUCCESS)
lock acquired by worker B with a fresh owner ID
unlock by worker B: status 0 (SUCCESS)
short-lease lock acquired with a 1s expiry
short-lease lock expired and was acquired with a fresh owner ID
unlock after expiry: status 0 (SUCCESS)
distributed lock example complete
```

Each outcome is checked before its line is printed. If any step behaves
differently, the app exits with an error and the remaining lines are missing.
