// The resources' client C# (cs.h). A server's C# is somebody else's program, so .NET does not run in the game: it runs in
// a process of its own, vimp-cs.exe (cs_host.cpp), that Windows keeps in a box. That process has no rights to the
// player's files, the network, other programs, the screen or the keyboard; all it can do is ask the game, over
// cs_link.h, for what a resource's Lua can do. If the box cannot be made whole, C# does not run.
#include "cs.h"

#include "cs_link.h"

#include <aclapi.h>
#include <sddl.h>
#include <userenv.h>

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <memory>
#include <set>
#include <string>
#include <vector>

#pragma comment(lib, "advapi32.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "userenv.lib")

namespace cs {
namespace {

using cslink::field;
using cslink::Msg;

constexpr ULONGLONG kBootMs = 30000, kRunMs = 10000;
constexpr SIZE_T kMemory = SIZE_T{2} << 30;  // what the C# of all resources may take
constexpr int kDepth = 32;                   // calls into C# inside calls into C#

Env g_env;
std::string g_dir, g_version;
bool g_ready = false;
int g_depth = 0;
uint64_t g_boxes = 0;  // how many there have been: a call can outlive the one it was made in
std::set<std::string> g_running;  // the resources whose C# is in the box now

std::wstring widen(const std::string& s) {
    if (s.empty()) return {};
    int n = MultiByteToWideChar(CP_ACP, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    std::wstring w(static_cast<size_t>(n), L'\0');
    MultiByteToWideChar(CP_ACP, 0, s.data(), static_cast<int>(s.size()), w.data(), n);
    return w;
}

std::string narrow(const std::wstring& w) {
    if (w.empty()) return {};
    int n = WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), nullptr, 0, nullptr, nullptr);
    std::string s(static_cast<size_t>(n), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), s.data(), n, nullptr, nullptr);
    return s;
}

std::vector<std::filesystem::path> dotnetRoots() {
    std::vector<std::filesystem::path> roots;
    if (!g_env.dotnet.empty()) roots.emplace_back(widen(g_env.dotnet));
    wchar_t buf[MAX_PATH];
    for (const wchar_t* var : {L"DOTNET_ROOT_X64", L"DOTNET_ROOT"}) {
        DWORD got = GetEnvironmentVariableW(var, buf, MAX_PATH);
        if (got > 0 && got < MAX_PATH) roots.emplace_back(std::wstring(buf, got));
    }
    DWORD size = sizeof buf;
    if (RegGetValueW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\dotnet\\Setup\\InstalledVersions\\x64", L"InstallLocation",
                     RRF_RT_REG_SZ | RRF_SUBKEY_WOW6432KEY, nullptr, buf, &size) == ERROR_SUCCESS)
        roots.emplace_back(buf);
    DWORD got = GetEnvironmentVariableW(L"ProgramFiles", buf, MAX_PATH);
    if (got > 0 && got < MAX_PATH) roots.emplace_back(std::filesystem::path(std::wstring(buf, got)) / L"dotnet");
    return roots;
}

bool newer(const std::wstring& a, const std::wstring& b) {
    auto parts = [](const std::wstring& v) {
        std::vector<long> p;
        size_t at = 0;
        while (at < v.size() && p.size() < 3) {
            p.push_back(std::wcstol(v.c_str() + at, nullptr, 10));
            size_t dot = v.find(L'.', at);
            if (dot == std::wstring::npos) break;
            at = dot + 1;
        }
        p.resize(3);
        p.push_back(v.find(L'-') == std::wstring::npos ? 1 : 0);
        return p;
    };
    return parts(a) > parts(b);
}

std::filesystem::path findHostfxr(std::filesystem::path& root) {
    for (const auto& r : dotnetRoots()) {
        std::error_code ec;
        std::filesystem::path best;
        std::wstring bestVersion;
        for (const auto& d : std::filesystem::directory_iterator(r / L"host" / L"fxr", ec)) {
            const std::wstring v = d.path().filename().wstring();
            if (std::filesystem::exists(d.path() / L"hostfxr.dll", ec) && (best.empty() || newer(v, bestVersion))) {
                best = d.path() / L"hostfxr.dll";
                bestVersion = v;
            }
        }
        if (!best.empty()) {
            root = r;
            return best;
        }
    }
    return {};
}


