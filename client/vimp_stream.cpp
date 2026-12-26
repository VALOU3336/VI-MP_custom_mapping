// vimp_stream.dll: a server's streamed files (the stream/ folders of its resources) given to the game as if they were
// in its own archives, as FiveM's stream/ does. The launcher downloads them before the game starts and says where they
// are (VIMP_STREAM_DIR, cli/src/streamcache.rs); new models (.ztyp) are only read while the game starts, so this is a
// DLL of the game layer's mods folder (larp and its forks load those before the game's first file), not part of
// vimp.asi, whose code first runs in a later frame.
//
// The work is VISE's vise-vfs Layer 2 (third_party/vise_vfs, MIT, letilav0/VISE): an inline hook on
// strPackfileManager::RegisterStreamingFile of game build 1.0.2.1, checked byte for byte before it is written. Any
// other build, or no VIMP_STREAM_DIR, and nothing is hooked. Files found before the hook binds go in at the next
// mount; what loads later is bound from vimp.asi's script fiber, which calls vimp_stream_sync every frame.
//
// Texture banks (.ttpf) are no type of those archives: the same fiber gives them to the game's own bank loader
// (texture_pools.h).
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <atomic>
#include <chrono>
#include <cstdio>
#include <filesystem>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "stream_hook.hpp"
#include "stream_index.hpp"
#include "texture_pools.h"

namespace {

vise_vfs::StreamIndex* g_index = nullptr;
vise_vfs::StreamHook* g_hook = nullptr;
texture_pools::Pools g_pools;
std::atomic<int> g_state{0};  // 0 nothing to do, 1 waiting for the game, 2 hooked, -1 failed
std::atomic<uint64_t> g_frames{0};
std::mutex g_logLock;
std::wstring g_logPath;
char g_last[512] = {};

void logLine(const std::string& s) {
    std::lock_guard<std::mutex> l(g_logLock);
    snprintf(g_last, sizeof g_last, "%s", s.c_str());
    if (g_logPath.empty()) return;
    FILE* f = _wfopen(g_logPath.c_str(), L"a");
    if (!f) return;
    SYSTEMTIME t;
    GetLocalTime(&t);
    fprintf(f, "%02d:%02d:%02d.%03d %s\n", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds, s.c_str());
    fclose(f);
}

void onEvent(vise_vfs::StreamEventKind kind, const char* name, const char* detail, void*) noexcept {
    // Bound is one line a file: only the first few, the rest go in the summary.
    static std::atomic<int> bound{0};
    if (kind == vise_vfs::StreamEventKind::Bound && bound.fetch_add(1) >= 20) return;
    try {
        logLine(std::string("stream: ") + vise_vfs::stream_event_kind_name(kind) + " " + (name ? name : "") +
                (detail && *detail ? std::string(": ") + detail : std::string()));
    } catch (...) {
    }
}

bool isTextureBank(const std::filesystem::path& p) { return _wcsicmp(p.extension().c_str(), L".ttpf") == 0; }

std::wstring envW(const wchar_t* name) {
    wchar_t buf[1024];
    DWORD n = GetEnvironmentVariableW(name, buf, 1024);
    return n && n < 1024 ? std::wstring(buf, n) : std::wstring();
}

void watcher() {
    // Polls for the game's RawStreamer from load on: the hook must be in before the game reads its archetypes.
    const auto t0 = std::chrono::steady_clock::now();
    while (g_state.load() == 1) {
        std::string detail;
        auto r = g_hook->install(g_index, &onEvent, nullptr, &detail);
        using R = vise_vfs::StreamHookInstallResult;
        if (r == R::Installed || r == R::AlreadyInstalled) {
            const auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
            logLine("stream: hooked " + std::to_string(ms) + " ms after load: " + detail);
            g_state = 2;
            return;
        }
        if (r == R::PrologueMismatch || r == R::TrampolineAllocFailed || r == R::ProtectFailed || r == R::UnsupportedPlatform ||
            r == R::GameImageNotFound) {
            if (r != R::GameImageNotFound || std::chrono::steady_clock::now() - t0 > std::chrono::seconds(30)) {
                logLine(std::string("stream: off (") + vise_vfs::stream_hook_result_name(r) + "): " + detail +
                        "; the server's own models will be missing");
                g_state = -1;
                return;
            }
        }
        if (std::chrono::steady_clock::now() - t0 > std::chrono::minutes(10)) {
            logLine("stream: the game's streamer never came up in 10 minutes: off");
            g_state = -1;
            return;
        }
        Sleep(1);
    }
}

// The client itself, when the layer has not loaded it: every layer that loads this DLL from its mods is known to load
// DLLs, not every one .asi files too. The same file loaded twice is one module, so this changes nothing on the rest.
void loadClient() {
    HMODULE self = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            reinterpret_cast<LPCWSTR>(&loadClient), &self))
        return;
    wchar_t path[MAX_PATH];
    const DWORD n = GetModuleFileNameW(self, path, MAX_PATH);
    if (!n || n >= MAX_PATH) return;
    const std::filesystem::path asi = std::filesystem::path(path).parent_path() / L"vimp.asi";
    LoadLibraryExW(asi.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
}

