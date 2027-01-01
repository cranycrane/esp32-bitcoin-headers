//! Choosing and keeping node addresses.
use headers_core::*;
use std::net::Ipv4Addr;

#[test]
fn public_addresses() {
    for a in ["88.91.134.82", "172.32.0.1", "2a01:4f8::1"] {
        assert!(is_public(a.parse().unwrap()), "{a}");
    }
    for a in [
        "10.0.254.4",
        "192.168.0.1",
        "172.16.0.1",
        "127.0.0.1",
        "169.254.1.1",
        "0.0.0.0",
        "::",
        "::1",
        "100.64.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "fd00::1",
        "fe80::1",
    ] {
        assert!(!is_public(a.parse().unwrap()), "{a}");
    }
}

#[test]
fn fixed_nodes_are_usable() {
    for (i, &a) in MAINNET_FIXED_NODES.iter().enumerate() {
        assert!(is_public(a.into()), "{a}");
        assert!(
            MAINNET_FIXED_NODES[..i]
                .iter()
                .all(|&b| !same_network(a, b)),
            "{a}"
        );
    }
}

#[test]
fn address_book() {
    let mut book: AddressBook<4> = AddressBook::new();
    let ip = |n: u8| Ipv4Addr::new(50, n, 1, 1);
    for n in 0..4 {
        assert!(book.insert(ip(n), 0));
    }
    assert!(!book.insert(Ipv4Addr::new(50, 2, 9, 9), 0), "same network");
    assert!(!book.insert(Ipv4Addr::new(192, 168, 0, 1), 0), "private");

    assert!(book.insert(ip(9), 6)); // replaces index 6 % 4
    assert_eq!(book.as_slice(), [ip(0), ip(1), ip(9), ip(3)]);
    book.remove(ip(0));
    book.remove(ip(77));
    assert_eq!(book.as_slice(), [ip(3), ip(1), ip(9)]);
    AddressBook::<0>::new().insert(ip(1), 5);
}