struct Closer {
    void operator()(HANDLE h) const {
        if (h && h != INVALID_HANDLE_VALUE) CloseHandle(h);
    }
};
using Handle = std::unique_ptr<void, Closer>;
struct Freer {
    void operator()(void* p) const { LocalFree(p); }
};
using Sid = std::unique_ptr<void, Freer>;

// The process, and all that belongs to it. Closing `job` ends it.
struct Box {
    Handle job, process, section, wakeGame, wakeHost, slot, helper;
    cslink::Line line;
    ~Box() {
        if (helper) TerminateProcess(helper.get(), 0);
        if (job) TerminateJobObject(job.get(), 1);
        if (line.s) UnmapViewOfFile(line.s);
    }
};
std::unique_ptr<Box> g_box;

std::string failed(const char* what, DWORD e = GetLastError()) { return std::string(what) + " failed (error " + std::to_string(e) + ")"; }

Sid sidOf(const wchar_t* text) {
    PSID sid = nullptr;
    ConvertStringSidToSidW(text, &sid);
    return Sid(sid);
}

// Lets the box read `path`: gives "all restricted application packages" what they have on Windows' own programs, to
// read and run it. Only VI:MP's own folders get it (`change`); any other has to have it already.
std::string letRead(const std::filesystem::path& path, bool folder, PSID who, bool change) {
    PACL old = nullptr, made = nullptr;
    PSECURITY_DESCRIPTOR sd = nullptr;
    std::wstring name = path.wstring();
    DWORD e = GetNamedSecurityInfoW(name.c_str(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, nullptr, nullptr, &old, nullptr, &sd);
    const Sid keep(sd);
    if (e != ERROR_SUCCESS) return failed(("reading the rights of " + narrow(name)).c_str(), e);
    if (!old) return {};  // no list: everyone may
    constexpr DWORD need = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    for (DWORD i = 0; i < old->AceCount; ++i) {
        void* p = nullptr;
        if (!GetAce(old, i, &p)) continue;
        const auto* ace = static_cast<ACCESS_ALLOWED_ACE*>(p);
        if (ace->Header.AceType != ACCESS_ALLOWED_ACE_TYPE || (ace->Header.AceFlags & INHERIT_ONLY_ACE)) continue;
        if ((ace->Mask & need) != need && !(ace->Mask & GENERIC_ALL)) continue;
        if (EqualSid(const_cast<DWORD*>(&ace->SidStart), who)) return {};
    }
    if (!change) return narrow(name) + " cannot be read from the box C# runs in";
    EXPLICIT_ACCESSW ea{};
    ea.grfAccessPermissions = need;
    ea.grfAccessMode = GRANT_ACCESS;
    ea.grfInheritance = folder ? SUB_CONTAINERS_AND_OBJECTS_INHERIT : NO_INHERITANCE;
    ea.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    ea.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
    ea.Trustee.ptstrName = static_cast<LPWSTR>(who);
    e = SetEntriesInAclW(1, &ea, old, &made);
    const Sid keepMade(made);
    if (e == ERROR_SUCCESS)
        e = SetNamedSecurityInfoW(name.data(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, nullptr, nullptr, made, nullptr);
    return e == ERROR_SUCCESS ? std::string() : failed(("letting C# read " + narrow(name)).c_str(), e);
}

std::string letReadAll(const std::filesystem::path& dir, PSID who, bool change) {
    std::string why = letRead(dir, true, who, change);
    std::error_code ec;
    for (std::filesystem::recursive_directory_iterator it(dir, ec), end; why.empty() && !ec && it != end; it.increment(ec))
        why = letRead(it->path(), it->is_directory(ec), who, change);
    return why.empty() && ec ? "cannot list " + narrow(dir.wstring()) : why;
}

// The box's own identity, with an empty folder of its own: a new one each time, so nothing is left there for the next
// server. Each game on this PC takes the first free name.
std::string identity(Box& box, Sid& sid, std::wstring& called) {
    for (int i = 0; i < 8; ++i) {
        const std::wstring name = L"VIMP.CSharp." + std::to_wstring(i);
        Handle slot(CreateMutexW(nullptr, FALSE, (L"Local\\" + name).c_str()));
        if (!slot || GetLastError() == ERROR_ALREADY_EXISTS) continue;
        DeleteAppContainerProfile(name.c_str());
        PSID made = nullptr;
        const HRESULT hr = CreateAppContainerProfile(name.c_str(), L"VI:MP C#", L"Where VI:MP runs a server's C#", nullptr, 0, &made);
        if (FAILED(hr)) return failed("making the box's identity", static_cast<DWORD>(hr));
        sid.reset(nullptr);
        // From FreeSid's heap to LocalFree's, which everything else here uses.
        LPWSTR text = nullptr;
        ConvertSidToStringSidW(made, &text);
        FreeSid(made);
        const Sid keep(text);
        if (text) sid = sidOf(text);
        if (!sid) return failed("reading the box's identity");
        box.slot = std::move(slot);
        called = name;
        return {};
    }
    return "too many games run C# at once";
}

// What the box sees of the player's environment: where Windows is. Windows also wants LOCALAPPDATA, and puts the box's
// own folder in its place.
std::wstring environment() {
    wchar_t windows[MAX_PATH];
    const UINT n = GetWindowsDirectoryW(windows, MAX_PATH);
    const std::wstring w(windows, n < MAX_PATH ? n : 0);
    std::wstring e;
    for (const wchar_t* v : {L"DOTNET_EnableDiagnostics=0", L"DOTNET_TieredPGO=0"}) e += std::wstring(v) + L'\0';
    wchar_t local[MAX_PATH];
    const DWORD got = GetEnvironmentVariableW(L"LOCALAPPDATA", local, MAX_PATH);
    if (got > 0 && got < MAX_PATH) e += L"LOCALAPPDATA=" + std::wstring(local, got) + L'\0';
    e += L"PATH=" + w + L"\\System32" + L'\0';
    e += L"SystemDrive=" + w.substr(0, 2) + L'\0';
    e += L"SystemRoot=" + w + L'\0';
    e += L"windir=" + w + L'\0';
    return e + L'\0';
}

std::string jobFor(Box& box) {
    box.job.reset(CreateJobObjectW(nullptr, nullptr));
    if (!box.job) return failed("CreateJobObject");
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limit{};
    limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS |
                                             JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    limit.BasicLimitInformation.ActiveProcessLimit = 1;
    limit.JobMemoryLimit = kMemory;
    JOBOBJECT_BASIC_UI_RESTRICTIONS ui{};
    ui.UIRestrictionsClass = JOB_OBJECT_UILIMIT_DESKTOP | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS | JOB_OBJECT_UILIMIT_EXITWINDOWS |
                             JOB_OBJECT_UILIMIT_GLOBALATOMS | JOB_OBJECT_UILIMIT_HANDLES | JOB_OBJECT_UILIMIT_READCLIPBOARD |
                             JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
    if (!SetInformationJobObject(box.job.get(), JobObjectExtendedLimitInformation, &limit, sizeof limit) ||
        !SetInformationJobObject(box.job.get(), JobObjectBasicUIRestrictions, &ui, sizeof ui))
        return failed("SetInformationJobObject");
    return {};
}

// Windows did what was asked: the process is in the box. (Wine takes the request and does not.)
bool isBoxed(HANDLE process) {
    HANDLE t = nullptr;
    if (!OpenProcessToken(process, TOKEN_QUERY, &t)) return false;
    const Handle token(t);
    DWORD boxed = 0, got = 0;
    if (!GetTokenInformation(t, TokenIsAppContainer, &boxed, sizeof boxed, &got) || !boxed) return false;
    std::vector<uint8_t> caps(4096);
    return GetTokenInformation(t, TokenCapabilities, caps.data(), static_cast<DWORD>(caps.size()), &got) &&
           reinterpret_cast<TOKEN_GROUPS*>(caps.data())->GroupCount == 0;
}

// The player's desktops: the one programs start on, and the one in front if it is another.
std::vector<HDESK> playerDesktops(ACCESS_MASK access) {
    std::vector<HDESK> all;
    for (const HDESK d : {OpenDesktopW(L"Default", 0, FALSE, access), OpenInputDesktop(0, FALSE, access)})
        if (d) all.push_back(d);
    return all;
}

// Whether the process could open one of the player's desktops, by Windows' own reckoning. "Yes" when it cannot tell.
bool seesDesktop(HANDLE process) {
    HANDLE t = nullptr, c = nullptr;
    if (!OpenProcessToken(process, TOKEN_QUERY | TOKEN_DUPLICATE, &t)) return true;
    const Handle token(t);
    if (!DuplicateToken(t, SecurityIdentification, &c)) return true;
    const Handle client(c);
    const std::vector<HDESK> all = playerDesktops(READ_CONTROL);
    bool sees = all.empty();
    for (HDESK d : all) {
        std::vector<uint8_t> sd(65536);
        SECURITY_INFORMATION what = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
        DWORD need = 0, granted = 0;
        BOOL ok = FALSE;
        PRIVILEGE_SET privileges{};
        DWORD size = sizeof privileges;
        GENERIC_MAPPING map{READ_CONTROL, READ_CONTROL, READ_CONTROL, READ_CONTROL};
        if (!GetUserObjectSecurity(d, &what, sd.data(), static_cast<DWORD>(sd.size()), &need) ||
            !AccessCheck(sd.data(), c, MAXIMUM_ALLOWED, &map, &privileges, &size, &granted, &ok) || (ok && granted))
            sees = true;
        CloseDesktop(d);
    }
    return sees;
}

std::wstring number(HANDLE h) { return L" " + std::to_wstring(reinterpret_cast<uintptr_t>(h)); }

struct Attributes {
    std::vector<uint8_t> bytes;
    LPPROC_THREAD_ATTRIBUTE_LIST list = nullptr;
    bool ok = false;
    explicit Attributes(DWORD count) {
        SIZE_T size = 0;
        InitializeProcThreadAttributeList(nullptr, count, 0, &size);
        bytes.resize(size);
        auto* l = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(bytes.data());
        ok = InitializeProcThreadAttributeList(l, count, 0, &size) != 0;
        if (ok) list = l;
    }
    ~Attributes() {
        if (list) DeleteProcThreadAttributeList(list);
    }
    template <typename T>
    void set(DWORD_PTR what, T& value) {
        ok = ok && UpdateProcThreadAttribute(list, 0, what, &value, sizeof value, nullptr, nullptr);
    }
};

// Runs vimp-cs.exe out of the box, to make a hidden window station and desktop for the one that goes in: a program can
// only make one where it is itself, and the game stays where it is. `name` becomes what Windows calls it.
std::string desktopFor(Box& box, const std::filesystem::path& exe, PSID sid, std::wstring& name) {
    LPWSTR who = nullptr;
    ConvertSidToStringSidW(sid, &who);
    const Sid keep(who);
    if (!who) return failed("ConvertSidToStringSid");
    HANDLE handles[] = {box.section.get(), box.wakeGame.get()};
    Attributes attributes(1);
    attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles);
    if (!attributes.ok) return failed("UpdateProcThreadAttribute");
    STARTUPINFOEXW si{};
    si.StartupInfo.cb = sizeof si;
    si.lpAttributeList = attributes.list;
    PROCESS_INFORMATION pi{};
    std::wstring command = L"\"" + exe.wstring() + L"\"" + number(handles[0]) + number(handles[1]) + L" " + who + L" " + name;
    if (!CreateProcessW(exe.c_str(), command.data(), nullptr, nullptr, TRUE, EXTENDED_STARTUPINFO_PRESENT, nullptr, nullptr, &si.StartupInfo, &pi))
        return failed("starting vimp-cs.exe");
    CloseHandle(pi.hThread);
    box.helper.reset(pi.hProcess);
    const HANDLE on[] = {box.wakeGame.get(), pi.hProcess};
    const DWORD r = WaitForMultipleObjects(2, on, FALSE, 10000);
    if (r != WAIT_OBJECT_0) {
        DWORD code = 0;
        GetExitCodeProcess(pi.hProcess, &code);
        return failed("making a desktop for C#", r == WAIT_TIMEOUT ? r : code);
    }
    const auto* made = reinterpret_cast<const wchar_t*>(box.line.s->data);
    name.assign(made, wcsnlen(made, MAX_PATH));
    return {};
}

// This process's own rights, less what opens the player's desktop (their sign-in's own group), what an administrator
// has, and every privilege.
std::string lessRights(Handle& token) {
    HANDLE mine = nullptr, less = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY, &mine)) return failed("OpenProcessToken");
    const Handle keep(mine);
    std::vector<uint8_t> buffer(65536);
    DWORD got = 0;
    if (!GetTokenInformation(mine, TokenGroups, buffer.data(), static_cast<DWORD>(buffer.size()), &got)) return failed("GetTokenInformation");
    const auto* groups = reinterpret_cast<const TOKEN_GROUPS*>(buffer.data());
    std::vector<SID_AND_ATTRIBUTES> off;
    for (DWORD i = 0; i < groups->GroupCount; ++i) {
        const SID_AND_ATTRIBUTES& g = groups->Groups[i];
        if ((g.Attributes & SE_GROUP_LOGON_ID) == SE_GROUP_LOGON_ID || IsWellKnownSid(g.Sid, WinBuiltinAdministratorsSid))
            off.push_back({g.Sid, 0});
    }
    if (!CreateRestrictedToken(mine, DISABLE_MAX_PRIVILEGE, static_cast<DWORD>(off.size()), off.data(), 0, nullptr, 0, nullptr, &less))
        return failed("CreateRestrictedToken");
    token.reset(less);
    return {};
}

