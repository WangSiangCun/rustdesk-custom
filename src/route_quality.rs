//! PoolAIDesk quality v1: optional hints, never an authority for relay addresses.
use hbb_common::{
    config::{use_ws, Config},
    futures::{
        future::{BoxFuture, Shared},
        FutureExt,
    },
    protobuf::{SpecialFields, UnknownValueRef},
    tokio::{
        net::UdpSocket,
        time::{timeout_at, Instant},
    },
};
use std::{
    net::SocketAddrV4,
    sync::{Arc, Mutex},
    time::Duration,
};

// hbbs must explicitly copy this extension from PunchHoleRequest to PunchHole.
const FIELD: u32 = 51021;
const N: usize = 8;
const MAGIC: &[u8; 4] = b"PQ01";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quality {
    ip: [u8; 4],
    rtt: u16,
    jitter: u16,
    received: u8,
    load: u8,
}
#[derive(Clone, Default)]
pub(crate) struct Hints(Vec<Quality>);
impl Quality {
    fn summarize(ip: [u8; 4], samples: [Option<u16>; N], load: u8) -> Option<Self> {
        let mut ok: Vec<_> = samples.into_iter().flatten().collect();
        if ok.is_empty() || load > 100 {
            return None;
        }
        let jitter = ok
            .windows(2)
            .map(|p| p[0].abs_diff(p[1]) as u32)
            .sum::<u32>()
            / (ok.len() - 1).max(1) as u32;
        ok.sort_unstable();
        Some(Self {
            ip,
            rtt: ok[ok.len() / 2],
            jitter: jitter as u16,
            received: ok.len() as u8,
            load,
        })
    }
    fn penalty(self) -> u64 {
        // Equivalent milliseconds. Each missing datagram costs 50 ms; saturating
        // a relay matters far more than a small difference in idle CPU usage.
        u64::from(self.rtt)
            + 2 * u64::from(self.jitter)
            + 50 * (N as u64 - u64::from(self.received))
            + 4 * u64::from(self.load.saturating_sub(60))
    }
}
impl Hints {
    fn encode(&self, fields: &mut SpecialFields) {
        if self.0.is_empty() {
            return;
        }
        let mut data = vec![1];
        for q in &self.0 {
            data.extend(q.ip);
            data.extend(q.rtt.to_be_bytes());
            data.extend(q.jitter.to_be_bytes());
            data.extend([q.received, q.load]);
        }
        fields
            .mut_unknown_fields()
            .add_length_delimited(FIELD, data);
    }
    pub(crate) fn read(fields: &SpecialFields) -> Self {
        let Some(UnknownValueRef::LengthDelimited(data)) = fields.unknown_fields().get(FIELD)
        else {
            return Self::default();
        };
        if data.first() != Some(&1) || data.len() > 161 || data.len() % 10 != 1 {
            return Self::default();
        }
        let mut rows = Vec::<Quality>::new();
        for b in data[1..].chunks_exact(10) {
            let q = Quality {
                ip: [b[0], b[1], b[2], b[3]],
                rtt: u16::from_be_bytes([b[4], b[5]]),
                jitter: u16::from_be_bytes([b[6], b[7]]),
                received: b[8],
                load: b[9],
            };
            if q.rtt > 400
                || q.jitter > 400
                || !(1..=N as u8).contains(&q.received)
                || q.load > 100
                || rows.iter().any(|x| x.ip == q.ip)
            {
                return Self::default();
            }
            rows.push(q);
        }
        Self(rows)
    }
    fn penalty(&self, host: &str) -> Option<Duration> {
        let ip = host.parse::<SocketAddrV4>().ok()?.ip().octets();
        self.0
            .iter()
            .find(|q| q.ip == ip)
            .map(|q| Duration::from_millis(q.penalty()))
    }
    // Never compare a two-sided estimate to a one-sided measurement.
    pub(crate) fn comparable(&self, nodes: &[(&str, &str)], eligible: &[String]) -> bool {
        !nodes.is_empty()
            && nodes
                .iter()
                .all(|(host, _)| eligible.iter().any(|h| h == host) && self.penalty(host).is_some())
    }
    pub(crate) fn cost(&self, host: &str, delay: Duration) -> Duration {
        delay + self.penalty(host).unwrap_or_default()
    }
}
async fn probe(addr: SocketAddrV4) -> Option<Quality> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.connect(addr).await.ok()?;
    let mut data = [0u8; 22];
    data[..4].copy_from_slice(MAGIC);
    data[4..20].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    let mut sent = [None; N];
    let mut samples = [None; N];
    let mut received = 0;
    let mut load = 0;
    let mut buf = [0u8; 23];
    let start = Instant::now();
    let end = start + Duration::from_millis(360);
    for i in 0..N {
        data[20] = i as u8;
        sent[i] = Some(Instant::now());
        socket.send(&data).await.ok()?;
        let until = if i == N - 1 {
            end
        } else {
            start + Duration::from_millis((i as u64 + 1) * 12)
        };
        while received < N && Instant::now() < until {
            let Ok(Ok(len)) = timeout_at(until, socket.recv(&mut buf)).await else {
                break;
            };
            let j = buf[20] as usize;
            if len != 22
                || buf[..20] != data[..20]
                || j > i
                || buf[21] > 100
                || samples[j].is_some()
            {
                continue;
            }
            samples[j] = Some(sent[j]?.elapsed().as_millis().min(360) as u16);
            load = load.max(buf[21]);
            received += 1;
        }
    }
    Quality::summarize(addr.ip().octets(), samples, load)
}
type Sample = Shared<BoxFuture<'static, Hints>>;
struct Measurement {
    addresses: Vec<String>,
    result: Sample,
    task: hbb_common::tokio::task::JoinHandle<()>,
}
#[derive(Default)]
struct RoundState {
    attempt: usize,
    measurement: Option<Arc<Measurement>>,
}
#[derive(Default)]
pub(crate) struct Round(Mutex<RoundState>);
impl Round {
    pub(crate) fn start() -> Self {
        let round = Self::default();
        round.prepare(1, eligible_addresses(), probe);
        round
    }