void start() {
    loadClient();
    const std::wstring dir = envW(L"VIMP_STREAM_DIR");
    if (dir.empty()) return;
    const std::filesystem::path root(dir);
    std::error_code ec;
    // ...\cache\stream\servers\<server>\<revision>: the log goes beside `servers`.
    g_logPath = (root.parent_path().parent_path().parent_path() / L"vimp_stream.log").wstring();
    if (!std::filesystem::is_directory(root, ec)) {
        logLine("stream: VIMP_STREAM_DIR is not a folder");
        return;
    }
    g_index = new vise_vfs::StreamIndex();
    g_hook = new vise_vfs::StreamHook();
    const auto st = g_index->scan(root);
    logLine("stream: " + std::to_string(st.file_count) + " files (" + std::to_string(st.total_bytes / 1024) + " KB) in " +
            root.string() + (st.skipped_long_paths ? ", " + std::to_string(st.skipped_long_paths) + " with too long a path left out" : "") +
            (st.skipped_symlinks ? ", " + std::to_string(st.skipped_symlinks) + " links left out" : ""));
    size_t banks = 0;
    for (std::filesystem::recursive_directory_iterator it(root, ec), end; !ec && it != end; it.increment(ec))
        if (it->is_regular_file(ec) && isTextureBank(it->path())) banks += g_pools.add(it->path());
    if (banks) logLine("textures: " + std::to_string(banks) + " bank(s) wait for the game");
    if (!st.file_count && !banks) return;
    g_hook->register_addons_at_next_mount();
    g_state = 1;
    std::thread(watcher).detach();
}

}  // namespace

// From vimp.asi's script fiber, every frame. 0 nothing to do, 1 waiting for the game, 2 hooked, -1 off.
extern "C" __declspec(dllexport) int vimp_stream_sync() {
    const int s = g_state.load();
    if (s != 2) return s;
    const uint64_t f = g_frames.fetch_add(1) + 1;
    if (f == 1 || f % 60 == 0) {
        g_pools.tick(g_hook->game_base(), &logLine);
        const auto c = g_index->state_counts();
        if (c.pending > 0 || c.bound_to_raw > 0) {
            const auto r = g_hook->sync_pending_on_main_thread();
            // Assets the game has loaded are looked at again every sync until it unloads them: said when that count
            // changes, not every time.
            static size_t lastKept = 0;
            const bool keptChanged = r.skipped_loaded != lastKept;
            lastKept = r.skipped_loaded;
            if (r.bound_now || r.addons_registered || r.late_replacements || keptChanged || r.failures)
                logLine("stream: sync: " + std::to_string(r.bound_now) + " bound, " + std::to_string(r.addons_registered) + " added, " +
                        std::to_string(r.late_replacements) + " replaced late, " + std::to_string(r.skipped_loaded) +
                        " already loaded (kept the game's), " + std::to_string(r.failures) + " failed");
        }
    }
    return 2;
}

namespace {
std::filesystem::path fromUtf8(const std::string& s) {
    return std::filesystem::path(std::u8string(reinterpret_cast<const char8_t*>(s.data()), s.size()));
}

bool sameBytes(const std::filesystem::path& a, const std::filesystem::path& b) {
    std::error_code ec;
    if (std::filesystem::equivalent(a, b, ec)) return true;
    const auto na = std::filesystem::file_size(a, ec);
    if (ec) return false;
    const auto nb = std::filesystem::file_size(b, ec);
    if (ec || na != nb) return false;
    FILE* fa = _wfopen(a.c_str(), L"rb");
    FILE* fb = _wfopen(b.c_str(), L"rb");
    bool same = fa && fb;
    static char ba[1 << 16], bb[1 << 16];
    while (same) {
        const size_t ra = fread(ba, 1, sizeof ba, fa), rb = fread(bb, 1, sizeof bb, fb);
        if (ra != rb || memcmp(ba, bb, ra) != 0) same = false;
        if (ra < sizeof ba) break;
    }
    if (fa) fclose(fa);
    if (fb) fclose(fb);
    return same;
}

std::string fileName(const std::filesystem::path& p) {
    const auto u8 = p.filename().u8string();
    return std::string(reinterpret_cast<const char*>(u8.data()), u8.size());
}

void addTo(std::string& list, const std::string& name) {
    if (list.size() > 300) return;
    list += (list.empty() ? "" : ", ") + name;
}
}  // namespace

