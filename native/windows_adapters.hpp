#pragma once
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <stdexcept>
#include <vector>

namespace mms {
// Own the whole list, including the pointers returned into the same buffer.
class WindowsAdapters final {
    std::vector<IP_ADAPTER_ADDRESSES> entries;

public:
    WindowsAdapters() {
        constexpr ULONG flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST |
                                GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_ALL_INTERFACES;
        ULONG bytes = 15 * 1024; // Microsoft's recommended initial buffer size
        for (int attempt = 0; attempt < 3; ++attempt) {
            entries.resize((bytes + sizeof(entries[0]) - 1) / sizeof(entries[0]));
            auto status = GetAdaptersAddresses(AF_UNSPEC, flags, nullptr, entries.data(), &bytes);
            if (status == NO_ERROR) return;
            if (status == ERROR_NO_DATA) {
                entries.clear();
                return;
            }
            if (status != ERROR_BUFFER_OVERFLOW) break;
        }
        throw std::runtime_error("Cannot list Windows network adapters");
    }

    WindowsAdapters(const WindowsAdapters&) = delete;
    const IP_ADAPTER_ADDRESSES* first() const noexcept {
        return entries.empty() ? nullptr : entries.data();
    }
};
}
