#pragma once

#include "bacnet/datalink/mstp.h"
#include "rust/cxx.h"
#include <memory>

namespace bacnet {
struct Step;
struct Bus {
    mstp_port_struct_t port{};
    uint8_t input[512]{}, output[528]{}, pending[528]{};
    uint16_t pending_size = 0;
    uint32_t baud;
    uint64_t now = 0, silence = 0, busy = 0;
    bool reply = false;
    Step *event = nullptr;

    Step step(uint64_t micros, rust::Slice<const uint8_t> bytes);
    bool queue(uint8_t dest, rust::Slice<const uint8_t> packet);
    void cancel();
    uint16_t take(bool answering);
};
std::unique_ptr<Bus> make_bus(uint32_t baud, uint8_t mac, uint8_t max_master,
                              uint8_t max_info);
}