// The server's streamed files changed while the game runs (vimp.asi: KIND_STREAM_CHANGED, then `vimp stream-fetch`
// laid out the new revision in `dir`, UTF-8). Files of a name the game does not have yet go in as new entries, bound
// and registered by vimp_stream_sync on the game's thread, as the ones found late at start are; a model of one is
// made once its archetype is known. A file of a name already given with other bytes, and one the server no longer
// streams, cannot be swapped under the game: they wait for the next join. Texture banks go the same way: one of a new
// name goes in, one the game took stays. Only with the hook on (2).
// Writes "added<TAB>changed<TAB>removed<TAB>names of the new ones<TAB>names to join again for" into `out`.
// Returns the number added, or -1 (no hook: the game started without streamed files or could not take them).
extern "C" __declspec(dllexport) int vimp_stream_add(const char* dir, char* out, int outLen) {
    if (out && outLen > 0) out[0] = 0;
    if (g_state.load() != 2 || !g_index || !dir) return -1;
    try {
        const std::filesystem::path root = fromUtf8(dir);
        std::error_code ec;
        if (!std::filesystem::is_directory(root, ec)) return -1;
        const auto have = g_index->snapshot_entries();
        const auto banks = g_pools.given();
        int added = 0, changed = 0, removed = 0;
        std::string addedNames, rejoinNames;
        std::vector<std::string> seen;
        for (std::filesystem::recursive_directory_iterator it(root, ec), end; !ec && it != end; it.increment(ec)) {
            if (!it->is_regular_file(ec)) continue;
            const auto rel = it->path().filename();
            if (isTextureBank(it->path())) {
                const std::string name = fileName(it->path());
                seen.push_back(name);
                if (g_pools.add(it->path())) {
                    ++added;
                    addTo(addedNames, name);
                    continue;
                }
                for (const auto& b : banks)
                    if (fileName(b) == name && !sameBytes(b, it->path())) {
                        ++changed;
                        addTo(rejoinNames, name);
                    }
                continue;
            }
            std::string stem, ext;
            if (!vise_vfs::parse_stream_relative_path(rel, stem, ext) || vise_vfs::is_ignored_stream_file(stem, ext)) continue;
            const std::string name = stem + "." + ext;
            seen.push_back(name);
            const vise_vfs::StreamEntry* old = nullptr;
            for (const auto& e : have)
                if (e.stem == stem && e.ext == ext) old = &e;
            if (old) {
                if (!sameBytes(fromUtf8(old->local_utf8_path), it->path())) {
                    ++changed;
                    addTo(rejoinNames, name);
                }
                continue;
            }
            const auto u8 = it->path().u8string();
            if (g_index->add_entry(std::string(reinterpret_cast<const char*>(u8.data()), u8.size()), stem, ext, it->file_size(ec))) {
                ++added;
                addTo(addedNames, name);
            }
        }
        std::vector<std::string> had;
        for (const auto& e : have) had.push_back(e.stem + "." + e.ext);
        for (const auto& b : banks) had.push_back(fileName(b));
        for (const auto& name : had) {
            bool still = false;
            for (const auto& n : seen) still = still || n == name;
            if (!still) {
                ++removed;
                addTo(rejoinNames, name);
            }
        }
        logLine("stream: live change from " + root.string() + ": " + std::to_string(added) + " new (" + addedNames + "), " +
                std::to_string(changed) + " changed and " + std::to_string(removed) + " gone wait for the next join" +
                (rejoinNames.empty() ? "" : " (" + rejoinNames + ")"));
        if (out && outLen > 0)
            snprintf(out, outLen, "%d\t%d\t%d\t%s\t%s", added, changed, removed, addedNames.c_str(), rejoinNames.c_str());
        return added;
    } catch (...) {
        logLine("stream: live change: could not read the new files");
        return -1;
    }
}

// The same four states and nothing else: safe from any thread (vimp.asi asks as it says HELLO_STREAM).
extern "C" __declspec(dllexport) int vimp_stream_state() { return g_state.load(); }

// The last line this DLL logged, for vimp.log.
extern "C" __declspec(dllexport) const char* vimp_stream_status() { return g_last; }

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(module);
        // Not under the loader lock: a thread of its own scans the folder and waits for the game.
        std::thread([] {
            try {
                start();
            } catch (...) {
                logLine("stream: could not start");
            }
        }).detach();
    }
    return TRUE;
}
