//! Cross-language test fixture. Secret test inputs are accepted on stdin only.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use poolai_interlink::{Device, Enrollment, Hello, Identity};
use serde_json::{json, Value};
use std::io::{self, Read};
fn main() {
    if let Err(()) = run() {
        eprintln!("wire fixture rejected");
        std::process::exit(1);
    }
}
fn run() -> Result<(), ()> {
    let mut raw = String::new();
    io::stdin()
        .take(65537)
        .read_to_string(&mut raw)
        .map_err(|_| ())?;
    if raw.len() > 65536 {
        return Err(());
    }
    let input: Value = serde_json::from_str(&raw).map_err(|_| ())?;
    let string = |name: &str| input.get(name).and_then(Value::as_str).ok_or(());
    let seed: [u8; 32] = URL_SAFE_NO_PAD
        .decode(string("seed")?)
        .map_err(|_| ())?
        .try_into()
        .map_err(|_| ())?;
    let at = input.get("at").and_then(Value::as_i64).ok_or(())?;
    let output = if string("op")? == "start" {
        let e = Enrollment::from_parts(
            seed,
            string("verifier")?.into(),
            string("remote_id")?.into(),
            string("name")?.into(),
            input.get("incoming").and_then(Value::as_bool).ok_or(())?,
        )
        .map_err(|_| ())?;
        serde_json::to_value(e.request()).map_err(|_| ())?
    } else {
        let device: Device =
            serde_json::from_value(input.get("device").ok_or(())?.clone()).map_err(|_| ())?;
        let identity = Identity::from_approved(seed, device, at).map_err(|_| ())?;
        match string("op")? {
            "http" => json!(
                identity
                    .sign_request_with_nonce(
                        string("path")?,
                        string("body")?.as_bytes(),
                        at,
                        string("nonce")?
                    )
                    .map_err(|_| ())?
                    .headers
            ),
            "hello" => {
                let binding: [u8; 32] = URL_SAFE_NO_PAD
                    .decode(string("binding")?)
                    .map_err(|_| ())?
                    .try_into()
                    .map_err(|_| ())?;
                serde_json::to_value(identity.hello(binding, at).map_err(|_| ())?)
                    .map_err(|_| ())?
            }
            "claim" => {
                let hello: Hello = serde_json::from_value(input.get("hello").ok_or(())?.clone())
                    .map_err(|_| ())?;
                json!({"proof":identity.claim(string("grant")?,&hello,at).map_err(|_|())?})
            }
            _ => return Err(()),
        }
    };
    println!("{}", serde_json::to_string(&output).map_err(|_| ())?);
    Ok(())
}
