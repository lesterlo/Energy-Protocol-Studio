#pragma once
#include "rust/cxx.h"
#include <memory>

namespace mms {
struct WindowsAdapter;
rust::Vec<WindowsAdapter> npcap_adapters();

class NpcapReader final {
    struct State;
    std::unique_ptr<State> state;
public:
    NpcapReader(rust::Str device, rust::Str filter, int32_t snaplen);
    ~NpcapReader();
    int32_t read_frame(rust::Slice<uint8_t> buffer);
};

std::unique_ptr<NpcapReader> open_npcap(rust::Str device, rust::Str filter, int32_t snaplen);
}
