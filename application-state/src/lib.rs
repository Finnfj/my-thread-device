//! Host-testable allocation and persistence helpers for Firmware-owned state.

#![no_std]

use core::ops::Range;

/// Key range reserved by the Platform for Application State.
pub const APPLICATION_KEYS: Range<u16> = 0x1200..0x1300;

/// An opaque Application State slot, convertible only for Matter APIs that
/// require a numeric key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplicationStateSlot(u16);

impl From<ApplicationStateSlot> for u16 {
    fn from(slot: ApplicationStateSlot) -> Self {
        slot.0
    }
}

/// The slots allocated to one Matter endpoint.
#[derive(Clone, Copy, Debug)]
pub struct EndpointSlots {
    start: u16,
    count: u8,
}

impl EndpointSlots {
    /// Get one slot, or an error if `index` was not reserved for this endpoint.
    pub fn slot(self, index: u8) -> Result<ApplicationStateSlot, SlotError> {
        if index >= self.count {
            Err(SlotError::OutOfRange)
        } else {
            Ok(ApplicationStateSlot(self.start + u16::from(index)))
        }
    }
}

/// An index is outside the number of slots reserved for its endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotError {
    OutOfRange,
}

/// An endpoint's contiguous allocation within the Application State key range.
#[derive(Clone, Copy)]
struct Allocation {
    endpoint_id: u16,
    start: u16,
    count: u8,
}

/// Why an endpoint could not reserve Application State slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationError {
    NoSlotsRequested,
    ConflictingEndpointAllocation,
    CapacityExceeded,
}

/// Assigns the Platform's reserved key range to endpoint-scoped slots.
///
/// Register endpoints and reserve their slots in a stable order: that order
/// determines the persisted keys. If it changes, bump the Persisted State
/// format version so old Application State is cleared rather than misread.
pub struct ApplicationState {
    next_key: u16,
    allocations: [Option<Allocation>; 256],
    allocation_count: usize,
}

impl ApplicationState {
    /// Create an empty allocator for this Firmware's endpoints.
    pub const fn new() -> Self {
        Self {
            next_key: APPLICATION_KEYS.start,
            allocations: [None; 256],
            allocation_count: 0,
        }
    }

    /// Reserve `slot_count` contiguous slots for `endpoint_id`.
    ///
    /// Registering the same endpoint again with the same count returns its
    /// existing allocation. A different count is an error.
    pub fn endpoint(
        &mut self,
        endpoint_id: u16,
        slot_count: u8,
    ) -> Result<EndpointSlots, AllocationError> {
        if slot_count == 0 {
            return Err(AllocationError::NoSlotsRequested);
        }

        if let Some(allocation) = self.allocations[..self.allocation_count]
            .iter()
            .flatten()
            .find(|allocation| allocation.endpoint_id == endpoint_id)
        {
            return if allocation.count == slot_count {
                Ok(EndpointSlots {
                    start: allocation.start,
                    count: allocation.count,
                })
            } else {
                Err(AllocationError::ConflictingEndpointAllocation)
            };
        }

        if self.allocation_count == self.allocations.len()
            || self.next_key + u16::from(slot_count) > APPLICATION_KEYS.end
        {
            return Err(AllocationError::CapacityExceeded);
        }

        let allocation = Allocation {
            endpoint_id,
            start: self.next_key,
            count: slot_count,
        };
        self.allocations[self.allocation_count] = Some(allocation);
        self.allocation_count += 1;
        self.next_key += u16::from(slot_count);

        Ok(EndpointSlots {
            start: allocation.start,
            count: allocation.count,
        })
    }
}

impl Default for ApplicationState {
    fn default() -> Self {
        Self::new()
    }
}

/// A storage interface used by [`ApplicationStateStore`].
pub trait BlobStore {
    type Error;

    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, Self::Error>;
    fn store(&mut self, key: u16, data: &[u8], buf: &mut [u8]) -> Result<(), Self::Error>;
    fn remove(&mut self, key: u16, buf: &mut [u8]) -> Result<(), Self::Error>;

    /// Whether a load failure means only that `buf` could not hold the value.
    fn is_buffer_too_small(_error: &Self::Error) -> bool {
        false
    }
}

/// A [`BlobStore`] adapter that skips identical Application State writes.
pub struct ApplicationStateStore<S> {
    inner: S,
}

