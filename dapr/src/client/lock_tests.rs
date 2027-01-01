//! Loopback gRPC tests for [`Client::try_lock`] and [`Client::unlock`].
//!
//! A minimal in-process server answers only the two lock RPCs, reports each
//! request it receives and derives each reply from the request, so every case
//! is deterministic.

use std::convert::Infallible;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tonic::Response;
use tonic::body::Body;
use tonic::server::Grpc;
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;
use tonic_prost::ProstCodec;

use super::*;

const TRY_LOCK_PATH: &str = "/dapr.proto.runtime.v1.Dapr/TryLockAlpha1";
const UNLOCK_PATH: &str = "/dapr.proto.runtime.v1.Dapr/UnlockAlpha1";
const FAKE_TOKEN: &str = "fake-test-token";
const STORE_NAME: &str = "lockstore";
const UNLOCK_STATUSES: [i32; 5] = [0, 1, 2, 3, 99];
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// A lock RPC as observed by the loopback server. Each route wraps requests in
/// its own [`LockRequest`] variant, so the variant identifies the route.
#[derive(Debug, PartialEq)]
struct Call {
    token: Option<String>,
    request: LockRequest,
}

#[derive(Debug, PartialEq)]
enum LockRequest {
    TryLock(TryLockRequest),
    Unlock(UnlockRequest),
}

/// `free` is acquired, `held` is contended, anything else is a store error.
fn reply_to_try_lock(request: &TryLockRequest) -> Result<Response<TryLockResponse>, Status> {
    match request.resource_id.as_str() {
        "free" => Ok(Response::new(TryLockResponse { success: true })),
        "held" => Ok(Response::new(TryLockResponse { success: false })),
        _ => Err(Status::unavailable("lock store unavailable")),
    }
}

/// An owner of `status-N` gets raw status `N`; anything else is a store error.
fn reply_to_unlock(request: &UnlockRequest) -> Result<Response<UnlockResponse>, Status> {
    match request.lock_owner.strip_prefix("status-").map(str::parse) {
        Some(Ok(status)) => Ok(Response::new(UnlockResponse { status })),
        _ => Err(Status::unavailable("lock store unavailable")),
    }
}

async fn unary<T, R>(
    req: http::Request<Body>,
    calls: mpsc::UnboundedSender<Call>,
    wrap: fn(T) -> LockRequest,
    reply: fn(&T) -> Result<Response<R>, Status>,
) -> http::Response<Body>
where
    T: prost::Message + Default + Send + 'static,
    R: prost::Message + Send + 'static,
{
    let handler = tower::service_fn(move |request: Request<T>| {
        let token = request
            .metadata()
            .get(API_TOKEN_METADATA_KEY)
            .map(|value| value.to_str().expect("ASCII token").to_string());
        let request = request.into_inner();
        let response = reply(&request);
        let call = Call {
            token,
            request: wrap(request),
        };
        calls.send(call).expect("test receiver alive");
        std::future::ready(response)
    });
    let mut grpc = Grpc::new(ProstCodec::<R, T>::default());
    grpc.unary(handler, req).await
}

struct LockServer {
    endpoint: String,
    calls: mpsc::UnboundedReceiver<Call>,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<Result<(), tonic::transport::Error>>,
}

impl LockServer {
    /// Binds an ephemeral loopback port before spawning, so clients can
    /// connect as soon as this returns. Any path other than the two lock
    /// RPCs is answered with `Unimplemented`.
    fn start() -> Self {
        let any_port = "127.0.0.1:0".parse().expect("loopback address");
        let incoming = TcpIncoming::bind(any_port).expect("bind loopback port");
        let addr = incoming.local_addr().expect("bound address");
        let (calls_tx, calls) = mpsc::unbounded_channel();
        let service = tower::service_fn(move |req: http::Request<Body>| {
            let calls = calls_tx.clone();
            async move {
                let path = req.uri().path().to_string();
                let response = match path.as_str() {
                    TRY_LOCK_PATH => {
                        unary(req, calls, LockRequest::TryLock, reply_to_try_lock).await
                    }
                    UNLOCK_PATH => unary(req, calls, LockRequest::Unlock, reply_to_unlock).await,
                    _ => Status::unimplemented(path).into_http(),
                };
                Ok::<_, Infallible>(response)
            }
        });
        let (shutdown, signal) = oneshot::channel::<()>();
        let signal = async move {
            let _ = signal.await;
        };
        let server = Server::builder().serve_with_incoming_shutdown(service, incoming, signal);
        let task = tokio::spawn(server);
        Self {
            endpoint: format!("http://{addr}"),
            calls,
            shutdown,
            task,
        }
    }

