//! Isolated native device protocol, intentionally independent of GUI, relay,
//! billing, ordinary remote passwords, and the upstream desktop's internals.
//! The host application owns transport and UI integration; this crate keeps the
//! account/device protocol independently testable.
pub mod approval_cancellation;
pub mod desktop_account;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime},
};
use zeroize::Zeroizing;
const DEVICE_PREFIX: &str = "/api/v1/desk/device/";
const STORE_DOMAIN: &[u8] = b"poolaidesk/local-identity/v1";
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidInput,
    Expired,
    ClockSkew,
    Denied,
    Unauthorized,
    Transport,
    Storage,
    Protocol,
}
pub type Result<T> = std::result::Result<T, Error>;
fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}
fn decode<const N: usize>(s: &str) -> Result<[u8; N]> {
    let bytes = URL_SAFE_NO_PAD.decode(s).map_err(|_| Error::InvalidInput)?;
    let value: [u8; N] = bytes.try_into().map_err(|_| Error::InvalidInput)?;
    if encode(&value) != s {
        return Err(Error::InvalidInput);
    }
    Ok(value)
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut value = [0; N];
    getrandom::getrandom(&mut value).map_err(|_| Error::Storage)?;
    Ok(value)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
// Never take time from a peer. Advance a short-lived HTTPS sample using
// monotonic time; the wall clock is only used to detect jumps or suspend.
struct ServerClock {
    seconds: i64,
    received: Instant,
    wall: SystemTime,
}
impl ServerClock {
    fn sample(date: &str, elapsed: Duration) -> Result<Self> {
        if elapsed > Duration::from_secs(3) || date.len() != 29 || !date.ends_with(" GMT") {
            return Err(Error::Transport);
        }
        let seconds = chrono::DateTime::parse_from_rfc2822(date)
            .map_err(|_| Error::Transport)?
            .timestamp();
        if seconds <= 0 {
            return Err(Error::Transport);
        }
        Ok(Self {
            seconds,
            received: Instant::now(),
            wall: SystemTime::now(),
        })
    }

    fn fresh(&self, seconds: u64) -> bool {
        let age = self.received.elapsed();
        age < Duration::from_secs(seconds)
            && self
                .wall
                .elapsed()
                .is_ok_and(|wall| wall.max(age) - wall.min(age) < Duration::from_secs(2))
    }

    fn now(&self) -> i64 {
        self.seconds + self.received.elapsed().as_secs() as i64
    }
}

#[cfg(test)]
fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Protocol)?
        .as_secs() as i64)
}
fn valid_peer(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.@".contains(&c))
}

// No Debug: device session metadata must not accidentally become a UI/log object.
#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    pub id: String,
    pub public_key: String,
    pub account_id: i64,
    pub account_version: i64,
    pub name: String,
    pub remote_id: String,
    pub account_name: String,
    pub session: String,
    pub revision: u64,
    pub expires: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_until: Option<i64>,
    pub incoming: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct StartRequest {
    pub public_key: String,
    pub challenge: String,
    pub remote_id: String,
    pub name: String,
    pub incoming: bool,
    pub proof: String,
}
pub struct Enrollment {
    seed: Zeroizing<[u8; 32]>,
    verifier: Zeroizing<String>,
    request: StartRequest,
}
impl Enrollment {
    pub fn new(remote_id: String, name: String, incoming: bool) -> Result<Self> {
        Self::from_parts(
            random()?,
            encode(&random::<32>()?),
            remote_id,
            name,
            incoming,
        )
    }
    pub fn from_parts(
        seed: [u8; 32],
        verifier: String,
        remote_id: String,
        name: String,
        incoming: bool,
    ) -> Result<Self> {
        if !valid_peer(&remote_id)
            || name.is_empty()
            || name.len() > 128
            || name.contains('\r')
            || name.contains('\n')
            || !(43..=128).contains(&verifier.len())
            || !verifier
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
        {
            return Err(Error::InvalidInput);
        }
        let seed = Zeroizing::new(seed);
        let key = SigningKey::from_bytes(&seed);
        let public_key = encode(key.verifying_key().as_bytes());
        let challenge = encode(&Sha256::digest(verifier.as_bytes()));
        let message = format!(
            "poolaidesk/enroll/v1\n{public_key}\n{challenge}\n{remote_id}\n{name}\n{incoming}"
        );
        let proof = encode(&key.sign(message.as_bytes()).to_bytes());
        Ok(Self {
            seed,
            verifier: Zeroizing::new(verifier),
            request: StartRequest {
                public_key,
                challenge,
                remote_id,
                name,
                incoming,
                proof,
            },
        })
    }
    pub fn request(&self) -> &StartRequest {
        &self.request
    }
    pub fn accept(self, device: Device, at: i64) -> Result<Identity> {
        if self.request.remote_id != device.remote_id || self.request.incoming != device.incoming {
            return Err(Error::Denied);
        }
        Identity::from_approved(*self.seed, device, at)
    }
}
pub struct Identity {
    seed: Zeroizing<[u8; 32]>,
    device: Device,
}
impl Device {
    pub(crate) fn enrollment(&self) -> &str {
        self.approval_id.as_deref().unwrap_or(&self.session)
    }

