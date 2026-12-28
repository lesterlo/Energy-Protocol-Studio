#include "iec61850/src/bridge.rs.h"
#include <algorithm>
#include <chrono>
#include <cstring>
#include <stdexcept>
#include <thread>

namespace mms {
namespace {
using Clock = std::chrono::steady_clock;

void check(MmsError error) {
    if (error != MMS_ERROR_NONE)
        throw std::runtime_error(MmsError_toString(error));
}

struct Response {
    bool done = false;
    MmsError error = MMS_ERROR_NONE;
    bool more = false;
    std::unique_ptr<sLinkedList, decltype(&LinkedList_destroy)> list{nullptr, LinkedList_destroy};
    std::unique_ptr<MmsValue, decltype(&MmsValue_delete)> value{nullptr, MmsValue_delete};
};

void names_ready(uint32_t, void* data, MmsError error, LinkedList names, bool more) noexcept {
    auto& response = *static_cast<Response*>(data);
    response.list.reset(names);
    response.more = more;
    response.error = error;
    response.done = true;
}

void value_ready(uint32_t, void* data, MmsError error, MmsValue* value) noexcept {
    auto& response = *static_cast<Response*>(data);
    response.value.reset(value);
    response.error = error;
    response.done = true;
}

// MmsValue_toUint32 would truncate wide counters. Use the public BER encoder
// for all integer widths, including an optional ninth unsigned sign octet.
Scalar integer(MmsValue* value) {
    const bool positive = MmsValue_getType(value) == MMS_UNSIGNED;
    const int length = MmsValue_encodeMmsData(value, nullptr, 0, false);
    uint8_t data[11]{};
    if (length < 3 || length > 11 ||
        MmsValue_encodeMmsData(value, data, 0, true) != length || data[1] != length - 2 ||
        (length == 11 && (!positive || data[2] != 0)))
        throw std::runtime_error("MMS integer exceeds 64 bits");
    uint64_t bits = (!positive && (data[2] & 0x80)) ? UINT64_MAX : 0;
    for (int i = 2; i < length; ++i) bits = (bits << 8) | data[i];
    Scalar result{};
    result.kind = positive ? Kind::Unsigned : Kind::Integer;
    if (positive) result.unsigned_value = bits;
    else std::memcpy(&result.integer, &bits, sizeof(bits));
    return result;
}
}

Scalar decode_scalar(MmsValue* value, const std::string& variable) {
    Scalar result{};
    switch (MmsValue_getType(value)) {
    case MMS_BOOLEAN:
        result.kind = Kind::Boolean;
        result.unsigned_value = MmsValue_getBoolean(value);
        break;
    case MMS_INTEGER:
    case MMS_UNSIGNED:
        return integer(value);
    case MMS_FLOAT:
        // BER tag, length, exponent width, then four or eight bytes.
        switch (MmsValue_encodeMmsData(value, nullptr, 0, false)) {
        case 7: result.kind = Kind::Float32; break;
        case 11: result.kind = Kind::Float64; break;
        default: throw std::runtime_error("Unsupported MMS floating-point width");
        }
        result.number = MmsValue_toDouble(value);
        break;
    case MMS_UTC_TIME:
        result.kind = Kind::UtcTime;
        std::copy_n(MmsValue_getUtcTimeBuffer(value), 8, result.time.begin());
        break;
    case MMS_BIT_STRING: {
        const int bits = MmsValue_getBitStringSize(value);
        if (bits == 13 && variable.size() >= 2 && variable.compare(variable.size()-2, 2, "$q") == 0) {
            result.kind = Kind::Quality;
            result.unsigned_value = MmsValue_getBitStringAsInteger(value);
        } else {
            if (bits < 0 || bits > 4096) throw std::runtime_error("Unsupported MMS bit string length");
            result.kind = Kind::BitString;
            std::string text;
            for (int i = 0; i < bits; ++i)
                text.push_back(MmsValue_getBitStringBit(value, i) ? '1' : '0');
            result.text = text;
        }
        break;
    }
    case MMS_VISIBLE_STRING:
    case MMS_STRING:
        result.kind = Kind::String;
        result.text = rust::String(MmsValue_toString(value));
        break;
    case MMS_DATA_ACCESS_ERROR:
        throw std::runtime_error("MMS data access error " + std::to_string(MmsValue_getDataAccessError(value)));
    default:
        throw std::runtime_error(std::string("Unsupported MMS type: ") + MmsValue_getTypeString(value));
    }
    return result;
}

std::unique_ptr<Connection> connect(rust::Str host, uint16_t port, uint32_t connect_ms, uint32_t request_ms, rust::Box<Cancellation> token) {
    return std::make_unique<Connection>(host, port, connect_ms, request_ms, std::move(token));
}

Connection::Connection(rust::Str host, uint16_t port, uint32_t connect_ms, uint32_t request_ms, rust::Box<Cancellation> token)
    : pending(std::make_unique<Deliveries>()), address(host), timeout(request_ms), cancel(std::move(token)) {
    if (cancel->cancelled()) throw std::runtime_error("Cancelled");
    if (!handle) throw std::runtime_error("Could not allocate an MMS client");
    IedConnection_setConnectTimeout(handle.get(), connect_ms);
    IedConnection_setRequestTimeout(handle.get(), request_ms);
    IedClientError error = IED_ERROR_OK;
    auto deadline = Clock::now() + std::chrono::milliseconds(connect_ms);
    IedConnection_connectAsync(handle.get(), &error, address.c_str(), port);
    if (error != IED_ERROR_OK) throw std::runtime_error(IedClientError_toString(error));
    while (IedConnection_getState(handle.get()) == IED_STATE_CONNECTING) {
        if (cancel->cancelled()) throw std::runtime_error("Cancelled");
        if (Clock::now() >= deadline) throw std::runtime_error("MMS connect timeout");
        if (IedConnection_tick(handle.get())) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    require_connected(false);
    MmsConnection_setInformationReportHandler(mms(), receive, this);
}

Connection::~Connection() = default;

void Connection::require_connected(bool cleanup) const {
    if (!cleanup && cancel->cancelled()) throw std::runtime_error("Cancelled");
    if (!handle || IedConnection_getState(handle.get()) != IED_STATE_CONNECTED)
        throw std::runtime_error("MMS disconnected");
}

bool Connection::is_connected() const noexcept {
    if (!handle || cancel->cancelled()) return false;
    IedConnection_tick(handle.get());
    return IedConnection_getState(handle.get()) == IED_STATE_CONNECTED;
}

// Only tick drives the callbacks. Retire the association before the callback
// storage goes out of scope. Allow a short grace period for in-flight calls
// when cancellation would otherwise prevent release of a monitored block.
void Connection::wait(const bool& done, bool cleanup) {
    auto deadline = Clock::now() + std::chrono::milliseconds(cleanup ? std::min(timeout, 400u) : timeout);
    bool cancelling = false;
    while (!done) {
        if (!cleanup && !cancelling && cancel->cancelled()) {
            cancelling = true;
            deadline = std::min(deadline, Clock::now() + std::chrono::milliseconds(report_id.empty() ? 0 : 200));
        }
        const bool lost = IedConnection_getState(handle.get()) != IED_STATE_CONNECTED;
        if (lost || Clock::now() >= deadline) {
            handle.reset();
            if (cancelling) throw std::runtime_error("Cancelled");
            throw std::runtime_error(lost ? "MMS connection lost" : "MMS request timeout");
        }
        if (IedConnection_tick(handle.get())) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
}

Names Connection::browse(rust::Str domain, rust::Str after) {
    if (!is_connected()) throw std::runtime_error("MMS disconnected");
    const std::string cursor(after);
    const char* start = cursor.empty() ? nullptr : cursor.c_str();
    Response response;
    MmsError error = MMS_ERROR_NONE;
    uint32_t invoke = 0;
    if (domain.empty())
        MmsConnection_getDomainNamesAsync(mms(), &invoke, &error, start, nullptr, names_ready, &response);
    else
        MmsConnection_getDomainVariableNamesAsync(mms(), &invoke, &error, std::string(domain).c_str(),
                                                  start, nullptr, names_ready, &response);
    check(error);
    wait(response.done);
    check(response.error);
    Names page{};
    page.more = response.more;
    auto head = response.list.get();
    for (auto item = head ? LinkedList_getNext(head) : nullptr; item; item = LinkedList_getNext(item)) {
        if (page.names.size() == 256) { page.more = true; break; }
        auto name = static_cast<const char*>(LinkedList_getData(item));
        if (!name || !*name || strnlen(name, 65) > 64 || cursor == name)
            throw std::runtime_error("Invalid MMS identifier or stalled cursor");
        page.names.emplace_back(name);
    }
    if (page.names.empty() && page.more) throw std::runtime_error("Empty MMS continuation page");
    return page;
}

Scalar Connection::read(rust::Str domain, rust::Str variable) {
    if (!is_connected()) throw std::runtime_error("MMS disconnected");
    Response response;
    MmsError error = MMS_ERROR_NONE;
    const std::string item(variable);
    MmsConnection_readVariableAsync(mms(), nullptr, &error, std::string(domain).c_str(),
                                    item.c_str(), value_ready, &response);
    check(error);
    wait(response.done);
    check(response.error);
    if (!response.value) throw std::runtime_error("Empty MMS response");
    return decode_scalar(response.value.get(), item);
}
}