    fn expect_call(&mut self, token: Option<&str>, request: LockRequest) {
        let expected = Call {
            token: token.map(str::to_string),
            request,
        };
        assert_eq!(self.calls.try_recv(), Ok(expected));
    }

    async fn stop(mut self) {
        let _ = self.shutdown.send(());
        self.task
            .await
            .expect("server task panicked")
            .expect("server failed");
        assert!(self.calls.try_recv().is_err(), "unexpected lock call");
    }
}

fn try_lock_request(resource_id: &str) -> TryLockRequest {
    TryLockRequest {
        store_name: STORE_NAME.to_string(),
        resource_id: resource_id.to_string(),
        lock_owner: "owner-1".to_string(),
        expiry_in_seconds: 7,
    }
}

fn unlock_request(lock_owner: &str) -> UnlockRequest {
    UnlockRequest {
        store_name: STORE_NAME.to_string(),
        resource_id: "order-1".to_string(),
        lock_owner: lock_owner.to_string(),
    }
}

/// Drives both public methods through every scripted outcome, checking each
/// request and its metadata as the server observed it.
async fn exercise<T: DaprInterface>(
    client: &mut Client<T>,
    server: &mut LockServer,
    token: Option<&str>,
) {
    for (resource_id, success) in [("free", true), ("held", false)] {
        let request = try_lock_request(resource_id);
        let response = client.try_lock(request.clone()).await.expect("try_lock");
        assert_eq!(response.success, success);
        server.expect_call(token, LockRequest::TryLock(request));
    }

    let request = try_lock_request("broken");
    let err = client
        .try_lock(request.clone())
        .await
        .expect_err("try_lock should surface the gRPC error");
    assert!(matches!(err, Error::GrpcError(_)), "got {err:?}");
    server.expect_call(token, LockRequest::TryLock(request));

    for status in UNLOCK_STATUSES {
        let request = unlock_request(&format!("status-{status}"));
        let response = client.unlock(request.clone()).await.expect("unlock");
        // The raw value is passed through, including values unknown to the enum.
        assert_eq!(response.status, status);
        server.expect_call(token, LockRequest::Unlock(request));
    }

    let request = unlock_request("broken");
    let err = client
        .unlock(request.clone())
        .await
        .expect_err("unlock should surface the gRPC error");
    assert!(matches!(err, Error::GrpcError(_)), "got {err:?}");
    server.expect_call(token, LockRequest::Unlock(request));
}

#[tokio::test]
async fn plain_client_forwards_lock_calls_without_token() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let mut server = LockServer::start();
        let inner = <TonicClient as DaprInterface>::connect(server.endpoint.clone())
            .await
            .expect("connect plain client");
        let mut client: Client<TonicClient> = Client(inner, server.endpoint.clone());

        exercise(&mut client, &mut server, None).await;
        drop(client);

        server.stop().await;
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn intercepted_client_forwards_lock_calls_with_token() {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let mut server = LockServer::start();
        let options = ClientOptions::new()
            .with_address(server.endpoint.clone())
            .with_api_token(FAKE_TOKEN)
            .with_timeout(Duration::from_secs(5));
        let mut client = Client::from_options(options)
            .await
            .expect("connect intercepted client");

        exercise(&mut client, &mut server, Some(FAKE_TOKEN)).await;
        drop(client);

        server.stop().await;
    })
    .await
    .expect("test timed out");
}