    pub(crate) fn renewal_due(&self, at: i64) -> bool {
        self.approval_id.is_some()
            && self.incoming
            && self.control_until.is_none()
            && self.expires > at
            && self.expires <= at.saturating_add(7 * 86400)
    }
}

impl Identity {
    pub fn from_approved(seed: [u8; 32], device: Device, at: i64) -> Result<Self> {
        let key = SigningKey::from_bytes(&seed);
        let public = encode(key.verifying_key().as_bytes());
        if device.public_key != public
            || device.id != hex(&Sha256::digest(public.as_bytes()))
            || device.account_id <= 0
            || device.account_version < 0
            || device.revision == 0
            || !valid_peer(&device.remote_id)
        {
            return Err(Error::Denied);
        }
        decode::<32>(&device.session)?;
        if let Some(approval) = &device.approval_id {
            decode::<32>(approval)?;
            if approval == &device.session || device.control_until.is_some() {
                return Err(Error::Denied);
            }
        }
        if device.expires <= at || device.expires > at.saturating_add(30 * 86400 + 30) {
            return Err(Error::Expired);
        }
        Ok(Self {
            seed: Zeroizing::new(seed),
            device,
        })
    }
    pub fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn reapprove_incoming(&self, at: i64) -> Result<Enrollment> {
        if self.device.expires <= at {
            return Err(Error::Expired);
        }
        Enrollment::from_parts(
            *self.seed,
            encode(&random::<32>()?),
            self.device.remote_id.clone(),
            if self.device.name.trim() == "PoolAIDesk" {
                desktop_account::platform_name().into()
            } else {
                self.device.name.clone()
            },
            true,
        )
    }

    pub(crate) fn apply_current(&mut self, device: Device, at: i64) -> Result<()> {
        let old = &self.device;
        if device.id != old.id
            || device.public_key != old.public_key
            || device.account_id != old.account_id
            || device.account_version != old.account_version
            || device.approval_id != old.approval_id
            || device.session != old.session
            || device.remote_id != old.remote_id
            || device.expires != old.expires
            || old
                .control_until
                .is_some_and(|until| device.control_until.unwrap_or(device.expires) > until)
            || device.revision < old.revision
            || (!old.incoming && device.incoming)
            || (old.incoming != device.incoming && device.revision <= old.revision)
        {
            return Err(Error::Denied);
        }
        self.device = Self::from_approved(*self.seed, device, at)?.device;
        Ok(())
    }

    // The regular current response cannot extend a login or change credentials.
    // Rotation is only accepted on the dedicated signed renewal path.
    pub(crate) fn apply_renewal(&mut self, device: Device, at: i64) -> Result<()> {
        let old = &self.device;
        if !old.renewal_due(at)
            || device.approval_id != old.approval_id
            || device.account_id != old.account_id
            || device.account_version != old.account_version
            || device.remote_id != old.remote_id
            || device.revision != old.revision
            || !device.incoming
            || device.control_until.is_some()
            || device.expires < old.expires
            || (device.expires > old.expires) != (device.session != old.session)
        {
            return Err(Error::Denied);
        }
        *self = Self::from_approved(*self.seed, device, at)?;
        Ok(())
    }

