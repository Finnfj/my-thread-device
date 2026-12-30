//! The Platform: the shared foundation every Firmware is built on.
//!
//! It owns bringing up the chip and the Matter-over-Thread stack. A Firmware
//! only describes its Device Types (with rs-matter's own types, see ADR 0004)
//! and drives its own hardware:
//!
//! ```ignore
//! #[esp_rtos::main]
//! async fn main(_s: Spawner) {
//!     let p = platform::init();
//!     let platform = Platform::start(FIRMWARE_ID, PlatformPeripherals { /* radio, RNG, timers, GPIO9, flash */ });
//!     // ... set up the Firmware's own hardware from the remaining peripherals ...
//!     // The Firmware's own endpoints only; the Platform serves Endpoint 0.
//!     let handler = /* rs-matter handler chain, using platform.dataver() */;
//!     platform.run(NODE, handler, hardware_future, || async {}).await.unwrap();
//! }
//! ```
//!
//! Commissioning State and Network State persist in the `matter-kv` flash
//! partition (see [`persist`]), so a commissioned Device comes back after a
//! power cycle without Commissioning again. That state is stamped with the
//! Firmware ID and a format version; a Device that boots into another
//! Firmware's state, or another format, Factory Resets (ADR 0009).
//! A Firmware allocates endpoint-scoped Application State slots with
//! [`ApplicationState`], in the same partition. Equal blobs are not rewritten.
//! Device Identity is derived from the eFuse MAC and Build Secret, so it
//! remains stable across reboots and Factory Resets (ADR 0007).
//! Power Mode handling is a later step.
//!
//! The Platform does not pick a panic handler: each Firmware links one (the
//! On/Off Light uses esp-backtrace's), and the on-device tests link
//! embedded-test's. Those tests are this crate's unit tests; `cargo xtask hil`
//! runs them on a Test Board (ADR 0011, see `src/test_support.rs`).

#![no_std]
// The unit tests are on-device tests (ADR 0011): embedded-test brings `main`.
#![cfg_attr(test, no_main)]

extern crate alloc;

mod persist;

pub use application_state::{
    AllocationError, ApplicationState, ApplicationStateSlot, EndpointSlots, SlotError,
};
#[cfg(test)]
mod test_support;

mod build_secret {
    include!(concat!(env!("OUT_DIR"), "/build_secret.rs"));
}

use core::future::Future;
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering};

use application_state::{ApplicationStateStore, BlobStore};
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};
use esp_alloc::heap_allocator;
use esp_hal::clock::CpuClock;
use esp_hal::efuse;
use esp_hal::gpio::{Input, InputConfig, Pull};
use esp_hal::peripherals::{ADC1, BT, FLASH, GPIO9, IEEE802154, Peripherals, RNG, TIMG0};
use esp_hal::ram;
use esp_hal::rng::{Trng, TrngSource};
use esp_hal::timer::timg::TimerGroup;
use identity::derive_device_identity;
use log::info;
use rs_matter_embassy::matter::crypto::{Crypto, default_crypto};
use rs_matter_embassy::matter::dm::clusters::basic_info::BasicInfoConfig;
use rs_matter_embassy::matter::dm::clusters::gen_comm::{CommPolicy, RegulatoryLocationTypeEnum};
use rs_matter_embassy::matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT, TEST_DEV_DET};
use rs_matter_embassy::matter::dm::endpoints::ROOT_ENDPOINT_ID;
use rs_matter_embassy::matter::dm::{Async, AsyncHandler, ChainedHandler, Dataver, Endpoint, Node};
use rs_matter_embassy::matter::error::Error;
use rs_matter_embassy::matter::persist::{
    KvBlobStore, KvBlobStoreAccess, PersistError, PersistErrorCode,
};
use rs_matter_embassy::matter::sc::pase::MAX_COMM_WINDOW_TIMEOUT_SECS;
use rs_matter_embassy::matter::utils::init::InitMaybeUninit;
use rs_matter_embassy::matter::{BasicCommData, root_endpoint};
use rs_matter_embassy::rand::reseeding_csprng;
use rs_matter_embassy::stack::wireless::BTP_BUMP_SIZE;
use rs_matter_embassy::stack::{MatterStack, Options};
use rs_matter_embassy::sw_diag::EmbassySwDiag;
use rs_matter_embassy::sw_diag::esp::{EspHeap, MAIN_STACK};
use rs_matter_embassy::wireless::esp::EspThreadRadio;
use rs_matter_embassy::wireless::{EmbassyThread, EmbassyThreadNetwork};
use tinyrlibc as _;

