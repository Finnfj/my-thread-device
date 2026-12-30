# Architecture

This repository builds self-built, personal smart-home **Devices** that speak Matter over Thread, in no_std Rust. The words used here are defined in [GLOSSARY.md](../GLOSSARY.md); the reasons behind each choice are in [docs/adr/](adr/).

> **Status (2026-12):** the workspace has the Platform, the `identity/`, `application-state/` and `reset-gesture/` pure-logic crates, one Firmware (the WS2812 On/Off Light), and host commands in `xtask/`. Commissioning State, Network State, and Application State persist in `matter-kv`, stamped with the Firmware ID. Application State slots are allocated per endpoint by the Platform; unchanged blobs are not rewritten. Holding BOOT (GPIO9) for 10 seconds while running triggers the Factory Reset gesture; the Firmware blinks before the Platform wipes state and reboots.

## Layers

```mermaid
flowchart TB
    FW["Firmware (one crate per kind of Device)<br/>Device Types, hardware drivers, Application State, reset feedback"]
    PF["Platform crate<br/>stack setup · Persisted State · Device Identity · Factory Reset · Power Mode"]
    MT["rs-matter / rs-matter-stack / rs-matter-embassy<br/>Matter data model, Commissioning, fabrics"]
    OT["OpenThread (esp-rs bindings)<br/>Thread networking, SRP"]
    HAL["esp-hal · esp-radio · esp-bootloader-esp-idf · Embassy"]
    BD["Board (ESP32-C6)"]
    FW --> PF --> MT --> OT --> HAL --> BD
    PF --> HAL
```

- **Firmware** describes what a Device *is*: its Device Types (Matter endpoints and clusters) and the hardware that backs them. It never chooses raw store keys, touches flash, or manages identity. ([ADR 0004](adr/0004-workspace-with-platform-and-firmware-crates.md))
- **Platform** owns everything every Device has in common: bringing up the Matter stack, Persisted State, Device Identity, the Factory Reset gesture, and later Power Mode. ([ADR 0004](adr/0004-workspace-with-platform-and-firmware-crates.md))
- **Matter / Thread stack** is pure Rust on Embassy, pinned to git revisions. ([ADR 0001](adr/0001-rs-matter-embassy-over-esp-idf.md))
- **Board** is always ESP32-C6; BLE is used only during Commissioning. ([ADR 0002](adr/0002-esp32-c6-and-ble-only-for-commissioning.md))

## Device lifecycle

```mermaid
stateDiagram-v2
    [*] --> Uncommissioned: flash Firmware
    Uncommissioned --> Running: Commissioning over BLE (Pairing Code)
    Running --> Running: reboot (Persisted State restores fabrics and Thread dataset)
    Running --> Uncommissioned: Decommissioning (last fabric removed)
    Running --> Uncommissioned: Factory Reset (hold BOOT 10 s)
    Uncommissioned --> Uncommissioned: Factory Reset (hold BOOT 10 s)
    Running --> Uncommissioned: boot finds a different Firmware ID or format version
```

| Event | Commissioning State | Network State | Application State | Device Identity |
|---|---|---|---|---|
| Reboot | kept | kept | kept | unchanged |
| Decommissioning | cleared | cleared | kept | unchanged |
| Factory Reset | cleared | cleared | cleared | unchanged |
| Firmware ID / format mismatch | cleared | cleared | cleared | unchanged |
| Full flash erase | cleared | cleared | cleared | unchanged |

([ADR 0006](adr/0006-persisted-state-scope.md), [ADR 0009](adr/0009-factory-reset-instead-of-migrations.md))

## Identity and Commissioning

Device Identity is never stored. The Setup Passcode and Discriminator are derived from the factory MAC and the Build Secret; the Thread EUI-64 is derived from the factory MAC and eFuse `MAC_EXT`, without the Build Secret, so a Device's Pairing Code never changes and a label printed once stays valid. Devices use Matter test attestation permanently. An uncommissioned Always-On Device advertises over BLE until it is commissioned; the Platform reopens the commissioning window after Matter's 15-minute timeout. After Decommissioning, the Platform clears Commissioning State and Network State, keeps Application State, and reboots. ([ADR 0003](adr/0003-test-attestation-with-per-device-passcode.md), [ADR 0007](adr/0007-device-identity-derived-from-mac-and-build-secret.md), [ADR 0010](adr/0010-commissioning-window-open-until-commissioned.md))

## Persisted State on flash

Persisted State lives in a dedicated `matter-kv` data partition defined by the repo's own partition table, as a key-value map with wear levelling. The Matter stack stores Commissioning State (including the controllers' subscriptions) and the Thread dataset itself; the Platform adds the Firmware ID and format version and allocates endpoint-scoped slots for the Firmware's Application State. Writes of blobs identical to the stored value are skipped. rs-matter-embassy also stores the OpenThread settings a quick re-attach needs (network and parent info, frame counters, the SRP key). ([ADR 0006](adr/0006-persisted-state-scope.md), [ADR 0008](adr/0008-own-partition-table.md))

## Power

Every Device is an Always-On Device today. Sleepy Devices (Thread sleepy end device / Matter ICD) are the target for battery Devices, but the Platform still needs to wire the available ESP 802.15.4 radio sleep and Matter ICD capabilities together and validate them on hardware. ESP32 deep sleep with a reboot from scratch on every wake was rejected. An event-driven sensor may deep sleep between check-ins once each wake resumes its Thread and Matter state instead of starting over. ([ADR 0005](adr/0005-sleepy-devices-as-thread-sed-not-deep-sleep.md))

## Testing

Pure logic is tested on the host with `cargo test`. Platform behaviour that needs real hardware (flash, eFuse identity, the BOOT gesture) runs as on-device tests through probe-rs on a dedicated Test Board, locally via `cargo xtask hil`; CI runs only build, clippy, and host tests. End-to-end Matter tests against a Thread Border Router are a later goal. ([ADR 0011](adr/0011-hardware-tests-on-a-dedicated-test-board.md))
