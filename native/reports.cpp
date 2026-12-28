#include "iec61850/src/bridge.rs.h"
#ifdef _WIN32
#include "windows_adapters.hpp"
#else
#include <arpa/inet.h>
#include <ifaddrs.h>
#endif
#include <chrono>
#include <cstring>
#include <stdexcept>

namespace mms {
namespace {
using RcbHandle = std::unique_ptr<sClientReportControlBlock, decltype(&ClientReportControlBlock_destroy)>;

struct Result {
    IedClientError error = IED_ERROR_OK;
    bool done = false;
    RcbHandle block{nullptr, ClientReportControlBlock_destroy};
    std::unique_ptr<sLinkedList, decltype(&LinkedList_destroy)> directory{nullptr, LinkedList_destroy};
};

void check(IedClientError error) {
    if (error != IED_ERROR_OK)
        throw std::runtime_error(IedClientError_toString(error));
}

std::string octets(MmsValue* value, int limit) {
    const int size = MmsValue_getOctetStringSize(value);
    if (size < 0 || size > limit) throw std::runtime_error("Invalid octet string size");
    auto* data = MmsValue_getOctetStringBuffer(value);
    std::string hex;
    for (int i = 0; i < size; ++i) {
        constexpr char digits[] = "0123456789abcdef";
        hex += digits[data[i] >> 4];
        hex += digits[data[i] & 15];
    }
    return hex;
}

bool local_address(const uint8_t* address) {
#ifdef _WIN32
    try {
        WindowsAdapters local;
        for (auto* adapter = local.first(); adapter; adapter = adapter->Next) {
            for (auto* entry = adapter->FirstUnicastAddress; entry; entry = entry->Next) {
                auto* sa = entry->Address.lpSockaddr;
                if (sa && sa->sa_family == AF_INET &&
                    !std::memcmp(address, &reinterpret_cast<sockaddr_in*>(sa)->sin_addr, 4))
                    return true;
            }
        }
    } catch (const std::runtime_error&) {
        // An unavailable address list cannot establish local ownership.
        return false;
    }
#else
    ifaddrs* local = nullptr;
    if (getifaddrs(&local) != 0) return false;
    std::unique_ptr<ifaddrs, decltype(&freeifaddrs)> guard(local, freeifaddrs);
    for (auto* entry = local; entry; entry = entry->ifa_next) {
        auto* sa = entry->ifa_addr;
        if (sa && sa->sa_family == AF_INET &&
            !std::memcmp(address, &reinterpret_cast<sockaddr_in*>(sa)->sin_addr, 4))
            return true;
    }
#endif
    return false;
}

std::string visible(MmsValue* value) {
    auto* text = MmsValue_toString(value);
    const int size = MmsValue_getStringSize(value);
    if (!text || size < 0 || size > 129 || strnlen(text, 130) != static_cast<size_t>(size))
        throw std::runtime_error("Invalid report identifier");
    return text;
}

// Preserve precision of scalar values and keep each nested FCDA in one cell.
void render(MmsValue* value, std::string& text, unsigned depth = 0) {
    if (!value || depth > 12 || text.size() > 2048) throw std::runtime_error("Report value limit");
    auto type = MmsValue_getType(value);
    if (type == MMS_ARRAY || type == MMS_STRUCTURE) {
        text += type == MMS_ARRAY ? '[' : '{';
        for (uint32_t i = 0; i < MmsValue_getArraySize(value); ++i) {
            if (i) text += ", ";
            render(MmsValue_getElement(value, i), text, depth + 1);
        }
        text += type == MMS_ARRAY ? ']' : '}';
    } else if (type == MMS_OCTET_STRING) {
        text += octets(value, 1024);
    } else if (type == MMS_BINARY_TIME) {
        text += std::to_string(MmsValue_getBinaryTimeAsUtcMs(value));
    } else if (type == MMS_DATA_ACCESS_ERROR) {
        text += "access error " + std::to_string(MmsValue_getDataAccessError(value));
    } else {
        text += std::string(scalar_text(decode_scalar(value, "")));
    }
    if (text.size() > 2048) throw std::runtime_error("Report value limit");
}

// Decode this PDU directly. v1.6.3 ClientReport caches entry IDs, data
// references and previous values, and does not set hasSubSequenceNumber.
struct Cursor {
    MmsValue* data;
    uint32_t at = 0;

