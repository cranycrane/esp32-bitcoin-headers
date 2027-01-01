//! Helpers around connections.
use headers_core::is_public;

#[test]
fn public_addresses() {
    for a in ["88.91.134.82", "172.32.0.1", "2a01:4f8::1"] {
        assert!(is_public(a.parse().unwrap()), "{a}");
    }
    for a in [
        "10.0.254.4", "192.168.0.1", "172.16.0.1", "127.0.0.1", "169.254.1.1", "0.0.0.0", "::",
        "::1", "fd00::1", "fe80::1",
    ] {
        assert!(!is_public(a.parse().unwrap()), "{a}");
    }
}
