// A server's texture banks: the `.ttpf` files of its resources' stream/ folders, given to the game's own bank loader.
//
// GTA VI keeps the textures of clothes, vehicles and the world in banks (data/ttdb/*.ttpf), found by a 64-bit key, and
// not in its streaming archives: a texture with a key of its own can only come from one more bank. This calls the
// function the game uses for the banks of its content packs (TILED_TEXTURE_FILE), under the lock the game takes for
// it. No code is patched and no texture of the game is replaced: a bank with a key of the game's own is left out.
//
// The game also has aliases: keys with no texture of their own, sent to the key of one that looks the same. A garment
// is only worn if its colour key is in the game's list of garment colours, and every key of that list without a texture
// is an alias. So a bank may take an alias over: that key is then sent to itself, and found in the bank.
//
// Adapted from Modmee Character Editor (GPL-3.0), Copyright (c) the Modmee contributors,
// https://github.com/Modmee/modmee-character-editor, commit 08614ed, source/src/characters/pool.inc (`mount`): the
// loader, its lock, the wait for DirectStorage and the look at the keys before and after. Changed: written anew for any
// number of banks and keys, which are read from the files; the aliases and the merged table are ours.
//
// Game build 1.0.2.1 only (docs/ENGINE-ADDRESSES.md, "Texture banks"): the code is compared with its first bytes before
// the first call. texture_pools_test.cpp runs this against a made-up game image.
#pragma once

#include <windows.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <mutex>
#include <string>
#include <vector>

