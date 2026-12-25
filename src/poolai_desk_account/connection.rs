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

fn lease_check_timer() -> tokio::time::Interval {
    let period = std::time::Duration::from_secs(2);
    tokio::time::interval_at(tokio::time::Instant::now() + period, period)
}

fn local_lease_is_current(
    epoch: Option<&watch::Receiver<u64>>,
    valid: Option<&watch::Receiver<bool>>,
) -> bool {
    epoch.is_some_and(|epoch| !epoch.has_changed().unwrap_or(true))
        && valid.is_some_and(|valid| valid.has_changed().is_ok() && *valid.borrow())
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
        if epoch.has_changed().unwrap_or(true) || ACCESS.blocked() {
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
        if epoch.has_changed().unwrap_or(true) || ACCESS.blocked() {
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
        if epoch.has_changed().unwrap_or(true) || ACCESS.blocked() {
            return Err(Error::Denied);
        }
        let (send, receive) = watch::channel(true);
        let monitor_lease = lease.clone();
        let mut monitor_epoch = epoch.clone();
        tokio::spawn(async move {
            let mut timer = lease_check_timer();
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
        let epoch = self.epoch.as_ref();
        let valid = self.valid.as_ref();
        if ACCESS.blocked() || !local_lease_is_current(epoch, valid) {
            return Err(Error::Denied);
        }
        request_host(Command::Check(lease.clone())).await?;
        if ACCESS.blocked() || !local_lease_is_current(epoch, valid) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub async fn revoked(&mut self) {
        let (Some(epoch), Some(valid)) = (self.epoch.as_mut(), self.valid.as_mut()) else {
            return std::future::pending().await;
        };
        if ACCESS.blocked() || !*valid.borrow() || epoch.has_changed().unwrap_or(true) {
            return;
        }
        tokio::select! { _ = epoch.changed() => {}, _ = valid.changed() => {} }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub async fn attach_claim(
    message: &mut Message,
    hash: &Hash,
    stream: &Stream,
) -> Result<(), &'static str> {
    let Some(message::Union::LoginRequest(request)) = message.union.as_mut() else {
        return Err("本次连接不支持同账号互联");
    };
    if request.union.is_some() {
        return Err("仅远程桌面支持同账号互联");
    }
    let binding = stream
        .channel_binding()
        .ok_or("连接未完成加密验证，请检查两端版本和网络后重试")?;
    if hash.poolai_interlink_hello.is_empty() {
        return Err("对端未提供互联授权，请在对端检查账号登录、免确认开关和服务状态");
    }
    if hash.poolai_interlink_hello.len() > 4096 {
        return Err("对端互联信息异常，请更新客户端后重试");
    }
    let hello = serde_json::from_slice(&hash.poolai_interlink_hello)
        .map_err(|_| "对端互联信息无效，请更新客户端后重试")?;
    let response = forward(PublicRequest::Claim { hello, binding })
        .await
        .map_err(|_| "本机账号服务无响应，请检查服务状态后重试")?;
    if let Some(reason) = response.0.get("reason").and_then(Value::as_str) {
        return Err(match reason {
            "clock_skew" => "两端时间不一致，请更新两端客户端并重新连接",
            "expired" => "本次连接凭证已过期，请重新连接。如果仍失败，请检查登录状态",
            "denied" => "同账号验证未通过，请检查两端登录账号和互联授权",
            _ => "账号服务暂时不可用，请检查网络后重试",
        });
    }
    let claim = serde_json::from_value::<ConnectionClaim>(response.0)
        .map_err(|_| "互联凭证无效，请刷新设备列表后重试")?;
    let bytes = serde_json::to_vec(&claim).map_err(|_| "互联凭证处理失败，请重试")?;
    request.poolai_interlink_claim = bytes.into();
    request.password.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn periodic_lease_checks_wait_a_full_period() {
        let start = tokio::time::Instant::now();
        let mut timer = lease_check_timer();
        for seconds in [2, 4] {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(1999), timer.tick())
                    .await
                    .is_err()
            );
            assert_eq!(
                timer.tick().await,
                start + std::time::Duration::from_secs(seconds)
            );
        }
    }

    #[tokio::test]
    async fn local_lease_rejects_revocation_during_a_successful_check() {
        for revoke_monitor in [true, false] {
            let (epoch_send, epoch) = watch::channel(0);
            let (valid_send, valid) = watch::channel(true);
            let (complete, response) = oneshot::channel();
            assert!(local_lease_is_current(Some(&epoch), Some(&valid)));
            let check = async { response.await.unwrap() };
            if revoke_monitor {
                valid_send.send_replace(false);
            } else {
                epoch_send.send_replace(1);
            }
            complete.send(true).unwrap();
            assert!(check.await);
            assert!(!local_lease_is_current(Some(&epoch), Some(&valid)));
        }
    }
}
