use super::*;
use base::message_proto::{message, Hash, LoginRequest, Message};
use hbb_common::Stream;

#[derive(Default)]
pub struct Incoming {
    hello: Option<Hello>,
    binding: Option<[u8; 32]>,
    lease: Option<Arc<ConnectionLease>>,
    epoch: Option<watch::Receiver<u64>>,
    valid: Option<watch::Receiver<bool>>,
}

impl Incoming {
    pub async fn new(stream: &Stream) -> Self {
        if WORKER.get().is_none() && Config::get_option(STORE_KEY).is_empty() {
            return Self::default();
        }
        let Some(binding) = stream.channel_binding() else {
            return Self::default();
        };
        let epoch = access_epoch().subscribe();
        let Ok(Answer::Public(value)) = request_host(Command::Offer(binding)).await else {
            return Self::default();
        };
        if epoch.has_changed().unwrap_or(true) || ACCESS_BLOCKED.load(Ordering::SeqCst) {
            return Self::default();
        }
        let Ok(hello) = serde_json::from_value(value) else {
            return Self::default();
        };
        Self {
            hello: Some(hello),
            binding: Some(binding),
            epoch: Some(epoch),
            ..Self::default()
        }
    }

    pub fn offer_bytes(&self) -> Vec<u8> {
        self.hello
            .as_ref()
            .and_then(|hello| serde_json::to_vec(hello).ok())
            .unwrap_or_default()
    }

    pub async fn redeem(&mut self, request: &LoginRequest) -> Result<(), Error> {
        if request.union.is_some() || request.poolai_interlink_claim.len() > 8192 {
            return Err(Error::Denied);
        }
        let hello = self.hello.take().ok_or(Error::Denied)?;
        let binding = self.binding.ok_or(Error::Denied)?;
        let epoch = self.epoch.as_ref().ok_or(Error::Denied)?;
        if epoch.has_changed().unwrap_or(true) || ACCESS_BLOCKED.load(Ordering::SeqCst) {
            return Err(Error::Denied);
        }
        let claim =
            serde_json::from_slice(&request.poolai_interlink_claim).map_err(|_| Error::Protocol)?;
        let Answer::Lease(lease) = request_host(Command::Redeem {
            hello,
            claim,
            binding,
        })
        .await?
        else {
            return Err(Error::Protocol);
        };
        if epoch.has_changed().unwrap_or(true) || ACCESS_BLOCKED.load(Ordering::SeqCst) {
            return Err(Error::Denied);
        }
        let (send, receive) = watch::channel(true);
        let monitor_lease = lease.clone();
        let mut monitor_epoch = epoch.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(2));
            loop {
                tokio::select! {
                    _ = send.closed() => return,
                    _ = monitor_epoch.changed() => break,
                    _ = timer.tick() => {
                        if request_host(Command::Check(monitor_lease.clone())).await.is_err() { break; }
                    },
                }
            }
            send.send_replace(false);
        });
        self.lease = Some(lease);
        self.valid = Some(receive);
        Ok(())
    }

    pub async fn revalidate(&self) -> Result<(), Error> {
        let Some(lease) = self.lease.as_ref() else {
            return Ok(());
        };
        if ACCESS_BLOCKED.load(Ordering::SeqCst)
            || self
                .epoch
                .as_ref()
                .map_or(true, |epoch| epoch.has_changed().unwrap_or(true))
            || self.valid.as_ref().map_or(true, |valid| !*valid.borrow())
        {
            return Err(Error::Denied);
        }
        request_host(Command::Check(lease.clone())).await?;
        if ACCESS_BLOCKED.load(Ordering::SeqCst)
            || self
                .epoch
                .as_ref()
                .map_or(true, |epoch| epoch.has_changed().unwrap_or(true))
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub async fn revoked(&mut self) {
        let (Some(epoch), Some(valid)) = (self.epoch.as_mut(), self.valid.as_mut()) else {
            return std::future::pending().await;
        };
        if ACCESS_BLOCKED.load(Ordering::SeqCst)
            || !*valid.borrow()
            || epoch.has_changed().unwrap_or(true)
        {
            return;
        }
        tokio::select! { _ = epoch.changed() => {}, _ = valid.changed() => {} }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub async fn attach_claim(message: &mut Message, hash: &Hash, stream: &Stream) {
    if hash.poolai_interlink_hello.is_empty() || hash.poolai_interlink_hello.len() > 4096 {
        return;
    }
    let Some(message::Union::LoginRequest(request)) = message.union.as_mut() else {
        return;
    };
    if request.union.is_some() {
        return;
    }
    let Some(binding) = stream.channel_binding() else {
        return;
    };
    let Ok(hello) = serde_json::from_slice(&hash.poolai_interlink_hello) else {
        return;
    };
    let Ok(response) = forward(PublicRequest::Claim { hello, binding }).await else {
        return;
    };
    let Ok(claim) = serde_json::from_value::<ConnectionClaim>(response.0) else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec(&claim) {
        request.poolai_interlink_claim = bytes.into();
        request.password.clear();
    }
}