struct MatterStore<S>(S);

impl<S: KvBlobStore> BlobStore for MatterStore<S> {
    type Error = PersistError;

    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, Self::Error> {
        self.0.load(key, buf)
    }

    fn store(&mut self, key: u16, data: &[u8], buf: &mut [u8]) -> Result<(), Self::Error> {
        self.0.store(key, data, buf)
    }

    fn remove(&mut self, key: u16, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.0.remove(key, buf)
    }

    fn is_buffer_too_small(error: &Self::Error) -> bool {
        error.code() == PersistErrorCode::BufferTooSmall
    }
}

struct MatterStoreIfChanged<S>(ApplicationStateStore<MatterStore<S>>);

impl<S: KvBlobStore> KvBlobStore for MatterStoreIfChanged<S> {
    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, PersistError> {
        self.0.load(key, buf)
    }

    fn store(&mut self, key: u16, data: &[u8], buf: &mut [u8]) -> Result<(), PersistError> {
        self.0.store(key, data, buf)
    }

    fn remove(&mut self, key: u16, buf: &mut [u8]) -> Result<(), PersistError> {
        self.0.remove(key, buf)
    }
}

// ── Memory layout ────────────────────────────────────────────────────────────

/// Bump allocator size for rs-matter-stack futures during `run*` methods,
/// plus the BTP transport that BLE Commissioning puts in it.
const BUMP_SIZE: usize = 25_000 + BTP_BUMP_SIZE;

/// Total heap size (100 KB).
const HEAP_SIZE: usize = 102_400;

/// Reclaimed DRAM2_UNINIT region handed to the second heap allocator.
const RECLAIMED_RAM: usize = esp_bootloader_esp_idf::RECLAIMED_MEMORY_SIZE;

/// The Matter stack type every Device runs.
type Stack = MatterStack<'static, BUMP_SIZE, EmbassyThreadNetwork>;

/// Device basic info — the SAI field is required by the Thread SRP registration.
///
/// SAI and SII are connectedhomeip's Thread defaults (2000 ms): controllers
/// then wait long enough for a Thread round trip before re-sending to us.
///
/// Test attestation (test vendor ID, DAC/PAI) is permanent for these personal
/// Devices (ADR 0003).
const TEST_BASIC_INFO: BasicInfoConfig = BasicInfoConfig {
    sai: Some(2000),
    sii: Some(2000),
    ..TEST_DEV_DET
};

/// What Endpoint 0's Software Diagnostics reports: the `esp-alloc` heap and
/// the main stack, which the executor and the interrupts run on.
static SW_DIAG: EmbassySwDiag<'static, EspHeap> = EmbassySwDiag::new(EspHeap, &[&MAIN_STACK]);

#[derive(Clone, Copy)]
enum RunEvent {
    FactoryReset,
    Decommission,
}

#[derive(Default)]
struct PlatformCommPolicy {
    fabric_removal_pending: AtomicBool,
}

impl CommPolicy for PlatformCommPolicy {
    fn concurrent_connection_supported(&self) -> bool {
        false
    }

    fn failsafe_expiry_len_secs(&self) -> u16 {
        120
    }