std::string launch(Box& box, const std::filesystem::path& exe, const std::filesystem::path& fxr, const std::filesystem::path& root) {
    if (HMODULE nt = GetModuleHandleW(L"ntdll.dll"); nt && GetProcAddress(nt, "wine_get_version"))
        return "Wine and Proton cannot box it in, and a server's C# does not run without that";
    Sid sid;
    std::wstring name;
    std::string why = identity(box, sid, name);
    if (why.empty()) why = jobFor(box);
    if (!why.empty()) return why;

    SECURITY_ATTRIBUTES inherit{sizeof inherit, nullptr, TRUE};
    box.section.reset(CreateFileMappingW(INVALID_HANDLE_VALUE, &inherit, PAGE_READWRITE, 0, sizeof(cslink::Shared), nullptr));
    box.wakeGame.reset(CreateEventW(&inherit, FALSE, FALSE, nullptr));
    box.wakeHost.reset(CreateEventW(&inherit, FALSE, FALSE, nullptr));
    if (!box.section || !box.wakeGame || !box.wakeHost) return failed("making the shared memory");
    box.line.s = static_cast<cslink::Shared*>(MapViewOfFile(box.section.get(), FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, sizeof(cslink::Shared)));
    if (!box.line.s) return failed("MapViewOfFile");
    Handle token;
    why = desktopFor(box, exe, sid.get(), name);
    if (why.empty()) why = lessRights(token);
    if (!why.empty()) return why;
    memset(box.line.s, 0, sizeof *box.line.s);

    SECURITY_CAPABILITIES caps{};  // no capabilities: no network, no libraries, nothing
    caps.AppContainerSid = sid.get();
    HANDLE handles[] = {box.section.get(), box.wakeGame.get(), box.wakeHost.get()};
    HANDLE job = box.job.get();
    DWORD children = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    DWORD64 mitigations = PROCESS_CREATION_MITIGATION_POLICY_EXTENSION_POINT_DISABLE_ALWAYS_ON |
                          PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON |
                          PROCESS_CREATION_MITIGATION_POLICY_FONT_DISABLE_ALWAYS_ON;
    // Not even what Windows lets every store app read: only what names the restricted ones (letRead).
    DWORD packages = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
    Attributes attributes(6);
    attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, caps);
    attributes.set(PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, packages);
    attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles);
    attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, job);
    attributes.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, children);
    attributes.set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, mitigations);
    if (!attributes.ok) return failed("asking Windows for the box");

    STARTUPINFOEXW si{};
    si.StartupInfo.cb = sizeof si;
    si.StartupInfo.lpDesktop = name.data();
    si.lpAttributeList = attributes.list;
    PROCESS_INFORMATION pi{};
    // Without the backslash vimp.asi ends its folders in: before the closing quote it would make that part of the path.
    std::wstring folder = root.wstring();
    while (!folder.empty() && (folder.back() == L'\\' || folder.back() == L'/')) folder.pop_back();
    std::wstring command = L"\"" + exe.wstring() + L"\"" + number(handles[0]) + number(handles[1]) + number(handles[2]) + L" \"" +
                           fxr.wstring() + L"\" \"" + folder + L"\"";
    std::wstring env = environment();
    if (!CreateProcessAsUserW(token.get(), exe.c_str(), command.data(), nullptr, nullptr, TRUE,
                              EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT, env.data(),
                              exe.parent_path().c_str(), &si.StartupInfo, &pi))
        return failed("starting vimp-cs.exe");
    box.process.reset(pi.hProcess);
    const Handle thread(pi.hThread);
    if (!isBoxed(pi.hProcess)) return "Windows did not box it in, and a server's C# does not run without that";
    if (seesDesktop(pi.hProcess)) return "the player's screen is open to it, and a server's C# does not run with that";
    box.line.peer = pi.hProcess;
    box.line.wake[cslink::kGame] = box.wakeGame.get();
    box.line.wake[cslink::kHost] = box.wakeHost.get();
    if (ResumeThread(pi.hThread) == static_cast<DWORD>(-1)) return failed("ResumeThread");
    return {};
}

