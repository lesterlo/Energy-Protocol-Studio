#pragma once
#include "rust/cxx.h"

namespace mms {
struct GooseMessage;
GooseMessage decode_goose(rust::Slice<uint8_t> frame);
}