    fn failsafe_max_cml_secs(&self) -> u16 {
        MAX_COMM_WINDOW_TIMEOUT_SECS
    }

    fn location_cap(&self) -> RegulatoryLocationTypeEnum {
        RegulatoryLocationTypeEnum::IndoorOutdoor
    }

    fn open_comm_window_on_last_fabric(&self) -> bool {
        self.fabric_removal_pending.store(true, Ordering::Release);
        false
    }
}

async fn watch_boot_button<F, Fut>(button: Input<'static>, reset_feedback: F)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut detector = reset_gesture::BootHoldDetector::new();
    loop {
        let now_ms = Instant::now().as_millis();
        if detector.update(now_ms, button.is_low()) {
            reset_feedback().await;
            return;
        }
        Timer::after(Duration::from_millis(20)).await;
    }
}

async fn watch_lifecycle<C: Crypto>(
    stack: &'static Stack,
    crypto: &C,
    policy: &PlatformCommPolicy,
) -> Result<RunEvent, Error> {
    loop {
        Timer::after(Duration::from_secs(1)).await;

        if policy.fabric_removal_pending.swap(false, Ordering::AcqRel)
            && !stack.matter().has_fabrics()
        {
            return Ok(RunEvent::Decommission);
        }

        if !stack.matter().has_fabrics() && !stack.matter().comm_window_state().is_open() {
            info!("Commissioning window expired; reopening it.");
            stack
                .matter()
                .open_basic_comm_window(MAX_COMM_WINDOW_TIMEOUT_SECS, crypto, &())?;
        }
    }
}

/// Helper to place a value into a StaticCell — borrowed from the
/// rs-matter-embassy examples.
macro_rules! mk_static {
    ($t:ty) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        STATIC_CELL.uninit()
    }};
}

// ── Start-up ─────────────────────────────────────────────────────────────────

/// The Matter endpoint 0 every Device must list first in its [`Node`].
///
/// Software Diagnostics reports the heap and the main stack's watermarks.
/// Thread Network Diagnostics advertises the MLE and MAC counters and the
/// dataset timestamps and delay, which rs-matter-embassy reads from
/// OpenThread. Both mirror the upstream example.
pub const fn root_endpoint() -> Endpoint<'static> {
    // A `const`, so that the cluster list the macro builds is promoted to
    // `'static`.
    const ENDPOINT: Endpoint<'static> = root_endpoint!(
        thread,
        sw_diag(heap, watermarks, thread),
        thread_diag(
            mle_counts,
            mac_counts,
            active_timestamp,
            pending_timestamp,
            delay
        )
    );
    ENDPOINT
}

/// Bring up logging, the heap and the chip, and hand back all peripherals.
///
/// Call this first. Pass the peripherals the Platform needs to
/// [`Platform::start`] as [`PlatformPeripherals`]; the rest belong to the
/// Firmware.
pub fn init() -> Peripherals {
    // First, so that Software Diagnostics can tell how deep the main stack
    // goes from here on.
    MAIN_STACK.paint();

    esp_println::logger::init_logger_from_env();
    info!("Starting Matter Thread device...");

    // Split heap: regular DRAM + reclaimed DRAM2_UNINIT region.
    heap_allocator!(size: HEAP_SIZE - RECLAIMED_RAM);
    heap_allocator!(#[ram(reclaimed)] size: RECLAIMED_RAM);

    esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()))
}

/// The peripherals the Platform takes for itself: the radio, the random
/// number source, the scheduler's timer, GPIO9's active-low BOOT button and
/// the flash that holds Persisted State.
pub struct PlatformPeripherals {
    pub rng: RNG<'static>,
    pub adc1: ADC1<'static>,
    pub timg0: TIMG0<'static>,
    pub ieee802154: IEEE802154<'static>,
    pub bt: BT<'static>,
    pub boot_button: GPIO9<'static>,
    pub flash: FLASH<'static>,
}