// The C# is over, for every resource: it hung, crashed or spoke nonsense. A resource that starts later gets a new box.
void drop(const std::string& why) {
    DWORD code = STILL_ACTIVE;
    if (g_box) GetExitCodeProcess(g_box->process.get(), &code);
    g_box.reset();
    std::string text = "its C# stopped: " + why;
    if (code != STILL_ACTIVE) text += " (exit code " + std::to_string(code) + ")";
    const std::set<std::string> were = std::move(g_running);
    g_running.clear();
    for (const std::string& res : were)
        if (g_env.error) g_env.error(res, text);
}

void serve(Msg& m, uint32_t& kind, std::string& out) {
    const std::string &res = field(m, 0), &op = field(m, 1), &a = field(m, 2), &b = field(m, 3);
    bool ok = true;
    if (op == "print") {
        if (g_env.print) g_env.print(res, a);
    } else if (op == "error") {
        if (g_env.error) g_env.error(res, a);
    } else if (op == "file") {
        if (!g_env.file || !g_env.file(res, a, out)) out.clear();
    } else {
        ok = g_env.lua && g_env.lua(res, op, a, b, field(m, 4), out);
    }
    kind = ok ? cslink::kReply : cslink::kFail;
}

// Asks the C# side for something, and does what it asks for meanwhile. False: `out` says why.
bool ask(const std::vector<std::string>& fields, std::string& out, ULONGLONG limit) {
    if (!g_box) {
        out = "C# is not running";
        return false;
    }
    if (g_depth >= kDepth) {
        out = "too many calls inside each other";
        return false;
    }
    Box* const box = g_box.get();
    const uint64_t mine = g_boxes;
    struct Deeper {
        Deeper() { ++g_depth; }
        ~Deeper() { --g_depth; }
    } deeper;
    const ULONGLONG end = GetTickCount64() + limit;
    const auto inTime = [end] { return GetTickCount64() < end; };
    const auto lost = [&](const char* nonsense) {
        const bool gone = WaitForSingleObject(box->process.get(), 0) == WAIT_OBJECT_0;
        const std::string why = gone ? "vimp-cs.exe ended" : !inTime() ? "it ran for more than " + std::to_string(limit / 1000) + " seconds" : nonsense;
        drop(why);
        out = "C# stopped: " + why;
        return false;
    };
    if (!box->line.send(cslink::kCall, fields, inTime)) return lost("a message did not get through");
    while (true) {
        Msg m;
        if (!box->line.wait(inTime) || !inTime() || !box->line.take(m, inTime)) return lost("it sent no message");
        if (m.kind != cslink::kCall) {
            out = field(m, 0);
            return m.kind == cslink::kReply;
        }
        uint32_t kind = 0;
        std::string answer;
        serve(m, kind, answer);
        if (!g_box || g_boxes != mine) {  // a call inside this one ended it
            out = "C# stopped";
            return false;
        }
        if (!box->line.send(kind, {std::move(answer)}, inTime)) return lost("an answer did not get through");
    }
}

