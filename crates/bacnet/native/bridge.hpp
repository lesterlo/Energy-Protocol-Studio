#pragma once
#include "rust/cxx.h"

namespace bacnet {
struct Discovery;
struct Reference;
rust::Vec<uint8_t> encode_reference(const Reference &property);
rust::Vec<uint8_t> encode_discovery(const Discovery &message);
Discovery decode_discovery(rust::Slice<const uint8_t> apdu);
}
