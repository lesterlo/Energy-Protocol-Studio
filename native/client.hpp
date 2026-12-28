#pragma once
#include "iec61850_client.h"
#include "mms_client_connection.h"
#include "rust/cxx.h"
#include <memory>
#include <string>

namespace mms {
struct Cancellation;
struct Names;
struct Rcb;
struct Deliveries;
enum class RcbWrite : uint8_t;
struct Scalar;
Scalar decode_scalar(MmsValue* value, const std::string& variable);

class Connection final {
    std::unique_ptr<Deliveries> pending;
    size_t pending_members = 0;
    std::string report_id;
    static void receive(void*, char*, char*, MmsValue*, bool) noexcept;
    // IsoConnectionParameters stores a borrowed hostname until destruction.
    const std::string address;
    const uint32_t timeout;
    rust::Box<Cancellation> cancel;
    std::unique_ptr<sIedConnection, decltype(&IedConnection_destroy)> handle{
        IedConnection_createEx(nullptr, false), IedConnection_destroy};
    MmsConnection mms() const noexcept { return IedConnection_getMmsConnection(handle.get()); }
    void wait(const bool& done, bool cleanup = false);
    void require_connected(bool cleanup) const;

public:
    Connection(rust::Str, uint16_t, uint32_t, uint32_t, rust::Box<Cancellation>);
    ~Connection();
    Rcb rcb(rust::Str, bool);
    bool set_rcb(rust::Str, RcbWrite);
    rust::Vec<rust::String> directory(rust::Str);
    void listen(rust::Str);
    void inject_segment(rust::Str, uint16_t); // Defined only by the loopback fixture
    Deliveries deliveries() noexcept;
    bool is_connected() const noexcept;
    Names browse(rust::Str domain, rust::Str after);
    Scalar read(rust::Str domain, rust::Str variable);
};

std::unique_ptr<Connection> connect(rust::Str, uint16_t, uint32_t, uint32_t, rust::Box<Cancellation>);
}
