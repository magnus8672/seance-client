cmake_minimum_required(VERSION 3.28)
project(seance_rdp LANGUAGES C CXX)
if(NOT WIN32)
  message(FATAL_ERROR "The initial native adapter currently targets Windows.")
endif()
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>DLL" CACHE STRING "" FORCE)
set(WITH_CLIENT OFF CACHE BOOL "" FORCE)
set(WITH_SERVER OFF CACHE BOOL "" FORCE)
set(WITH_SAMPLE OFF CACHE BOOL "" FORCE)
set(WITH_WINPR_TOOLS OFF CACHE BOOL "" FORCE)
set(WITH_FFMPEG OFF CACHE BOOL "" FORCE)
set(WITH_SWSCALE OFF CACHE BOOL "" FORCE)
set(WITH_MEDIA_FOUNDATION OFF CACHE BOOL "" FORCE)
set(WITH_OPENH264 ON CACHE BOOL "" FORCE)
set(WITH_MANPAGES OFF CACHE BOOL "" FORCE)
set(WITH_KRB5 OFF CACHE BOOL "" FORCE)
set(WITH_SMARTCARD_EMULATE OFF CACHE BOOL "" FORCE)
set(WITH_SMARTCARD_INSPECT OFF CACHE BOOL "" FORCE)
set(WITH_NATIVE_SSPI ON CACHE BOOL "" FORCE)
set(WITH_SERVER_CHANNELS OFF CACHE BOOL "" FORCE)
set(WITH_CHANNELS ON CACHE BOOL "" FORCE)
set(WITH_CLIENT_COMMON ON CACHE BOOL "" FORCE)
set(WITH_CLIENT_CHANNELS ON CACHE BOOL "" FORCE)
set(CHANNEL_DRDYNVC ON CACHE BOOL "" FORCE)
set(CHANNEL_RDPGFX ON CACHE BOOL "" FORCE)
set(CHANNEL_RDPSND ON CACHE BOOL "" FORCE)
set(CHANNEL_RDPDR ON CACHE BOOL "" FORCE)
set(CHANNEL_SMARTCARD ON CACHE BOOL "" FORCE)
set(WITH_WINMM OFF CACHE BOOL "" FORCE)
foreach(channel AINPUT AUDIN CLIPRDR DISP DRIVE ECHO ENCOMSP GEOMETRY LOCATION PARALLEL PRINTER RAIL RDPECAM RDPEAR RDPEI RDPEMSC RDPEWA REMDESK SERIAL SSHAGENT TELEMETRY TSMF URBDRC VIDEO)
  set(CHANNEL_${channel} OFF CACHE BOOL "" FORCE)
endforeach()
include(FetchContent)
find_package(OpenSSL REQUIRED)
# Upstream's finder otherwise selects vcpkg's Debug library in a multi-config build.
set(OPENH264_LIBRARY "${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/lib/openh264.lib" CACHE FILEPATH "" FORCE)
FetchContent_Declare(freerdp
  GIT_REPOSITORY https://github.com/FreeRDP/FreeRDP.git
  GIT_TAG 63b948ca5cb94307fd5444ee6e73927a41ccdab4
  GIT_SHALLOW FALSE
)
FetchContent_MakeAvailable(freerdp)
find_package(Git REQUIRED)
set(limits_patch "${CMAKE_CURRENT_SOURCE_DIR}/allocation-limits.patch")
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check "${limits_patch}"
  WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" RESULT_VARIABLE already_patched OUTPUT_QUIET ERROR_QUIET)
