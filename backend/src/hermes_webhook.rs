//! Signed requests to a Hermes gateway webhook route (the operator chat).
//!
//! Hermes' generic V2 signature: `X-Webhook-Timestamp` is the unix time in
//! seconds and `X-Webhook-Signature-V2` the hex HMAC-SHA256 of
//! `"<timestamp>.<raw body>"` with the route's secret. `X-Request-ID` carries
//! the sender's delivery id, which the gateway's replay guard keys on.

use std::collections::BTreeMap;

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub fn signature(secret: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

pub fn signed_headers(
    secret: &str,
    body: &[u8],
    request_id: &str,
    now: Option<i64>,
) -> BTreeMap<&'static str, String> {
    let timestamp = (now.unwrap_or_else(crate::auth::now_seconds)).to_string();
    let mut headers = BTreeMap::new();
    headers.insert("Content-Type", "application/json".to_string());
    headers.insert("X-Webhook-Timestamp", timestamp.clone());
    headers.insert(
        "X-Webhook-Signature-V2",
        signature(secret, &timestamp, body),
    );
    headers.insert("X-Request-ID", request_id.to_string());
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_covers_the_timestamp_and_body() {
        let a = signature("secret", "1700000000", br#"{"a":1}"#);
        let b = signature("secret", "1700000000", br#"{"a":2}"#);
        let c = signature("secret", "1700000001", br#"{"a":1}"#);
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn signed_headers_carry_the_v2_scheme() {
        let body = br#"{"hello":"world"}"#;
        let headers = signed_headers("secret", body, "delivery-1", Some(1_700_000_000));
        assert_eq!(headers["Content-Type"], "application/json");
        assert_eq!(headers["X-Webhook-Timestamp"], "1700000000");
        assert_eq!(headers["X-Request-ID"], "delivery-1");
        assert_eq!(
            headers["X-Webhook-Signature-V2"],
            signature("secret", "1700000000", body)
        );
    }

    #[test]
    fn timestamp_defaults_to_now() {
        let headers = signed_headers("secret", b"{}", "delivery-2", None);
        let timestamp: i64 = headers["X-Webhook-Timestamp"].parse().unwrap();
        assert!((timestamp - crate::auth::now_seconds()).abs() <= 2);
    }
}