std::string boot() {
    std::filesystem::path root;
    const std::filesystem::path fxr = findHostfxr(root), dir = widen(g_dir), exe = dir / L"vimp-cs.exe";
    if (fxr.empty()) return ".NET not found: extract the release's VI-MP-runtimes zip into VI:MP's folder (its dotnet folder goes beside vimp.exe), or install the .NET 10 runtime or newer (x64)";
    for (const auto& f : {exe, dir / L"CitizenFX.Core.Client.dll"})
        if (!std::filesystem::exists(f)) return "the C# API is not there (" + narrow(f.wstring()) + ")";
    const Sid packages = sidOf(L"S-1-15-2-2");  // ALL RESTRICTED APPLICATION PACKAGES
    if (!packages) return failed("ConvertStringSidToSid");
    const bool ours = !g_env.dotnet.empty() && root == std::filesystem::path(widen(g_env.dotnet));
    std::string why = letReadAll(dir, packages.get(), true);
    if (why.empty()) why = letReadAll(root, packages.get(), ours);
    if (!why.empty()) return why;
    auto box = std::make_unique<Box>();
    why = launch(*box, exe, fxr, root);
    if (!why.empty()) return why;
    g_box = std::move(box);
    ++g_boxes;
    std::string answer;
    if (!ask({"hello"}, answer, kBootMs)) {
        g_box.reset();
        return answer;
    }
    TerminateProcess(g_box->helper.get(), 0);  // the desktop lasts as long as the box is on it
    g_box->helper.reset();
    g_version = answer;
    return {};
}

