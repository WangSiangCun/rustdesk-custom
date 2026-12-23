//! Process-local device login for the desktop UI. Browser credentials never pass
//! through this module. Only the signed native client can redeem enrollment.

use super::{
    CloudClient, Device, Enrollment, Error, Exchange, Hello, Identity, PublicStatus, Result,
    ServerClock,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(super) fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "PoolAIDesk · Windows",
        "macos" => "PoolAIDesk · macOS",
        "linux" => "PoolAIDesk · Linux",
        "android" => "PoolAIDesk · Android",
        "ios" => "PoolAIDesk · iOS",
        _ => "PoolAIDesk",
    }
}

// A verified refresh can finish a restore interrupted by a network outage.
// Explicit revocation wins over any delayed refresh, including one in flight.
pub struct IncomingGate(AtomicU8);
impl IncomingGate {
    const RESTORING: u8 = 0;
    const OPEN: u8 = 1;
    const BLOCKED: u8 = 2;

    pub const fn restoring() -> Self {
        Self(AtomicU8::new(Self::RESTORING))
    }
    pub fn needs_refresh(&self) -> bool {
        self.0.load(Ordering::SeqCst) == Self::RESTORING
    }
    pub fn blocked(&self) -> bool {
        self.0.load(Ordering::SeqCst) != Self::OPEN
    }
    pub fn block(&self) {
        self.0.store(Self::BLOCKED, Ordering::SeqCst);
    }
    pub fn approved(&self, status: &PublicStatus) {
        self.0.store(
            if status.incoming {
                Self::OPEN
            } else {
                Self::BLOCKED
            },
            Ordering::SeqCst,
        );
    }
    pub fn verified_refresh(&self, status: &PublicStatus) {
        if !status.incoming {
            self.block();
        } else {
            let _ = self.0.compare_exchange(
                Self::RESTORING,
                Self::OPEN,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
    }
}

const APPROVAL_BUDGET: Duration = Duration::from_secs(170);

struct Pending {
    id: String,
    enrollment: Enrollment,
    expires: Instant,
    previous: Option<Device>,
}

#[derive(Serialize)]
pub struct BrowserApproval {
    pub authorization_url: String,
    pub public_key: String,
}

// Decode only public display data. Never pass the raw server response across FFI.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceDirectory {
    devices: Vec<DirectoryEntry>,
    truncated: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryEntry {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
    remote_id: String,
    current: bool,
    incoming: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevicePresence {
    states: BTreeMap<String, bool>,
}

#[derive(Default)]
pub struct DesktopAccount {
    clock: Option<ServerClock>,
    last_probe: Option<Instant>,
    pending: Option<Pending>,
    identity: Option<Identity>,
    incoming_blocked: bool,
}

/// Wire payload, never an account/status response and never a saved password.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionClaim {
    grant: String,
    proof: String,
}

/// Owned by an accepted connection; deliberately neither Debug nor Serialize.
pub struct ConnectionLease {
    token: Zeroizing<String>,
    local_session: Zeroizing<String>,
}

impl DesktopAccount {
    pub async fn sync_clock(&mut self, cloud: &CloudClient) -> Result<()> {
        if self.clock.as_ref().is_some_and(|c| c.fresh(300)) {
            return Ok(());
        }
        if self
            .last_probe
            .is_some_and(|last| last.elapsed() < Duration::from_secs(15))
            && self.clock.as_ref().is_some_and(|c| c.fresh(3600))
        {
            return Ok(());
        }
        self.last_probe = Some(Instant::now());
        self.clock = Some(match cloud.server_clock().await {
            Ok(sample) => sample,
            // A transient probe outage must not tear down an active lease.
            Err(Error::Transport) if self.clock.as_ref().is_some_and(|c| c.fresh(3600)) => {
                return Ok(());
            }
            // Only the unauthenticated, idempotent clock probe may be retried.
            Err(Error::Transport) => cloud.server_clock().await?,
            Err(error) => return Err(error),
        });
        Ok(())
    }

    fn time(&self) -> Result<i64> {
        self.clock
            .as_ref()
            .filter(|clock| clock.fresh(3600))
            .map(ServerClock::now)
            .ok_or(Error::Transport)
    }

    pub fn restore(&mut self, sealed: &str, host_secret: &[u8]) -> Result<()> {
        self.identity = Some(Identity::open(sealed, host_secret, self.time()?)?);
        Ok(())
    }

    pub fn seal(&self, host_secret: &[u8]) -> Result<Option<String>> {
        if self.incoming_blocked {
            return Ok(None);
        }
        self.identity
            .as_ref()
            .map(|identity| identity.seal(host_secret))
            .transpose()
    }

    pub async fn begin(
        &mut self,
        cloud: &CloudClient,
        remote_id: String,
    ) -> Result<BrowserApproval> {
        self.expire();
        if self.identity.is_some() {
            // Switching accounts must first revoke the old device session.
            return Err(Error::Denied);
        }
        let name = platform_name();
        let incoming = cfg!(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux"
        ));
        let enrollment = Enrollment::new(remote_id, name.to_owned(), incoming)?;
        self.start(cloud, enrollment, None).await
    }

    async fn start(
        &mut self,
        cloud: &CloudClient,
        enrollment: Enrollment,
        previous: Option<Device>,
    ) -> Result<BrowserApproval> {
        self.cancel();
        let expires = Instant::now() + APPROVAL_BUDGET;
        let start = cloud.start(&enrollment).await?;
        let approval = BrowserApproval {
            authorization_url: start.authorization_url,
            public_key: enrollment.request().public_key.clone(),
        };
        self.pending = Some(Pending {
            id: start.request_id,
            enrollment,
            expires,
            previous,
        });
        Ok(approval)
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub async fn poll(&mut self, cloud: &CloudClient) -> Result<Option<PublicStatus>> {
        self.expire();
        let pending = self.pending.as_ref().ok_or(Error::Expired)?;
        match cloud.exchange(&pending.id, &pending.enrollment).await {
            Ok(Exchange::Pending) => Ok(None),
            Ok(Exchange::Approved(device)) => self.accept(device).map(Some),
            Err(error) => {
                if matches!(error, Error::Denied | Error::Unauthorized | Error::Protocol) {
                    self.cancel();
                }
                Err(error)
            }
        }
    }

    fn accept(&mut self, device: Device) -> Result<PublicStatus> {
        // Check the deadline again after I/O; never adopt an expired transaction.
        self.expire();
        let pending = self.pending.take().ok_or(Error::Expired)?;
        let at = self.time()?;
        if let Some(previous) = pending.previous {
            let current = self.identity.as_ref().ok_or(Error::Unauthorized)?.device();
            if current.session != previous.session
                || current.id != previous.id
                || current.revision != previous.revision
                || device.id != previous.id
                || device.account_id != previous.account_id
                || device.account_version != previous.account_version
                || device.session == previous.session
                || !device.incoming
            {
                return Err(Error::Denied);
            }
        } else if self.identity.is_some() {
            return Err(Error::Denied);
        }
        let identity = pending.enrollment.accept(device, at)?;
        let status = identity.public_status(at);
        self.identity = Some(identity);
        self.incoming_blocked = false;
        Ok(status)
    }

    pub async fn current(&mut self, cloud: &CloudClient) -> Result<Option<PublicStatus>> {
        self.expire();
        let Some(identity) = self.identity.as_ref() else {
            return Ok(None);
        };
        let at = self.time()?;
        let renew = !self.incoming_blocked && identity.device().renewal_due(at);
        let action = if renew { "renew" } else { "current" };
        match cloud.signed(at, identity, action, &json!({})).await {
            Ok(response) => {
                let device = serde_json::from_value(response).map_err(|_| Error::Protocol)?;
                let at = self.time()?;
                let identity = self.identity.as_mut().ok_or(Error::Unauthorized)?;
                if renew {
                    identity.apply_renewal(device, at)?;
                } else {
                    identity.apply_current(device, at)?;
                }
                Ok(self.status(at))
            }
            Err(Error::Unauthorized) => {
                self.identity = None;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn presence(&mut self, cloud: &CloudClient) -> Result<DevicePresence> {
        self.expire();
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        let payload = cloud
            .signed(self.time()?, identity, "presence", &json!({}))
            .await?;
        let presence: DevicePresence = serde_json::from_value(payload).map_err(|_| Error::Protocol)?;
        if presence.states.len() > 64 {
            return Err(Error::Protocol);
        }
        Ok(presence)
    }

    pub async fn devices(&mut self, cloud: &CloudClient) -> Result<DeviceDirectory> {
        self.expire();
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        let payload = cloud
            .signed(self.time()?, identity, "devices", &json!({}))
            .await?;
        serde_json::from_value(payload).map_err(|_| Error::Protocol)
    }

    pub async fn logout(&mut self, cloud: &CloudClient) -> Result<()> {
        self.block_incoming();
        self.expire();
        if let Some(identity) = self.identity.as_ref() {
            match cloud
                .signed(self.time()?, identity, "logout", &json!({}))
                .await
            {
                Ok(body) if body.get("ok").and_then(|ok| ok.as_bool()) == Some(true) => {}
                Err(Error::Unauthorized) => {} // Server confirms this session is no longer valid.
                Ok(_) => return Err(Error::Protocol),
                Err(error) => return Err(error), // Keep the identity for a retry; don't report success.
            }
        }
        self.identity = None;
        Ok(())
    }

    /// Enabling incoming access always starts a new browser approval for the
    /// same signed-in device. No peer or settings write can enable this locally.
    pub async fn begin_incoming(&mut self, cloud: &CloudClient) -> Result<BrowserApproval> {
        self.expire();
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        if self.incoming_allowed() && identity.device().approval_id.is_some() {
            return Err(Error::Denied);
        }
        let enrollment = identity.reapprove_incoming(self.time()?)?;
        let previous = identity.device().clone();
        self.start(cloud, enrollment, Some(previous)).await
    }

    pub fn incoming_allowed(&self) -> bool {
        !self.incoming_blocked
            && self.identity.as_ref().is_some_and(|identity| {
                self.time()
                    .is_ok_and(|at| identity.public_status(at).incoming)
            })
    }

    fn block_incoming(&mut self) {
        self.incoming_blocked = true;
        self.cancel();
    }

    fn status(&self, at: i64) -> Option<PublicStatus> {
        let mut status = self.identity.as_ref()?.public_status(at);
        status.incoming &= !self.incoming_blocked;
        Some(status)
    }

    /// Stop local authorization before attempting the remote mutation. A
    /// transport error leaves it blocked and is returned to the caller to retry.
    pub async fn disable_incoming(&mut self, cloud: &CloudClient) -> Result<Option<PublicStatus>> {
        self.block_incoming();
        self.expire();
        let Some(identity) = self.identity.as_ref() else {
            return Ok(None);
        };
        if !identity.device().incoming {
            return Ok(self.status(self.time()?));
        }
        match cloud
            .signed(self.time()?, identity, "disable", &json!({}))
            .await
        {
            Ok(body) if body.get("ok").and_then(|value| value.as_bool()) == Some(true) => {}
            Err(Error::Unauthorized) => {
                self.identity = None;
                return Ok(None);
            }
            Ok(_) => return Err(Error::Protocol),
            Err(error) => return Err(error),
        }
        let status = self.current(cloud).await?;
        if self
            .identity
            .as_ref()
            .is_some_and(|identity| identity.device().incoming)
        {
            return Err(Error::Protocol);
        }
        Ok(status)
    }

    /// Only callers which have verified the encrypted transport provide its
    /// binding. No value carried in a peer message may substitute for it.
    pub fn offer(&self, channel_binding: [u8; 32]) -> Result<Hello> {
        if !self.incoming_allowed() {
            return Err(Error::Denied);
        }
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        identity.hello(channel_binding, self.time()?)
    }

    pub async fn claim_for(
        &self,
        cloud: &CloudClient,
        hello: &Hello,
        channel_binding: [u8; 32],
    ) -> Result<ConnectionClaim> {
        let at = self.time()?;
        hello.require_binding(channel_binding, at)?;
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        if identity.public_status(at).control_until <= at {
            return Err(Error::Expired);
        }
        let issued = cloud
            .signed(at, identity, "issue", &json!({"hello":hello}))
            .await?;
        let grant = issued
            .get("grant")
            .and_then(|v| v.as_str())
            .ok_or(Error::Protocol)?;

        let proof = identity.claim(grant, hello, self.time()?)?;
        Ok(ConnectionClaim {
            grant: grant.into(),
            proof,
        })
    }

    pub async fn redeem_for(
        &self,
        cloud: &CloudClient,
        hello: &Hello,
        claim: &ConnectionClaim,
        channel_binding: [u8; 32],
    ) -> Result<ConnectionLease> {
        if !self.incoming_allowed() {
            return Err(Error::Denied);
        }
        let at = self.time()?;
        hello.require_binding(channel_binding, at)?;
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        hello.verify(identity.device(), at)?;
        let redeemed = cloud
            .signed(
                at,
                identity,
                "redeem",
                &json!({"hello":hello,"grant":claim.grant,"proof":claim.proof}),
            )
            .await?;
        let lease = redeemed
            .get("lease")
            .and_then(|v| v.as_str())
            .ok_or(Error::Protocol)?;
        super::decode::<32>(lease)?;
        Ok(ConnectionLease {
            token: Zeroizing::new(lease.to_owned()),
            local_session: Zeroizing::new(identity.device().enrollment().to_owned()),
        })
    }

    pub async fn check_incoming_lease(
        &self,
        cloud: &CloudClient,
        lease: &ConnectionLease,
    ) -> Result<()> {
        if !self.incoming_allowed() {
            return Err(Error::Denied);
        }
        let identity = self.identity.as_ref().ok_or(Error::Unauthorized)?;
        if identity.device().enrollment() != lease.local_session.as_str() {
            return Err(Error::Denied);
        }
        let checked = cloud
            .signed(
                self.time()?,
                identity,
                "check",
                &json!({"lease":&*lease.token}),
            )
            .await?;
        if checked.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    fn expire(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.expires)
        {
            self.cancel();
        }
        if self
            .identity
            .as_ref()
            .is_some_and(|i| self.time().is_ok_and(|at| !i.public_status(at).logged_in))
        {
            self.identity = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{encode, hex, now};
    use sha2::{Digest, Sha256};

    fn test_clock() -> ServerClock {
        ServerClock {
            seconds: now().unwrap(),
            received: Instant::now(),
            wall: std::time::SystemTime::now(),
        }
    }

    #[test]
    fn both_peers_use_https_time_even_when_the_wall_clock_is_wrong() {
        let (mut account, mut device) = fixture(true);
        let sample =
            ServerClock::sample("Mon, 21 Dec 2026 07:20:15 GMT", Duration::from_millis(214))
                .unwrap();
        let at = sample.seconds;
        device.expires = at + 3600;
        account.clock = Some(sample);
        account.accept(device).unwrap();
        let hello = account.offer([2; 32]).unwrap();
        let sender =
            ServerClock::sample("Mon, 21 Dec 2026 07:20:15 GMT", Duration::from_millis(231))
                .unwrap();
        assert_eq!(
            hello.require_binding([2; 32], at - 6),
            Err(Error::ClockSkew)
        );
        assert!(hello.require_binding([2; 32], sender.now()).is_ok());
        assert_eq!(
            hello.require_binding([2; 32], hello.expires),
            Err(Error::Expired)
        );
        assert_eq!(hello.require_binding([3; 32], at), Err(Error::Denied));
    }

    #[test]
    fn clocks_require_a_fresh_sample_after_suspend_or_a_clock_jump() {
        let mut clock = test_clock();
        assert!(clock.fresh(300));
        clock.wall -= Duration::from_secs(120);
        assert!(!clock.fresh(300));
        clock.received -= Duration::from_secs(120);
        assert!(clock.fresh(300));
        assert!(!clock.fresh(60));
        clock.wall += Duration::from_secs(240);
        assert!(!clock.fresh(300));
        assert!(ServerClock::sample("invalid", Duration::ZERO).is_err());
        assert!(
            ServerClock::sample("Mon, 21 Dec 2026 07:20:15 GMT", Duration::from_secs(4)).is_err()
        );
    }

    fn fixture(incoming: bool) -> (DesktopAccount, Device) {
        let e = Enrollment::from_parts(
            [8; 32],
            "v".repeat(43),
            "123456789".into(),
            "test".into(),
            incoming,
        )
        .unwrap();
        let public_key = e.request().public_key.clone();
        let device = Device {
            id: hex(&Sha256::digest(public_key.as_bytes())),
            public_key,
            account_id: 1,
            account_version: 1,
            name: "test".into(),
            remote_id: "123456789".into(),
            account_name: "fixture@example.test".into(),
            session: encode(&[8; 32]),
            revision: 1,
            expires: now().unwrap() + 2400,
            approval_id: None,
            control_until: None,
            incoming,
        };
        let pending = Pending {
            id: "fixture".into(),
            enrollment: e,
            expires: Instant::now() + APPROVAL_BUDGET,
            previous: None,
        };
        (
            DesktopAccount {
                clock: Some(test_clock()),
                last_probe: None,
                pending: Some(pending),
                identity: None,
                incoming_blocked: false,
            },
            device,
        )
    }

    #[test]
    fn approval_is_one_time_and_ui_excludes_session_and_proof() {
        let (mut account, device) = fixture(false);
        let status = account.accept(device.clone()).unwrap();
        assert!(status.logged_in && !status.incoming);
        assert_eq!(status.account_name, "fixture@example.test");
        let public = serde_json::to_value(status).unwrap();
        for secret in ["session", "proof", "public_key", "verifier"] {
            assert!(public.get(secret).is_none());
        }
        assert!(matches!(account.accept(device), Err(Error::Expired)));
    }

    #[test]
    fn initial_login_can_authorize_same_account_access_once() {
        let (mut account, device) = fixture(true);
        assert!(account.accept(device.clone()).unwrap().incoming);
        assert!(account.offer([2; 32]).is_ok());
        assert!(matches!(account.accept(device), Err(Error::Expired)));
        account.block_incoming();
        assert!(matches!(account.offer([2; 32]), Err(Error::Denied)));

        let (mut account, mut device) = fixture(true);
        device.incoming = false;
        assert!(matches!(account.accept(device), Err(Error::Denied)));
        assert!(account.identity.is_none());
    }

    #[test]
    fn cancelled_expired_or_tampered_approvals_cannot_login() {
        let (mut account, device) = fixture(false);
        account.cancel();
        assert!(matches!(account.accept(device), Err(Error::Expired)));
        let (mut account, device) = fixture(false);
        account.pending.as_mut().unwrap().expires = Instant::now();
        assert!(matches!(account.accept(device), Err(Error::Expired)));
        let (mut account, mut device) = fixture(false);
        device.incoming = true;
        assert!(matches!(account.accept(device), Err(Error::Denied)));
        assert!(account.identity.is_none());
    }

    fn reapproval_fixture() -> (DesktopAccount, Device, Device) {
        let (mut account, signed_in) = fixture(false);
        account.accept(signed_in.clone()).unwrap();
        let old = account.identity.as_ref().unwrap();
        let request = old.reapprove_incoming(now().unwrap()).unwrap();
        assert!(request.request().incoming);
        assert_eq!(request.request().public_key, signed_in.public_key);
        account.pending = Some(Pending {
            id: "incoming-approval".into(),
            enrollment: request,
            expires: Instant::now() + APPROVAL_BUDGET,
            previous: Some(signed_in.clone()),
        });
        let mut approved = signed_in.clone();
        approved.session = encode(&[4; 32]);
        approved.incoming = true;
        (account, signed_in, approved)
    }

    #[test]
    fn verified_restore_retries_but_never_undoes_a_local_block() {
        let (mut account, device) = fixture(true);
        let status = account.accept(device).unwrap();
        let gate = IncomingGate::restoring();
        assert!(gate.blocked() && gate.needs_refresh());
        gate.verified_refresh(&status);
        assert!(!gate.blocked() && !gate.needs_refresh());
        gate.block();
        gate.verified_refresh(&status);
        assert!(gate.blocked());
        let pending = IncomingGate::restoring();
        pending.block();
        assert!(!pending.needs_refresh());
        pending.verified_refresh(&status);
        assert!(pending.blocked());
    }

    #[test]
    fn legacy_device_reports_platform_on_explicit_reapproval() {
        let (mut account, mut device) = fixture(false);
        device.name = "PoolAIDesk".into();
        account.accept(device).unwrap();
        let enrollment = account
            .identity
            .as_ref()
            .unwrap()
            .reapprove_incoming(now().unwrap())
            .unwrap();
        assert_eq!(enrollment.request().name, platform_name());
        assert!(!account.incoming_allowed());
    }

    #[test]
    fn directory_exposes_only_display_fields() {
        assert!(serde_json::from_value::<DevicePresence>(json!({"states":{"123":true,"456":false}})).is_ok());
        assert!(serde_json::from_value::<DevicePresence>(json!({"states":{"123":null}})).is_err());
        assert!(serde_json::from_value::<DevicePresence>(json!({"states":{},"session":"unexpected"})).is_err());
        let mut value = json!({"devices":[{"name":"Desk", "remote_id":"123456789", "current":true, "incoming":false}],"truncated":false});
        assert!(serde_json::from_value::<DeviceDirectory>(value.clone()).is_ok());
        value["devices"][0]["platform"] = json!("Windows");
        let directory = serde_json::from_value::<DeviceDirectory>(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(directory).unwrap(), value);
        value["devices"][0]["session"] = json!("unexpected");
        assert!(serde_json::from_value::<DeviceDirectory>(value).is_err());
    }

    #[test]
    fn explicit_reapproval_enables_only_the_current_device_and_account() {
        let (mut account, _, mut approved) = reapproval_fixture();
        assert!(matches!(account.offer([2; 32]), Err(Error::Denied)));
        approved.account_id += 1;
        assert!(matches!(account.accept(approved), Err(Error::Denied)));
        assert!(!account.incoming_allowed());
        let (mut account, signed_in, mut approved) = reapproval_fixture();
        approved.session = signed_in.session;
        assert!(matches!(account.accept(approved), Err(Error::Denied)));
        let (mut account, _, approved) = reapproval_fixture();
        assert!(account.accept(approved).unwrap().incoming);
        assert!(account.incoming_allowed());
    }

    #[test]
    fn local_disable_stops_new_offers_and_cancels_pending_reapproval() {
        let (mut account, _, approval) = reapproval_fixture();
        account.block_incoming();
        assert!(matches!(account.accept(approval), Err(Error::Expired)));
        assert!(!account.status(now().unwrap()).unwrap().incoming);
        let (mut account, _, approval) = reapproval_fixture();
        account.accept(approval).unwrap();

        assert!(account.offer([2; 32]).is_ok());
        account.block_incoming();
        assert!(matches!(account.offer([2; 32]), Err(Error::Denied)));
        assert!(account.status(now().unwrap()).unwrap().logged_in);
    }

    #[test]
    fn offer_does_not_validate_for_a_different_encrypted_connection() {
        let (mut account, _, approval) = reapproval_fixture();
        account.accept(approval).unwrap();
        let hello = account.offer([2; 32]).unwrap();
        assert!(hello.require_binding([2; 32], now().unwrap()).is_ok());
        assert!(matches!(
            hello.require_binding([3; 32], now().unwrap()),
            Err(Error::Denied)
        ));
        assert!(hello.require_binding([2; 32], hello.expires).is_err());
    }

    #[test]
    fn saved_account_is_host_bound_and_local_disable_is_not_restored() {
        let (mut account, _, approved) = reapproval_fixture();
        account.accept(approved).unwrap();
        let sealed = account.seal(&[7; 64]).unwrap().unwrap();
        let mut restored = DesktopAccount {
            clock: Some(test_clock()),
            ..Default::default()
        };
        restored.restore(&sealed, &[7; 64]).unwrap();
        assert!(restored.offer([3; 32]).is_ok());
        assert!(restored.restore(&sealed, &[8; 64]).is_err());
        account.block_incoming();
        assert!(account.seal(&[7; 64]).unwrap().is_none());
        assert!(DesktopAccount::default().seal(&[7; 64]).unwrap().is_none());
    }
}
