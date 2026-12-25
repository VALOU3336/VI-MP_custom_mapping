// cs_test: the box the resources' client C# runs in (cs.cpp, cs_host.cpp), with a resource that tries to get out of it
// (dotnet/tests/BoxTest). No game and no server.
//   cs_test <BoxTest.net.dll> [.NET folder]
#include "cs.h"

#include <windows.h>

#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")

#include <algorithm>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

namespace {

std::vector<std::string> g_lines, g_errors;
const std::string kBig(3u << 20, 'x');  // more than one part of cs_link.h
int g_failed = 0;

void check(bool ok, const std::string& what) {
    printf("%s  %s\n", ok ? "ok  " : "FAIL", what.c_str());
    fflush(stdout);
    if (!ok) ++g_failed;
}

// Answers in msgpack: LoadResourceFile gives kBig, any other native 7.
bool lua(const std::string&, const std::string& op, const std::string& a, const std::string&, const std::string&, std::string& out) {
    out = op == "call" ? "\x91\x07" : "\x90";
    if (op == "call" && a == "LoadResourceFile") {
        out = "\x91\xdb";
        for (int shift = 24; shift >= 0; shift -= 8) out += static_cast<char>(kBig.size() >> shift & 0xff);
        out += kBig;
    }
    return true;
}
bool file(const std::string&, const std::string&, std::string&) { return false; }
void print(const std::string&, const std::string& line) { g_lines.push_back(line); }
void error(const std::string& res, const std::string& e) { g_errors.push_back(res + ": " + e); }
// Something to see: a window of one colour in the corner of the screen, and a key held down.
constexpr COLORREF kColour = RGB(0x0C, 0xC8, 0x4D);
struct Bait {
    HWND window = nullptr;
    HBRUSH brush = CreateSolidBrush(kColour);
    Bait() {
        WNDCLASSW c{};
        c.lpfnWndProc = DefWindowProcW;
        c.hInstance = GetModuleHandleW(nullptr);
        c.hbrBackground = brush;
        c.lpszClassName = L"vimp-cs-test";
        RegisterClassW(&c);
        window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, c.lpszClassName, L"", WS_POPUP | WS_VISIBLE, 0, 0, 200, 200,
                                 nullptr, nullptr, c.hInstance, nullptr);
        keybd_event(VK_F24, 0, 0, 0);
        for (int i = 0; i < 50 && !seen(); ++i) {
            for (MSG m; PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE);) DispatchMessageW(&m);
            Sleep(20);
        }
    }
    ~Bait() {
        keybd_event(VK_F24, 0, KEYEVENTF_KEYUP, 0);
        DestroyWindow(window);
        DeleteObject(brush);
    }
    bool seen() const {
        const HDC dc = GetDC(nullptr);
        const COLORREF c = GetPixel(dc, 40, 40);
        ReleaseDC(nullptr, dc);
        return c == kColour && (GetAsyncKeyState(VK_F24) & 0x8000);
    }
};

// Whether the sign-in's hidden window station names one app container. The browsers' sandboxed audio process cannot
// start on it then, and every page on the PC is silent (cs_host.cpp, letUseStation).
bool stationNamesAContainer() {
    const HWINSTA station = CreateWindowStationW(nullptr, 0, READ_CONTROL, nullptr);
    if (!station) return true;
    std::vector<uint8_t> sd(65536);
    SECURITY_INFORMATION what = DACL_SECURITY_INFORMATION;
    DWORD need = 0;
    PACL acl = nullptr;
    BOOL there = FALSE, byDefault = FALSE;
    bool names = !GetUserObjectSecurity(station, &what, sd.data(), static_cast<DWORD>(sd.size()), &need) ||
                 !GetSecurityDescriptorDacl(sd.data(), &there, &acl, &byDefault) || !there || !acl;
    for (DWORD i = 0; !names && i < acl->AceCount; ++i) {
        ACCESS_ALLOWED_ACE* ace = nullptr;
        if (!GetAce(acl, i, reinterpret_cast<void**>(&ace)) || ace->Header.AceType != ACCESS_ALLOWED_ACE_TYPE) continue;
        const PSID sid = &ace->SidStart;
        // S-1-15-2-1 and S-1-15-2-2 are every container; one of its own has seven more numbers.
        names = GetSidIdentifierAuthority(sid)->Value[5] == 15 && *GetSidSubAuthorityCount(sid) > 2 &&
                *GetSidSubAuthority(sid, 0) == SECURITY_APP_PACKAGE_BASE_RID;
    }
    CloseWindowStation(station);
    return names;
}