namespace texture_pools {

constexpr uintptr_t kLoadRva = 0x03BDD340, kFindRva = 0x04F66AC0, kLockRva = 0x00004B40, kUnlockRva = 0x04D9DAB0;
constexpr uintptr_t kChangeLockRva = 0x098CC238, kDeviceRva = 0x09C3E068, kDirectStorageRva = 0x078F5E80, kCountRva = 0x0929CF18;
constexpr uintptr_t kAliasTablesRva = 0x0929D720, kAliasCountRva = 0x0929FF20, kAliasCodeRva = 0x04F66B92;
constexpr uintptr_t kMergedRva = 0x0929DF18;  // u8, 1 while searches use one table made of every bank and alias
constexpr uint32_t kMaxBanks = 0xF0;          // the game's table has 256 places
constexpr size_t kMaxPath = 250;              // the game's own path buffer
constexpr uint64_t kMinBytes = 128 * 1024;    // Modmee gives the loader no smaller file either
constexpr size_t kMaxTextures = 4096;

// The keys of a bank file, or why it is not one. Only its header is read.
inline std::string readKeys(const std::filesystem::path& path, std::vector<uint64_t>& keys) {
    keys.clear();
    std::error_code ec;
    const uint64_t size = std::filesystem::file_size(path, ec);
    if (ec || size < kMinBytes) return "it is too small for a texture bank";
    FILE* f = _wfopen(path.c_str(), L"rb");
    if (!f) return "it cannot be read";
    const auto read = [&](uint64_t at, void* to, size_t n) {
        return at + n <= size && _fseeki64(f, static_cast<long long>(at), SEEK_SET) == 0 && fread(to, 1, n, f) == n;
    };
    std::string why;
    char magic[4] = {};
    uint32_t rows = 0, head[3] = {};
    if (!read(0, magic, 4) || memcmp(magic, "RDS5", 4) != 0 || !read(4, &rows, 4) || rows < 3 || rows > 1000002) {
        why = "it is not a texture bank (RDS5)";
    } else {
        const uint64_t index = (16ull + 8ull * rows + 255) & ~255ull;
        if (!read(index, magic, 4) || memcmp(magic, "ETPF", 4) != 0 || !read(index + 4, head, sizeof head) || !head[1] ||
            head[1] > kMaxTextures) {
            why = "its list of textures cannot be read";
        } else {
            keys.resize(head[1]);
            if (!read(index + 16 + 16ull * head[1], keys.data(), 8 * keys.size())) why = "its list of textures is cut short";
            for (size_t i = 1; why.empty() && i < keys.size(); ++i)
                if (keys[i - 1] >= keys[i]) why = "its keys are not in order";
        }
    }
    fclose(f);
    if (!why.empty()) keys.clear();
    return why;
}

// Whether the loader would read a file's name as one part of a bank split by key, as the game's own are
// (ttdb_maps_0_7.ttpf: part 0, mask 7): the last `_` between two digits. It would then find only the keys of that part,
// and numbers that do not go together stop the game (int3).
inline bool namedAsPart(const std::filesystem::path& path) {
    const std::wstring name = path.filename().wstring();
    const auto digit = [](wchar_t c) { return c >= L'0' && c <= L'9'; };
    const size_t at = name.rfind(L'_');
    return at != std::wstring::npos && at > 0 && at + 1 < name.size() && digit(name[at - 1]) && digit(name[at + 1]);
}

inline bool readMemory(uintptr_t at, void* to, size_t n) {
    __try {
        memcpy(to, reinterpret_cast<const void*>(at), n);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

template <size_t N>
bool matches(uintptr_t at, const uint8_t (&bytes)[N]) {
    uint8_t b[N] = {};
    return readMemory(at, b, N) && memcmp(b, bytes, N) == 0;
}

inline bool supported(uintptr_t base) {
    static constexpr uint8_t load[] = {0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x88};
    // Up to its look at kMergedRva: cmp byte [merged],0
    static constexpr uint8_t find[] = {0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x80, 0x3D, 0x45, 0x74, 0x33, 0x04, 0x00};
    static constexpr uint8_t lock[] = {0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28};
    static constexpr uint8_t unlock[] = {0x48, 0x8B, 0x01, 0xFF, 0x49, 0x10, 0x75, 0x2A, 0x49, 0xB8};
    // In the search: mov eax,[number of alias tables]; ...; lea r9,[alias tables]
    static constexpr uint8_t aliases[] = {0x8B, 0x05, 0x88, 0x93, 0x33, 0x04, 0x48, 0x85, 0xC0};
    static constexpr uint8_t aliasTables[] = {0x4C, 0x8D, 0x0D, 0x72, 0x6B, 0x33, 0x04};
    return matches(base + kLoadRva, load) && matches(base + kFindRva, find) && matches(base + kLockRva, lock) &&
           matches(base + kUnlockRva, unlock) && matches(base + kAliasCodeRva, aliases) &&
           matches(base + kAliasCodeRva + 0x15, aliasTables);
}

struct Outcome {
    int before = 0, after = 0, loaded = 0;  // keys the game knew before and after; the loader's answer
    bool fault = false;
};

// Where the game keeps the key that `key` stands for, or null when it is no alias. A table is a sorted array of keys
// followed by as many targets. The first table with the key counts, as in the game's own search.
inline uint64_t* aliasTarget(uintptr_t base, uint64_t key) {
    struct Table {
        uint64_t* keys;
        void* index;
        uint32_t count;
    };
    const auto tables = reinterpret_cast<const Table* const*>(base + kAliasTablesRva);
    const uint32_t n = *reinterpret_cast<const uint32_t*>(base + kAliasCountRva);
    for (uint32_t i = 0; i < n; ++i) {
        size_t low = 0, high = tables[i]->count;
        while (low < high) {
            const size_t mid = (low + high) / 2;
            if (tables[i]->keys[mid] < key) low = mid + 1;
            else high = mid;
        }
        if (low < tables[i]->count && tables[i]->keys[low] == key) return tables[i]->keys + tables[i]->count + low;
    }
    return nullptr;
}

// The aliases taken over by `mount` back to the keys they stood for.
inline void putBack(uintptr_t base, const uint64_t* keys, const uint64_t* targets, size_t count) {
    __try {
        for (size_t i = 0; i < count; ++i)
            if (targets[i])
                if (uint64_t* const target = aliasTarget(base, keys[i])) *target = targets[i];
    } __except (EXCEPTION_EXECUTE_HANDLER) {
    }
}

// Under the lock the game takes for the same change. `targets` has room for `count` keys, all 0. Plain data only: __try.
inline Outcome mount(uintptr_t base, const char* path, const uint64_t* keys, uint64_t* targets, size_t count) {
    using LockFn = void (*)(uintptr_t);
    using LoadFn = uint8_t (*)(const char*);
    using FindFn = uintptr_t (*)(uint64_t);
    const auto lock = reinterpret_cast<LockFn>(base + kLockRva), unlock = reinterpret_cast<LockFn>(base + kUnlockRva);
    const auto load = reinterpret_cast<LoadFn>(base + kLoadRva);
    const auto find = reinterpret_cast<FindFn>(base + kFindRva);
    auto* const merged = reinterpret_cast<volatile uint8_t*>(base + kMergedRva);
    Outcome o;
    lock(base + kChangeLockRva);
    __try {
        // The merged table has the aliases as they were. The loader turns it off for a new bank, here it goes first.
        const uint8_t wasMerged = *merged;
        *merged = 0;
        for (size_t i = 0; i < count; ++i) {
            uint64_t* const target = aliasTarget(base, keys[i]);
            if (!target) continue;
            targets[i] = *target;
            *target = keys[i];
        }
        for (size_t i = 0; i < count; ++i) o.before += find(keys[i]) != 0;
        if (!o.before) {
            o.loaded = load(path);
            for (size_t i = 0; i < count; ++i) o.after += find(keys[i]) != 0;
        }
        if (o.after != static_cast<int>(count)) {
            putBack(base, keys, targets, count);
            if (!o.loaded) *merged = wasMerged;
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        o.fault = true;
        putBack(base, keys, targets, count);
    }
    unlock(base + kChangeLockRva);
    return o;
}

// The banks of the server and what became of them. Any thread adds; `tick` is for the game's script thread.
class Pools {
public:
    using Log = void (*)(const std::string&);

    // False when a bank of that name was given before: the game keeps the one it took until it closes.
    bool add(const std::filesystem::path& path) {
        std::lock_guard<std::mutex> l(lock_);
        for (const auto& g : given_)
            if (_wcsicmp(g.filename().c_str(), path.filename().c_str()) == 0) return false;
        given_.push_back(path);
        waiting_.push_back(path);
        return true;
    }

    std::vector<std::filesystem::path> given() {
        std::lock_guard<std::mutex> l(lock_);
        return given_;
    }

    // Waits until the game has opened its own banks through DirectStorage: a bank opened by another device would give
    // the texture reader a handle it cannot use.
    void tick(uintptr_t base, Log log) {
        if (off_ || !base) return;
        std::vector<std::filesystem::path> files;
        {
            std::lock_guard<std::mutex> l(lock_);
            if (waiting_.empty()) return;
            uintptr_t device = 0;
            uint32_t banks = 0;
            if (!supported(base)) {
                off_ = true;
                log("textures: off: the game's bank loader is not the one of build 1.0.2.1, or something changed it");
                return;
            }
            if (!readMemory(base + kDeviceRva, &device, sizeof device) || device != base + kDirectStorageRva ||
                !readMemory(base + kCountRva, &banks, sizeof banks) || !banks)
                return;
            files.swap(waiting_);
        }
        for (const auto& file : files) {
            const auto u8 = file.u8string();
            const std::string name(reinterpret_cast<const char*>(u8.data()), u8.size());
            std::vector<uint64_t> keys;
            uint32_t banks = 0;
            std::string why = readKeys(file, keys);
            if (why.empty() && name.size() > kMaxPath) why = "its path is too long for the game";
            if (why.empty() && namedAsPart(file))
                why = "the game reads a name with a last '_' between two digits as a part of a bank: give it another name";
            if (why.empty() && (!readMemory(base + kCountRva, &banks, sizeof banks) || banks >= kMaxBanks))
                why = "the game has no place left for a bank";
            if (!why.empty()) {
                log("textures: " + name + " left out: " + why);
                continue;
            }
            std::vector<uint64_t> targets(keys.size());
            const Outcome o = mount(base, name.c_str(), keys.data(), targets.data(), keys.size());
            const std::string sum = std::to_string(o.after) + " of " + std::to_string(keys.size()) + " textures";
            if (o.fault) {
                off_ = true;
                log("textures: " + name + ": the game's loader faulted, no more banks this session");
                return;
            }
            if (o.before)
                log("textures: " + name + " left out: the game already has " + std::to_string(o.before) + " of its keys");
            else
                log("textures: " + name + (o.loaded && o.after == static_cast<int>(keys.size()) ? " added: " : " NOT added: ") + sum);
        }
    }

private:
    std::mutex lock_;
    std::vector<std::filesystem::path> given_, waiting_;
    bool off_ = false;  // the script thread's own
};

}  // namespace texture_pools
