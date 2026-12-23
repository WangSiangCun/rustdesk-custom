//! Account credentials belong to the authenticated host process, never Dart.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod connection;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use connection::{attach_claim, Incoming};

use hbb_common::{config::Config, tokio};
use poolai_interlink::{
    approval_cancellation::ApprovalCancellation,
    desktop_account::{ConnectionClaim, ConnectionLease, DesktopAccount, IncomingGate},
    CloudClient, Error, Hello,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    sync::{mpsc, Arc, OnceLock},
    thread,
};
use tokio::sync::{oneshot, watch};

const ORIGIN: &str = "https://poolai.chat";
const STORE_KEY: &str = "poolai-desk-identity";
type Reply = Result<Answer, Error>;
type Job = (Command, u64, oneshot::Sender<Reply>);
static WORKER: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();
static CANCELLATION: OnceLock<ApprovalCancellation> = OnceLock::new();
static ACCESS_EPOCH: OnceLock<watch::Sender<u64>> = OnceLock::new();
static ACCESS: IncomingGate = IncomingGate::restoring();

#[derive(Clone, Serialize, Deserialize)]
pub enum PublicRequest {
    Begin,
    Poll,
    Current,
    Logout,
    Cancel,
    EnableIncoming,
    DisableIncoming,
    Claim { hello: Hello, binding: [u8; 32] },
    Devices,
    Presence,
    UpgradeLogin,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct PublicResponse(Value);
impl std::fmt::Debug for PublicRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PoolAIDeskRequest(redacted)")
    }
}
impl std::fmt::Debug for PublicResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PoolAIDeskResponse(redacted)")
    }
}
enum Command {
    Public(PublicRequest),
    Offer([u8; 32]),
    Redeem {
        hello: Hello,
        claim: ConnectionClaim,
        binding: [u8; 32],
    },
    Check(Arc<ConnectionLease>),
}
enum Answer {
    Public(Value),
    Lease(Arc<ConnectionLease>),
    Checked,
}
fn access_epoch() -> &'static watch::Sender<u64> {
    ACCESS_EPOCH.get_or_init(|| watch::channel(0).0)
}
fn public_result(result: Reply) -> Value {
    match result {
        Ok(Answer::Public(value)) => value,
        Ok(_) => json!({"state":"error","reason":"unavailable"}),
        Err(error) => json!({"state":"error","reason":match error {
            Error::Expired => "expired",
            Error::ClockSkew => "clock_skew",
            Error::Denied | Error::Unauthorized => "denied",
            _ => "unavailable",
        }}),
    }
}
pub fn dispatch(command: &str) -> String {
    let request = match command {
        "begin" => PublicRequest::Begin,
        "poll" => PublicRequest::Poll,
        "current" => PublicRequest::Current,
        "devices" => PublicRequest::Devices,
        "presence" => PublicRequest::Presence,
        "build" => return json!({"version":env!("CARGO_PKG_VERSION"),"channel":option_env!("POOLAI_DESK_CHANNEL").unwrap_or("stable"),"platform":std::env::consts::OS,"arch":std::env::consts::ARCH}).to_string(),
        "logout" => PublicRequest::Logout,
        "cancel" => PublicRequest::Cancel,
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        "enable-incoming" => PublicRequest::EnableIncoming,
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        "upgrade-login" => PublicRequest::UpgradeLogin,
        "disable-incoming" => PublicRequest::DisableIncoming,
        _ => return public_result(Err(Error::InvalidInput)).to_string(),
    };
    // The caller may be an FFI runtime worker; this separate OS thread owns
    // its IPC runtime and never enters a caller's existing Tokio runtime.
    thread::Builder::new()
        .name("poolai-desk-ipc".into())
        .spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => match runtime.block_on(forward(request)) {
                    Ok(response) => response.0.to_string(),
                    Err(error) => public_result(Err(error)).to_string(),
                },
                Err(_) => public_result(Err(Error::Transport)).to_string(),
            }
        })
        .ok()
        .and_then(|thread| thread.join().ok())
        .unwrap_or_else(|| public_result(Err(Error::Transport)).to_string())
}
#[cfg(any(target_os = "android", target_os = "ios"))]
async fn forward(request: PublicRequest) -> Result<PublicResponse, Error> {
    // Mobile has no desktop service IPC. Use the same serialized native authority.
    Ok(local_control(request).await)
}
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn forward(request: PublicRequest) -> Result<PublicResponse, Error> {
    let mut connection = crate::ipc::connect(1500, "")
        .await
        .map_err(|_| Error::Transport)?;
    connection
        .send(&crate::ipc::Data::PoolaiDeskRequest(request))
        .await
        .map_err(|_| Error::Transport)?;
    match connection
        .next_timeout(14_000)
        .await
        .map_err(|_| Error::Transport)?
    {
        Some(crate::ipc::Data::PoolaiDeskResponse(response)) => Ok(response),
        _ => Err(Error::Protocol),
    }
}
pub async fn local_control(request: PublicRequest) -> PublicResponse {
    if matches!(
        request,
        PublicRequest::Logout | PublicRequest::DisableIncoming | PublicRequest::EnableIncoming
    ) {
        ACCESS.block();
        Config::set_option(STORE_KEY.into(), String::new());
        access_epoch().send_modify(|epoch| *epoch = epoch.wrapping_add(1));
    }
    if matches!(
        request,
        PublicRequest::Cancel | PublicRequest::Logout | PublicRequest::DisableIncoming
    ) {
        CANCELLATION
            .get_or_init(ApprovalCancellation::default)
            .cancel();
    }
    PublicResponse(public_result(request_host(Command::Public(request)).await))
}
async fn request_host(command: Command) -> Reply {
    let generation = CANCELLATION
        .get_or_init(ApprovalCancellation::default)
        .generation();
    let worker = WORKER
        .get_or_init(|| {
            let (send, receive) = mpsc::sync_channel(16);
            thread::Builder::new()
                .name("poolai-desk-authority".into())
                .spawn(move || account_worker(receive))
                .ok()
                .map(|_| send)
        })
        .as_ref()
        .ok_or(Error::Transport)?;
    let (reply, answer) = oneshot::channel();
    worker
        .try_send((command, generation, reply))
        .map_err(|_| Error::Transport)?;
    tokio::time::timeout(std::time::Duration::from_secs(13), answer)
        .await
        .map_err(|_| Error::Transport)?
        .map_err(|_| Error::Transport)?
}
fn account_worker(receive: mpsc::Receiver<Job>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let Ok(cloud) = runtime.block_on(async { CloudClient::new(ORIGIN) }) else {
        return;
    };
    let secret = Config::get_key_pair().0;
    let mut account = DesktopAccount::default();
    let mut saved = Some(Config::get_option(STORE_KEY));
    let cancellation = CANCELLATION.get_or_init(ApprovalCancellation::default);
    let mut active_generation = cancellation.generation();
    while let Ok((command, generation, reply)) = receive.recv() {
        let current_generation = cancellation.generation();
        if active_generation != current_generation {
            account.cancel();
            active_generation = current_generation;
        }
        // Calibrate before opening a sealed identity: a wrong wall clock must
        // not discard a valid login. On a network failure retry the same blob.
        let initial_signed_out = saved.as_ref().is_some_and(String::is_empty)
            && matches!(command, Command::Public(PublicRequest::Current) | Command::Offer(_));
        if !initial_signed_out && !matches!(command, Command::Public(PublicRequest::Cancel)) {
            if let Err(error) = runtime.block_on(account.sync_clock(&cloud)) {
                // A local revocation takes effect even when the probe is offline.
                if matches!(
                    command,
                    Command::Public(PublicRequest::Logout | PublicRequest::DisableIncoming)
                ) {
                    saved = None;
                    account = DesktopAccount::default();
                    ACCESS.block();
                }
                let _ = reply.send(Err(error));
                continue;
            }
            if let Some(sealed) = saved.take() {
                if !sealed.is_empty() {
                    match account.restore(&sealed, &secret) {
                        Ok(()) => {}
                        Err(Error::Transport) => {
                            saved = Some(sealed);
                            let _ = reply.send(Err(Error::Transport));
                            continue;
                        }
                        Err(_) => ACCESS.block(),
                    }
                }
                // A Current command already performs the verified refresh below.
                if !matches!(
                    command,
                    Command::Public(PublicRequest::Current | PublicRequest::Logout | PublicRequest::DisableIncoming)
                ) {
                    refresh_restored_account(&runtime, &mut account, &cloud, &secret);
                }
            }
        }
        let approval = matches!(
            command,
            Command::Public(
                PublicRequest::Begin | PublicRequest::EnableIncoming | PublicRequest::UpgradeLogin | PublicRequest::Poll
            )
        );
        let persist = matches!(
            command,
            Command::Public(
                PublicRequest::Poll
                    | PublicRequest::Current
                    | PublicRequest::Logout
                    | PublicRequest::DisableIncoming
            )
        );
        let mut result = if approval {
            runtime.block_on(cancellation.run(generation, handle(command, &mut account, &cloud)))
        } else {
            runtime.block_on(handle(command, &mut account, &cloud))
        };
        if approval && generation != cancellation.generation() {
            account = DesktopAccount::default();
            ACCESS.block();
            result = Err(Error::Expired);
        }
        if persist {
            if matches!(result, Err(Error::Transport)) {
                let _ = reply.send(result);
                continue;
            }
            let sealed = if ACCESS.blocked() && account.incoming_allowed() {
                Ok(None)
            } else {
                account.seal(&secret)
            };
            match sealed {
                Ok(sealed) => Config::set_option(STORE_KEY.into(), sealed.unwrap_or_default()),
                Err(_) => {
                    Config::set_option(STORE_KEY.into(), String::new());
                    hbb_common::throttled_log!(
                        std::time::Duration::from_secs(30),
                        warn,
                        "PoolAIDesk account persistence failed"
                    );
                }
            }
        }
        if reply.send(result).is_err() && approval {
            account = DesktopAccount::default();
            ACCESS.block();
            access_epoch().send_modify(|epoch| *epoch = epoch.wrapping_add(1));
            Config::set_option(STORE_KEY.into(), String::new());
        }
    }
}
fn refresh_restored_account(
    runtime: &tokio::runtime::Runtime,
    account: &mut DesktopAccount,
    cloud: &CloudClient,
    secret: &[u8],
) {
    match runtime.block_on(account.current(cloud)) {
        Ok(Some(status)) => {
            ACCESS.verified_refresh(&status);
            // Startup may rotate the login before the first UI poll.
            if status.renewable && !ACCESS.blocked() {
                if let Ok(Some(sealed)) = account.seal(secret) {
                    Config::set_option(STORE_KEY.into(), sealed);
                }
            }
        },
        Ok(None) => ACCESS.block(),
        // An unavailable network is not a logout. Keep the sealed identity
        // for retry, without granting incoming access on an unverified state.
        Err(Error::Transport) => {}
        Err(_) => ACCESS.block(),
    }
}

