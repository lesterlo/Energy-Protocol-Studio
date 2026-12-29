cmake_minimum_required(VERSION 3.20)
project(mms_backend LANGUAGES C CXX)

set(BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(CONFIG_INCLUDE_GOOSE_SUPPORT OFF CACHE BOOL "" FORCE)
set(CONFIG_IEC61850_L2_GOOSE OFF CACHE BOOL "" FORCE)
set(CONFIG_IEC61850_L2_SMV OFF CACHE BOOL "" FORCE)
set(CONFIG_IEC61850_R_SMV OFF CACHE BOOL "" FORCE)
set(CONFIG_IEC61850_R_GOOSE OFF CACHE BOOL "" FORCE)
set(CONFIG_IEC61850_SNTP_CLIENT OFF CACHE BOOL "" FORCE)
add_subdirectory(../third_party/libiec61850 upstream EXCLUDE_FROM_ALL)

# Without its WinPcap HAL upstream omits the GOOSE sources on Windows.
# Keep only the in-memory decoder, independent of any capture driver.
if(WIN32)
    target_sources(iec61850 PRIVATE
        ../third_party/libiec61850/src/goose/goose_receiver.c
        ../third_party/libiec61850/src/goose/goose_subscriber.c)
endif()

# Upstream v1.6.3 hardcodes the obtain-file service in stack_config.h.cmake. Disable
# access to the local filestore in the generated configuration only.
set(config "${CMAKE_CURRENT_BINARY_DIR}/upstream/config/stack_config.h")
file(READ "${config}" contents)
string(REPLACE "#define MMS_OBTAIN_FILE_SERVICE 1" "#define MMS_OBTAIN_FILE_SERVICE 0" contents "${contents}")
file(WRITE "${config}" "${contents}")
target_sources(iec61850 PRIVATE mms_upload_cleanup.c)
add_custom_target(mms_archives ALL DEPENDS iec61850 hal)
install(TARGETS iec61850 hal ARCHIVE DESTINATION lib)
