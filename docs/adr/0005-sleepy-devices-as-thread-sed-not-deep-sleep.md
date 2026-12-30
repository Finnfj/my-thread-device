# Sleepy Devices are Thread sleepy end devices, not deep-sleep reboots

A Sleepy Device stays attached to its Thread parent and turns its radio off between polls (a Thread SED, announced as a Matter ICD). By default it keeps RAM and Matter sessions and light-sleeps between polls. We rejected ESP32 deep sleep as a reboot from scratch: each wake would need a full Thread attach and a new Matter session, and without ICD support controllers would show the Device as offline between wakes.

An event-driven sensor, such as a reed contact or a PIR, that runs as a long-idle-time (LIT) ICD may deep sleep between check-ins instead, as long as each wake resumes rather than starts over. OpenThread's settings (parent info, frame counters) are persisted, so it rejoins its parent with one Child Update Request within the child timeout. CASE resumption and persistent subscriptions let controllers carry on without setting up new sessions. To its parent and its controllers it is still a Sleepy Device.

Thread SSED (CSL) is not an option on the ESP32-C6: openthread builds the CSL receiver only with its `csl-receiver` feature, which nothing here turns on (checked in openthread @41a8aea), and the ESP radio driver does not advertise timed receive (checked in openthread-driver-esp @41a8aea).

Amended on 2026-11-14 after [the battery sensor research](../research/battery-sensor-esphome-vs-no-std.md), checked against master @ 8c92940. Amended on 2026-11-27 with the light-sleep measurements from PR #16. Amended on 2026-11-28 for the Lockstep Set upgrade to rs-matter 0.5 and rs-matter-embassy @d9456b8. Amended on 2026-12-29 for the Lockstep Set upgrade to esp-radio 1.0.0-rc.0, esp-rtos 0.5.0 and rs-matter-embassy @51e0281.

## Consequences

- Sleepy Devices are still a goal, not a feature. esp-radio now exposes `Ieee802154::sleep` (checked in esp-radio 1.0.0-rc.0), and the ESP OpenThread driver implements `set_sleep` (checked in openthread-driver-esp @41a8aea). Its `with_modem_sleep` option can close the RF while asleep, but defaults off (checked in openthread-driver-esp @41a8aea); the driver also does not advertise OpenThread's `AUTO_SLEEP` capability (checked in openthread-driver-esp @41a8aea). This Platform does not pass an `Icd` to `EmbassyThread` or configure automatic light sleep.
  - rs-matter has the ICD Management cluster, Check-In and the active/idle power mode loop, `Icd` (checked in rs-matter-dm @a678509).
  - esp-rtos supports automatic light sleep (checked in esp-rtos 0.5.0). The Test Board measurement (PR #16) predates the current radio sleep API: with the receiver on, the Device used about 74 mA and never finished joining Thread after light sleep. It does not characterize an SED using the current stack.
  - OpenThread provides link mode and poll-period controls (checked in openthread @41a8aea). Given an `Icd` through `EmbassyThread::with_icd`, rs-matter-embassy configures the node as a SED and follows the ICD's polling interval (checked in rs-matter-embassy @51e0281). The Platform passes it none yet.

  Sleepy Devices remain a goal until the Platform wires these capabilities together and validates them on hardware.
- Persistence does not depend on this and goes first.
- A future Sleepy Device Firmware must account for peripheral activity during idle: esp-hal's UART receiver holds a wake lock, RMT requests its source clock, and an active RMT transfer holds a CPU-frequency lock (checked in esp-hal 1.3.0). The chip-specific sleep capabilities are generated in esp-metadata-generated 0.7.0. Such Firmware must suspend or drop peripherals as their drivers require.
- The deep-sleep variant needs OpenThread's settings persisted, which rs-matter-embassy now does (see ADR-0006). It also needs rs-matter's `case-resumption` feature turned on; `persistent-subscriptions` already is (see ADR-0006).
- Only GPIO0–7 can wake the ESP32-C6 from deep sleep, and only on a level, not an edge. A deep-sleeping sensor's wake pin must be one of those and be re-armed to the opposite level before each sleep. The BOOT button (GPIO9) cannot wake it.
- ADR-0010 keeps the commissioning window open until the Device is commissioned, which means advertising over BLE indefinitely on battery. Sleepy Devices need a bounded window or a button trigger. That is not decided yet.
