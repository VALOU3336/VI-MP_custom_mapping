# vimp.asi: the client, with VI:MP's own base in the game (host/) inside it.
#   cmake -S client -B build/client -A x64
#   cmake --build build/client --config Release
cmake_minimum_required(VERSION 3.21)
project(vimp C CXX RC)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")
add_compile_definitions(NOMINMAX WIN32_LEAN_AND_MEAN _CRT_SECURE_NO_WARNINGS)
# The commit this vimp.asi comes from, for its log's first lines (taken when cmake configures).
execute_process(COMMAND git rev-parse --short HEAD WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
                OUTPUT_VARIABLE VIMP_COMMIT OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
execute_process(COMMAND git status --porcelain --untracked-files=no WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
                OUTPUT_VARIABLE VIMP_DIRTY OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
if(NOT VIMP_COMMIT)
  set(VIMP_COMMIT "unknown")
endif()
if(VIMP_DIRTY)
  set(VIMP_COMMIT "${VIMP_COMMIT}+changes")
endif()
add_compile_definitions(VIMP_COMMIT="${VIMP_COMMIT}")

# Optional: dev=1 and observe=1 ini defaults (mirror still off). Official builds leave OFF; sync testing: -DVIMP_TEST_BUILD=ON
option(VIMP_TEST_BUILD "When ON, dev and observe default to 1 in vimp.ini if unset" OFF)
if(VIMP_TEST_BUILD)
  add_compile_definitions(VIMP_TEST_BUILD=1)
endif()

# Isolated two-client QA only. Not set in release.yml; does not change protocol support.
option(VIMP_EXPERIMENTAL_HANDHELD_PHONE "Test remote handheld phone rendering on the supported game build" OFF)

# vimp.asi's version resource (version.rc.in), from cli/Cargo.toml's version: the one the release is tagged with.
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../cli/Cargo.toml" VIMP_VERSION_LINE REGEX "^version *= *\"[^\"]+\"" LIMIT_COUNT 1)
string(REGEX REPLACE "^version *= *\"([^\"]+)\".*" "\\1" VIMP_VERSION "${VIMP_VERSION_LINE}")
if(NOT VIMP_VERSION MATCHES "^([0-9]+)\\.([0-9]+)\\.([0-9]+)")
  message(FATAL_ERROR "no version in cli/Cargo.toml")
endif()
set(VIMP_VERSION_COMMA "${CMAKE_MATCH_1},${CMAKE_MATCH_2},${CMAKE_MATCH_3},0")
if(VIMP_VERSION MATCHES "-")
  set(VIMP_VERSION_FLAGS "0x2L")  # VS_FF_PRERELEASE
else()
  set(VIMP_VERSION_FLAGS "0x0L")
endif()
configure_file(version.rc.in "${CMAKE_CURRENT_BINARY_DIR}/gen/version.rc" @ONLY)

# The base that joins the client to the game (host/): the game image, its natives, the script thread, input, overlay and
# spawning. MinHook puts its hooks in; the client's own hooks use the same copy.
include(FetchContent)
FetchContent_Declare(minhook
  GIT_REPOSITORY https://github.com/TsudaKageyu/minhook.git
  GIT_TAG 9fbd087432700d73fc571118d6a9697a36443d88)  # v1.3.3
FetchContent_GetProperties(minhook)
if(NOT minhook_POPULATED)
  FetchContent_Populate(minhook)  # v1.3.3 has no CMake build of its own
endif()
add_library(minhook STATIC
  "${minhook_SOURCE_DIR}/src/buffer.c" "${minhook_SOURCE_DIR}/src/hook.c" "${minhook_SOURCE_DIR}/src/trampoline.c"
  "${minhook_SOURCE_DIR}/src/hde/hde64.c")
target_include_directories(minhook PUBLIC "${minhook_SOURCE_DIR}/include")
set(HOST_PARTS host/overlay.cpp host/console.cpp host/trace.cpp host/input.cpp host/spawn.cpp)
add_library(vimp_host STATIC host/core.cpp ${HOST_PARTS})
target_link_libraries(vimp_host PUBLIC minhook psapi)
target_compile_options(vimp_host PRIVATE /W4 /EHa /utf-8)  # /EHa: it guards the game's faults with __try

# xinput1_4.dll, for a layer that loads no mods by itself (host/loader.cpp), and the ViceHook.dll that only VI:MP's
# older launchers and macOS app still ask for (host/compat_vicehook.cpp). In folders of their own: a test beside an
# xinput1_4.dll would load it in place of Windows'.
add_library(vimp_loader SHARED host/loader.cpp host/xinput1_4.def)
set_target_properties(vimp_loader PROPERTIES OUTPUT_NAME xinput1_4
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/$<CONFIG>/loader")
add_library(vimp_compat SHARED host/compat_vicehook.cpp)
set_target_properties(vimp_compat PROPERTIES OUTPUT_NAME ViceHook
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/$<CONFIG>/compat")
target_compile_options(vimp_loader PRIVATE /W4 /utf-8)
target_compile_options(vimp_compat PRIVATE /W4 /utf-8)

# The host without the game (host/tests). host_selftest also takes the game's exe, to check the native scan against it.
add_executable(host_selftest host/tests/selftest.cpp ${HOST_PARTS})
target_link_libraries(host_selftest PRIVATE minhook psapi)
add_executable(host_overlay_test host/tests/overlaytest.cpp)
add_executable(host_nativelock_test host/tests/nativelocktest.cpp)
foreach(host_test IN ITEMS host_selftest host_overlay_test host_nativelock_test)
  target_compile_options(${host_test} PRIVATE /EHa /utf-8)
endforeach()

# The resources' client scripts run on CfxLua (MIT): Lua 5.4 with FiveM's syntax and vectors, the
# `luaglm-548` branch of citizenfx/lua, built with FiveM's options (as third_party/mlua-sys/build does
# for the server). It is C++; cfxlua_c.cpp gives its API C linkage.
set(CFXLUA_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/cfxlua")
add_library(lua54 STATIC "${CFXLUA_DIR}/cfxlua_c.cpp")
target_include_directories(lua54 PUBLIC "${CFXLUA_DIR}")
target_include_directories(lua54 PRIVATE "${CFXLUA_DIR}/libs/glm")
target_compile_definitions(lua54 PUBLIC LUA_USE_LONGJMP LUA_COMPAT_MATHLIB LUA_SANDBOX LUA_C99_MATHLIB
  GRIT_POWER_COMPOUND GRIT_POWER_INTABLE GRIT_POWER_TABINIT GRIT_POWER_SAFENAV GRIT_POWER_CCOMMENT GRIT_POWER_DEFER_OLD
  GRIT_POWER_JOAAT GRIT_POWER_EACH GRIT_POWER_WOW GRIT_POWER_CHRONO GRIT_COMPAT_IPAIRS GRIT_POWER_BLOB)
target_compile_definitions(lua54 PRIVATE MAKE_LIB GLM_ENABLE_EXPERIMENTAL GLM_FORCE_INLINE GLM_FORCE_Z_UP
  GLM_FORCE_DEFAULT_ALIGNED_GENTYPES GLM_FORCE_SSE2)
target_compile_options(lua54 PRIVATE /W0 /bigobj /EHsc)

# The scripts' preludes are the server's (server/src/prelude.lua, then prelude_compat.lua), each
# embedded as a string: kPreludeLua and kPreludeCompatLua.
function(embed_text SRC NAME VAR)
  set(OUT_H "${CMAKE_CURRENT_BINARY_DIR}/gen/${NAME}.h")
  file(READ "${SRC}" TEXT)
  string(LENGTH "${TEXT}" LEN)
  set(OUT "// Generated from ${SRC} by CMake. Do not edit.
#pragma once
static const char ${VAR}[] =
")
  set(POS 0)
  while(POS LESS LEN)
    string(SUBSTRING "${TEXT}" ${POS} 8000 PIECE)
    string(APPEND OUT "R\"VIMPLUA(${PIECE})VIMPLUA\"
")
    math(EXPR POS "${POS} + 8000")
  endwhile()
  string(APPEND OUT ";
")
  file(WRITE "${OUT_H}.tmp" "${OUT}")
  configure_file("${OUT_H}.tmp" "${OUT_H}" COPYONLY)
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${SRC}")
endfunction()
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/prelude.lua" prelude_lua kPreludeLua)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/prelude_compat.lua" prelude_compat_lua kPreludeCompatLua)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/prelude_runtimes.lua" prelude_runtimes_lua kPreludeRuntimesLua)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/profiler.html" profiler_html kProfilerHtml)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/js_api.js" js_api_js kJsApi)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/js_client.js" js_client_js kJsClient)
embed_text("${CMAKE_CURRENT_SOURCE_DIR}/joincard.html" joincard_html kJoinCardHtml)

option(VIMP_JS "Build vimp.asi with JavaScript for client scripts (V8)" OFF)
set(V8_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/v8" CACHE PATH "V8 13.0 folder (tools/fetch-v8.ps1)")
if(VIMP_JS)
  if(NOT EXISTS "${V8_DIR}/include/v8.h")
    message(FATAL_ERROR "V8 not found in ${V8_DIR}: run tools/fetch-v8.ps1 (or set -DV8_DIR)")
  endif()
  set_source_files_properties(js.cpp PROPERTIES COMPILE_OPTIONS "/std:c++20;/Zc:__cplusplus"
    COMPILE_DEFINITIONS "V8_COMPRESS_POINTERS;V8_31BIT_SMIS_ON_64BIT_ARCH;V8_ENABLE_SANDBOX")
  file(GLOB V8_FILES "${V8_DIR}/bin/*")
endif()
option(VIMP_CSHARP "Build vimp.asi with C# for client scripts (.NET)" OFF)
find_program(DOTNET_EXE dotnet)
if(VIMP_CSHARP)
  # vimp-cs.exe: the process client C# runs in, which cs.cpp starts and locks up.
  add_executable(vimp_cs WIN32 cs_host.cpp)
  target_compile_options(vimp_cs PRIVATE /W4 /EHsc /utf-8)
  target_link_options(vimp_cs PRIVATE /ENTRY:wmainCRTStartup)
  set_target_properties(vimp_cs PROPERTIES OUTPUT_NAME vimp-cs RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/$<CONFIG>/cs")
endif()
function(vimp_use_cs TARGET)
  if(NOT VIMP_CSHARP)
    return()
  endif()
  target_sources(${TARGET} PRIVATE cs.cpp)
  target_compile_definitions(${TARGET} PRIVATE VIMP_CSHARP)
  set_source_files_properties(cs.cpp PROPERTIES COMPILE_OPTIONS "/std:c++20")
  add_dependencies(${TARGET} vimp_cs)
  if(DOTNET_EXE)
    add_custom_command(TARGET ${TARGET} POST_BUILD
      COMMAND "${DOTNET_EXE}" build "${CMAKE_CURRENT_SOURCE_DIR}/../dotnet/CitizenFX.Core.Client" -c Release -nologo -v q
              -o "$<TARGET_FILE_DIR:${TARGET}>/cs"
      VERBATIM)
  else()
    message(WARNING "VIMP_CSHARP: dotnet not found; build dotnet/CitizenFX.Core.Client into a cs folder beside vimp.asi")
  endif()
endfunction()

function(vimp_use_js TARGET)
  if(NOT VIMP_JS)
    return()
  endif()
  target_sources(${TARGET} PRIVATE js.cpp)
  target_compile_definitions(${TARGET} PRIVATE VIMP_JS)
  target_include_directories(${TARGET} SYSTEM PRIVATE "${V8_DIR}/include")
  target_link_libraries(${TARGET} PRIVATE "${V8_DIR}/lib/v8.dll.lib" "${V8_DIR}/lib/v8_libplatform.dll.lib" delayimp)
  target_link_options(${TARGET} PRIVATE /DELAYLOAD:v8.dll /DELAYLOAD:v8_libplatform.dll)
  add_custom_command(TARGET ${TARGET} POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_FILE_DIR:${TARGET}>/v8"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different ${V8_FILES} "$<TARGET_FILE_DIR:${TARGET}>/v8"
    VERBATIM)
endfunction()

# libopus (BSD-3-Clause) for the voice chat, built from source: tools/fetch-opus.ps1 puts it in
# third_party/opus.
set(OPUS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/opus" CACHE PATH "libopus 1.5 source folder")
if(NOT EXISTS "${OPUS_DIR}/include/opus.h")
  message(FATAL_ERROR "libopus not found in ${OPUS_DIR}: run tools/fetch-opus.ps1 (or set -DOPUS_DIR)")
endif()
set(OPUS_BUILD_SHARED_LIBRARY OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_TESTING OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_PROGRAMS OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_PKG_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_CMAKE_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
set(OPUS_STATIC_RUNTIME ON CACHE BOOL "" FORCE)
add_subdirectory("${OPUS_DIR}" opus EXCLUDE_FROM_ALL)

# The pause menu's layout builder, from modsdk (MIT, third_party/modsdk).
set(MODSDK_DIR "${CMAKE_CURRENT_SOURCE_DIR}/third_party/modsdk")
set(MODSDK_MENU "${MODSDK_DIR}/rbf.cpp" "${MODSDK_DIR}/pause_menu.cpp")

set(FRAME_CAPTURE_SOURCES frame_capture.cpp shot_jpeg.cpp)
add_library(vimp SHARED vimp.cpp trace.cpp scripts.cpp script_sandbox.cpp nui.cpp nui_surface.cpp nui_frame.cpp page_texture.cpp dui_surface.cpp ${FRAME_CAPTURE_SOURCES} mouseblock.cpp syscursor.cpp native_prompts.cpp native_blip_names.cpp native_interactions.cpp voice.cpp pausemenu.cpp ${MODSDK_MENU} ui_fonts.rc
            "${CMAKE_CURRENT_BINARY_DIR}/gen/version.rc")
target_sources(vimp PRIVATE gamehost/host.cpp gamehost/lifecycle.cpp gamehost/natives.cpp gamehost/renderer.cpp
  gamehost/runtime.cpp gamehost/spawn.cpp gamehost/script_cells.cpp gamehost/vehicle.cpp gamehost/entities.cpp
  gamehost/ped.cpp gamehost/camera.cpp)
target_include_directories(vimp PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/gen")
add_executable(bonepreview_test bonepreview_test.cpp)
add_executable(gamehost_contract_test gamehost_contract_test.cpp gamehost/host.cpp)
target_compile_options(gamehost_contract_test PRIVATE /W4 /EHsc /utf-8)
foreach(gamehost_test IN ITEMS gamehost_gamepad_test gamehost_runtime_test gamehost_presentation_test)
  add_executable(${gamehost_test} ${gamehost_test}.cpp)
  target_compile_options(${gamehost_test} PRIVATE /W4 /EHsc /utf-8)
endforeach()
# Exercise the production adapters against the actual SDK declarations with recording stubs, not a running game.
add_executable(gamehost_adapter_test gamehost_adapter_test.cpp
  gamehost/lifecycle.cpp gamehost/renderer.cpp gamehost/natives.cpp
  gamehost/spawn.cpp gamehost/runtime.cpp)
target_compile_options(gamehost_adapter_test PRIVATE /W4 /EHsc /utf-8)
foreach(domain IN ITEMS camera ped)
  if(domain STREQUAL "camera")
    set(domain_test gamehost_camera_adapter_test)
  else()
    set(domain_test gamehost_ped_test)
  endif()
  add_executable(${domain_test} ${domain_test}.cpp gamehost/${domain}.cpp)
  target_compile_options(${domain_test} PRIVATE /W4 /EHsc /utf-8)
endforeach()
target_link_libraries(vimp PRIVATE vimp_host ws2_32 lua54 opus winmm shcore windowscodecs ole32)
target_compile_options(vimp PRIVATE /W4 /EHsc /utf-8)
target_compile_definitions(vimp PRIVATE VIMP_VERSION_STR="${VIMP_VERSION}")
if(VIMP_EXPERIMENTAL_HANDHELD_PHONE)
  target_compile_definitions(vimp PRIVATE VIMP_EXPERIMENTAL_HANDHELD_PHONE=1)
endif()

set_target_properties(vimp PROPERTIES SUFFIX ".asi")
vimp_use_js(vimp)
vimp_use_cs(vimp)

# vimp_stream.dll: the server's streamed files (stream/ folders of resources), for the game layer's mods folder, which
# loads it before the game reads its first file (vimp_stream.cpp). VISE's vise-vfs Layer 2, MIT: third_party/vise_vfs.
set(VISE_VFS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/third_party/vise_vfs")
add_library(map_categories STATIC map_categories.cpp map_heap.cpp map_hooks.cpp map_text.cpp map_tooltip.cpp map_tint.cpp
            third_party/vise_map/map_rows.cpp
            "${VISE_VFS_DIR}/hook_memory.cpp" "${VISE_VFS_DIR}/thread_suspend.cpp")
target_include_directories(map_categories PRIVATE "${VISE_VFS_DIR}" "${VISE_VFS_DIR}/include")
target_compile_features(map_categories PRIVATE cxx_std_20)
target_compile_options(map_categories PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(vimp PRIVATE map_categories)
add_executable(map_catalog_test map_catalog_test.cpp)
target_compile_features(map_catalog_test PRIVATE cxx_std_20)
target_compile_options(map_catalog_test PRIVATE /W4 /EHsc /utf-8)
add_library(vimp_stream SHARED vimp_stream.cpp "${VISE_VFS_DIR}/stream_hook.cpp" "${VISE_VFS_DIR}/hook_memory.cpp"
            "${VISE_VFS_DIR}/thread_suspend.cpp")
target_include_directories(vimp_stream PRIVATE "${VISE_VFS_DIR}" "${VISE_VFS_DIR}/include")
target_compile_definitions(vimp_stream PRIVATE UNICODE _UNICODE WIN32_LEAN_AND_MEAN NOMINMAX)
target_compile_features(vimp_stream PRIVATE cxx_std_20)
target_compile_options(vimp_stream PRIVATE /W4 /permissive- /EHsc /utf-8)
# texture_pools_test: texture_pools.h (a server's texture banks) against a made-up game image, no game.
add_executable(texture_pools_test texture_pools_test.cpp)
target_compile_definitions(texture_pools_test PRIVATE UNICODE _UNICODE WIN32_LEAN_AND_MEAN NOMINMAX)
target_compile_features(texture_pools_test PRIVATE cxx_std_20)
target_compile_options(texture_pools_test PRIVATE /W4 /permissive- /EHsc /utf-8)

# wire_test: the C++ protocol (wire.h) against a real vimp-server, no game (see wire_test.cpp).
add_executable(wire_test wire_test.cpp)
add_executable(deformation_test deformation_test.cpp)
target_compile_options(deformation_test PRIVATE /W4 /EHsc /utf-8)
add_executable(tuningsync_test tuningsync_test.cpp)
target_compile_options(tuningsync_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(wire_test PRIVATE ws2_32)
target_compile_options(wire_test PRIVATE /W4 /EHsc /utf-8)
# The tests that join a real server say this version in their HELLO, as vimp.asi does: a server with
# vimp_min_client_version (its own version by default) turns one that says none or an older one away.
target_compile_definitions(wire_test PRIVATE VIMP_VERSION_STR="${VIMP_VERSION}")

# follow_test: replays a recording through follow.h (how a remote ped follows its poses), no game.
add_executable(follow_test follow_test.cpp)
target_compile_options(follow_test PRIVATE /W4 /EHsc /utf-8)

# pushask_test: pushask.h (when pushing a vehicle no one drives asks the server for it), no game.
add_executable(pushask_test pushask_test.cpp)
target_compile_options(pushask_test PRIVATE /W4 /EHsc /utf-8)

# propshare_test: propshare.h (props of scripts for everyone: messages, when one is told, how a copy moves), no game.
add_executable(propshare_test propshare_test.cpp)
target_compile_options(propshare_test PRIVATE /W4 /EHsc /utf-8)

# interp_test: interp.h (the curve a copy is drawn on between poses) against a recorded walk, no game.
add_executable(interp_test interp_test.cpp)
target_compile_options(interp_test PRIVATE /W4 /EHsc /utf-8)

# netlost_test: netlost.h (the connection-lost box and its countdown), no game.
add_executable(netlost_test netlost_test.cpp)
target_compile_options(netlost_test PRIVATE /W4 /EHsc /utf-8)

# filecache_test: filecache.h (the resource cache on disk: SHA-256, the layout, only a right file read back), no game.
add_executable(filecache_test filecache_test.cpp)
target_compile_options(filecache_test PRIVATE /W4 /EHsc /utf-8)

# loadscreen_test: loadscreen.h (the server's loading screen: the marker, the launcher's folder, when it closes), no game.
add_executable(loadscreen_test loadscreen_test.cpp)
target_compile_options(loadscreen_test PRIVATE /W4 /EHsc /utf-8)

# joincard_test: joincard.h (the card of presentCard: its pieces, the answer, what comes late), no game.
add_executable(joincard_test joincard_test.cpp)
target_compile_options(joincard_test PRIVATE /W4 /EHsc /utf-8)

# sessionseal_test: sessionseal.h (X25519, HMAC-SHA256, the session key and the wrapped file key), no game.
add_executable(sessionseal_test sessionseal_test.cpp)
target_compile_options(sessionseal_test PRIVATE /W4 /EHsc /utf-8)

# Plate engine adapter and two simulated vehicle owners, without starting the game.
add_executable(localplate_test localplate_test.cpp)
target_compile_options(localplate_test PRIVATE /W4 /EHsc /utf-8)
add_executable(platesync_test platesync_test.cpp)
target_compile_options(platesync_test PRIVATE /W4 /EHsc /utf-8)

# signtext_test: signtext.h (the number on a police car) over a made-up item list, no game.
add_executable(signtext_test signtext_test.cpp)
target_compile_options(signtext_test PRIVATE /W4 /EHsc /utf-8)

# mapper_test: mapper.h (map files of resources: .rmp and IMZ, props made and removed by distance), no game.
add_executable(mapper_test mapper_test.cpp)
target_compile_options(mapper_test PRIVATE /W4 /EHsc /utf-8)

# Standalone inspection of authored RMP layouts: no GTA, hooks or asset archives.
add_executable(map_preview EXCLUDE_FROM_ALL ../tools/map_preview.cpp)
target_compile_options(map_preview PRIVATE /W4 /EHsc /utf-8)

# serverkeys_test: serverkeys.h (per-server keys: HMAC-SHA256, the key for a server, what HELLO says), no game.
add_executable(serverkeys_test serverkeys_test.cpp)
target_compile_options(serverkeys_test PRIVATE /W4 /EHsc /utf-8)

# integrity_test: integrity.h (the report of the game's program files: places, the wire layout, SHA-256 in pieces), no game.
add_executable(integrity_test integrity_test.cpp)
target_compile_options(integrity_test PRIVATE /W4 /EHsc /utf-8)

# roster_test: roster.h (the server's list of every player and the player list made of it), no game.
add_executable(roster_test roster_test.cpp)
target_compile_options(roster_test PRIVATE /W4 /EHsc /utf-8)

add_executable(colshape_test colshape_test.cpp)
target_compile_options(colshape_test PRIVATE /W4 /EHsc /utf-8)

# globalblips.h: atomic, bounded global position snapshots and map-blip transitions, no game.
add_executable(globalblips_test globalblips_test.cpp)
target_compile_options(globalblips_test PRIVATE /W4 /EHsc /utf-8)

# personal_test: personal.h (the player's own pages and themes: the folder, the colours, the feed), no game.
add_executable(personal_test personal_test.cpp)
target_compile_options(personal_test PRIVATE /W4 /EHsc /utf-8)

# serverlist_test: serverlist.h (the in-game server list as text), no game.
add_executable(serverlist_test serverlist_test.cpp)
target_compile_options(serverlist_test PRIVATE /W4 /EHsc /utf-8)

# rbf_test, pause_menu_test: the pause menu's layout builder (third_party/modsdk), no game. VIMP_SAMPLE_PAUSE_MENU
# may name the game's pause_menu_main layout, extracted from your own copy, for the full build test.
add_executable(rbf_test rbf_test.cpp)
target_compile_options(rbf_test PRIVATE /W4 /EHsc /utf-8)
add_executable(pause_menu_test pause_menu_test.cpp)
target_compile_options(pause_menu_test PRIVATE /W4 /EHsc /utf-8)
# pausemenu_lang_test: the entries' words in each language of the game, no game.
add_executable(pausemenu_lang_test pausemenu_lang_test.cpp)
target_compile_options(pausemenu_lang_test PRIVATE /W4 /EHsc /utf-8)

# serverui_test: serverui.h (the parts of the built-in interface a server turns off), no game.
add_executable(serverui_test serverui_test.cpp)
target_compile_options(serverui_test PRIVATE /W4 /EHsc /utf-8)

# syncrates_test: syncrates.h (how many times a second each kind of sync data goes, as the server says), no game.
add_executable(syncrates_test syncrates_test.cpp)
target_compile_options(syncrates_test PRIVATE /W4 /EHsc /utf-8)

# anim_test: the animation sync's pure decisions (anim.h: motion, jumps, getting in and out, seats, wire data), no game.
add_executable(anim_test anim_test.cpp)
target_compile_options(anim_test PRIVATE /W4 /EHsc /utf-8)

# gait_test: the gait from the buttons and the speed, a running copy's order horizon (gait.h), no game.
add_executable(gait_test gait_test.cpp)
target_compile_options(gait_test PRIVATE /W4 /EHsc /utf-8)

# taskgate_test: which remote copies are given no new order (taskgate.h), no game.
add_executable(taskgate_test taskgate_test.cpp)
target_compile_options(taskgate_test PRIVATE /W4 /EHsc /utf-8)

# crouch_test: crouching told by the head's height (crouch.h), no game.
add_executable(crouch_test crouch_test.cpp)
target_compile_options(crouch_test PRIVATE /W4 /EHsc /utf-8)

# throwsync_test: a thrown or fired projectile seen flying (throwsync.h), no game.
add_executable(throwsync_test throwsync_test.cpp)
target_compile_options(throwsync_test PRIVATE /W4 /EHsc /utf-8)

# scriptpeds_test: whose the peds of CreatePed are, how many, and their animation's parameters (scriptpeds.h), no game.
add_executable(scriptpeds_test scriptpeds_test.cpp)
target_compile_options(scriptpeds_test PRIVATE /W4 /EHsc /utf-8)

# npcowner_test: whose game makes the people where two players meet (npcowner.h), no game.
add_executable(npcowner_test npcowner_test.cpp)
target_compile_options(npcowner_test PRIVATE /W4 /EHsc /utf-8)

# burst_test: automatic fire at its real rate (burst.h), no game.
add_executable(burst_test burst_test.cpp)
target_compile_options(burst_test PRIVATE /W4 /EHsc /utf-8)

# look_test: where a player looks, for its copy's head (look.h), no game.
add_executable(look_test look_test.cpp)
target_compile_options(look_test PRIVATE /W4 /EHsc /utf-8)

# grime_test: wet and bloody clothes (grime.h), no game.
add_executable(grime_test grime_test.cpp)
target_compile_options(grime_test PRIVATE /W4 /EHsc /utf-8)

# typing_test: the typing dots on name tags (typing.h), no game.
add_executable(typing_test typing_test.cpp)
target_compile_options(typing_test PRIVATE /W4 /EHsc /utf-8)

# ride_test: standing on something that moves (ride.h), no game.
add_executable(ride_test ride_test.cpp)
target_compile_options(ride_test PRIVATE /W4 /EHsc /utf-8)

# indoors_test: rooms and interiors (indoors.h), no game.
add_executable(indoors_test indoors_test.cpp)
target_compile_options(indoors_test PRIVATE /W4 /EHsc /utf-8)

# moved_test: loose objects a player moves (moved.h), no game.
add_executable(moved_test moved_test.cpp)
target_compile_options(moved_test PRIVATE /W4 /EHsc /utf-8)

# tow_test: towing a trailer (tow.h), no game.
add_executable(tow_test tow_test.cpp)
target_compile_options(tow_test PRIVATE /W4 /EHsc /utf-8)

# trains_test: the game's trains, the same for everyone (trains.h), no game.
add_executable(trains_test trains_test.cpp)
target_compile_options(trains_test PRIVATE /W4 /EHsc /utf-8)

# alarm_test: which car's alarm sounds (alarm.h), no game.
add_executable(alarm_test alarm_test.cpp)
target_compile_options(alarm_test PRIVATE /W4 /EHsc /utf-8)

# fuel_test: the petrol in a shared vehicle (fuel.h), no game.
add_executable(fuel_test fuel_test.cpp)
target_compile_options(fuel_test PRIVATE /W4 /EHsc /utf-8)

# drivetrain_test: a vehicle's engine and gearbox readings (drivetrain.h), no game.
add_executable(drivetrain_test drivetrain_test.cpp)
target_compile_options(drivetrain_test PRIVATE /W4 /EHsc /utf-8)

# blast_test: an explosion that throws our ped (blast.h), no game.
add_executable(blast_test blast_test.cpp)
target_compile_options(blast_test PRIVATE /W4 /EHsc /utf-8)

# emote_test: an animation a resource plays on its player (emote.h), no game.
add_executable(emote_test emote_test.cpp)
target_compile_options(emote_test PRIVATE /W4 /EHsc /utf-8)

# rawkeys_test: FiveM's IsRawKey* functions (rawkeys.h), no game.
add_executable(rawkeys_test rawkeys_test.cpp)
target_compile_options(rawkeys_test PRIVATE /W4 /EHsc /utf-8)

# stun_test: the stun gun (stun.h), no game.
add_executable(stun_test stun_test.cpp)
target_compile_options(stun_test PRIVATE /W4 /EHsc /utf-8)

# shot_test: a screenshot's parts with no Direct3D (shot.h: size, pixels, shrinking, base64), no game.
add_executable(shot_test shot_test.cpp)
add_executable(frame_capture_test frame_capture_test.cpp ${FRAME_CAPTURE_SOURCES})
target_compile_options(frame_capture_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(frame_capture_test PRIVATE d3d12 dxgi windowscodecs ole32 crypt32)
target_compile_options(shot_test PRIVATE /W4 /EHsc /utf-8)

# game_view_test: synthetic D3D12 frames through the actual NUI helper. Pass the built vimp.exe as its argument.
add_executable(game_view_test EXCLUDE_FROM_ALL game_view_test.cpp nui.cpp nui_surface.cpp nui_frame.cpp page_texture.cpp dui_surface.cpp ${FRAME_CAPTURE_SOURCES} mouseblock.cpp syscursor.cpp)
target_compile_options(game_view_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(game_view_test PRIVATE ws2_32 shcore windowscodecs ole32 d3d12 dxgi)

# dui_test: CreateDui's pages through the actual NUI helper. Pass the built vimp.exe as its argument.
add_executable(dui_test EXCLUDE_FROM_ALL dui_test.cpp nui.cpp nui_surface.cpp nui_frame.cpp page_texture.cpp dui_surface.cpp ${FRAME_CAPTURE_SOURCES} mouseblock.cpp syscursor.cpp)
target_compile_definitions(dui_test PRIVATE VIMP_NUI_TEST)
target_compile_options(dui_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(dui_test PRIVATE ws2_32 shcore windowscodecs ole32 d3d12 dxgi)

# nui_game_test: in-game pages in a program that stands in for the game (a window with a Direct3D 12 swap chain): the page
# in its frame, and the mouse and keys a page gets. No game, no helper.
add_executable(nui_game_test EXCLUDE_FROM_ALL nui_game_test.cpp nui_surface.cpp nui_frame.cpp page_texture.cpp ${FRAME_CAPTURE_SOURCES} mouseblock.cpp syscursor.cpp)
target_compile_options(nui_game_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(nui_game_test PRIVATE shcore windowscodecs ole32 d3d12 dxgi user32 gdi32)

# The example's Lua handlers with controlled delivery of client and server events.
add_executable(game_view_calls_test game_view_calls_test.cpp)
target_link_libraries(game_view_calls_test PRIVATE lua54)
target_compile_options(game_view_calls_test PRIVATE /W4 /EHsc /utf-8)

# blend_test: blend.h (the error blend of a copy's followed point, the teleport mark), no game.
add_executable(blend_test blend_test.cpp)
target_compile_options(blend_test PRIVATE /W4 /EHsc /utf-8)

# paxleave_test: a passenger getting out of a car (paxleave.h), no game.
add_executable(paxleave_test paxleave_test.cpp)
target_compile_options(paxleave_test PRIVATE /W4 /EHsc /utf-8)

# jitter_test: the adaptive playback delay and the clock slew (jitter.h) over a simulated network, no game.
add_executable(jitter_test jitter_test.cpp)
target_compile_options(jitter_test PRIVATE /W4 /EHsc /utf-8)

# standin_test: what is said of our player while our game stands still (standin.h), no game.
add_executable(standin_test standin_test.cpp)
target_compile_options(standin_test PRIVATE /W4 /EHsc /utf-8)

# pending_test: the game's pending vehicle table and reference pool as pending.h reads them, no game.
add_executable(pending_test pending_test.cpp)
target_compile_options(pending_test PRIVATE /W4 /EHsc /utf-8)

# player_spawn_test: occurrence, late results and model streaming budget, no game.
add_executable(player_spawn_test player_spawn_test.cpp)
target_compile_options(player_spawn_test PRIVATE /W4 /EHsc /utf-8)

# bodyshape_test: the body shape and size held on peds (bodyshape.h) over a made-up ped, no game.
add_executable(bodyshape_test bodyshape_test.cpp)
target_compile_options(bodyshape_test PRIVATE /W4 /EHsc /utf-8)

# logup_test: our log cut into pieces of whole lines and sent within the rate (logup.h), no game.
add_executable(logup_test logup_test.cpp)
target_compile_options(logup_test PRIVATE /W4 /EHsc /utf-8)

# trace_test: JSONL trace channel (trace.cpp), no game.
add_executable(trace_test trace_test.cpp trace.cpp)
target_compile_options(trace_test PRIVATE /W4 /EHsc /utf-8)

# crashlog_test: the hang watch, exception names and the previous session's excerpt (crashlog.h), no game.
add_executable(crashlog_test crashlog_test.cpp)
target_compile_options(crashlog_test PRIVATE /W4 /EHsc /utf-8)

# crashwatch_test: the crash filter and the hang watch (crashwatch.h) for real, in a child that stands still and
# crashes on purpose, no game.
add_executable(crashwatch_test crashwatch_test.cpp)
target_compile_options(crashwatch_test PRIVATE /W4 /EHsc /utf-8)

# pausecalc_test: the game's pause told from its clock (pausecalc.h), no game.
add_executable(pausecalc_test pausecalc_test.cpp)
target_compile_options(pausecalc_test PRIVATE /W4 /EHsc /utf-8)

# nui_surface_test: in-game pages (nui_surface.h: the picture's triple buffer, the input ring, which messages a page
# with the focus takes, its cursor; nui_frame.h: the changed rectangle's upload, premultiplied blending, the quads,
# back buffer formats, finding the game's queue, falling back frame -> overlay -> window), no game, no helper.
add_executable(nui_surface_test nui_surface_test.cpp)
target_compile_options(nui_surface_test PRIVATE /W4 /EHsc /utf-8)
add_executable(nui_surface_generation_test nui_surface_generation_test.cpp)
target_compile_options(nui_surface_generation_test PRIVATE /W4 /EHsc /utf-8)

# page_texture_test: a page in the game's textures (page_texture.h) on a real Direct3D 12 device, with lists recorded,
# submitted and hooked as the game's are (both kinds of barriers, the debug layer when it is there), no game.
add_executable(page_texture_test page_texture_test.cpp page_texture_slots.c page_texture.cpp)
target_compile_options(page_texture_test PRIVATE $<$<COMPILE_LANGUAGE:CXX>:/W4> $<$<COMPILE_LANGUAGE:CXX>:/EHsc> /utf-8)
target_link_libraries(page_texture_test PRIVATE d3d12 dxgi dxguid)

add_executable(nui_device_diag_test nui_device_diag_test.cpp)
target_compile_options(nui_device_diag_test PRIVATE /W4 /EHsc /utf-8)

# mouseblock_test: the mouse kept from the game under a page (mouseblock.h: a raw report emptied, GetRawInputBuffer's
# array walked within its bounds, the buttons polled, the log line), no game.
add_executable(mouseblock_test mouseblock_test.cpp)
target_compile_options(mouseblock_test PRIVATE /W4 /EHsc /utf-8)

# syscursor_test: Windows' cursor for a page while the game hides and pins it (syscursor.h: what the game asks of it
# meanwhile is kept and given back). The test plays user32: the PC's own cursor does not move. No game.
add_executable(syscursor_test syscursor_test.cpp)
target_compile_options(syscursor_test PRIVATE /W4 /EHsc /utf-8)

# screenproj_test: when the game's own screen projection is trusted for the name tags (screenproj.h), no game.
add_executable(screenproj_test screenproj_test.cpp)
target_compile_options(screenproj_test PRIVATE /W4 /EHsc /utf-8)

add_executable(freeroam_handoff_test freeroam_handoff_test.cpp)
target_compile_options(freeroam_handoff_test PRIVATE /W4 /EHsc /utf-8)

add_executable(gamehud_test gamehud_test.cpp)
target_compile_options(gamehud_test PRIVATE /W4 /EHsc /utf-8)

# pads_test: the one-controller-per-game filter (pads.h) on this program's own XInput imports, no game.
add_executable(pads_test pads_test.cpp)
target_compile_options(pads_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(pads_test PRIVATE xinput)

# arm_test: arming a copy of another player (arm.h: give, wait, draw, put away), no game.
add_executable(arm_test arm_test.cpp)
target_compile_options(arm_test PRIVATE /W4 /EHsc /utf-8)

# refbudget_test: how many references for the game's entities may still be made (refbudget.h), no game.
add_executable(refbudget_test refbudget_test.cpp)
target_compile_options(refbudget_test PRIVATE /W4 /EHsc /utf-8)

# gear_test: what a player carries and does with their hands (gear.h: the loadout, gadget use, pointing), no game.
add_executable(gear_test gear_test.cpp)
target_compile_options(gear_test PRIVATE /W4 /EHsc /utf-8)

# outfit_test: what a player wears between games and the steps of dressing a copy (outfit.h), no game.
add_executable(outfit_test outfit_test.cpp)
target_compile_options(outfit_test PRIVATE /W4 /EHsc /utf-8)

add_executable(keyheld_test keyheld_test.cpp)
target_compile_options(keyheld_test PRIVATE /W4 /EHsc /utf-8)
add_executable(mapkey_test mapkey_test.cpp)
target_compile_options(mapkey_test PRIVATE /W4 /EHsc /utf-8)

# aim_test: a copy that aims and fires like its player (aim.h: the weapon task's block, when it is given), no game.
add_executable(aim_test aim_test.cpp)
target_compile_options(aim_test PRIVATE /W4 /EHsc /utf-8)

# combat_test: PvP decisions with no game (combat.h: whose damage a copy's drop is, health that follows, HURTs).
add_executable(combat_test combat_test.cpp)
# gameevents_test: which losses become gameEventTriggered (gameevents.h), no game.
add_executable(gameevents_test gameevents_test.cpp)
target_compile_options(gameevents_test PRIVATE /W4 /EHsc /utf-8)
target_compile_options(combat_test PRIVATE /W4 /EHsc /utf-8)

# chatedit_test: the chat's entry line as a text field (chatedit.h: cursor, selection, words, paste, history), no game.
add_executable(chatedit_test chatedit_test.cpp)
target_compile_options(chatedit_test PRIVATE /W4 /EHsc /utf-8)

# concore_test: the F8 console without the game (concore.h: its lines, words, Tab, resmon's answer and text).
add_executable(concore_test concore_test.cpp)
target_compile_options(concore_test PRIVATE /W4 /EHsc /utf-8)

# profiler_test: the F8 console's profiler without the game (profiler.h: the recording, its file, its commands' words).
add_executable(profiler_test profiler_test.cpp)
target_compile_options(profiler_test PRIVATE /W4 /EHsc /utf-8)

# nui_media_test: which page may use the microphone and the webcam (nui_media.h), no window, no game.
add_executable(nui_media_test nui_media_test.cpp)
target_compile_options(nui_media_test PRIVATE /W4 /EHsc /utf-8)
add_executable(nui_profile_test nui_profile_test.cpp)
target_compile_options(nui_profile_test PRIVATE /W4 /EHsc /utf-8)

add_executable(scripterror_test scripterror_test.cpp)
target_compile_options(scripterror_test PRIVATE /W4 /EHsc /utf-8)

# chatcmd_test: the chat's commands (chatcmd.h: words, coordinates, times, players, the server's list, Tab), no game.
add_executable(chatcmd_test chatcmd_test.cpp)
target_compile_options(chatcmd_test PRIVATE /W4 /EHsc /utf-8)

# ui_preview: the in-game interface (ui_kit.h) drawn on a picture, no game (see ui_preview.cpp).
add_executable(ui_preview ui_preview.cpp ui_fonts.rc)
target_compile_options(ui_preview PRIVATE /W4 /EHsc /utf-8)
# scripts_test: the client scripts (scripts.cpp) against a real vimp-server, natives stubbed, no game.
add_executable(scripts_test scripts_test.cpp scripts.cpp script_sandbox.cpp nui.cpp nui_surface.cpp nui_frame.cpp page_texture.cpp dui_surface.cpp ${FRAME_CAPTURE_SOURCES} mouseblock.cpp syscursor.cpp native_prompts.cpp native_blip_names.cpp native_interactions.cpp voice.cpp)
target_sources(scripts_test PRIVATE gamehost/natives.cpp gamehost/script_cells.cpp)
target_compile_definitions(scripts_test PRIVATE VIMP_NUI_TEST VIMP_VERSION_STR="${VIMP_VERSION}")
target_include_directories(scripts_test PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/gen")
target_link_libraries(scripts_test PRIVATE ws2_32 lua54 opus winmm shcore windowscodecs ole32)
target_link_libraries(scripts_test PRIVATE map_categories)
target_compile_options(scripts_test PRIVATE /W4 /EHsc /utf-8)
vimp_use_js(scripts_test)
vimp_use_cs(scripts_test)

# voice_test: the voice chat (voice.cpp) through a real vimp-server, no game, no devices (see voice_test.cpp).
add_executable(voice_test voice_test.cpp voice.cpp)
target_link_libraries(voice_test PRIVATE ws2_32 opus winmm)
target_compile_options(voice_test PRIVATE /W4 /EHsc /utf-8)
target_compile_definitions(voice_test PRIVATE VIMP_VERSION_STR="${VIMP_VERSION}")

# Local privacy and playback controls: real Opus, no game, server or audio devices.
add_executable(voice_local_test voice_local_test.cpp voice.cpp)
target_link_libraries(voice_local_test PRIVATE opus winmm)
target_compile_options(voice_local_test PRIVATE /W4 /EHsc /utf-8)

# script_guard_test: the checks on resource names, file paths and script blobs (script_guard.h) and
# the client scripts' Lua libraries (script_sandbox.cpp), no game, no server.
add_executable(script_guard_test script_guard_test.cpp script_sandbox.cpp)
target_link_libraries(script_guard_test PRIVATE lua54)
target_compile_options(script_guard_test PRIVATE /W4 /EHsc /utf-8)

# The server/resource namespace of client key-value files; no game, socket, or Lua required.
add_executable(kvp_namespace_test kvp_namespace_test.cpp)
target_compile_options(kvp_namespace_test PRIVATE /W4 /EHsc /utf-8)


# These exercise the actual activity adapter with fake game natives, regardless of the vimp.asi option.
add_executable(handheld_runtime_off_test handheld_runtime_test.cpp)
target_compile_definitions(handheld_runtime_off_test PRIVATE VIMP_EXPERIMENTAL_HANDHELD_PHONE=0)
target_compile_options(handheld_runtime_off_test PRIVATE /W4 /EHsc /utf-8)
add_executable(handheld_runtime_on_test handheld_runtime_test.cpp)
target_compile_definitions(handheld_runtime_on_test PRIVATE VIMP_EXPERIMENTAL_HANDHELD_PHONE=1)
target_compile_options(handheld_runtime_on_test PRIVATE /W4 /EHsc /utf-8)

# cs_test: a resource whose C# tries to get out of its box, no game (see cs_test.cpp).
if(VIMP_CSHARP)
  add_executable(cs_test cs_test.cpp)
  target_compile_options(cs_test PRIVATE /W4 /EHsc /utf-8)
  vimp_use_cs(cs_test)
endif()
