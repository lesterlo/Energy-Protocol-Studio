cmake_minimum_required(VERSION 3.16)
project(bacnet_core LANGUAGES C)

# Portable codecs and per-port MS/TP state machines only. Rust owns I/O.
set(stack "${CMAKE_CURRENT_SOURCE_DIR}/../../../third_party/bacnet-stack/src/bacnet")
set(codecs
  abort.c access_rule.c authentication_factor.c
  authentication_factor_format.c bacaction.c bacaddr.c bacapp.c bacdcode.c
  bacdest.c bacdevobjpropref.c bacerror.c bacint.c baclog.c bacreal.c
  bacstr.c bactext.c bactimevalue.c calendar_entry.c channel_value.c cov.c
  dailyschedule.c datetime.c hostnport.c iam.c ihave.c indtext.c lighting.c
  npdu.c proplist.c reject.c rp.c rpm.c secure_connect.c shed_level.c
  special_event.c timer_value.c timestamp.c weeklyschedule.c whohas.c whois.c
  basic/sys/bigend.c basic/sys/days.c
  datalink/mstp.c datalink/mstptext.c datalink/crc.c datalink/cobs.c)
list(TRANSFORM codecs PREPEND "${stack}/")
add_library(bacnet_core STATIC ${codecs})
target_compile_definitions(bacnet_core PRIVATE BACNET_STACK_STATIC_DEFINE BACDL_NONE MAX_APDU=1476)
target_include_directories(bacnet_core PRIVATE "${stack}/..")
install(TARGETS bacnet_core ARCHIVE DESTINATION lib)
