#include "bacnet/src/bridge.rs.h"
#include "bacnet/iam.h"
#include "bacnet/whois.h"
#include <stdexcept>

namespace bacnet {
rust::Vec<uint8_t> encode_discovery(const Discovery &m) {
    // The larger service, I-Am, encodes four values of at most five bytes.
    uint8_t buf[22];
    const int n = m.iam ? iam_encode_apdu(buf, m.instance, m.max_apdu,
                                         m.segmentation, m.vendor_id)
                        : whois_encode_apdu(buf, m.low, m.high);
    rust::Vec<uint8_t> result;
    for (int i = 0; i < n; ++i)
        result.push_back(buf[i]);
    return result;
}

Discovery decode_discovery(rust::Slice<const uint8_t> apdu) {
    Discovery m{};
    if (apdu.size() >= 2 && apdu.size() <= MAX_APDU && apdu[0] == 0x10) {
        auto body = apdu.data() + 2;
        auto len = static_cast<int>(apdu.size() - 2);
        if (apdu[1] == SERVICE_UNCONFIRMED_WHO_IS &&
            whois_decode_service_request(body, len, &m.low, &m.high) == len &&
            m.low <= m.high)
            return m;

        unsigned max_apdu = 0;
        int segmentation = 0;
        if (apdu[1] == SERVICE_UNCONFIRMED_I_AM && len &&
            bacnet_iam_request_decode(body, len, &m.instance, &max_apdu,
                                      &segmentation, &m.vendor_id) == len &&
            m.instance < BACNET_MAX_INSTANCE && max_apdu >= 50 &&
            max_apdu <= UINT16_MAX && segmentation >= 0 && segmentation <= 3) {
            m.iam = true;
            m.max_apdu = max_apdu;
            m.segmentation = segmentation;
            return m;
        }
    }
    throw std::invalid_argument("Malformed BACnet discovery APDU");
}
}

#include "bacnet/rpm.h"

namespace bacnet {
rust::Vec<uint8_t> encode_reference(const Reference &p) {
    // A single reference contains a fixed APDU header, object, property and
    // optional array index. Variable-size application values stay in Rust.
    uint8_t buf[32];
    int len = 0;
    const auto type = static_cast<BACNET_OBJECT_TYPE>(p.object_type);
    const auto prop = static_cast<BACNET_PROPERTY_ID>(p.property_id);
    if (p.multiple) {
        if (p.begin)
            len = rpm_encode_apdu_object_begin(buf, type, p.instance);
        len += p.ack ? rpm_ack_encode_apdu_object_property(buf + len, prop, p.array_index)
                     : rpm_encode_apdu_object_property(buf + len, prop, p.array_index);
    } else {
        BACNET_READ_PROPERTY_DATA rp{};
        rp.object_type = type;
        rp.object_instance = p.instance;
        rp.object_property = prop;
        rp.array_index = p.array_index;
        len = p.ack ? rp_ack_encode_apdu_init(buf, p.invoke, &rp)
                    : rp_encode_apdu(buf, p.invoke, &rp);
    }
    rust::Vec<uint8_t> result;
    for (int i = 0; i < len; ++i)
        result.push_back(buf[i]);
    return result;
}
}
