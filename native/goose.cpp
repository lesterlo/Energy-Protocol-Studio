#include "iec61850/src/bridge.rs.h"
#include "goose_receiver.h"
#include <memory>
#include <stdexcept>

namespace mms {
namespace {
GooseData copy_data(MmsValue* value) {
    if (!value) throw std::runtime_error("Missing GOOSE data");
    GooseData data{};
    switch (MmsValue_getType(value)) {
    case MMS_STRUCTURE:
    case MMS_ARRAY:
        data.kind = MmsValue_getType(value) == MMS_STRUCTURE ? DataKind::Structure : DataKind::Array;
        for (uint32_t i = 0; i < MmsValue_getArraySize(value); ++i)
            data.children.push_back(copy_data(MmsValue_getElement(value, i)));
        break;
    case MMS_BINARY_TIME: {
        // Preserve both time-of-day (4 bytes) and date + time (6 bytes).
        uint8_t encoded[8]{};
        auto size = MmsValue_encodeMmsData(value, nullptr, 0, false);
        if ((size != 6 && size != 8) || MmsValue_encodeMmsData(value, encoded, 0, true) != size)
            throw std::runtime_error("Invalid MMS binary time");
        data.kind = DataKind::BinaryTime;
        for (int i = 2; i < size; ++i) data.bytes.push_back(encoded[i]);
        break;
    }
    case MMS_OCTET_STRING:
        data.kind = DataKind::Octets;
        for (int i = 0; i < MmsValue_getOctetStringSize(value); ++i)
            data.bytes.push_back(MmsValue_getOctetStringOctet(value, i));
        break;
    default:
        data.kind = DataKind::Scalar;
        data.scalar = decode_scalar(value, "");
    }
    return data;
}
}

GooseMessage decode_goose(rust::Slice<uint8_t> frame) {
    // A fresh observer prevents missing optional fields from retaining values
    // from another stream. handleMessage is synchronous and opens no sockets.
    std::unique_ptr<sGooseReceiver, decltype(&GooseReceiver_destroy)> receiver(
        GooseReceiver_createEx(nullptr), GooseReceiver_destroy);
    if (!receiver) throw std::runtime_error("Cannot allocate GOOSE receiver");
    char empty[] = "";
    auto observer = GooseSubscriber_create(empty, nullptr);
    if (!observer) throw std::runtime_error("Cannot allocate GOOSE observer");
    GooseSubscriber_setObserver(observer);
    GooseReceiver_addSubscriber(receiver.get(), observer); // receiver owns observer
    GooseReceiver_handleMessage(receiver.get(), frame.data(), static_cast<int>(frame.size()));

    auto values = GooseSubscriber_getDataSetValues(observer);
    if (!values || GooseSubscriber_getParseError(observer) != GOOSE_PARSE_ERROR_NO_ERROR)
        throw std::runtime_error("Failed to parse GOOSE dataset");
    GooseMessage message{};
    GooseSubscriber_getSrcMac(observer, message.src.data());
    GooseSubscriber_getDstMac(observer, message.dst.data());
    message.app_id = GooseSubscriber_getAppId(observer);
    message.go_cb_ref = GooseSubscriber_getGoCbRef(observer);
    message.go_id = GooseSubscriber_getGoId(observer);
    message.data_set = GooseSubscriber_getDataSet(observer);
    message.ttl_ms = GooseSubscriber_getTimeAllowedToLive(observer);
    message.st_num = GooseSubscriber_getStNum(observer);
    message.sq_num = GooseSubscriber_getSqNum(observer);
    message.conf_rev = GooseSubscriber_getConfRev(observer);
    message.test = GooseSubscriber_isTest(observer);
    message.nds_com = GooseSubscriber_needsCommission(observer);
    message.timestamp_ms = GooseSubscriber_getTimestamp(observer);
    message.values = copy_data(values).children;
    return message;
}
}
