#include "iec61850/src/bridge.rs.h"
#include "windows_adapters.hpp"
#include <pcap/pcap.h>
#include <cstring>
#include <cwchar>
#include <type_traits>

namespace mms {
namespace {
constexpr auto unavailable =
    "Live GOOSE capture requires Npcap. Install Npcap separately and refresh, or use Lab Simulator.";

std::wstring dll_path() {
    wchar_t system[MAX_PATH];
    auto length = GetSystemDirectoryW(system, MAX_PATH);
    if (!length || length >= MAX_PATH) throw std::runtime_error(unavailable);
    return std::wstring(system, length) + L"\\Npcap\\wpcap.dll";
}

// Load only on explicit Start. Resolve dependencies relative to the trusted
// Npcap directory or System32, without changing the process DLL search path.
HMODULE load_npcap() {
    auto module = LoadLibraryExW(dll_path().c_str(), nullptr,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) throw std::runtime_error(unavailable);
    return module;
}

template<typename T>
T symbol(HMODULE module, const char* name) {
    auto proc = GetProcAddress(module, name);
    if (!proc) throw std::runtime_error("Incomplete Npcap installation. Update or reinstall Npcap.");
    T function;
    static_assert(sizeof(function) == sizeof(proc));
    std::memcpy(&function, &proc, sizeof(function));
    return function;
}
}

rust::Vec<WindowsAdapter> npcap_adapters() {
    // Enumerating via Npcap can request access to the capture driver. Use
    // IP Helper so visiting the GOOSE tab never opens a capture handle.
    if (GetFileAttributesW(dll_path().c_str()) == INVALID_FILE_ATTRIBUTES)
        throw std::runtime_error(unavailable);
    WindowsAdapters local;
    rust::Vec<WindowsAdapter> result;
    for (auto* a = local.first(); a; a = a->Next) {
        if (!a->AdapterName || (a->IfType != IF_TYPE_ETHERNET_CSMACD && a->IfType != IF_TYPE_IEEE80211))
            continue;
        WindowsAdapter item{};
        item.guid = rust::String::lossy(a->AdapterName);
        if (a->FriendlyName) {
            std::u16string label(a->FriendlyName, a->FriendlyName + std::wcslen(a->FriendlyName));
            item.name = rust::String::lossy(label.data(), label.size());
        }
        result.push_back(std::move(item));
    }
    return result;
}

// Use SDK declarations for the ABI only. The reader uniquely owns its
// module and closes the capture handle before unloading the library.
#define NPCAP(name) symbol<decltype(&pcap_##name)>(module.get(), "pcap_" #name)
struct NpcapReader::State {
    std::unique_ptr<std::remove_pointer_t<HMODULE>, decltype(&FreeLibrary)> module{load_npcap(), FreeLibrary};
    std::unique_ptr<pcap_t, decltype(&pcap_close)> handle{nullptr, NPCAP(close)};
    decltype(&pcap_next_ex) next = NPCAP(next_ex);

    State(rust::Str device, rust::Str filter, int32_t snaplen) {
        char error[PCAP_ERRBUF_SIZE]{};
        handle.reset(NPCAP(create)(std::string(device).c_str(), error));
        auto* capture = handle.get();
        if (!capture ||
            NPCAP(set_snaplen)(capture, snaplen) != 0 ||
            NPCAP(set_promisc)(capture, 1) != 0 ||
            NPCAP(set_timeout)(capture, 10) != 0 ||
            NPCAP(set_immediate_mode)(capture, 1) != 0 ||
            NPCAP(activate)(capture) < 0)
            throw std::runtime_error("Cannot open Npcap. Check driver status, capture permissions and adapter state.");
        if (NPCAP(datalink)(capture) != DLT_EN10MB)
            throw std::runtime_error("The selected Npcap adapter does not provide Ethernet frames.");

        auto freecode = NPCAP(freecode);
        bpf_program program{};
        if (NPCAP(compile)(capture, &program, std::string(filter).c_str(), 1, PCAP_NETMASK_UNKNOWN) != 0)
            throw std::runtime_error("Cannot compile GOOSE capture filter.");
        std::unique_ptr<bpf_program, decltype(freecode)> guard(&program, freecode);
        if (NPCAP(setfilter)(capture, &program) != 0)
            throw std::runtime_error("Cannot install GOOSE capture filter.");
        if (NPCAP(setnonblock)(capture, 1, error) != 0)
            throw std::runtime_error("Cannot enable nonblocking Npcap capture.");
    }
};
#undef NPCAP

NpcapReader::NpcapReader(rust::Str device, rust::Str filter, int32_t snaplen)
    : state(std::make_unique<State>(device, filter, snaplen)) {}
NpcapReader::~NpcapReader() = default;

std::unique_ptr<NpcapReader> open_npcap(rust::Str device, rust::Str filter, int32_t snaplen) {
    return std::make_unique<NpcapReader>(device, filter, snaplen);
}

int32_t NpcapReader::read_frame(rust::Slice<uint8_t> buffer) {
    pcap_pkthdr* header = nullptr;
    const u_char* bytes = nullptr;
    int status = state->next(state->handle.get(), &header, &bytes);
    if (status == 0) return 0;
    if (status != 1) throw std::runtime_error("Npcap capture stopped.");
    if (!header || !bytes || !header->caplen || header->caplen != header->len ||
        header->caplen > buffer.size()) return -1;
    std::memcpy(buffer.data(), bytes, header->caplen);
    return static_cast<int32_t>(header->caplen);
}
}