    MmsValue* next() {
        if (at >= MmsValue_getArraySize(data)) throw std::runtime_error("Short report");
        auto* value = MmsValue_getElement(data, at++);
        if (!value) throw std::runtime_error("Missing field");
        return value;
    }
    MmsValue* expect(MmsType type) {
        auto* value = next();
        if (MmsValue_getType(value) != type) throw std::runtime_error("Unexpected report field");
        return value;
    }
    uint32_t number(uint32_t max) {
        auto n = decode_scalar(expect(MMS_UNSIGNED), "").unsigned_value;
        if (n > max) throw std::runtime_error("Invalid report counter");
        return static_cast<uint32_t>(n);
    }
    uint32_t bits(int width) {
        auto* value = expect(MMS_BIT_STRING);
        if (MmsValue_getBitStringSize(value) != width || MmsValue_getBitStringBit(value, 0))
            throw std::runtime_error("Invalid report bits");
        return MmsValue_getBitStringAsInteger(value) >> 1;
    }

    Report parse(size_t member_budget) {
        Report report{};
        using namespace std::chrono;
        report.received_ms = duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count();
        const auto flags = report.fields = bits(10);
        if (flags & RPT_OPT_SEQ_NUM) report.sequence = number(UINT16_MAX);
        if (flags & RPT_OPT_TIME_STAMP)
            report.timestamp_ms = MmsValue_getBinaryTimeAsUtcMs(expect(MMS_BINARY_TIME));
        if (flags & RPT_OPT_DATA_SET) report.dataset = visible(expect(MMS_VISIBLE_STRING));
        if (flags & RPT_OPT_BUFFER_OVERFLOW) report.overflow = MmsValue_getBoolean(expect(MMS_BOOLEAN));
        if (flags & RPT_OPT_ENTRY_ID) report.entry_id = octets(expect(MMS_OCTET_STRING), 8);
        if (flags & RPT_OPT_CONF_REV) report.conf_rev = number(UINT32_MAX);
        if (flags & 256) {
            report.sub_sequence = number(UINT16_MAX);
            report.more_segments = MmsValue_getBoolean(expect(MMS_BOOLEAN));
        }

        auto* included = expect(MMS_BIT_STRING);
        const int size = MmsValue_getBitStringSize(included);
        if (size < 1 || size > 512) throw std::runtime_error("Invalid inclusion size");
        report.size = size;
        for (int i = 0; i < size; ++i) {
            if (!MmsValue_getBitStringBit(included, i)) continue;
            if (report.members.size() == member_budget) throw std::runtime_error("Report queue full");
            Inclusion member{};
            member.index = i;
            if (flags & RPT_OPT_DATA_REFERENCE)
                member.data_ref = visible(expect(MMS_VISIBLE_STRING));
            report.members.push_back(std::move(member));
        }
        for (auto& member : report.members) {
            std::string text;
            render(next(), text);
            member.value = text;
        }
        if (flags & RPT_OPT_REASON_FOR_INCLUSION)
            for (auto& member : report.members) member.reason = bits(6);
        if (at != MmsValue_getArraySize(data) || report.members.empty())
            throw std::runtime_error("Invalid report length");
        return report;
    }
};
}

Rcb Connection::rcb(rust::Str reference, bool cleanup) {
    require_connected(cleanup);
    Result result;
    IedClientError error{};
    IedConnection_getRCBValuesAsync(handle.get(), &error, std::string(reference).c_str(), nullptr,
        [](uint32_t, void* data, IedClientError err, ClientReportControlBlock block) noexcept {
            auto& out = *static_cast<Result*>(data);
            out.block.reset(block);
            out.error = err;
            out.done = true;
        }, &result);
    check(error);
    wait(result.done, cleanup);
    check(result.error);
    auto* block = result.block.get();
    if (!block) throw std::runtime_error("Empty report control block");
    Rcb r{};
    if (auto* id = ClientReportControlBlock_getRptId(block)) r.rpt_id = id;
    if (auto* dataset = ClientReportControlBlock_getDataSetReference(block)) r.dataset = dataset;
    r.conf_rev = ClientReportControlBlock_getConfRev(block);
    r.enabled = ClientReportControlBlock_getRptEna(block);
    r.reserved = ClientReportControlBlock_getResv(block);
    r.has_resv_tms = ClientReportControlBlock_hasResvTms(block);
    r.resv_tms = ClientReportControlBlock_getResvTms(block);
    r.triggers = ClientReportControlBlock_getTrgOps(block);
    r.options = ClientReportControlBlock_getOptFlds(block);
    r.buf_ms = ClientReportControlBlock_getBufTm(block);
    r.integrity_ms = ClientReportControlBlock_getIntgPd(block);
    r.entry_time_ms = ClientReportControlBlock_getEntryTime(block);
    if (auto* entry = ClientReportControlBlock_getEntryId(block)) r.entry_id = octets(entry, 8);
    if (auto* owner = ClientReportControlBlock_getOwner(block)) {
        r.has_owner = true;
        r.owner = octets(owner, 64);
        if (MmsValue_getOctetStringSize(owner) == 4) {
            auto* bytes = MmsValue_getOctetStringBuffer(owner);
            r.local_owner = local_address(bytes);
            char ip[INET_ADDRSTRLEN]{};
            if (inet_ntop(AF_INET, bytes, ip, sizeof(ip))) r.owner = ip;
        }
    }
    return r;
}

// One acknowledged attribute per operation. No generic item name, value,
// write mask or other RCB settings can cross the bridge.
bool Connection::set_rcb(rust::Str reference, RcbWrite action) {
    bool cleanup = action == RcbWrite::Disable || action == RcbWrite::Release;
    require_connected(cleanup);
    RcbHandle block(ClientReportControlBlock_create(std::string(reference).c_str()),
                    ClientReportControlBlock_destroy);
    if (!block) throw std::runtime_error("Invalid report control block");
    uint32_t mask;
    switch (action) {
    case RcbWrite::Reserve:
    case RcbWrite::Release:
        if (ClientReportControlBlock_isBuffered(block.get())) {
            mask = RCB_ELEMENT_RESV_TMS;
            ClientReportControlBlock_setResvTms(block.get(), cleanup ? 0 : 30);
        } else {
            mask = RCB_ELEMENT_RESV;
            ClientReportControlBlock_setResv(block.get(), !cleanup);
        }
        break;
    case RcbWrite::Enable:
    case RcbWrite::Disable:
        mask = RCB_ELEMENT_RPT_ENA;
        ClientReportControlBlock_setRptEna(block.get(), !cleanup);
        break;
    default:
        throw std::runtime_error("Invalid RCB operation");
    }
    Result result;
    IedClientError error{};
    IedConnection_setRCBValuesAsync(handle.get(), &error, block.get(), mask, false,
        [](uint32_t, void* data, IedClientError err) noexcept {
            auto& out = *static_cast<Result*>(data);
            out.error = err;
            out.done = true;
        }, &result);
    check(error);
    wait(result.done, cleanup);
    if (result.error == IED_ERROR_TEMPORARILY_UNAVAILABLE || result.error == IED_ERROR_ACCESS_DENIED)
        return false;
    check(result.error);
    return true;
}

rust::Vec<rust::String> Connection::directory(rust::Str dataset) {
    require_connected(false);
    Result result;
    IedClientError error{};
    IedConnection_getDataSetDirectoryAsync(handle.get(), &error, std::string(dataset).c_str(),
        [](uint32_t, void* data, IedClientError err, LinkedList members, bool) noexcept {
            auto& out = *static_cast<Result*>(data);
            out.directory.reset(members);
            out.error = err;
            out.done = true;
        }, &result);
    check(error);
    wait(result.done);
    check(result.error);
    rust::Vec<rust::String> members;
    auto head = result.directory.get();
    for (auto it = head ? LinkedList_getNext(head) : nullptr; it; it = LinkedList_getNext(it)) {
        auto* name = static_cast<const char*>(LinkedList_getData(it));
        if (!name || !*name || strnlen(name, 257) > 256 || members.size() >= 512)
            throw std::runtime_error("Invalid or oversized dataset directory");
        members.emplace_back(name);
    }
    return members;
}

void Connection::listen(rust::Str id) {
    report_id = std::string(id);
}

void Connection::receive(void* data, char* domain, char* name, MmsValue* values, bool list) noexcept {
    std::unique_ptr<MmsValue, decltype(&MmsValue_delete)> guard(values, MmsValue_delete);
    auto& self = *static_cast<Connection*>(data);
    if (!list || domain || !name || std::strcmp(name, "RPT") || self.report_id.empty()) return;
    auto& queue = *self.pending;
    try {
        if (!values || MmsValue_getType(values) != MMS_ARRAY) throw std::runtime_error("Invalid report");
        Cursor cursor{values};
        if (visible(cursor.expect(MMS_VISIBLE_STRING)) != self.report_id) return;
        // A buffered burst can arrive while a single read (including the
        // enable verification) is in flight. Match both history limits,
        // bounding queued value text to 4096 * 2048 bytes even for large sets.
        if (queue.reports.size() >= 512 || self.pending_members >= 4096) {
            ++queue.dropped;
            return;
        }
        auto report = cursor.parse(4096 - self.pending_members);
        const auto count = report.members.size();
        queue.reports.push_back(std::move(report));
        self.pending_members += count;
    } catch (...) {
        ++queue.dropped;
    }
}

Deliveries Connection::deliveries() noexcept {
    Deliveries output = std::move(*pending);
    pending->dropped = 0;
    pending_members = 0;
    return output;
}
}