    fn cancel(&self) {
        if let Some(measurement) = self.0.lock().unwrap().measurement.take() {
            measurement.task.abort();
        }
    }

    fn prepare<F: std::future::Future<Output = Option<Quality>> + Send + 'static>(
        &self,
        attempt: usize,
        addresses: Option<Vec<String>>,
        measure: impl Fn(SocketAddrV4) -> F + Send + 'static,
    ) -> Option<Arc<Measurement>> {
        let mut state = self.0.lock().unwrap();
        if attempt < state.attempt {
            return None;
        }
        if attempt != state.attempt
            || state.measurement.as_ref().map(|m| &m.addresses) != addresses.as_ref()
        {
            if let Some(previous) = state.measurement.take() {
                previous.task.abort();
            }
        }
        state.attempt = attempt;
        let addresses = addresses?;
        if let Some(measurement) = &state.measurement {
            return Some(measurement.clone());
        }
        static LIMIT: hbb_common::tokio::sync::Semaphore =
            hbb_common::tokio::sync::Semaphore::const_new(2);
        let permit = LIMIT.try_acquire().ok()?;
        let (tx, rx) = hbb_common::tokio::sync::oneshot::channel();
        let hosts = addresses.clone();
        let deadline = Instant::now() + Duration::from_millis(400);
        let task = hbb_common::tokio::spawn(async move {
            let _permit = permit;
            let probes = hosts
                .iter()
                .filter_map(|h| h.parse::<SocketAddrV4>().ok())
                .map(measure);
            let hints = timeout_at(deadline, hbb_common::futures::future::join_all(probes))
                .await
                .map(|results| Hints(results.into_iter().flatten().collect()))
                .unwrap_or_default();
            let _ = tx.send(hints);
        });
        let measurement = Arc::new(Measurement {
            addresses,
            result: async { rx.await.unwrap_or_default() }.boxed().shared(),
            task,
        });
        state.measurement = Some(measurement.clone());
        Some(measurement)
    }

    pub(crate) async fn attach(&self, attempt: usize, fields: &mut SpecialFields) {
        self.attach_with(attempt, fields, eligible_addresses, probe)
            .await;
    }

    async fn attach_with<F: std::future::Future<Output = Option<Quality>> + Send + 'static>(
        &self,
        attempt: usize,
        fields: &mut SpecialFields,
        addresses: impl Fn() -> Option<Vec<String>>,
        measure: impl Fn(SocketAddrV4) -> F + Send + 'static,
    ) {
        fields.mut_unknown_fields().remove(FIELD);
        let Some(measurement) = self.prepare(attempt, addresses(), measure) else {
            return;
        };
        let hints = measurement.result.clone().await;
        // Recheck expiry and transport policy after awaiting; a cancelled/replaced sample
        // must not be attached even if its task had already completed.
        let permitted = addresses().as_ref() == Some(&measurement.addresses);
        let mut state = self.0.lock().unwrap();
        if !state
            .measurement
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &measurement))
        {
            return;
        }
        if permitted {
            hints.encode(fields);
        } else if let Some(previous) = state.measurement.take() {
            previous.task.abort();
        }
    }
}
impl Drop for Round {
    fn drop(&mut self) {
        self.cancel();
    }
}
fn eligible_addresses() -> Option<Vec<String>> {
    eligible_with(
        option_env!("POOLAI_CUSTOMER_BUILD") == Some("1"),
        || Config::is_proxy() || use_ws(),
        || {
            (
                crate::relay_directory::nodes()
                    .into_iter()
                    .map(|(host, _)| host)
                    .collect(),
                crate::relay_directory::quality_nodes(),
            )
        },
    )
}
fn eligible_with(
    enabled: bool,
    via_proxy: impl FnOnce() -> bool,
    directory: impl FnOnce() -> (Vec<String>, Vec<String>),
) -> Option<Vec<String>> {
    if !enabled || via_proxy() {
        return None;
    }
    let (nodes, addresses) = directory();
    (!addresses.is_empty()
        && addresses.len() == nodes.len()
        && nodes.iter().all(|host| addresses.contains(host)))
    .then_some(addresses)
}
#[cfg(test)]
#[path = "../deploy/quality/hbbs.rs"]
mod bridge;
#[cfg(test)]
mod tests {
    #[test]
    fn route_quality_signalling() {
        use hbb_common::{
            protobuf::Message,
            rendezvous_proto::{PunchHole, PunchHoleRequest},
        };
        let mut req = PunchHoleRequest::default();
        let mut punch = PunchHole::default();
        let q = Quality::summarize([1; 4], [Some(21); N], 83).unwrap();
        Hints(vec![q]).encode(&mut req.special_fields);
        let req = PunchHoleRequest::parse_from_bytes(&req.write_to_bytes().unwrap()).unwrap();
        assert!(Hints::read(&punch.special_fields).0.is_empty());
        bridge::forward(&req, &mut punch);
        let punch = PunchHole::parse_from_bytes(&punch.write_to_bytes().unwrap()).unwrap();
        assert_eq!(Hints::read(&punch.special_fields).0, vec![q]);
    }
    use super::*;
    #[test]
    fn route_quality_ranking() {
        let good = Quality::summarize([1; 4], [Some(40); N], 30).unwrap();
        let mut lossy = [Some(10); N];
        lossy[1] = None;
        for bad in [
            Quality::summarize([2; 4], lossy, 10).unwrap(),
            Quality::summarize([2; 4], [Some(10); N], 98).unwrap(),
            Quality::summarize(
                [2; 4],
                [
                    Some(10),
                    Some(60),
                    Some(10),
                    Some(60),
                    Some(10),
                    Some(60),
                    Some(10),
                    Some(60),
                ],
                10,
            )
            .unwrap(),
        ] {
            let mut fields = SpecialFields::default();
            Hints(vec![good, bad]).encode(&mut fields);
            let h = Hints::read(&fields);
            let nodes: Vec<String> = vec!["1.1.1.1:21117".into(), "2.2.2.2:21117".into()];
            assert!(
                h.cost(&nodes[0], Duration::from_millis(15))
                    < h.cost(&nodes[1], Duration::from_millis(5))
            );
            let directory = [(nodes[0].as_str(), "a"), (nodes[1].as_str(), "b")];
            assert!(h.comparable(&directory, &nodes));
            assert!(!h.comparable(&directory, &nodes[..1]));
            assert!(!Hints(vec![good]).comparable(&directory, &nodes));
        }
        assert_eq!(Quality::summarize([1; 4], [None; N], 0), None);
        for invalid in [
            vec![good, good],
            vec![Quality { load: 101, ..good }],
            vec![Quality {
                received: 0,
                ..good
            }],
        ] {
            let mut fields = SpecialFields::default();
            Hints(invalid).encode(&mut fields);
            assert!(Hints::read(&fields).0.is_empty());
        }
    }
    #[hbb_common::tokio::test]
    async fn route_quality_retry_shares_both_branches_then_clears_wire_fields() {
        use hbb_common::{protobuf::Message, rendezvous_proto::PunchHoleRequest};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let round = Round::default();
        let mut preferred = PunchHoleRequest {
            udp_port: 1234,
            ..Default::default()
        };
        let mut fallback = PunchHoleRequest::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(hbb_common::tokio::sync::Notify::new());
        let release = Arc::new(hbb_common::tokio::sync::Notify::new());
        let a = Quality::summarize([192, 0, 2, 1], [Some(10); N], 20).unwrap();
        let b = Quality::summarize(a.ip, [Some(65); N], 95).unwrap();
        for (index, sample) in [Some(a), Some(b), None].into_iter().enumerate() {
            let addresses = || Some(vec!["192.0.2.1:21117".into()]);
            let count = calls.clone();
            let notify = started.clone();
            let finish = release.clone();
            let measure = move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                notify.notify_one();
                let finish = finish.clone();
                async move {
                    finish.notified().await;
                    sample
                }
            };
            // The sample starts before either branch finishes preparing its own request.
            round.prepare(index + 1, addresses(), measure.clone());
            started.notified().await;
            hbb_common::tokio::join!(
                round.attach_with(
                    index + 1,
                    &mut preferred.special_fields,
                    addresses,
                    measure.clone()
                ),
                round.attach_with(index + 1, &mut fallback.special_fields, addresses, measure),
                async {
                    release.notify_one();
                },
            );
            assert_eq!(calls.load(Ordering::SeqCst), index + 1);
            assert_eq!((preferred.udp_port, fallback.udp_port), (1234, 0));
            for request in [&preferred, &fallback] {
                let wire =
                    PunchHoleRequest::parse_from_bytes(&request.write_to_bytes().unwrap()).unwrap();
                let count = wire
                    .special_fields
                    .unknown_fields()
                    .iter()
                    .filter(|(id, _)| *id == FIELD)
                    .count();
                assert_eq!(count, usize::from(sample.is_some()));
                assert_eq!(Hints::read(&wire.special_fields).0, sample.as_slice());
            }
        }
    }

    #[hbb_common::tokio::test]
    async fn route_quality_cancel_and_disabled_do_not_wait() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Cancelled(Arc<AtomicBool>);
        impl Drop for Cancelled {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let round = Round::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let started = Arc::new(hbb_common::tokio::sync::Notify::new());
        let notify = started.clone();
        let dropped = cancelled.clone();
        let sample = round
            .prepare(1, Some(vec!["192.0.2.1:21117".into()]), move |_| {
                let guard = Cancelled(dropped.clone());
                let notify = notify.clone();
                async move {
                    let _guard = guard;
                    notify.notify_one();
                    std::future::pending().await
                }
            })
            .unwrap();
        started.notified().await;
        let mut fields = SpecialFields::default();
        Hints(vec![Quality::summarize([1; 4], [Some(20); N], 5).unwrap()]).encode(&mut fields);
        assert!(round
            .attach_with(
                2,
                &mut fields,
                || None,
                |_| async { panic!("disabled measurement must not start") }
            )
            .now_or_never()
            .is_some());
        assert!(fields.unknown_fields().get(FIELD).is_none());
        assert!(sample.result.clone().await.0.is_empty());
        assert!(cancelled.load(Ordering::SeqCst));
        let checks = std::cell::Cell::new(0);
        let round = Round::default();
        let mut fields = SpecialFields::default();
        round
            .attach_with(
                1,
                &mut fields,
                || {
                    checks.set(checks.get() + 1);
                    (checks.get() == 1).then(|| vec!["192.0.2.1:21117".into()])
                },
                |_| async { Quality::summarize([192, 0, 2, 1], [Some(20); N], 5) },
            )
            .await;
        assert!(fields.unknown_fields().get(FIELD).is_none());
        let refreshed = Quality::summarize([192, 0, 2, 1], [Some(65); N], 95).unwrap();
        round
            .attach_with(
                1,
                &mut fields,
                || Some(vec!["192.0.2.1:21117".into()]),
                move |_| std::future::ready(Some(refreshed)),
            )
            .await;
        assert_eq!(Hints::read(&fields).0, vec![refreshed]);
    }

    #[hbb_common::tokio::test]
    async fn route_quality_proxy_or_expired_skips_probes_and_clears_hints() {
        for (enabled, proxy) in [(false, false), (true, true), (true, false)] {
            let round = Round::default();
            let mut fields = SpecialFields::default();
            Hints(vec![Quality::summarize([1; 4], [Some(20); N], 5).unwrap()]).encode(&mut fields);
            let addresses = || {
                eligible_with(
                    enabled,
                    || proxy,
                    || {
                        assert!(
                            enabled && !proxy,
                            "disabled transport must skip the directory"
                        );
                        (vec!["192.0.2.1:21117".into()], vec![])
                    },
                )
            };
            assert!(round
                .attach_with(1, &mut fields, addresses, |_| async {
                    panic!("unexpected probe")
                })
                .now_or_never()
                .is_some());
            assert!(fields.unknown_fields().get(FIELD).is_none());
        }
    }

    #[hbb_common::tokio::test]
    async fn route_quality_echo() {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = sock.local_addr().unwrap();
        let echo = async {
            let mut buf = [0; 22];
            for i in 0..N {
                let (_, src) = sock.recv_from(&mut buf).await.unwrap();
                buf[21] = 77;
                if i != 2 {
                    for _ in 0..2 {
                        sock.send_to(&buf, src).await.unwrap();
                    }
                }
            }
        };
        let (q, _) = hbb_common::tokio::time::timeout(Duration::from_secs(3), async {
            hbb_common::tokio::join!(probe(addr.to_string().parse().unwrap()), echo)
        })
        .await
        .unwrap();
        let q = q.unwrap();
        assert_eq!((q.received, q.load), (7, 77));
    }
}