    pub(crate) fn public_status(&self, at: i64) -> PublicStatus {
        let logged_in = at < self.device.expires;
        let control_until = self
            .device
            .control_until
            .unwrap_or(self.device.expires)
            .min(self.device.expires);
        PublicStatus {
            server_time: at,
            account_name: self.device.account_name.clone(),
            incoming: logged_in && self.device.incoming && at < control_until,
            control_until,
            logged_in,
            renewable: self.device.approval_id.is_some() && self.device.incoming,
            expires: self.device.expires,
        }
    }

    pub fn sign_request(&self, path: &str, body: &[u8], at: i64) -> Result<SignedRequest> {
        self.sign_request_with_nonce(path, body, at, &encode(&random::<32>()?))
    }
    pub fn sign_request_with_nonce(
        &self,
        path: &str,
        body: &[u8],
        at: i64,
        nonce: &str,
    ) -> Result<SignedRequest> {
        if self.device.expires <= at {
            return Err(Error::Expired);
        }
        if !matches!(
            path.strip_prefix(DEVICE_PREFIX),
            Some(
                "renew"
                    | "current"
                    | "devices"
                    | "presence"
                    | "logout"
                    | "disable"
                    | "issue"
                    | "redeem"
                    | "check"
            )
        ) || body.len() > 16384
            || serde_json::from_slice::<serde_json::Value>(body).is_err()
        {
            return Err(Error::InvalidInput);
        }
        let credential = match path.strip_prefix(DEVICE_PREFIX) {
            Some("renew") if !self.device.renewal_due(at) => return Err(Error::Denied),
            Some("renew" | "disable" | "logout") => self.device.enrollment(),
            _ => &self.device.session,
        };
        decode::<32>(nonce)?;
        let stamp = at.to_string();
        let message = format!(
            "poolaidesk/http/v2\nPOST\n{path}\n{}\n{stamp}\n{nonce}\n{}",
            credential,
            hex(&Sha256::digest(body))
        );
        let key = SigningKey::from_bytes(&self.seed);
        let headers = BTreeMap::from([
            ("X-PoolAI-Device".to_owned(), self.device.id.clone()),
            ("X-PoolAI-Session".to_owned(), credential.to_owned()),
            ("X-PoolAI-Time".to_owned(), stamp),
            ("X-PoolAI-Nonce".to_owned(), nonce.to_owned()),
            (
                "X-PoolAI-Proof".to_owned(),
                encode(&key.sign(message.as_bytes()).to_bytes()),
            ),
        ]);
        Ok(SignedRequest {
            path: path.to_owned(),
            body: body.to_vec(),
            headers,
        })
    }
    pub fn hello(&self, binding: [u8; 32], at: i64) -> Result<Hello> {
        if !self.device.incoming {
            return Err(Error::Denied);
        }
        let deadline = self.public_status(at).control_until;
        if deadline <= at + 1 {
            return Err(Error::Expired);
        }
        let mut value = Hello {
            device_id: self.device.id.clone(),
            nonce: encode(&random::<32>()?),
            binding: encode(&binding),
            expires: std::cmp::min(at + 25, deadline),
            proof: String::new(),
        };
        value.proof = encode(
            &SigningKey::from_bytes(&self.seed)
                .sign(value.message().as_bytes())
                .to_bytes(),
        );
        Ok(value)
    }
    pub fn claim(&self, grant: &str, hello: &Hello, at: i64) -> Result<String> {
        decode::<32>(grant)?;
        hello.validate_shape(at)?;
        if self.device.expires <= at {
            return Err(Error::Expired);
        }
        let message = format!("poolaidesk/claim/v1\n{grant}\n{}", hello.message());
        Ok(encode(
            &SigningKey::from_bytes(&self.seed)
                .sign(message.as_bytes())
                .to_bytes(),
        ))
    }
    pub fn seal(&self, machine_private_key: &[u8]) -> Result<String> {
        let key = storage_key(machine_private_key)?;
        let cipher = XChaCha20Poly1305::new_from_slice(&*key).map_err(|_| Error::Storage)?;
        let nonce = random::<24>()?;
        let mut clear = Zeroizing::new(Vec::new());
        clear.extend_from_slice(&*self.seed);
        serde_json::to_writer(&mut *clear, &self.device).map_err(|_| Error::Storage)?;
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &clear,
                    aad: STORE_DOMAIN,
                },
            )
            .map_err(|_| Error::Storage)?;
        Ok(format!("pad1.{}.{}", encode(&nonce), encode(&ciphertext)))
    }
    pub fn open(sealed: &str, machine_private_key: &[u8], at: i64) -> Result<Self> {
        if sealed.len() > 32768 {
            return Err(Error::Storage);
        }
        let parts: Vec<_> = sealed.split('.').collect();
        if parts.len() != 3 || parts[0] != "pad1" {
            return Err(Error::Storage);
        }
        let nonce = decode::<24>(parts[1]).map_err(|_| Error::Storage)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(parts[2])
            .map_err(|_| Error::Storage)?;
        let key = storage_key(machine_private_key)?;
        let cipher = XChaCha20Poly1305::new_from_slice(&*key).map_err(|_| Error::Storage)?;
        let clear = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: &bytes,
                        aad: STORE_DOMAIN,
                    },
                )
                .map_err(|_| Error::Storage)?,
        );
        if clear.len() < 33 {
            return Err(Error::Storage);
        }
        let seed = clear[..32].try_into().map_err(|_| Error::Storage)?;
        let device = serde_json::from_slice(&clear[32..]).map_err(|_| Error::Storage)?;
        Self::from_approved(seed, device, at)
    }
}
fn storage_key(material: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    if material.len() < 32 {
        return Err(Error::Storage);
    }
    let mut digest = Sha256::new();
    digest.update(STORE_DOMAIN);
    digest.update(material);
    Ok(Zeroizing::new(digest.finalize().into()))
}

