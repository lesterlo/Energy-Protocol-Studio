use crate::Cancellation;

fn scalar_text(scalar: ffi::Scalar) -> String {
    crate::Value::try_from(scalar).map_or_else(|e| e.to_string(), |v| v.to_string())
}

#[cxx::bridge(namespace = "mms")]
pub(crate) mod ffi {
    #[cfg(windows)]
    struct WindowsAdapter {
        guid: String,
        name: String,
    }

    #[cfg(windows)]
    unsafe extern "C++" {
        include!("npcap.hpp");
        type NpcapReader;
        fn npcap_adapters() -> Result<Vec<WindowsAdapter>>;
        fn open_npcap(device: &str, filter: &str, snaplen: i32) -> Result<UniquePtr<NpcapReader>>;
        fn read_frame(self: Pin<&mut NpcapReader>, buffer: &mut [u8]) -> Result<i32>;
    }

    struct Names {
        names: Vec<String>,
        more: bool,
    }

    struct Rcb {
        rpt_id: String,
        dataset: String,
        conf_rev: u32,
        enabled: bool,
        reserved: bool,
        has_resv_tms: bool,
        resv_tms: i16,
        has_owner: bool,
        owner: String,
        local_owner: bool,
        triggers: u32,
        options: u32,
        buf_ms: u32,
        integrity_ms: u32,
        entry_time_ms: u64,
        entry_id: String,
    }

    enum RcbWrite {
        Reserve,
        Release,
        Enable,
        Disable,
    }

    struct Inclusion {
        index: u32,
        data_ref: String,
        value: String,
        reason: u32,
    }

    struct Report {
        received_ms: u64,
        fields: u32,
        timestamp_ms: u64,
        sequence: u16,
        dataset: String,
        conf_rev: u32,
        overflow: bool,
        entry_id: String,
        sub_sequence: u16,
        more_segments: bool,
        size: u32,
        members: Vec<Inclusion>,
    }

    struct Deliveries {
        dropped: u64,
        reports: Vec<Report>,
    }

    enum Kind {
        Boolean,
        Integer,
        Unsigned,
        Float32,
        Float64,
        Quality,
        BitString,
        UtcTime,
        String,
    }

    struct Scalar {
        kind: Kind,
        integer: i64,
        unsigned_value: u64,
        number: f64,
        time: [u8; 8],
        text: String,
    }

    enum DataKind {
        Scalar,
        Array,
        Structure,
        Octets,
        BinaryTime,
    }

    struct GooseData {
        kind: DataKind,
        scalar: Scalar,
        children: Vec<GooseData>,
        bytes: Vec<u8>,
    }

    struct GooseMessage {
        src: [u8; 6],
        dst: [u8; 6],
        app_id: u16,
        go_cb_ref: String,
        go_id: String,
        data_set: String,
        ttl_ms: u32,
        st_num: u32,
        sq_num: u32,
        conf_rev: u32,
        test: bool,
        nds_com: bool,
        timestamp_ms: u64,
        values: Vec<GooseData>,
    }

    extern "Rust" {
        fn scalar_text(scalar: Scalar) -> String;
        type Cancellation;
        fn cancelled(self: &Cancellation) -> bool;
    }

    // SAFETY: Client and Server are opaque, uniquely owned and thread-confined.
    // The C++ methods copy all inputs before return and own callback storage.
    unsafe extern "C++" {
        include!("client.hpp");

        include!("goose.hpp");
        // The only caller first checks the Ethernet and BER layout and bounds.
        unsafe fn decode_goose(frame: &mut [u8]) -> Result<GooseMessage>;

        type Connection;
        fn connect(
            host: &str,
            port: u16,
            connect_ms: u32,
            request_ms: u32,
            cancel: Box<Cancellation>,
        ) -> Result<UniquePtr<Connection>>;
        fn rcb(self: Pin<&mut Connection>, reference: &str, cleanup: bool) -> Result<Rcb>;
        fn set_rcb(self: Pin<&mut Connection>, reference: &str, action: RcbWrite) -> Result<bool>;
        fn directory(self: Pin<&mut Connection>, dataset: &str) -> Result<Vec<String>>;
        fn listen(self: Pin<&mut Connection>, rpt_id: &str) -> Result<()>;
        fn deliveries(self: Pin<&mut Connection>) -> Deliveries;
        fn is_connected(self: &Connection) -> bool;
        fn browse(self: Pin<&mut Connection>, domain: &str, after: &str) -> Result<Names>;
        fn read(self: Pin<&mut Connection>, domain: &str, variable: &str) -> Result<Scalar>;

        #[cfg(feature = "fixture")]
        include!("fixture.hpp");
        #[cfg(feature = "fixture")]
        type Server;
        #[cfg(feature = "fixture")]
        #[allow(dead_code)] // Only exercised by the private adapter tests.
        fn inject_segment(self: Pin<&mut Connection>, rpt_id: &str, count: u16);
        #[cfg(feature = "fixture")]
        fn start_fixture(port: u16, optional: bool, preassigned: bool)
        -> Result<UniquePtr<Server>>;
        #[cfg(feature = "fixture")]
        fn update(self: Pin<&mut Server>, mag: f32);
        #[cfg(feature = "fixture")]
        fn access(self: &Server) -> Vec<String>;
        #[cfg(feature = "fixture")]
        fn access_policy(self: Pin<&mut Server>, deny: &str, delay_enable_ms: u32);
    }
}
