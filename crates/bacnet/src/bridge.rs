#[cxx::bridge(namespace = "bacnet")]
pub(crate) mod ffi {
    #[derive(Default)]
    struct Discovery {
        iam: bool,
        low: i32,
        high: i32,
        instance: u32,
        max_apdu: u16,
        segmentation: u8,
        vendor_id: u16,
    }

    struct Reference {
        object_type: u16,
        instance: u32,
        property_id: u32,
        array_index: u32,
        invoke: u8,
        ack: bool,
        multiple: bool,
        begin: bool,
    }
    #[derive(Default)]
    struct Step {
        consumed: usize,
        tx: Vec<u8>,
        rx: Vec<u8>,
        received: bool,
    }

    unsafe extern "C++" {
        include!("mstp.hpp");
        type Bus;
        fn make_bus(baud: u32, mac: u8, max_master: u8, max_info: u8) -> UniquePtr<Bus>;
        fn step(self: Pin<&mut Bus>, now: u64, bytes: &[u8]) -> Step;
        fn queue(self: Pin<&mut Bus>, dest: u8, packet: &[u8]) -> bool;
        fn cancel(self: Pin<&mut Bus>);
        include!("bridge.hpp");
        fn encode_reference(property: &Reference) -> Vec<u8>;
        fn encode_discovery(message: &Discovery) -> Vec<u8>;
        fn decode_discovery(apdu: &[u8]) -> Result<Discovery>;
    }
}

// SAFETY: The opaque Bus owns its buffers and timers. All pointers retained by
// the C FSM point into the same pinned allocation. No callbacks escape a step.
unsafe impl Send for ffi::Bus {}

#[cfg(test)]
mod tests {
    use super::ffi::*;

    #[test]
    fn discovery_wire_vectors() {
        let who = [0x10, 8, 0x09, 10, 0x1a, 3, 0xe9];
        let request = decode_discovery(&who).unwrap();
        assert_eq!((request.low, request.high), (10, 1001));
        assert_eq!(encode_discovery(&request), who);
        let iam = [
            0x10, 0, 0xc4, 2, 0, 3, 0xe9, 0x22, 5, 0xc4, 0x91, 3, 0x21, 42,
        ];
        let response = decode_discovery(&iam).unwrap();
        assert!(response.iam);
        assert_eq!(response.instance, 1001);
        assert_eq!(response.max_apdu, 1476);
        assert_eq!(response.vendor_id, 42);
        assert_eq!(encode_discovery(&response), iam);
        for n in 0..iam.len() {
            assert!(decode_discovery(&iam[..n]).is_err());
        }
    }
}