#[derive(Serialize)]
pub struct PublicStatus {
    pub server_time: i64,
    pub account_name: String,
    pub incoming: bool,
    pub logged_in: bool,
    pub renewable: bool,
    pub control_until: i64,
    pub expires: i64,
}

pub struct SignedRequest {
    pub path: String,
    pub body: Vec<u8>,
    pub headers: BTreeMap<String, String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Hello {
    pub device_id: String,
    pub nonce: String,
    pub binding: String,
    pub expires: i64,
    pub proof: String,
}
impl Hello {
    pub(crate) fn require_binding(&self, binding: [u8; 32], at: i64) -> Result<()> {
        self.validate_shape(at)?;
        if self.binding != encode(&binding) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub fn message(&self) -> String {
        format!(
            "poolaidesk/ready/v1\n{}\n{}\n{}\n{}",
            self.device_id, self.nonce, self.binding, self.expires
        )
    }
    fn validate_shape(&self, at: i64) -> Result<()> {
        if self.device_id.len() != 64
            || !self
                .device_id
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(Error::InvalidInput);
        }
        decode::<32>(&self.nonce)?;
        decode::<32>(&self.binding)?;
        decode::<64>(&self.proof)?;
        if self.expires > at.saturating_add(30) {
            return Err(Error::ClockSkew);
        }
        if self.expires <= at {
            return Err(Error::Expired);
        }
        Ok(())
    }
    pub fn verify(&self, target: &Device, at: i64) -> Result<()> {
        self.validate_shape(at)?;
        if self.device_id != target.id
            || !target.incoming
            || target.expires <= at
            || target.control_until.is_some_and(|deadline| deadline <= at)
        {
            return Err(Error::Denied);
        }
        let public = decode::<32>(&target.public_key)?;
        if target.id != hex(&Sha256::digest(target.public_key.as_bytes())) {
            return Err(Error::Denied);
        }
        let key = VerifyingKey::from_bytes(&public).map_err(|_| Error::Denied)?;
        let signature = Signature::from_bytes(&decode::<64>(&self.proof)?);
        key.verify_strict(self.message().as_bytes(), &signature)
            .map_err(|_| Error::Denied)
    }
}

// Only trusted deployment origins are accepted, never a peer-supplied URL.
// No certificate bypass, HTTP downgrade, or redirect is permitted.
pub struct CloudClient {
    base: reqwest::Url,
    client: reqwest::Client,
}
#[derive(Deserialize)]
pub struct StartResponse {
    #[serde(alias = "id")]
    pub request_id: String,
    #[serde(alias = "url", alias = "approval_url", alias = "authorize_url")]
    pub authorization_url: String,
}
pub enum Exchange {
    Pending,
    Approved(Device),
}
impl CloudClient {
    pub fn new(origin: &str) -> Result<Self> {
        let base = reqwest::Url::parse(origin).map_err(|_| Error::InvalidInput)?;
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path() != "/"
        {
            return Err(Error::InvalidInput);
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| Error::Transport)?;
        Ok(Self { base, client })
    }
    async fn server_clock(&self) -> Result<ServerClock> {
        let mut url = self.base.join("/health").map_err(|_| Error::InvalidInput)?;
        url.query_pairs_mut()
            .append_pair("clock", &encode(&random::<16>()?));
        let started = Instant::now();
        let response = self
            .client
            .get(url)
            .header("Cache-Control", "no-cache, no-store")
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let headers = response.headers();
        if response.status() != reqwest::StatusCode::OK
            || headers.get_all("age").iter().any(|v| v != "0")
            || headers.get_all("date").iter().count() != 1
        {
            return Err(Error::Transport);
        }
        let date = headers
            .get("date")
            .and_then(|h| h.to_str().ok())
            .ok_or(Error::Transport)?;
        let sample = ServerClock::sample(date, started.elapsed())?;
        let value: serde_json::Value =
            Self::decode(response).await.map_err(|_| Error::Transport)?;
        if value.get("status").and_then(|v| v.as_str()) != Some("ok") {
            return Err(Error::Transport);
        }
        Ok(sample)
    }