async fn handle(command: Command, account: &mut DesktopAccount, cloud: &CloudClient) -> Reply {
    let value = match command {
        Command::Public(PublicRequest::Begin) => {
            json!({"state":"approval","approval":account.begin(cloud,Config::get_id()).await?})
        }
        // Upgrade is a browser re-approval, not revocation: cancelling it must
        // preserve the still-valid, time-limited login.
        Command::Public(PublicRequest::UpgradeLogin | PublicRequest::EnableIncoming) => {
            json!({"state":"approval","approval":account.begin_incoming(cloud).await?})
        }
        Command::Public(PublicRequest::Poll) => match account.poll(cloud).await? {
            Some(status) => {
                ACCESS.approved(&status);
                json!({"state":"signed_in","status":status})
            }
            None => json!({"state":"pending"}),
        },
        Command::Public(PublicRequest::Current) => match account.current(cloud).await? {
            Some(mut status) => {
                ACCESS.verified_refresh(&status);
                status.incoming &= !ACCESS.blocked();
                json!({"state":"signed_in","status":status})
            }
            None => json!({"state":"signed_out"}),
        },
        Command::Public(PublicRequest::Presence) => {
            json!({"state":"presence","presence":account.presence(cloud).await?})
        }
        Command::Public(PublicRequest::Devices) => {
            json!({"state":"directory","directory":account.devices(cloud).await?})
        }
        Command::Public(PublicRequest::Logout) => {
            account.logout(cloud).await?;
            json!({"state":"signed_out"})
        }
        Command::Public(PublicRequest::Cancel) => {
            account.cancel();
            json!({"state":"cancelled"})
        }
        Command::Public(PublicRequest::DisableIncoming) => {
            match account.disable_incoming(cloud).await? {
                Some(status) => json!({"state":"signed_in","status":status}),
                None => json!({"state":"signed_out"}),
            }
        }
        Command::Public(PublicRequest::Claim { hello, binding }) => {
            serde_json::to_value(account.claim_for(cloud, &hello, binding).await?)
                .map_err(|_| Error::Protocol)?
        }
        Command::Offer(binding) => {
            // A background receiver may have no open window to refresh after startup.
            if ACCESS.needs_refresh() {
                match account.current(cloud).await? {
                    Some(status) => ACCESS.verified_refresh(&status),
                    None => ACCESS.block(),
                }
            }
            if ACCESS.blocked() {
                return Err(Error::Denied);
            }
            serde_json::to_value(account.offer(binding)?).map_err(|_| Error::Protocol)?
        }
        Command::Redeem {
            hello,
            claim,
            binding,
        } => {
            if ACCESS.blocked() {
                return Err(Error::Denied);
            }
            return Ok(Answer::Lease(Arc::new(
                account.redeem_for(cloud, &hello, &claim, binding).await?,
            )));
        }
        Command::Check(lease) => {
            if ACCESS.blocked() {
                return Err(Error::Denied);
            }
            account.check_incoming_lease(cloud, &lease).await?;
            return Ok(Answer::Checked);
        }
    };
    Ok(Answer::Public(value))
}
