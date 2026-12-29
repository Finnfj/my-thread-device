use std::process::{Command, Output};

use rs_matter_pairing::qr::QrPayload;

const BUILD_SECRET_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn pairing_code(mac: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["pairing-code", mac])
        .env("DEVICE_BUILD_SECRET", BUILD_SECRET_HEX)
        .output()
        .expect("xtask binary should run")
}

#[test]
fn pairing_code_command_prints_the_device_qr_payload_and_manual_code() {
    let output = pairing_code("58:e6:c5:f9:7d:8c");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("PairingCode: [1383-433-6859]"));

    let qr_line = stdout
        .lines()
        .find(|line| line.starts_with("SetupQRCode: [MT:"))
        .expect("Matter QR payload should be printed");
    let qr = qr_line
        .strip_prefix("SetupQRCode: [")
        .and_then(|line| line.strip_suffix(']'))
        .expect("QR payload should be wrapped in brackets");
    let mut buffer = [0; 128];
    let parsed = QrPayload::parse(qr, &mut buffer).expect("QR payload should parse");

    assert_eq!(parsed.passcode(), 60_380_615);
    assert_eq!(parsed.discriminator(), 1760);
    assert_eq!(parsed.vid(), 0xfff1);
    assert_eq!(parsed.pid(), 0x8001);
    assert_eq!(parsed.serial_no(), "123456789");
}

#[test]
fn pairing_code_command_rejects_malformed_mac_addresses() {
    let output = pairing_code("58:e6:c5:f9:7d");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("six colon-separated bytes"));
}