    async fn decode<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> Result<T> {
        let status = response.status().as_u16();
        if status == 401 {
            return Err(Error::Unauthorized);
        }
        if status == 403 {
            return Err(Error::Denied);
        }
        if !(200..300).contains(&status) {
            return Err(Error::Transport);
        }
        if response.content_length().is_some_and(|n| n > 65536) {
            return Err(Error::Protocol);
        }
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(Error::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)?;
        let payload = if let Some(data) = value.get("data") {
            if value.get("code").and_then(|v| v.as_i64()).unwrap_or(-1) != 0 {
                return Err(Error::Denied);
            }
            data.clone()
        } else {
            value
        };
        serde_json::from_value(payload).map_err(|_| Error::Protocol)
    }
    pub async fn start(&self, enrollment: &Enrollment) -> Result<StartResponse> {
        let response = self
            .client
            .post(
                self.base
                    .join("/api/v1/desk/start")
                    .map_err(|_| Error::InvalidInput)?,
            )
            .json(enrollment.request())
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let result: StartResponse = Self::decode(response).await?;
        decode::<32>(&result.request_id)?;
        let url = reqwest::Url::parse(&result.authorization_url).map_err(|_| Error::Protocol)?;
        let pairs: Vec<_> = url.query_pairs().collect();
        if url.origin() != self.base.origin()
            || url.path() != "/desk/authorize"
            || url.fragment().is_some()
            || pairs.len() != 1
            || pairs[0].0 != "request"
            || pairs[0].1 != result.request_id
        {
            return Err(Error::Protocol);
        }
        Ok(result)
    }
    pub async fn exchange(&self, id: &str, enrollment: &Enrollment) -> Result<Exchange> {
        decode::<32>(id)?;
        let response = self
            .client
            .post(
                self.base
                    .join("/api/v1/desk/exchange")
                    .map_err(|_| Error::InvalidInput)?,
            )
            .header("X-PoolAI-Login", "persistent-v1")
            .header("X-PoolAI-Renewal", "signed-v1")
            .json(&serde_json::json!({"request_id":id,"verifier":&*enrollment.verifier}))
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        if response.status().as_u16() == 202 {
            return Ok(Exchange::Pending);
        }
        let payload: serde_json::Value = Self::decode(response).await?;
        let device = serde_json::from_value(payload.get("device").cloned().unwrap_or(payload))
            .map_err(|_| Error::Protocol)?;
        Ok(Exchange::Approved(device))
    }
    async fn signed(
        &self,
        at: i64,
        identity: &Identity,
        action: &str,
        input: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let body = serde_json::to_vec(input).map_err(|_| Error::InvalidInput)?;
        let signed = identity.sign_request(&format!("{DEVICE_PREFIX}{action}"), &body, at)?;
        let mut request = self
            .client
            .post(
                self.base
                    .join(&signed.path)
                    .map_err(|_| Error::InvalidInput)?,
            )
            .header("Content-Type", "application/json")
            .body(signed.body);
        for (key, value) in signed.headers {
            request = request.header(key, value);
        }
        Self::decode(request.send().await.map_err(|_| Error::Transport)?).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity(incoming: bool) -> Identity {
        let seed = [7; 32];
        let public = encode(SigningKey::from_bytes(&seed).verifying_key().as_bytes());
        Identity::from_approved(
            seed,
            Device {
                id: hex(&Sha256::digest(public.as_bytes())),
                public_key: public,
                account_id: 1,
                account_version: 1,
                name: "test".into(),
                remote_id: "123456789".into(),
                account_name: "fixture".into(),
                session: encode(&[9; 32]),
                revision: 1,
                expires: 4600,
                approval_id: None,
                control_until: None,
                incoming,
            },
            1000,
        )
        .unwrap()
    }
    #[test]
    fn rotation_requires_live_browser_approval_and_device_binding() {
        let mut id = identity(true);
        let mut login = id.device().clone();
        login.approval_id = Some(encode(&[3; 32]));
        assert!(id.apply_current(login.clone(), 1001).is_err());
        assert!(id.apply_renewal(login.clone(), 1001).is_err());
        id = Identity::from_approved([7; 32], login.clone(), 1000).unwrap();
        let path = "/api/v1/desk/device/renew";
        let signed = id.sign_request(path, b"{}", 1100).unwrap();
        assert_eq!(signed.headers["X-PoolAI-Session"], login.enrollment());
        assert_ne!(signed.headers["X-PoolAI-Session"], login.session);
        let mut next = login.clone();
        next.expires = 1100 + 30 * 86400;
        assert!(id.apply_renewal(next.clone(), 1100).is_err());
        next.session = encode(&[4; 32]);
        assert!(id.apply_current(next.clone(), 1100).is_err());
        assert!(id.apply_renewal(next.clone(), 4600).is_err());
        for mutate in [
            |d: &mut Device| d.approval_id = None,
            |d: &mut Device| d.account_id += 1,
            |d: &mut Device| d.account_version += 1,
            |d: &mut Device| d.revision += 1,
            |d: &mut Device| d.incoming = false,
            |d: &mut Device| d.control_until = Some(1400),
            |d: &mut Device| d.expires += 3600,
        ] {
            let mut bad = next.clone();
            mutate(&mut bad);
            assert!(id.apply_renewal(bad, 1100).is_err());
        }
        id.apply_renewal(next.clone(), 1100).unwrap();
        let sealed = id.seal(&[5; 64]).unwrap();
        let restored = Identity::open(&sealed, &[5; 64], 5000).unwrap();
        assert_eq!(restored.device().session, next.session);
        assert!(restored.sign_request(path, b"{}", 5000).is_err());
        assert!(restored.public_status(5000).incoming);
        assert!(restored.public_status(5000).renewable);
        assert!(restored.sign_request(path, b"{}", next.expires).is_err());
    }

    #[test]
    fn persistent_login_is_not_a_control_lease() {
        let mut id = identity(true);
        assert_eq!(id.public_status(1000).control_until, 4600);
        let mut refreshed = id.device().clone();
        refreshed.control_until = Some(1200);
        id.apply_current(refreshed.clone(), 1100).unwrap();
        assert_eq!(id.hello([1; 32], 1190).unwrap().expires, 1200);
        assert!(id.public_status(1200).logged_in);
        assert!(!id.public_status(1200).incoming);
        assert!(id.hello([1; 32], 1200).is_err());
        refreshed.control_until = None;
        assert!(id.apply_current(refreshed, 1200).is_err());
    }

    #[test]
    fn server_login_has_a_fixed_maximum_and_an_exclusive_deadline() {
        let mut device = identity(false).device().clone();
        device.expires = 1000 + 30 * 86400;
        let id = Identity::from_approved([7; 32], device.clone(), 1000).unwrap();
        assert!(id.public_status(device.expires - 1).logged_in);
        assert!(!id.public_status(device.expires).logged_in);
        device.expires += 31;
        assert!(matches!(
            Identity::from_approved([7; 32], device, 1000),
            Err(Error::Expired)
        ));
    }
    #[test]
    fn signed_request_binds_exact_body_session_path_and_nonce() {
        let id = identity(false);
        let nonce = encode(&[5; 32]);
        let signed = id
            .sign_request_with_nonce("/api/v1/desk/device/current", b"{}", 1000, &nonce)
            .unwrap();
        let message = format!(
            "poolaidesk/http/v2\nPOST\n/api/v1/desk/device/current\n{}\n1000\n{}\n{}",
            id.device.session,
            nonce,
            hex(&Sha256::digest(b"{}"))
        );
        let key = SigningKey::from_bytes(&id.seed).verifying_key();
        let sig = Signature::from_bytes(&decode::<64>(&signed.headers["X-PoolAI-Proof"]).unwrap());
        assert!(key.verify_strict(message.as_bytes(), &sig).is_ok());
        let presence = id
            .sign_request_with_nonce("/api/v1/desk/device/presence", b"{}", 1000, &nonce)
            .unwrap();
        let presence_sig = Signature::from_bytes(&decode::<64>(&presence.headers["X-PoolAI-Proof"]).unwrap());
        assert!(key.verify_strict(message.replace("/current", "/presence").as_bytes(), &presence_sig).is_ok());
        assert!(key.verify_strict(message.as_bytes(), &presence_sig).is_err());
        assert!(key
            .verify_strict(message.replace("1000", "1001").as_bytes(), &sig)
            .is_err());
        assert!(id
            .sign_request("/api/v1/desk/device/logout?ignored=1", b"{}", 1000)
            .is_err());
        assert!(id
            .sign_request("/api/v1/desk/device/enable", b"{}", 1000)
            .is_err());
    }
    #[test]
    fn expired_identity_cannot_sign() {
        assert!(matches!(
            identity(false).sign_request("/api/v1/desk/device/current", b"{}", 4600),
            Err(Error::Expired)
        ));
    }
    #[test]
    fn incoming_is_explicit_and_directional() {
        assert!(matches!(
            identity(false).hello([1; 32], 1000),
            Err(Error::Denied)
        ));
        let id = identity(true);
        let hello = id.hello([1; 32], 1000).unwrap();
        assert!(hello.verify(id.device(), 1000).is_ok());
        let mut wrong = id.device().clone();
        wrong.incoming = false;
        assert!(hello.verify(&wrong, 1000).is_err());
    }
    #[test]
    fn hello_binds_connection_and_short_expiry() {
        let id = identity(true);
        let mut hello = id.hello([1; 32], 1000).unwrap();
        assert!(hello.verify(id.device(), 1025).is_err());
        hello.binding = encode(&[2; 32]);
        assert!(hello.verify(id.device(), 1000).is_err());
    }
    #[test]
    fn claim_binds_grant_and_receiver_context() {
        let source = identity(false);
        let receiver = identity(true);
        let hello = receiver.hello([1; 32], 1000).unwrap();
        let token = encode(&[3; 32]);
        let proof = source.claim(&token, &hello, 1000).unwrap();
        let msg = format!("poolaidesk/claim/v1\n{token}\n{}", hello.message());
        let sig = Signature::from_bytes(&decode::<64>(&proof).unwrap());
        assert!(SigningKey::from_bytes(&source.seed)
            .verifying_key()
            .verify_strict(msg.as_bytes(), &sig)
            .is_ok());
        assert!(source.claim("not-a-grant", &hello, 1000).is_err());
    }
    #[test]
    fn sealed_identity_rejects_wrong_host_and_tampering() {
        let id = identity(true);
        let stored = id.seal(&[4; 64]).unwrap();
        let restored = Identity::open(&stored, &[4; 64], 1000).unwrap();
        assert!(restored.device.id == id.device.id);
        assert!(Identity::open(&stored, &[5; 64], 1000).is_err());
        let mut corrupt = stored.into_bytes();
        let last = corrupt.len() - 3;
        corrupt[last] = if corrupt[last] == b'A' { b'B' } else { b'A' };
        assert!(Identity::open(std::str::from_utf8(&corrupt).unwrap(), &[4; 64], 1000).is_err());
        assert!(id.seal(&[1; 16]).is_err());
    }
    #[test]
    fn enrollment_cannot_silently_enable_incoming() {
        let enroll = Enrollment::from_parts(
            [7; 32],
            "v".repeat(43),
            "123456789".into(),
            "test".into(),
            false,
        )
        .unwrap();
        assert!(matches!(
            enroll.accept(identity(true).device, 1000),
            Err(Error::Denied)
        ));
        assert!(Enrollment::from_parts(
            [7; 32],
            "x".repeat(42),
            "123".into(),
            "test".into(),
            false
        )
        .is_err());
        assert!(Enrollment::new("123".into(), "a\nb".into(), false).is_err());
    }
    #[test]
    fn enrollment_signature_binds_opt_in_and_pkce() {
        let e = Enrollment::from_parts(
            [7; 32],
            "v".repeat(43),
            "123456789".into(),
            "test".into(),
            false,
        )
        .unwrap();
        let r = e.request();
        let msg = format!(
            "poolaidesk/enroll/v1\n{}\n{}\n{}\n{}\nfalse",
            r.public_key, r.challenge, r.remote_id, r.name
        );
        let key = VerifyingKey::from_bytes(&decode::<32>(&r.public_key).unwrap()).unwrap();
        let sig = Signature::from_bytes(&decode::<64>(&r.proof).unwrap());
        assert!(key.verify_strict(msg.as_bytes(), &sig).is_ok());
        assert!(key
            .verify_strict(msg.replace("false", "true").as_bytes(), &sig)
            .is_err());
    }
    #[test]
    fn cloud_origin_rejects_credentials_paths_queries_and_http() {
        for origin in [
            "http://poolai.chat",
            "https://user:password@poolai.chat",
            "https://poolai.chat/path",
            "https://poolai.chat/?x=1",
            "https://poolai.chat/#x",
        ] {
            assert!(CloudClient::new(origin).is_err());
        }
    }
    #[test]
    fn approved_identity_rejects_key_and_account_substitution() {
        let mut d = identity(false).device;
        d.account_id = 0;
        assert!(Identity::from_approved([7; 32], d, 1000).is_err());
        assert!(Identity::from_approved([8; 32], identity(false).device, 1000).is_err());
    }

    #[test]
    fn current_cannot_change_identity_extend_session_or_enable_incoming() {
        let mut local = identity(false);
        let expected = local.device.clone();
        let mut candidates = Vec::new();
        let mut altered = expected.clone();
        altered.account_id += 1;
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.account_version += 1;
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.session = encode(&[5; 32]);
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.expires += 1;
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.remote_id = "987654321".into();
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.revision = 0;
        candidates.push(altered);
        let mut altered = expected.clone();
        altered.revision += 1;
        altered.incoming = true;
        candidates.push(altered);
        for altered in candidates {
            assert!(matches!(
                local.apply_current(altered, 1000),
                Err(Error::Denied)
            ));
            assert_eq!(local.device.revision, expected.revision);
            assert!(!local.public_status(1000).incoming);
        }
        let mut local = identity(true);
        let mut disabled = local.device.clone();
        disabled.revision += 1;
        disabled.incoming = false;
        assert!(local.apply_current(disabled, 1000).is_ok());
        assert!(!local.public_status(1000).incoming);
        assert!(!local.public_status(4600).logged_in);
    }
}
