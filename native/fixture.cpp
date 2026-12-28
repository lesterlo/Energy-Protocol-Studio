// Synthetic MMS endpoint for loopback integration tests.
#include "fixture.hpp"
#include "client.hpp"
#include "mms_server.h"
#include <chrono>
#include <stdexcept>
#include <string>
#include <thread>

namespace mms {
namespace {
ModelNode* group(ModelNode* parent, const char* name) {
    return reinterpret_cast<ModelNode*>(DataObject_create(name, parent, 0));
}

// A separate domain exercises continuation when browsing a long directory.
void populate_directory(IedModel* model) {
    auto* node = LogicalNode_create("GGIO2", LogicalDevice_create("Large", model));
    auto* signals = group(reinterpret_cast<ModelNode*>(node), "Signals");
    for (unsigned index = 0; index != 300; ++index) {
        const std::string label = "point" + std::to_string(index);
        DataAttribute_create(label.c_str(), signals, IEC61850_FLOAT32, IEC61850_FC_MX, 0, 0, 0);
    }
}

DataAttribute* populate_samples(LogicalNode* node) {
    auto* root = reinterpret_cast<ModelNode*>(node);
    auto* samples = group(root, "Values");
    auto* nested = group(samples, "nested");
    auto* state = group(root, "State");
    auto* events = DataSet_create("Events", node);

    struct Field {
        ModelNode* parent;
        const char* key;
        DataAttributeType type;
        MmsValue* (*initial)();
        bool report = false;
    };
    const Field fields[] = {
        {samples, "mag", IEC61850_FLOAT32, [] { return MmsValue_newFloat(12.25f); }, true},
        {samples, "flag", IEC61850_BOOLEAN, [] { return MmsValue_newBoolean(true); }, true},
        {samples, "count", IEC61850_INT64, [] { return MmsValue_newIntegerFromInt64(-9007199254740993LL); }},
        {samples, "unsignedCount", IEC61850_INT32U, [] { return MmsValue_newUnsignedFromUint32(4000000000U); }},
        {samples, "text", IEC61850_VISIBLE_STRING_32, [] { return MmsValue_newVisibleString("Loopback"); }},
        {samples, "q", IEC61850_QUALITY, [] { return MmsValue_newBitString(13); }},
        {samples, "bits", IEC61850_QUALITY, [] {
            auto* bits = MmsValue_newBitString(13);
            MmsValue_setBitStringBit(bits, 0, true);
            return bits;
        }},
        {samples, "t", IEC61850_TIMESTAMP, [] {
            auto* stamp = MmsValue_newUtcTimeByMsTime(1700000000500ULL);
            MmsValue_setUtcTimeQuality(stamp, 0x8a);
            return stamp;
        }},
        {nested, "f", IEC61850_FLOAT64, [] { return MmsValue_newDouble(12.5); }},
        {state, "stVal", IEC61850_BOOLEAN, [] { return MmsValue_newBoolean(false); }},
    };

    DataAttribute* magnitude = nullptr;
    for (const auto& field : fields) {
        const auto fc = field.parent == state ? IEC61850_FC_ST : IEC61850_FC_MX;
        auto* attribute = DataAttribute_create(field.key, field.parent, field.type, fc,
                                              field.report ? TRG_OPT_DATA_CHANGED : 0, 0, 0);
        // libiec61850 copies this default into its model before the server starts.
        std::unique_ptr<MmsValue, decltype(&MmsValue_delete)> initial(field.initial(), MmsValue_delete);
        DataAttribute_setValue(attribute, initial.get());
        if (field.report) {
            const std::string member = std::string("GGIO1$MX$Values$") + field.key;
            DataSetEntry_create(events, member.c_str(), -1, nullptr);
        }
        if (std::string(field.key) == "mag") magnitude = attribute;
    }
    return magnitude;
}

void configure_reports(LogicalNode* node, bool preassigned) {
    struct Subscription {
        const char* key;
        const char* id;
        bool buffered;
    };
    constexpr Subscription subscriptions[] = {
        {"Buffered01", "Buffered", true},
        {"Events01", "Live", false},
    };
    constexpr auto common = RPT_OPT_DATA_REFERENCE | RPT_OPT_DATA_SET | RPT_OPT_SEQ_NUM |
                            RPT_OPT_REASON_FOR_INCLUSION | RPT_OPT_TIME_STAMP | RPT_OPT_CONF_REV;
    for (const auto& report : subscriptions) {
        const auto options = report.buffered ? common | RPT_OPT_ENTRY_ID | RPT_OPT_BUFFER_OVERFLOW : common;
        auto* block = ReportControlBlock_create(report.key, node, report.id, report.buffered,
                                                "Events", 1, TRG_OPT_DATA_CHANGED, options, 5, 0);
        if (preassigned) {
            constexpr uint8_t loopback[] = {127, 0, 0, 1};
            ReportControlBlock_setPreconfiguredClient(block, 4, loopback);
        }
    }
}
} // namespace

std::unique_ptr<Server> start_fixture(uint16_t port, bool optional, bool preassigned) {
    return std::make_unique<Server>(port, optional, preassigned);
}

Server::Server(uint16_t port, bool optional, bool preassigned) {
    if (port < 1024) throw std::invalid_argument("Fixture requires a non-privileged port");
    auto* primary = LogicalNode_create("GGIO1", LogicalDevice_create("LD0", model.get()));
    mag = populate_samples(primary);
    configure_reports(primary, preassigned);
    populate_directory(model.get());

    auto config = IedServerConfig_create();
    IedServerConfig_setEdition(config, IEC_61850_EDITION_2_1);
    IedServerConfig_enableOwnerForRCB(config, optional);
    IedServerConfig_enableResvTmsForBRCB(config, optional);
    IedServerConfig_enableFileService(config, false);
    server.reset(IedServer_createWithConfig(model.get(), nullptr, config));
    IedServerConfig_destroy(config);
    auto s = server.get();
    if (!s) throw std::runtime_error("Failed to create fixture");
    IedServer_setControlBlockAccessHandler(s,
        [](void* parameter, ClientConnection, ACSIClass, LogicalDevice*, LogicalNode*, const char* name,
           const char* attr, IedServer_ControlBlockAccessType type) {
            auto& fixture = *static_cast<Server*>(parameter);
            const bool write = type == IEC61850_CB_ACCESS_TYPE_WRITE;
            const std::string field = attr ? attr : "";
            std::unique_lock guard(fixture.lock);
            if (fixture.log.size() < 10000)
                fixture.log.push_back(std::string(write ? "write " : "read ") + name + "." + field);
            const auto delay = fixture.delay;
            const bool allow = fixture.deny.empty() || fixture.deny != (write ? field : "read");
            guard.unlock();
            if (write && field == "RptEna" && delay)
                std::this_thread::sleep_for(std::chrono::milliseconds(delay));
            return allow;
        }, this);
    IedServer_setLocalIpAddress(s, "127.0.0.1");
    IedServer_start(s, port);
    if (!IedServer_isRunning(s)) throw std::runtime_error("Failed to bind loopback fixture");
}

rust::Vec<rust::String> Server::access() const {
    std::lock_guard guard(lock);
    rust::Vec<rust::String> result;
    for (const auto& entry: log) result.emplace_back(entry);
    return result;
}

void Server::access_policy(rust::Str denied, uint32_t delay_ms) {
    std::lock_guard guard(lock);
    deny = std::string(denied);
    delay = delay_ms;
}

void Server::update(float value) noexcept { IedServer_updateFloatAttributeValue(server.get(), mag, value); }
// Exercise omitted fields, segmented delivery and bounded callback storage
// without issuing a GI or editing the live report options.
void Connection::inject_segment(rust::Str id, uint16_t count) {
    auto* values = MmsValue_createEmptyArray(count ? 5 + 2 * count : 1);
    MmsValue_setElement(values, 0, MmsValue_newVisibleString(std::string(id).c_str()));
    if (count) {
        auto* flags = MmsValue_newBitString(10);
        MmsValue_setBitStringFromInteger(flags, (256 | RPT_OPT_REASON_FOR_INCLUSION) << 1);
        MmsValue_setElement(values, 1, flags);
        MmsValue_setElement(values, 2, MmsValue_newUnsignedFromUint32(0));
        MmsValue_setElement(values, 3, MmsValue_newBoolean(true));
        auto* inclusion = MmsValue_newBitString(count + 1);
        MmsValue_setElement(values, 4, inclusion);
        for (int i = 0; i < count; ++i) {
            MmsValue_setBitStringBit(inclusion, i + 1, true);
            MmsValue_setElement(values, 5 + i, MmsValue_newBoolean(false));
            MmsValue_setElement(values, 5 + count + i, MmsValue_newBitString(6));
        }
    }
    char name[] = "RPT";
    receive(this, nullptr, name, values, true);
}

Server::~Server() { IedServer_stop(server.get()); }
}

// v1.6.3 calls this from MmsServerConnection_destroy even when the obtain-file
// service is compiled out. No upload tasks can exist in this configuration.
extern "C" void mmsServerConnection_stopFileUploadTasks(MmsServerConnection) {}