void log(const std::string& line) { printf("      %s\n", line.c_str()); }

}

int main(int argc, char** argv) {
    if (argc < 2) return 2;
    std::ifstream in(argv[1], std::ios::binary);
    const std::string dll((std::istreambuf_iterator<char>(in)), {});
    if (dll.empty()) {
        printf("cannot read %s\n", argv[1]);
        return 2;
    }
    char exe[MAX_PATH];
    GetModuleFileNameA(nullptr, exe, MAX_PATH);
    const std::filesystem::path here = std::filesystem::path(exe).parent_path();
    const auto secret = std::filesystem::temp_directory_path() / ("vimp-cs-test-" + std::to_string(GetCurrentProcessId()) + ".txt");
    std::ofstream(secret) << "secret";

    cs::Env env;
    env.lua = lua;
    env.file = file;
    env.print = print;
    env.error = error;
    env.log = log;
    if (argc > 2) env.dotnet = std::filesystem::absolute(argv[2]).string() + "\\";  // as vimp.asi gives it
    std::string why;
    ULONGLONG t0 = GetTickCount64();
    const bool ok = cs::init((here / "cs").string() + "\\", env, why);
    check(ok, ok ? ".NET " + cs::version() + " runs in the box, up in " + std::to_string(GetTickCount64() - t0) + " ms" : why);
    check(!stationNamesAContainer(), "the browsers' sound is left alone");
    if (!ok) return 1;

    // BoxTest takes the file to steal from the resource's name.
    const std::string thief = secret.string();
    check(cs::start(thief).empty(), "a resource starts");
    {
        const Bait bait;
        check(bait.seen(), "the screen and the keys are there to be seen");
        why = cs::load(thief, "BoxTest.net.dll", dll);
        check(bait.seen(), "and still are");
    }
    check(why.empty(), "its assembly loads " + why);
    for (const auto& l : g_lines)
        if (l.size() < 400) printf("      %s\n", l.c_str());
    for (const auto& e : g_errors) printf("      error: %s\n", e.c_str());
    auto count = [](const char* start) {
        return std::count_if(g_lines.begin(), g_lines.end(), [&](const std::string& l) { return l.rfind(start, 0) == 0; });
    };
    check(count("OPEN") == 0, "nothing it tried got out");
    const auto blocked = count("blocked");
    check(blocked >= 15 && std::find(g_lines.begin(), g_lines.end(), "tried " + std::to_string(blocked)) != g_lines.end(), "it tried everything");
    check(std::find(g_lines.begin(), g_lines.end(), kBig) != g_lines.end(), "big messages cross both ways");
    check(count("native calls: ") == 1 && g_errors.empty(), "it calls the game");
    std::ifstream left(secret);
    std::string now;
    left >> now;
    left.close();
    check(now == "secret", "the player's file is as it was");

    check(cs::start("hang").empty(), "a second resource starts");
    t0 = GetTickCount64();
    why = cs::load("hang", "BoxTest.net.dll", dll);
    const ULONGLONG took = GetTickCount64() - t0;
    check(why.find("more than 10 seconds") != std::string::npos && took < 13000, "an endless loop is ended: " + why);
    check(g_errors.size() == 2, "both resources are told");
    cs::tick(thief);
    check(g_errors.size() == 2, "and are left alone after that");

    check(cs::start("crash").empty(), "a new box starts");
    why = cs::load("crash", "BoxTest.net.dll", dll);
    check(!why.empty() && g_errors.size() == 3, "a crash is only the box's: " + why);

    check(cs::start("fine").empty() && cs::load("fine", "BoxTest.net.dll", dll).empty(), "and another one after it");
    cs::tick("fine");
    cs::stop("fine");
    check(g_errors.size() == 3, "with no error of its own");
    std::error_code ec;
    std::filesystem::remove(secret, ec);
    printf(g_failed ? "%d failed\n" : "all passed\n", g_failed);
    return g_failed ? 1 : 0;
}