/// A running Platform, ready to run one Device.
pub struct Platform {
    /// Must stay alive for as long as any [`Trng`] is used.
    _trng_source: TrngSource<'static>,
    trng: Trng,
    ieee802154: IEEE802154<'static>,
    bt: BT<'static>,
    boot_button: GPIO9<'static>,
    stack: &'static Stack,
    store: persist::Store,
    ieee_eui64: [u8; 8],
}

impl Platform {
    /// Start the scheduler and set up the Matter stack for the Firmware
    /// `firmware_id`.
    ///
    /// Each Firmware declares its Firmware ID as a constant and never changes
    /// it: if Persisted State was written by another Firmware ID (or in
    /// another format), this Factory Resets the Device before the Matter
    /// stack loads anything (ADR 0009).
    ///
    /// # Panics
    ///
    /// If `firmware_id` is empty or longer than 32 bytes, or as described
    /// on `persist::open`.
    pub fn start(firmware_id: &'static str, p: PlatformPeripherals) -> Self {
        // TRNG source — must be created before calling Trng::try_new().
        let trng_source = TrngSource::new(p.rng, p.adc1);
        let trng = Trng::try_new().unwrap();

        let base_mac = efuse::base_mac_address();
        let mut factory_mac = [0u8; 6];
        factory_mac.copy_from_slice(base_mac.as_bytes());
        let mac_ext = efuse::read_field_le::<[u8; 2]>(efuse::MAC_EXT);
        let device_identity =
            derive_device_identity(&build_secret::BUILD_SECRET, factory_mac, mac_ext);

        // Start the Embassy runtime.
        let timg0 = TimerGroup::new(p.timg0);
        esp_rtos::start(timg0.timer0);

        // Allocate the Matter stack statically — its footprint is ~35-50 KB and
        // a stack allocation of that size would blow the program stack.
        let stack: &'static Stack = mk_static!(Stack).init_with(Stack::init(
            &TEST_BASIC_INFO,
            BasicCommData {
                password: device_identity
                    .pairing_data
                    .setup_passcode
                    .to_le_bytes()
                    .into(),
                discriminator: device_identity.pairing_data.discriminator,
            }
            .into(),
            &TEST_DEV_ATT,
        ));

        Self {
            _trng_source: trng_source,
            trng,
            ieee802154: p.ieee802154,
            bt: p.bt,
            boot_button: p.boot_button,
            stack,
            store: persist::open(p.flash, firmware_id),
            ieee_eui64: device_identity.thread_eui64,
        }
    }

    /// A fresh, randomly seeded data version for one of the Firmware's
    /// cluster handlers.
    pub fn dataver(&mut self) -> Dataver {
        Dataver::new(self.trng.random())
    }

    /// Run the Device: the Matter stack serving `node` through `handler`,
    /// alongside the Firmware's own `hardware` future and reset feedback hook.
    ///
    /// `handler` serves the Firmware's own endpoints. The Platform puts the
    /// Endpoint 0 system clusters in front of it; the stack adds the Thread
    /// network ones itself.
    ///
    /// Returns only if the Matter stack fails. If `hardware` finishes, the
    /// Matter stack keeps running on its own. Holding BOOT for ten seconds
    /// runs `reset_feedback`, then Factory Resets and reboots the Device.
    pub async fn run<H, F, Reset, ResetFuture>(
        self,
        node: Node<'static>,
        handler: H,
        hardware: F,
        reset_feedback: Reset,
    ) -> Result<(), Error>
    where
        H: AsyncHandler,
        F: Future<Output = ()>,
        Reset: FnOnce() -> ResetFuture,
        ResetFuture: Future<Output = ()>,
    {
        let Self {
            _trng_source,
            trng,
            ieee802154,
            bt,
            boot_button,
            stack,
            mut store,
            ieee_eui64,
        } = self;

        let crypto = default_crypto(reseeding_csprng(trng, 1000).unwrap(), DAC_PRIVKEY);

        // The stack serves only the network-dependent Endpoint 0 clusters; the
        // rest (Descriptor, Basic Information, ACL, ...) are ours to chain in.
        let handler = ChainedHandler::new(
            |endpoint, _| endpoint == ROOT_ENDPOINT_ID,
            Async(Stack::root_handler(
                stack.matter(),
                &SW_DIAG,
                crypto.weak_rand()?,
            )),
            handler,
        );

        // Loads Commissioning State (fabrics, basic info) here; `run` loads
        // Network State (the Thread dataset) through `kv`.
        stack.startup(&crypto, &mut store).await?;
        // MRP sender boost: rs-matter re-sends after the peer's SAI (300 ms for
        // a Wi-Fi/Ethernet controller), which is under one Thread round trip
        // through the border router, so the re-sends flood the link. Like
        // connectedhomeip's `CHIP_CONFIG_MRP_RETRY_INTERVAL_SENDER_BOOST`
        // (1500 ms on Thread), add a flat delay to every retransmission.
        // rs-matter has no config for it; this ICD hook only adds that delay,
        // and nothing else calls it on a Device without ICD Management.
        stack.matter().transport().set_icd_fast_poll_interval(1500);
        let kv = stack
            .matter()
            .kv(MatterStoreIfChanged(ApplicationStateStore::new(
                MatterStore(store),
            )));
        let policy = PlatformCommPolicy::default();

        if stack.matter().has_fabrics() {
            info!("Booting Matter stack with the stored Commissioning State.");
        } else {
            info!("Booting Matter stack. Scan the QR code printed below to commission.");
        }

        // `stack.run()` drives:
        //   - BLE for commissioning (non-concurrent: BLE stops when Thread starts)
        //   - OpenThread networking
        //   - Matter protocol (exchanges, subscriptions, etc.)
        let mut matter = pin!(stack.run_thread_no_coex(
            EmbassyThread::new(
                EspThreadRadio::new(ieee802154, bt),
                crypto.rand()?,
                ieee_eui64,
                &kv,
                stack,
                true, // randomise BLE address
            ),
            &crypto,
            (node, handler),
            &kv,
            Options::new().comm_policy(&policy),
        ));
        let button = Input::new(boot_button, InputConfig::default().with_pull(Pull::Up));
        let mut reset = pin!(watch_boot_button(button, reset_feedback));
        let mut lifecycle = pin!(watch_lifecycle(stack, &crypto, &policy));
        let mut hardware = pin!(hardware);
        let mut control = pin!(async {
            let mut hardware_finished = false;
            loop {
                if hardware_finished {
                    return match select(&mut reset, &mut lifecycle).await {
                        Either::First(()) => Ok(RunEvent::FactoryReset),
                        Either::Second(result) => result,
                    };
                }

                match select(&mut hardware, select(&mut reset, &mut lifecycle)).await {
                    Either::First(()) => hardware_finished = true,
                    Either::Second(Either::First(())) => return Ok(RunEvent::FactoryReset),
                    Either::Second(Either::Second(result)) => return result,
                }
            }
        });

        match select(&mut matter, &mut control).await {
            Either::First(result) => result,
            Either::Second(Ok(RunEvent::FactoryReset)) => {
                info!("Factory Reset gesture accepted.");
                kv.access(|store, buf| {
                    persist::request_reset(store, buf, persist::ResetRequest::FactoryReset)
                })?;
                esp_hal::system::software_reset();
            }
            Either::Second(Ok(RunEvent::Decommission)) => {
                info!("Last fabric removed; Decommissioning and rebooting.");
                kv.access(|store, buf| {
                    persist::request_reset(store, buf, persist::ResetRequest::Decommission)
                })?;
                esp_hal::system::software_reset();
            }
            Either::Second(Err(error)) => Err(error),
        }
    }
}
