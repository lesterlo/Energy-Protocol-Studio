#include "bacnet/src/bridge.rs.h"
#include <algorithm>

namespace bacnet {
static Bus &bus(void *p) {
    return *static_cast<Bus *>(static_cast<mstp_port_struct_t *>(p)->UserData);
}

std::unique_ptr<Bus> make_bus(uint32_t baud, uint8_t mac, uint8_t max_master,
                              uint8_t max_info) {
    auto link = std::make_unique<Bus>();
    link->baud = baud;
    auto &p = link->port;
    p.UserData = link.get();
    p.This_Station = mac;
    p.Nmax_master = max_master;
    p.Nmax_info_frames = max_info;
    p.InputBuffer = link->input;
    p.InputBufferSize = sizeof(link->input);
    p.OutputBuffer = link->output;
    p.OutputBufferSize = sizeof(link->output);
    p.Tframe_abort = 60;
    p.SilenceTimer = [](void *arg) -> uint32_t {
        auto &link = bus(arg);
        return link.now > link.silence ? (link.now - link.silence) / 1000 : 0;
    };
    p.SilenceTimerReset = [](void *arg) { bus(arg).silence = bus(arg).now; };
    MSTP_Init(&p);
    MSTP_Master_Node_FSM(&p);
    return link;
}

bool Bus::queue(uint8_t dest, rust::Slice<const uint8_t> packet) {
    if (pending_size || packet.size() < 2 || packet.size() > 482)
        return false;
    const bool der = (packet[1] & 4) != 0;
    reply = port.master_state == MSTP_MASTER_STATE_ANSWER_DATA_REQUEST &&
            dest == port.SourceAddress && !der;
    const auto type = der ? FRAME_TYPE_BACNET_DATA_EXPECTING_REPLY
                          : FRAME_TYPE_BACNET_DATA_NOT_EXPECTING_REPLY;
    pending_size = MSTP_Create_Frame(pending, sizeof(pending), type, dest,
                                     port.This_Station, packet.data(), packet.size());
    return pending_size != 0;
}

void Bus::cancel() { pending_size = 0; }

uint16_t Bus::take(bool answering) {
    if (!pending_size || reply != answering)
        return 0;
    const auto n = pending_size;
    std::copy_n(pending, n, output);
    pending_size = 0;
    return n;
}

Step Bus::step(uint64_t micros, rust::Slice<const uint8_t> bytes) {
    Step result{};
    now = micros;
    if (now < busy)
        return result;

    auto &p = port;
    auto complete = [&] {
        return p.ReceivedValidFrame || p.ReceivedInvalidFrame ||
               p.ReceivedValidFrameNotForUs;
    };
    if (!complete()) {
        do {
            p.DataAvailable = result.consumed < bytes.size();
            if (p.DataAvailable)
                p.DataRegister = bytes[result.consumed++];
            MSTP_Receive_Frame_FSM(&p);
        } while (!complete() && result.consumed < bytes.size());
    }

    // Wait 40 bit times after the end of a frame before changing direction.
    if (p.receive_state != MSTP_RECEIVE_STATE_IDLE ||
        now < silence + (40000000ULL + baud - 1) / baud)
        return result;

    event = &result;
    for (int i = 0; i < 16 && result.tx.empty() && !result.received; ++i)
        if (!MSTP_Master_Node_FSM(&p))
            break;
    event = nullptr;
    return result;
}

// bacnet-stack port callbacks. Each invocation belongs to the currently
// executing Bus::step; no process-wide port, queue or transport is needed.
extern "C" uint16_t MSTP_Get_Send(mstp_port_struct_t *p, unsigned) {
    return bus(p).take(false);
}

extern "C" uint16_t MSTP_Get_Reply(mstp_port_struct_t *p, unsigned) {
    return bus(p).take(true);
}

extern "C" void MSTP_Send_Frame(mstp_port_struct_t *p, const uint8_t *buf,
                                uint16_t len) {
    auto &link = bus(p);
    for (uint16_t i = 0; i < len; ++i)
        link.event->tx.push_back(buf[i]);
    link.busy = link.silence = link.now + (10000000ULL * len + link.baud - 1) / link.baud;
}

extern "C" uint16_t MSTP_Put_Receive(mstp_port_struct_t *p) {
    if (p->SourceAddress == 255 || p->SourceAddress == p->This_Station ||
        p->DataLength > 486 || p->DataLength == 0 ||
        (p->FrameType != FRAME_TYPE_BACNET_DATA_EXPECTING_REPLY &&
         p->FrameType != FRAME_TYPE_BACNET_DATA_NOT_EXPECTING_REPLY))
        return 0;
    auto &event = *bus(p).event;
    const uint8_t header[] = {0x55, 0xff, p->FrameType, p->DestinationAddress,
                              p->SourceAddress, uint8_t(p->DataLength >> 8),
                              uint8_t(p->DataLength), p->HeaderCRCActual};
    for (auto b : header)
        event.rx.push_back(b);
    // The upstream FSM retains both CRC octets after the payload.
    for (int i = 0; i < p->DataLength + 2; ++i)
        event.rx.push_back(p->InputBuffer[i]);
    event.received = true;
    return p->DataLength;
}
}
