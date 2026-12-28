#pragma once
#include "iec61850_server.h"
#include <memory>
#include <mutex>
#include <string>
#include <vector>
#include "rust/cxx.h"

namespace mms {
class Server final {
    mutable std::mutex lock;
    std::vector<std::string> log;
    std::string deny;
    uint32_t delay = 0;
    DataAttribute* mag = nullptr;
    std::unique_ptr<IedModel, decltype(&IedModel_destroy)> model{IedModel_create("Synthetic"), IedModel_destroy};
    std::unique_ptr<sIedServer, decltype(&IedServer_destroy)> server{nullptr, IedServer_destroy};

public:
    Server(uint16_t, bool, bool);
    rust::Vec<rust::String> access() const;
    void access_policy(rust::Str, uint32_t);
    void update(float) noexcept;
    ~Server();
};

std::unique_ptr<Server> start_fixture(uint16_t, bool, bool);
}
