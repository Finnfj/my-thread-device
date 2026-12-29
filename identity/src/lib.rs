#![no_std]

use core::fmt;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

const SETUP_PASSCODE_COUNT: u32 = 99_999_998;
const FORBIDDEN_SETUP_PASSCODES: [u32; 12] = [
    0, 11_111_111, 22_222_222, 33_333_333, 44_444_444, 55_555_555, 66_666_666, 77_777_777,
    88_888_888, 99_999_999, 12_345_678, 87_654_321,
];

/// A Device's stable commissioning data and IEEE 802.15.4 address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceIdentity {
    /// The stable Pairing Code data.
    pub pairing_data: PairingData,
    /// The IEEE 802.15.4 EUI-64 used by Thread.
    pub thread_eui64: [u8; 8],
}

/// The Setup Passcode and Discriminator encoded in a Pairing Code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairingData {
    /// The eight-digit Setup Passcode used during Commissioning.
    pub setup_passcode: u32,
    /// The 12-bit Discriminator included in the Pairing Code.
    pub discriminator: u16,
}

/// Why a Build Secret's hexadecimal representation could not be decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildSecretError {
    /// A Build Secret must encode exactly 32 bytes.
    InvalidLength,
    /// The Build Secret contains a character other than an ASCII hex digit.
    InvalidHex,
}

impl fmt::Display for BuildSecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength => f.write_str("must be exactly 64 hexadecimal characters"),
            Self::InvalidHex => f.write_str("contains a non-hexadecimal character"),
        }
    }
}

/// Decode a 256-bit Build Secret written as 64 hexadecimal characters.
pub fn parse_build_secret(hex: &str) -> Result<[u8; 32], BuildSecretError> {
    if hex.len() != 64 {
        return Err(BuildSecretError::InvalidLength);
    }

    let mut secret = [0u8; 32];
    for (index, byte) in secret.iter_mut().enumerate() {
        let high = hex_nibble(hex.as_bytes()[index * 2]).ok_or(BuildSecretError::InvalidHex)?;
        let low = hex_nibble(hex.as_bytes()[index * 2 + 1]).ok_or(BuildSecretError::InvalidHex)?;
        *byte = (high << 4) | low;
    }
    Ok(secret)
}

/// Derive stable Device Identity from the Build Secret and the chip's eFuse data.
///
/// The first HMAC is over the six-byte factory MAC. If that produces a
/// forbidden Matter Setup Passcode, each retry appends its big-endian counter
/// to the factory MAC before computing the next HMAC.
pub fn derive_device_identity(
    build_secret: &[u8; 32],
    factory_mac: [u8; 6],
    mac_ext: [u8; 2],
) -> DeviceIdentity {
    DeviceIdentity {
        pairing_data: derive_pairing_data(build_secret, factory_mac),
        thread_eui64: thread_eui64(factory_mac, mac_ext),
    }
}

/// Derive a stable Setup Passcode and Discriminator from a Build Secret and factory MAC.
pub fn derive_pairing_data(build_secret: &[u8; 32], factory_mac: [u8; 6]) -> PairingData {
    let initial_digest = hmac_sha256(build_secret, &factory_mac);
    let discriminator = u16::from_be_bytes([initial_digest[4], initial_digest[5]]) & 0x0fff;

    let mut counter = 0u32;
    let setup_passcode = loop {
        let digest = if counter == 0 {
            initial_digest
        } else {
            let mut input = [0u8; 10];
            input[..6].copy_from_slice(&factory_mac);
            input[6..].copy_from_slice(&counter.to_be_bytes());
            hmac_sha256(build_secret, &input)
        };
        let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
        let candidate = value % SETUP_PASSCODE_COUNT + 1;
        if !FORBIDDEN_SETUP_PASSCODES.contains(&candidate) {
            break candidate;
        }
        counter = counter
            .checked_add(1)
            .expect("Setup Passcode derivation exhausted its retry counter");
    };

    PairingData {
        setup_passcode,
        discriminator,
    }
}

/// Form the IEEE 802.15.4 EUI-64 using ESP-IDF's MAC_EXT placement.
pub const fn thread_eui64(factory_mac: [u8; 6], mac_ext: [u8; 2]) -> [u8; 8] {
    [
        factory_mac[0],
        factory_mac[1],
        factory_mac[2],
        mac_ext[0],
        mac_ext[1],
        factory_mac[3],
        factory_mac[4],
        factory_mac[5],
    ]
}

fn hmac_sha256(key: &[u8], input: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(input);
    let output = mac.finalize().into_bytes();
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&output);
    digest
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{derive_device_identity, parse_build_secret};

    const BUILD_SECRET: [u8; 32] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31,
    ];

    #[test]
    fn derives_stable_pairing_data_and_thread_eui64() {
        let identity = derive_device_identity(
            &BUILD_SECRET,
            [0x58, 0xe6, 0xc5, 0xf9, 0x7d, 0x8c],
            [0xff, 0xfe],
        );

        assert_eq!(identity.pairing_data.setup_passcode, 60_380_615);
        assert_eq!(identity.pairing_data.discriminator, 1760);
        assert!(identity.pairing_data.discriminator <= 0x0fff);
        assert_eq!(
            identity.thread_eui64,
            [0x58, 0xe6, 0xc5, 0xff, 0xfe, 0xf9, 0x7d, 0x8c]
        );
        assert_eq!(
            identity,
            derive_device_identity(
                &BUILD_SECRET,
                [0x58, 0xe6, 0xc5, 0xf9, 0x7d, 0x8c],
                [0xff, 0xfe],
            )
        );
    }

    #[test]
    fn skips_forbidden_setup_passcodes_deterministically() {
        let identity = derive_device_identity(
            &BUILD_SECRET,
            [0x00, 0x00, 0x00, 0x20, 0x48, 0xf7],
            [0xff, 0xfe],
        );

        assert_eq!(identity.pairing_data.setup_passcode, 30_251_429);
        assert_eq!(identity.pairing_data.discriminator, 2174);
    }

    #[test]
    fn parses_a_32_byte_hex_build_secret() {
        assert_eq!(
            parse_build_secret("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"),
            Ok(BUILD_SECRET)
        );
    }

    #[test]
    fn rejects_invalid_build_secret_length_and_hex() {
        assert!(parse_build_secret("00").is_err());
        assert!(
            parse_build_secret("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1g")
                .is_err()
        );
    }
}
