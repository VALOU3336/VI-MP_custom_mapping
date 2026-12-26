// texture_pools.h without the game: the list of keys of a bank file, and a bank given to a made-up game image whose
// loader, search and lock are functions of this test at the game's addresses. Windows only (SEH, VirtualAlloc).
#include "texture_pools.h"

#include <cstdlib>
#include <fstream>
#include <set>

namespace fs = std::filesystem;
using namespace texture_pools;

namespace {

int g_checks = 0;
void check(bool ok, const char* what) {
    ++g_checks;
    if (ok) return;
    std::fprintf(stderr, "FAIL: %s\n", what);
    std::exit(1);
}

// ---- a bank file ----
void put(std::vector<uint8_t>& b, size_t at, const void* p, size_t n) { memcpy(b.data() + at, p, n); }

std::vector<uint8_t> bank(const std::vector<uint64_t>& keys) {
    std::vector<uint8_t> b(kMinBytes);
    const uint32_t rows = 5, count = static_cast<uint32_t>(keys.size());
    put(b, 0, "RDS5", 4);
    put(b, 4, &rows, 4);
    put(b, 256, "ETPF", 4);
    put(b, 256 + 8, &count, 4);
    if (count) put(b, 256 + 16 + 16 * size_t{count}, keys.data(), 8 * keys.size());
    return b;
}

fs::path write(const fs::path& dir, const char* name, const std::vector<uint8_t>& b) {
    const fs::path p = dir / name;
    std::ofstream(p, std::ios::binary).write(reinterpret_cast<const char*>(b.data()), static_cast<std::streamsize>(b.size()));
    return p;
}

void files(const fs::path& dir) {
    std::vector<uint64_t> keys;
    const std::vector<uint64_t> two = {0x10, 0xFFFFFFFFFFFFFFFFull};
    check(readKeys(write(dir, "good.ttpf", bank(two)), keys).empty() && keys == two, "the keys of a bank");
    const auto refused = [&](const char* name, const std::vector<uint8_t>& b, const char* why) {
        keys = two;
        check(readKeys(write(dir, name, b), keys).find(why) != std::string::npos && keys.empty(), name);
    };
    auto b = bank(two);
    b.resize(kMinBytes - 1);
    refused("small.ttpf", b, "too small");
    b = bank(two);
    b[0] = 'X';
    refused("other.ttpf", b, "not a texture bank");
    b = bank(two);
    const uint32_t rows = 1000003;
    put(b, 4, &rows, 4);
    refused("rows.ttpf", b, "not a texture bank");
    b = bank(two);
    const uint32_t beyond = 1000000;  // a list past the end of the file
    put(b, 4, &beyond, 4);
    refused("far.ttpf", b, "cannot be read");
    refused("none.ttpf", bank({}), "cannot be read");
    b = bank(two);
    const uint32_t many = kMaxTextures + 1;
    put(b, 256 + 8, &many, 4);
    refused("many.ttpf", b, "cannot be read");
    // The list starts near the end: the keys of 4096 textures do not fit.
    b.assign(kMinBytes, 0);
    const uint32_t late = (kMinBytes - 512) / 8, most = kMaxTextures;
    put(b, 0, "RDS5", 4);
    put(b, 4, &late, 4);
    const size_t at = (16 + 8 * size_t{late} + 255) & ~size_t{255};
    put(b, at, "ETPF", 4);
    put(b, at + 8, &most, 4);
    refused("cut.ttpf", b, "cut short");
    refused("order.ttpf", bank({0x20, 0x10}), "not in order");
    refused("twice.ttpf", bank({0x10, 0x10}), "not in order");
    check(!readKeys(dir / "missing.ttpf", keys).empty(), "a file that is not there");
    for (const char* part : {"ttdb_maps_0_7.ttpf", "C:\\servers\\1_a\\shirts_2026_12.ttpf", "1_2.ttpf"}) check(namedAsPart(part), part);
    for (const char* whole : {"shirts.ttpf", "my_shirts.ttpf", "shirts_2026.ttpf", "2026_shirts.ttpf", "shirts_1_2_blue.ttpf", "_1.ttpf", "C:\\1_2\\shirts.ttpf"})
        check(!namedAsPart(whole), whole);
}

// ---- a game ----
constexpr size_t kImage = 0x0B06D000;
constexpr uint64_t kOwn = 0x50, kAlias = 0x30, kOther = 0x40, kNew = 0x70;  // kAlias and kOther stand for kOwn
enum class Loader { Takes, TakesOne, Refuses, Faults };

uintptr_t g_base = 0;
std::set<uint64_t> g_textures;  // in a bank of the game
std::vector<uint64_t> g_file;   // in the server's bank
Loader g_loader = Loader::Takes;
int g_depth = 0, g_loads = 0;
bool g_unlocked = false;  // the loader or the search ran without the lock

struct AliasTable {
    uint64_t* keys;
    void* index;
    uint32_t count;
};
uint64_t g_aliasRows[4];
AliasTable g_aliases{g_aliasRows, nullptr, 2};

template <typename T> T& global(uintptr_t rva) { return *reinterpret_cast<T*>(g_base + rva); }

void gameLock(uintptr_t lock) { g_depth += lock == g_base + kChangeLockRva; }
void gameUnlock(uintptr_t lock) { g_depth -= lock == g_base + kChangeLockRva; }

uintptr_t gameFind(uint64_t key) {
    g_unlocked = g_unlocked || g_depth != 1 || global<uint8_t>(kMergedRva);
    if (const uint64_t* to = aliasTarget(g_base, key)) key = *to;
    return g_textures.count(key);
}

uint8_t gameLoad(const char*) {
    ++g_loads;
    g_unlocked = g_unlocked || g_depth != 1;
    if (g_loader == Loader::Faults) RaiseException(EXCEPTION_ACCESS_VIOLATION, 0, 0, nullptr);
    if (g_loader == Loader::Refuses) return 0;
    for (const uint64_t k : g_file) {
        g_textures.insert(k);
        if (g_loader == Loader::TakesOne) break;
    }
    return 1;
}

template <typename F> void place(uintptr_t rva, F* f) {  // mov rax,f; jmp rax
    uint8_t code[12] = {0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xE0};
    memcpy(code + 2, &f, 8);
    memcpy(reinterpret_cast<void*>(g_base + rva), code, sizeof code);
}

Outcome give(Loader loader, const std::vector<uint64_t>& keys) {
    g_loader = loader;
    g_file = keys;
    g_textures = {kOwn};
    g_aliasRows[0] = kAlias, g_aliasRows[1] = kOther, g_aliasRows[2] = g_aliasRows[3] = kOwn;
    g_loads = 0;
    g_unlocked = false;
    global<uint8_t>(kMergedRva) = 1;
    std::vector<uint64_t> targets(keys.size());
    const Outcome o = mount(g_base, "bank.ttpf", keys.data(), targets.data(), keys.size());
    check(g_depth == 0, "the lock is given back");
    check(!g_unlocked, "the game's functions run under its lock, without the merged table");
    check(g_aliasRows[0] == kAlias && g_aliasRows[1] == kOther && g_aliasRows[3] == kOwn, "no other alias is touched");
    return o;
}

void mounts() {
    g_base = reinterpret_cast<uintptr_t>(VirtualAlloc(nullptr, kImage, MEM_RESERVE, PAGE_NOACCESS));
    check(g_base != 0, "room for the image");
    for (const uintptr_t rva : {kLoadRva, kFindRva, kLockRva, kUnlockRva, kAliasTablesRva, kAliasCountRva, kMergedRva, kCountRva, kDeviceRva})
        check(VirtualAlloc(reinterpret_cast<void*>(g_base + rva), 0x100, MEM_COMMIT, PAGE_EXECUTE_READWRITE) != nullptr, "a page of the image");
    check(!supported(g_base), "other code is not taken for the game's");
    place(kLoadRva, &gameLoad);
    place(kFindRva, &gameFind);
    place(kLockRva, &gameLock);
    place(kUnlockRva, &gameUnlock);
    global<const AliasTable*>(kAliasTablesRva) = &g_aliases;
    global<uint32_t>(kAliasCountRva) = 1;

    Outcome o = give(Loader::Takes, {kAlias, kNew});
    check(o.loaded && !o.before && o.after == 2 && !o.fault, "a bank with a new key and an alias goes in");
    check(g_aliasRows[2] == kAlias && global<uint8_t>(kMergedRva) == 0, "the alias stands for itself, the merged table is off");

    o = give(Loader::Takes, {kAlias, kOwn});
    check(o.before == 1 && !g_loads, "a key of the game's own: the bank is not loaded");
    check(g_aliasRows[2] == kOwn && global<uint8_t>(kMergedRva) == 1, "and everything is as it was");

    o = give(Loader::Refuses, {kAlias, kNew});
    check(!o.loaded && !o.after && !o.fault && g_loads == 1, "the loader refuses");
    check(g_aliasRows[2] == kOwn && global<uint8_t>(kMergedRva) == 1, "and everything is as it was");

    o = give(Loader::TakesOne, {kNew, kNew + 1});
    check(o.loaded && o.after == 1 && global<uint8_t>(kMergedRva) == 0, "part of a bank: the merged table stays off");

    o = give(Loader::Faults, {kAlias, kNew});
    check(o.fault && g_aliasRows[2] == kOwn, "the loader faults: the alias goes back");
}

void names(const fs::path& dir) {
    Pools pools;
    check(pools.add(dir / "a" / "shirts.ttpf") && pools.add(dir / "a" / "cars.ttpf"), "two banks");
    check(!pools.add(dir / "b" / "Shirts.ttpf"), "one of a name given before");
    check(pools.given().size() == 2 && pools.given()[0] == dir / "a" / "shirts.ttpf", "the first one stays");
}

}  // namespace

int main() {
    const fs::path dir = fs::temp_directory_path() / ("vimp-texture-pools-" + std::to_string(GetCurrentProcessId()));
    fs::create_directories(dir);
    files(dir);
    names(dir);
    mounts();
    std::error_code ec;
    fs::remove_all(dir, ec);
    std::printf("texture_pools_test: %d checks passed\n", g_checks);
    return 0;
}