impl<S> ApplicationStateStore<S> {
    pub const fn new(inner: S) -> Self {
        Self { inner }
    }

    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: BlobStore> BlobStore for ApplicationStateStore<S> {
    type Error = S::Error;

    fn load<'a>(&mut self, key: u16, buf: &'a mut [u8]) -> Result<Option<&'a [u8]>, Self::Error> {
        self.inner.load(key, buf)
    }

    fn store(&mut self, key: u16, data: &[u8], buf: &mut [u8]) -> Result<(), Self::Error> {
        if !APPLICATION_KEYS.contains(&key) {
            return self.inner.store(key, data, buf);
        }

        match self.inner.load(key, buf) {
            Ok(Some(stored)) if stored == data => return Ok(()),
            Ok(_) => (),
            Err(error) if S::is_buffer_too_small(&error) => (),
            Err(error) => return Err(error),
        }

        self.inner.store(key, data, buf)
    }

    fn remove(&mut self, key: u16, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.inner.remove(key, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_unique_across_endpoints_and_within_the_reserved_range() {
        let mut state = ApplicationState::new();
        let light = state.endpoint(1, 2).unwrap();
        let sensor = state.endpoint(2, 1).unwrap();

        let light_on_off = u16::from(light.slot(0).unwrap());
        let light_settings = u16::from(light.slot(1).unwrap());
        let sensor_state = u16::from(sensor.slot(0).unwrap());

        assert_eq!(light_on_off, 0x1200);
        assert_ne!(light_on_off, light_settings);
        assert_ne!(light_on_off, sensor_state);
        assert!((APPLICATION_KEYS.start..APPLICATION_KEYS.end).contains(&light_on_off));
        assert!((APPLICATION_KEYS.start..APPLICATION_KEYS.end).contains(&light_settings));
        assert!((APPLICATION_KEYS.start..APPLICATION_KEYS.end).contains(&sensor_state));
    }

    #[test]
    fn registering_an_endpoint_again_returns_its_existing_slots() {
        let mut state = ApplicationState::new();
        let first = state.endpoint(1, 2).unwrap();
        let second = state.endpoint(2, 1).unwrap();

        assert_eq!(
            state.endpoint(1, 2).unwrap().slot(1).unwrap(),
            first.slot(1).unwrap()
        );
        assert_eq!(
            state.endpoint(1, 3).unwrap_err(),
            AllocationError::ConflictingEndpointAllocation
        );
        assert_eq!(
            u16::from(second.slot(0).unwrap()),
            APPLICATION_KEYS.start + 2
        );
    }

    #[test]
    fn endpoint_allocation_rejects_empty_or_out_of_range_slots() {
        let mut state = ApplicationState::new();

        assert_eq!(
            state.endpoint(1, 0).unwrap_err(),
            AllocationError::NoSlotsRequested
        );
        assert_eq!(
            state.endpoint(1, 1).unwrap().slot(1).unwrap_err(),
            SlotError::OutOfRange
        );
    }

    #[test]
    fn endpoint_allocations_cannot_exceed_the_reserved_range() {
        let mut state = ApplicationState::new();

        state.endpoint(1, 255).unwrap();
        assert_eq!(
            state.endpoint(2, 2).unwrap_err(),
            AllocationError::CapacityExceeded
        );
        assert_eq!(
            state.endpoint(2, 1).unwrap().slot(0).unwrap(),
            ApplicationStateSlot(APPLICATION_KEYS.end - 1)
        );
    }

    #[test]
    fn storing_an_unchanged_application_blob_does_not_reach_the_store() {
        let mut store = ApplicationStateStore::new(MemoryStore {
            key: APPLICATION_KEYS.start,
            value: Some([1, 2]),
            writes: 0,
            loads: 0,
        });
        let mut buf = [0; 2];

        store
            .store(APPLICATION_KEYS.start, &[1, 2], &mut buf)
            .unwrap();
        let store = store.into_inner();

        assert_eq!(store.writes, 0);
    }

    #[test]
    fn storing_a_changed_application_blob_reaches_the_store() {
        let mut store = ApplicationStateStore::new(MemoryStore {
            key: APPLICATION_KEYS.start,
            value: Some([1, 2]),
            writes: 0,
            loads: 0,
        });
        let mut buf = [0; 2];

        store
            .store(APPLICATION_KEYS.start, &[2, 1], &mut buf)
            .unwrap();
        let store = store.into_inner();

        assert_eq!(store.writes, 1);
        assert_eq!(store.value, Some([2, 1]));
    }

    #[test]
    fn storing_a_matter_blob_does_not_read_it_for_comparison() {
        let mut store = ApplicationStateStore::new(MemoryStore {
            key: 7,
            value: Some([1, 2]),
            writes: 0,
            loads: 0,
        });
        let mut buf = [0; 2];

        store.store(7, &[2, 1], &mut buf).unwrap();
        let store = store.into_inner();

        assert_eq!(store.loads, 0);
        assert_eq!(store.writes, 1);
    }

    #[test]
    fn too_small_comparison_buffer_does_not_block_an_application_write() {
        let mut store = ApplicationStateStore::new(MemoryStore {
            key: APPLICATION_KEYS.start,
            value: Some([1, 2]),
            writes: 0,
            loads: 0,
        });
        let mut buf = [0; 1];

        store
            .store(APPLICATION_KEYS.start, &[2, 1], &mut buf)
            .unwrap();
        let store = store.into_inner();

        assert_eq!(store.writes, 1);
    }

    struct MemoryStore {
        key: u16,
        value: Option<[u8; 2]>,
        writes: usize,
        loads: usize,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum MemoryError {
        BufferTooSmall,
    }

    impl BlobStore for MemoryStore {
        type Error = MemoryError;

        fn load<'a>(
            &mut self,
            key: u16,
            buf: &'a mut [u8],
        ) -> Result<Option<&'a [u8]>, Self::Error> {
            self.loads += 1;
            if self.key != key {
                return Ok(None);
            }
            if let Some(value) = self.value {
                if buf.len() < value.len() {
                    return Err(MemoryError::BufferTooSmall);
                }
                buf[..value.len()].copy_from_slice(&value);
                Ok(Some(&buf[..value.len()]))
            } else {
                Ok(None)
            }
        }

        fn store(&mut self, key: u16, data: &[u8], _buf: &mut [u8]) -> Result<(), Self::Error> {
            if self.key == key {
                self.value = Some([data[0], data[1]]);
                self.writes += 1;
            }
            Ok(())
        }

        fn remove(&mut self, key: u16, _buf: &mut [u8]) -> Result<(), Self::Error> {
            if self.key == key {
                self.value = None;
            }
            Ok(())
        }

        fn is_buffer_too_small(error: &Self::Error) -> bool {
            *error == MemoryError::BufferTooSmall
        }
    }
}
