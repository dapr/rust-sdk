//! Distributed lock (alpha) example.
//!
//! Two workers contend for one lock in the `lockstore` component from
//! `./config`, then a short-lease lock is left to expire. Each outcome is
//! checked before it is printed.

use std::error::Error;
use std::process;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dapr::client::{TonicClientWithAuth, TryLockRequest, UnlockRequest};
use dapr::dapr::proto::runtime::v1::unlock_response::Status as UnlockStatus;

type Client = dapr::Client<TonicClientWithAuth>;
type BoxError = Box<dyn Error>;

const STORE_NAME: &str = "lockstore";
/// Lease for the main flow. Every lock is released explicitly; the expiry is
/// only a safety net if the example stops early.
const LEASE_SECONDS: i32 = 30;
const SHORT_LEASE_SECONDS: i32 = 1;
/// Comfortably longer than `SHORT_LEASE_SECONDS`.
const EXPIRY_WAIT: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    let client = &mut dapr::Client::new().await?;

    // Unique per run, so repeated or concurrent runs never share a lock.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let run_id = format!("{}-{nanos}", process::id());
    let resource = format!("rust-sdk-example-order-{run_id}");

    // A fresh owner ID per acquisition attempt; only the successful attempt's
    // ID can release the lock.
    let owner_a = format!("worker-a-attempt-1-{run_id}");
    let owner_b1 = format!("worker-b-attempt-1-{run_id}");
    let owner_b2 = format!("worker-b-attempt-2-{run_id}");

    if !try_lock(client, &resource, &owner_a, LEASE_SECONDS).await? {
        return Err("worker A should acquire the free lock".into());
    }
    println!("lock acquired by worker A");

    if try_lock(client, &resource, &owner_b1, LEASE_SECONDS).await? {
        return Err("worker B should not acquire a lock held by worker A".into());
    }
    println!("lock contended for worker B: success=false");

    unlock(
        client,
        &resource,
        &owner_b1,
        UnlockStatus::LockBelongsToOthers,
    )
    .await?;
    println!("unlock by worker B rejected: status 2 (LOCK_BELONGS_TO_OTHERS)");

    unlock(client, &resource, &owner_a, UnlockStatus::Success).await?;
    println!("unlock by worker A: status 0 (SUCCESS)");

    if !try_lock(client, &resource, &owner_b2, LEASE_SECONDS).await? {
        return Err("worker B should acquire the released lock".into());
    }
    println!("lock acquired by worker B with a fresh owner ID");

    unlock(client, &resource, &owner_b2, UnlockStatus::Success).await?;
    println!("unlock by worker B: status 0 (SUCCESS)");

    // A lock that is never released becomes available once it expires.
    let ttl_resource = format!("rust-sdk-example-short-lease-{run_id}");
    let ttl_owner_1 = format!("short-lease-attempt-1-{run_id}");
    let ttl_owner_2 = format!("short-lease-attempt-2-{run_id}");

    if !try_lock(client, &ttl_resource, &ttl_owner_1, SHORT_LEASE_SECONDS).await? {
        return Err("the short-lease lock should be free".into());
    }
    println!("short-lease lock acquired with a {SHORT_LEASE_SECONDS}s expiry");

    tokio::time::sleep(EXPIRY_WAIT).await;

    if !try_lock(client, &ttl_resource, &ttl_owner_2, LEASE_SECONDS).await? {
        return Err("the short-lease lock should have expired".into());
    }
    println!("short-lease lock expired and was acquired with a fresh owner ID");

    unlock(client, &ttl_resource, &ttl_owner_2, UnlockStatus::Success).await?;
    println!("unlock after expiry: status 0 (SUCCESS)");

    println!("distributed lock example complete");
    Ok(())
}

/// Returns whether the lock was acquired. `false` means another owner holds it.
async fn try_lock(
    client: &mut Client,
    resource_id: &str,
    lock_owner: &str,
    expiry_in_seconds: i32,
) -> Result<bool, BoxError> {
    let response = client
        .try_lock(TryLockRequest {
            store_name: STORE_NAME.to_string(),
            resource_id: resource_id.to_string(),
            lock_owner: lock_owner.to_string(),
            expiry_in_seconds,
        })
        .await?;
    Ok(response.success)
}

/// Releases the lock and fails unless the raw status is `expected`.
async fn unlock(
    client: &mut Client,
    resource_id: &str,
    lock_owner: &str,
    expected: UnlockStatus,
) -> Result<(), BoxError> {
    let response = client
        .unlock(UnlockRequest {
            store_name: STORE_NAME.to_string(),
            resource_id: resource_id.to_string(),
            lock_owner: lock_owner.to_string(),
        })
        .await?;
    let actual = response.status;
    if actual != expected as i32 {
        let actual_name = match UnlockStatus::try_from(actual) {
            Ok(status) => status.as_str_name(),
            Err(_) => "unknown",
        };
        let expected = format!("status {} ({})", expected as i32, expected.as_str_name());
        let actual = format!("status {actual} ({actual_name})");
        return Err(format!("unlock by {lock_owner}: expected {expected}, got {actual}").into());
    }
    Ok(())
}