// A call into the C# of a resource that has some running.
bool toHost(std::vector<std::string>&& fields, std::string& out) {
    if (!g_running.count(fields[1])) {
        out = "its C# is not running";
        return false;
    }
    return ask(fields, out, kRunMs);
}

}

bool init(const std::string& dir, const Env& env, std::string& why) {
    if (g_ready) return true;
    g_env = env;
    g_dir = dir;
    why = boot();
    g_ready = why.empty();
    return g_ready;
}

bool ready() { return g_ready; }

std::string version() { return g_version; }

std::string start(const std::string& res) {
    if (!g_ready) return "C# is not running here";
    if (!g_box) {
        const std::string why = boot();
        if (!why.empty()) return why;
    }
    std::string out;
    if (!ask({"start", res}, out, kRunMs)) return out;
    g_running.insert(res);
    return {};
}

std::string load(const std::string& res, const std::string& file, const std::string& bytes) {
    std::string out;
    return toHost({"load", res, file, "", bytes}, out) ? std::string() : out;
}

void stop(const std::string& res) {
    std::string out;
    if (!g_running.count(res)) return;
    if (!toHost({"stop", res}, out) && g_env.print) g_env.print(res, "stop: " + out);
    g_running.erase(res);
}

bool ref(const std::string& res, const std::string& id, const std::string& src, const std::string& payload, std::string& out) {
    return toHost({"ref", res, id, src, payload}, out);
}

void tick(const std::string& res) {
    std::string out;
    if (!g_running.count(res)) return;
    if (!toHost({"tick", res}, out) && g_running.count(res) && g_env.error) g_env.error(res, "tick: " + out);
}

}
