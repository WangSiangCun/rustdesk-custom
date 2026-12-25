//! The catalog controls relay addresses only. It cannot change identity, keys or permissions.
use serde::Deserialize;
use std::{
    collections::HashSet,
    io::Read,
    net::SocketAddrV4,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const URL: &str = "https://mis.poolai.chat/api/v1/desk/relays";
type Nodes = Vec<(String, String)>;
#[derive(Deserialize)]
struct Directory {
    version: u64,
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    address: String,
    name: String,
    enabled: bool,
    #[serde(default)]
    quality_v1: bool,
}
#[derive(Deserialize)]
struct Response {
    code: i32,
    data: Directory,
}
struct Snapshot {
    version: u64,
    nodes: Nodes,
    quality: Vec<String>,
    validated: Option<Instant>,
    refresh: Option<Instant>,
}
static DIRECTORY: OnceLock<Mutex<Snapshot>> = OnceLock::new();
fn defaults() -> Nodes {
    crate::RELAY_NODES
        .iter()
        .map(|(a, n)| (a.to_string(), n.to_string()))
        .collect()
}
fn parse(body: &[u8]) -> Option<(u64, Nodes, Vec<String>)> {
    let Response { code, data } = serde_json::from_slice(body).ok()?;
    if code != 0 || data.version == 0 || !(1..=16).contains(&data.nodes.len()) {
        return None;
    }
    let mut addresses = HashSet::new();
    let mut names = HashSet::new();
    let mut rows = Vec::new();
    let mut quality = Vec::new();
    for node in data.nodes {
        let addr = node.address.parse::<SocketAddrV4>().ok()?;
        let ip = addr.ip();
        let reserved = matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 88, 99, _]
                | [198, 18..=19, ..]
        );
        if !node.enabled
            || reserved
            || ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_documentation()
            || addr.port() != 21117
            || addr.to_string() != node.address
            || !addresses.insert(addr)
            || !names.insert(node.name.clone())
            || !(1..=16).contains(&node.name.chars().count())
            || !node
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || "·_-".contains(c))
            || node.name == "自动选择"
        {
            return None;
        }
        if node.quality_v1 {
            quality.push(node.address.clone());
        }
        rows.push((node.address, node.name));
    }
    Some((data.version, rows, quality))
}
fn fetch() -> Option<(u64, Nodes, Vec<String>)> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    let response = client.get(URL).send().ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let mut bytes = Vec::new();
    response.take(8193).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 8192 {
        return None;
    }
    parse(&bytes)
}
// Each process refreshes in the background on demand, never on the connection critical path.
pub(crate) fn nodes() -> Nodes {
    let store = DIRECTORY.get_or_init(|| {
        Mutex::new(Snapshot {
            version: 0,
            nodes: defaults(),
            quality: vec![],
            validated: None,
            refresh: None,
        })
    });
    let Ok(mut state) = store.lock() else {
        return defaults();
    };
    let current = state.nodes.clone();
    if cfg!(test)
        || option_env!("POOLAI_CUSTOMER_BUILD") != Some("1")
        || state
            .refresh
            .is_some_and(|t| t.elapsed() < Duration::from_secs(90))
    {
        return current;
    }
    state.refresh = Some(Instant::now());
    drop(state);
    let _ = std::thread::Builder::new()
        .name("relay-directory".into())
        .spawn(move || {
            if let Some((version, nodes, quality)) = fetch() {
                if let Ok(mut state) = store.lock() {
                    if version > state.version {
                        state.version = version;
                        state.nodes = nodes;
                    } else if version != state.version || nodes != state.nodes {
                        return;
                    }
                    // Capability rollouts do not change the operator-managed address list.
                    state.quality = quality;
                    state.validated = Some(Instant::now());
                }
            }
        });
    current
}
pub(crate) fn quality_nodes() -> Vec<String> {
    DIRECTORY
        .get()
        .and_then(|d| d.lock().ok())
        .filter(|d| {
            d.validated
                .is_some_and(|at| at.elapsed() < Duration::from_secs(180))
        })
        .map(|d| d.quality.clone())
        .unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relay_directory_rejects_bad_updates() {
        let node =
            serde_json::json!({"address":"47.103.120.1:21117","name":"上海一线","enabled":true});
        let read = |nodes: serde_json::Value| {
            parse(
                serde_json::json!({"code":0,"data":{"version":1,"nodes":nodes}})
                    .to_string()
                    .as_bytes(),
            )
        };
        assert!(read(serde_json::json!([node])).unwrap().2.is_empty());
        let mut enabled = node.clone();
        enabled["quality_v1"] = true.into();
        assert_eq!(
            read(serde_json::json!([enabled])).unwrap().2,
            vec!["47.103.120.1:21117"]
        );
        assert!(read(serde_json::json!([])).is_none());
        assert!(read(serde_json::json!([node, node])).is_none());
        for addr in [
            "127.0.0.1:21117",
            "10.0.0.1:21117",
            "169.254.169.254:21117",
            "47.103.120.1:80",
            "relay.invalid:21117",
        ] {
            let mut bad = node.clone();
            bad["address"] = addr.into();
            assert!(read(serde_json::json!([bad])).is_none());
        }
    }
    #[test]
    #[ignore = "上线后读取公开线路目录"]
    fn verify_published_directory() {
        assert!(fetch().is_some());
    }
}