if(NOT already_patched EQUAL 0)
  execute_process(COMMAND "${GIT_EXECUTABLE}" apply "${limits_patch}"
    WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
endif()
set(audio_patch "${CMAKE_CURRENT_SOURCE_DIR}/audio-limits.patch")
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check "${audio_patch}"
  WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" RESULT_VARIABLE audio_patched OUTPUT_QUIET ERROR_QUIET)
if(NOT audio_patched EQUAL 0)
  execute_process(COMMAND "${GIT_EXECUTABLE}" apply "${audio_patch}"
    WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
endif()
add_library(seance-rdp SHARED bridge.c audio.c smartcard.c)
set(smartcard_patch "${CMAKE_CURRENT_SOURCE_DIR}/smartcard-limits.patch")
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check --unidiff-zero "${smartcard_patch}"
  WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" RESULT_VARIABLE smartcard_patched OUTPUT_QUIET ERROR_QUIET)
if(NOT smartcard_patched EQUAL 0)
  execute_process(COMMAND "${GIT_EXECUTABLE}" apply --unidiff-zero "${smartcard_patch}"
    WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
endif()
set(rdpdr_patch "${CMAKE_CURRENT_SOURCE_DIR}/rdpdr-limits.patch")
execute_process(COMMAND "${GIT_EXECUTABLE}" apply --reverse --check "${rdpdr_patch}"
  WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" RESULT_VARIABLE rdpdr_patched OUTPUT_QUIET ERROR_QUIET)
if(NOT rdpdr_patched EQUAL 0)
  execute_process(COMMAND "${GIT_EXECUTABLE}" apply "${rdpdr_patch}"
    WORKING_DIRECTORY "${freerdp_SOURCE_DIR}" COMMAND_ERROR_IS_FATAL ANY)
endif()
target_compile_definitions(seance-rdp PRIVATE FREERDP_EXPORTS)
target_include_directories(seance-rdp PRIVATE
  ${freerdp_SOURCE_DIR}/include ${freerdp_BINARY_DIR}/include
  ${freerdp_SOURCE_DIR}/winpr/include ${freerdp_BINARY_DIR}/winpr/include)
target_link_libraries(seance-rdp PRIVATE freerdp-client freerdp winpr winmm credui cryptui crypt32 OpenSSL::SSL OpenSSL::Crypto)
set_target_properties(seance-rdp PROPERTIES RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/bin"
  ARCHIVE_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/bin")
add_executable(seance-rdp-tests tests.c audio.c smartcard.c)
target_compile_definitions(seance-rdp-tests PRIVATE FREERDP_EXPORTS)
target_include_directories(seance-rdp-tests PRIVATE
  ${freerdp_SOURCE_DIR} ${freerdp_SOURCE_DIR}/include ${freerdp_BINARY_DIR}/include
  ${freerdp_SOURCE_DIR}/winpr/include ${freerdp_BINARY_DIR}/winpr/include)
target_link_libraries(seance-rdp-tests PRIVATE freerdp-client freerdp winpr winmm credui cryptui crypt32 OpenSSL::SSL OpenSSL::Crypto)
enable_testing()
add_test(NAME native-rdp-policy-and-frames COMMAND seance-rdp-tests)
add_executable(seance-rdp-audio-tests audio-tests.c)
target_compile_definitions(seance-rdp-audio-tests PRIVATE FREERDP_EXPORTS)
target_include_directories(seance-rdp-audio-tests PRIVATE
  ${freerdp_SOURCE_DIR}/include ${freerdp_BINARY_DIR}/include
  ${freerdp_SOURCE_DIR}/winpr/include ${freerdp_BINARY_DIR}/winpr/include)
target_link_libraries(seance-rdp-audio-tests PRIVATE freerdp-client freerdp winpr OpenSSL::SSL OpenSSL::Crypto)
add_test(NAME native-rdp-audio-playback COMMAND seance-rdp-audio-tests)
add_executable(seance-rdp-smartcard-tests smartcard-tests.c)
target_compile_definitions(seance-rdp-smartcard-tests PRIVATE FREERDP_EXPORTS)
target_include_directories(seance-rdp-smartcard-tests PRIVATE
  ${freerdp_SOURCE_DIR}/include ${freerdp_BINARY_DIR}/include
  ${freerdp_SOURCE_DIR}/winpr/include ${freerdp_BINARY_DIR}/winpr/include)
target_link_libraries(seance-rdp-smartcard-tests PRIVATE freerdp-client freerdp winpr credui cryptui crypt32 OpenSSL::SSL OpenSSL::Crypto)
add_test(NAME native-rdp-smartcard-prompts COMMAND seance-rdp-smartcard-tests)
file(MAKE_DIRECTORY "${CMAKE_BINARY_DIR}/bin/rdp-licenses")
configure_file("${freerdp_SOURCE_DIR}/LICENSE" "${CMAKE_BINARY_DIR}/bin/rdp-licenses/FreeRDP-LICENSE" COPYONLY)
foreach(package openh264 openssl zlib)
  configure_file("${VCPKG_INSTALLED_DIR}/${VCPKG_TARGET_TRIPLET}/share/${package}/copyright"
    "${CMAKE_BINARY_DIR}/bin/rdp-licenses/${package}-copyright" COPYONLY)
endforeach()
configure_file(README.md "${CMAKE_BINARY_DIR}/bin/rdp-licenses/Seance-adapter-README.md" COPYONLY)
