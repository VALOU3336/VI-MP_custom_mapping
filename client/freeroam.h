// freeroam=1 (VIMP_FREEROAM=1, what `vimp play` asks by default): the game as a place to meet, not the story.
//
// Included inside vimp.cpp's namespace, just before tick() (it uses logf, iniString, sendMsg, vec, nowMs).
// What it does, once the world is up:
// - Asks the server where players start (INFO; the server's --spawn) and puts us there, once per start.
//   freeroam_spawn=x,y,z[,heading] in vimp.ini wins over the server's.
// - No police: wanted level capped at 0 and cleared every second (freeroam_wanted=1 leaves it alone).
// - Lists the game's script threads (hash of each) in vimp.log at start and whenever the list changes, so
//   the story's scripts can be named; freeroam_kill=hash,hash,... asks those threads to exit whenever they run. The story
//   starts its prologue again about once a second; looked for once a second (as before 0.2.7), each new one ran up
//   to a second before it was ended, and in that time it took the player's tasks away: getting into a car was
//   cancelled 5 times in 6. Now they are looked for every frame (freeroam_kill_ms=0; 1000 is the old way).
// - The story's mission icons go from the map and the minimap. No running script
//   keeps them: with every story script ended they are still there.
// - The story's missions and the side jobs go from the pause map too: its Story list, their icons, and the purple
//   icons of the side characters (Shirley's errands). See hideMissions().
// - After a death the story's scripts are ended with the screen black too: the death's fade gave the prologue time to
//   start and take the player to its own place. If it still does, the player goes back to where they came back to
//   life. See AfterDeath in freeroam_handoff.h.
// - Says in vimp.log how the start went, so a player who is left in the prologue can send why: a "freeroam: start
//   report:" line 30 s after the world is up (was the prologue seen, ended, did it stay ended, the spawn), and a line
//   when the world is not up a minute after our ped exists (nothing is ended until it is). See report().
#pragma once

#include "freeroam_handoff.h"

namespace freeroam {

struct State {
    bool loaded = false, on = false;
    bool wanted = false;               // freeroam_wanted=1: keep the police
    std::vector<uint32_t> kill;        // script hashes to end
    bool haveLocalSpawn = false;
    float spawn[4] = {};
    // the server's answer
    bool asked = false, answered = false, serverSpawn = false;
    uint64_t lastAsk = 0;
    int asks = 0;
    // placing us
    uint64_t readySince = 0, lastTry = 0;
    int tries = 0;
    bool placed = false;
    // scripts
    uint64_t lastScan = 0;
    std::vector<std::pair<int, uint32_t>> threads;
    int killed = 0;
    int killMs = 0;                    // freeroam_kill_ms: how often the scripts to end are looked for (0: every frame)
    uint64_t lastKillPass = 0, lastKill = 0;
    uint64_t intruderSince = 0;        // a script to end is running since then (0: none)
    uint64_t lastIntruderStart = 0, lastIntruderRan = 0;  // the last one: when it started, how long it ran
    StoryHandoff storyHandoff;
    uint64_t prologueSeen = 0;         // the prologue was last in the list of scripts (0: never)
    AfterDeath afterDeath;
    bool goingBack = false;            // place() takes the player to back, not to the spawn point
    float back[4] = {};
    // the story's map icons
    uint64_t blipNext = 0;
    int blipPass = 0, blipHidden = 0;
    bool blipFault = false;
    int missionPass = 0, missionOff = 0;
    bool missionFault = false;
    std::vector<Vector3> storyAt;      // where the story's mission blips are: a script that starts next to one is a mission's
    int missions = 0;
    // the start report (report())
    uint64_t pedSince = 0, upAt = 0;
    bool reported = false, notUpSaid = false, spawnFailed = false;
    int prologueEnded = 0, prologueKept = 0;  // F024C932 ended, and still there with the same thread after it
    uint64_t prologueFirst = 0;               // when it was first ended (0: never)
    std::vector<int> exitAsked;               // the threads already asked to exit: each is asked once
} g;

constexpr uint32_t kPrologue = 0xF024C932u;

std::vector<float> floats(const std::string& s) {
    std::vector<float> out;
    const char* p = s.c_str();
    while (*p) {
        char* end = nullptr;
        float v = std::strtof(p, &end);
        if (end == p) break;
        out.push_back(v);
        p = end;
        while (*p == ',' || *p == ' ') ++p;
    }
    return out;
}

void load() {
    g.loaded = true;
    g.on = iniString("freeroam", "0") == "1";
    if (!g.on) {
        // Said for the diagnostics: a story game (vimp play --story) ends nothing, so a new game plays its prologue.
        logf("freeroam: off (story mode): the story's scripts are left alone, a new game plays its prologue");
        return;
    }
    g.wanted = iniString("freeroam_wanted", "0") == "1";
    // Always ended: F024C932, the prologue (a new game starts it; the story starts it again whenever it ends), and
    // 02FF4AE9, the story's script of a game past the prologue (a save). freeroam_kill adds to
    // them (a vimp.ini written by an older version names only the prologue).
    g.kill = {kPrologue, 0x02FF4AE9u};
    std::string kill = iniString("freeroam_kill", "");
    for (const char* p = kill.c_str(); *p;) {
        char* end = nullptr;
        unsigned long long h = std::strtoull(p, &end, 16);
        if (end == p) break;
        if (std::find(g.kill.begin(), g.kill.end(), static_cast<uint32_t>(h)) == g.kill.end()) g.kill.push_back(static_cast<uint32_t>(h));
        p = end;
        while (*p == ',' || *p == ' ') ++p;
    }
    g.killMs = std::clamp(std::atoi(iniString("freeroam_kill_ms", "0").c_str()), 0, 5000);
    auto sp = floats(iniString("freeroam_spawn", ""));
    if (sp.size() >= 3) {
        g.haveLocalSpawn = true;
        for (size_t k = 0; k < 4; ++k) g.spawn[k] = k < sp.size() ? sp[k] : 0.0f;
    }
    logf("freeroam: on (police %s, %zu scripts to end, looked for every %d ms, spawn %s)",
         g.wanted ? "on" : "off", g.kill.size(), g.killMs, g.haveLocalSpawn ? "from vimp.ini" : "from the server");
}

// INFO_REPLY (type 13): u64 t, u16 version, string name, u8 players, u8 max, u8 has spawn, [4 Ã— f32].
// Called by onDatagram for every datagram of that type.
void onInfo(const uint8_t* b, size_t n) {
    Reader r{b + 3, n - 3};
    r.get<uint64_t>();
    r.get<uint16_t>();
    uint8_t len = r.get<uint8_t>();
    if (!r.ok || r.n < len) return;
    std::string name(reinterpret_cast<const char*>(r.p), len);
    r.p += len;
    r.n -= len;
    int players = r.get<uint8_t>(), max = r.get<uint8_t>();
    bool has = r.get<uint8_t>() != 0;
    float s[4] = {};
    if (has)
        for (float& v : s) v = r.get<float>();
    if (!r.ok || g.answered) return;
    g.answered = true;
    logf("freeroam: server \"%s\" (%d/%d players)%s", name.c_str(), players, max, has ? "" : ", no spawn point");
    if (has && !g.haveLocalSpawn) {
        g.serverSpawn = true;
        std::memcpy(g.spawn, s, sizeof s);
        logf("freeroam: spawn %.1f %.1f %.1f, heading %.0f", s[0], s[1], s[2], s[3]);
    }
}

constexpr float kMissionRange = 120.0f;

// `shown`: the world is up. Without it (a death's black screen) the story's scripts are ended all the same, but no new
// ones are learned: what the game starts to bring the player back is not a mission's.
void scanScripts(Ped me, uint64_t now, bool shown) {
    std::vector<std::pair<int, uint32_t>> now_list;
    g_step = "freeroam: script iterator";
    SCRIPT::SCRIPT_THREAD_ITERATOR_RESET();
    for (int guard = 0; guard < 512; ++guard) {
        int id = SCRIPT::SCRIPT_THREAD_ITERATOR_GET_NEXT_THREAD_ID();
        if (id == 0) break;
        g_step = "freeroam: hash of thread";
        now_list.emplace_back(id, static_cast<uint32_t>(SCRIPT::_GET_HASH_OF_THREAD(id)));
        g_step = "freeroam: script iterator";
    }
    // Forget the ones that are gone: the list stays short, and an id the game uses again is asked again.
    g.exitAsked.erase(std::remove_if(g.exitAsked.begin(), g.exitAsked.end(), [&](int id) {
        return std::none_of(now_list.begin(), now_list.end(), [&](auto& t) { return t.first == id; });
    }), g.exitAsked.end());
    // A mission's own script starts when the player comes near its blip, story script or not: one that starts within
    // kMissionRange of a mission blip joins the scripts to end. 71BD9CF7 starts everywhere, all the time; 5B5EEFFE is ours.
    if (shown && !g.storyAt.empty() && !g.threads.empty()) {
        g_step = "freeroam: our coords";
        Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
        bool close = false;
        for (auto& b : g.storyAt) close = close || std::hypot(b.x - at.x, b.y - at.y) < kMissionRange;
        if (close)
            for (auto& t : now_list) {
                if (t.second == 0x71BD9CF7u || t.second == 0x5B5EEFFEu) continue;
                if (std::find(g.kill.begin(), g.kill.end(), t.second) != g.kill.end()) continue;
                bool known = false;
                for (auto& o : g.threads) known = known || o.second == t.second;
                if (known) continue;
                g.kill.push_back(t.second);
                logf("freeroam: script %08X started next to a mission's blip: ending it from now on (%d so far)", t.second, ++g.missions);
            }
    }
    bool pass = g.killMs <= 0 || now - g.lastKillPass >= static_cast<uint64_t>(g.killMs);
    if (pass) g.lastKillPass = now;
    bool intruder = false;
    for (auto& [id, h] : now_list) {
        if (std::find(g.kill.begin(), g.kill.end(), h) != g.kill.end()) {
            intruder = true;
            if (h == kPrologue) g.prologueSeen = now;
            if (!g.intruderSince) g.intruderSince = g.lastIntruderStart = now;
            if (!pass) continue;
            // Asked, never TERMINATE_THREAD: that can fault in the game's script table and freeze the screen.
            if (std::find(g.exitAsked.begin(), g.exitAsked.end(), id) != g.exitAsked.end()) {
                if (h == kPrologue && now - g.lastKill > 5000 && g.prologueKept++ == 0)
                    logf("freeroam: the prologue (thread %d) is still running after it was asked to exit: this game does not let it go", id);
                continue;
            }
            g.exitAsked.push_back(id);
            g_step = "freeroam: ask script to exit";
            SCRIPT::_REQUEST_THREAD_EXIT(id);
            if (h == kPrologue) {
                if (!g.prologueFirst) g.prologueFirst = now;
                ++g.prologueEnded;
            }
            g.lastKill = now;
            g.lastIntruderRan = now - g.intruderSince;
            // The story starts it again about once a second: log the first time, then every 100.
            if (g.killed % 100 == 0) logf("freeroam: asked script %08X to exit (thread %d), %d times so far", h, id, g.killed + 1);
            ++g.killed;
        }
    }
    // The list without the scripts we end over and over: they would flood the log.
    auto quiet = [](std::vector<std::pair<int, uint32_t>> v) {
        v.erase(std::remove_if(v.begin(), v.end(), [](auto& t) { return std::find(g.kill.begin(), g.kill.end(), t.second) != g.kill.end(); }), v.end());
        return v;
    };
    if (!intruder || pass) g.intruderSince = 0;
    if (!shown) return;
    if (quiet(now_list) != quiet(g.threads)) {
        std::string added, gone;
        char one[24];
        for (auto& t : now_list)
            if (std::find(g.threads.begin(), g.threads.end(), t) == g.threads.end()) {
                snprintf(one, sizeof one, " %08X:%d", t.second, t.first);
                added += one;
            }
        for (auto& t : g.threads)
            if (std::find(now_list.begin(), now_list.end(), t) == now_list.end()) {
                snprintf(one, sizeof one, " %08X:%d", t.second, t.first);
                gone += one;
            }
        logf("freeroam: %zu scripts; new:%s%s%s", now_list.size(), added.empty() ? " -" : added.c_str(),
             gone.empty() ? "" : "; gone:", gone.c_str());
        g.threads = now_list;
    }
    g.lastScan = now;
}

void place(Ped me, uint64_t now) {
    const float* goal = g.goingBack ? g.back : g.spawn;
    const char* where = g.goingBack ? "where the player came back to life" : "the spawn point";
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    float dx = at.x - goal[0], dy = at.y - goal[1];
    if (dx * dx + dy * dy < 3.0f * 3.0f) {
        g.placed = true;
        logf("freeroam: at %s (try %d)", where, g.tries);
        g.goingBack = false;
        return;
    }
    // As the autotest learned: one SET_ENTITY_COORDS right after loading may not take; try each 1.5 s,
    // alternating with the game's own teleport.
    if (now - g.lastTry < 1500) return;
    if (g.tries >= 8) {
        g.placed = true;
        g.spawnFailed = !g.goingBack;
        logf("freeroam: could not move to %s (still %.0f m away)", where, std::sqrt(dx * dx + dy * dy));
        g.goingBack = false;
        return;
    }
    g.lastTry = now;
    Vector3 to = vec(goal[0], goal[1], goal[2]);
    if (g.tries % 2 == 0) {
        ENTITY::SET_ENTITY_COORDS_NO_OFFSET(me, to, FALSE, FALSE, FALSE, -1.0f);
        ENTITY::SET_ENTITY_HEADING(me, goal[3]);
    } else {
        PLAYER::START_PLAYER_TELEPORT(PLAYER::GET_PLAYER_INDEX(), to, goal[3], TRUE, TRUE, TRUE, FALSE, FALSE, FALSE);
    }
    ++g.tries;
}

// The story's map icons. The blips the game makes itself (missions, shops, the safehouse) are in its blip pool but
// are not script blips: DOES_BLIP_EXIST says no to every one of them, so no native lists them. The pool is read
// instead (game 1.0.2.1; the read site's bytes are checked first, and without them the icons are left alone): each
// blip in use has its id ((slot << 8) | generation) and its type, the joaat of its style's name. Those of
// blip_style_mission (and the story's timed one) get the game's own "hidden" modifier with BLIP_ADD_MODIFIER, which
// does take their ids. A shop the story points at carries blip_modifier_mission (a pink pin with the mission's
// text, which stays when the modifier is taken off): that one shop is hidden too; the shop itself still works.
// Every 2 s, for the ones the story adds later. The other shops, the safehouse and the
// players' blips (blips.h) are other types and stay.
// A mission also has a script of its own, which the game starts when the player comes near its blip, whether or
// not the story's script runs: scanScripts() ends the ones that start next to a mission blip.
// The pool's address and the blip's layout are the ones viper documents (viper-layout, game.rs: BLIP_POOL, blip::ID,
// blip::TYPE, blip::STYLES), GPL-3.0-or-later.
constexpr uintptr_t kBlipPoolSite = 0x00C1C166, kBlipPool = 0x07BC6828;  // `mov rcx, [rip+X]`, X = the pool
constexpr uint8_t kBlipPoolSiteBytes[] = {0x48, 0x8B, 0x0D, 0xBB, 0xA6, 0xFA, 0x06};
constexpr uint32_t kBlipSize = 336, kBlipType = 136, kBlipStyleCount = 68, kBlipStyles = 72, kBlipId = 320, kBlipRemoving = 330;
constexpr Hash kStyleMission = 0x63B83205;  // joaat "blip_style_mission"
constexpr Hash kStyleTimed = 0x50A12A3A;    // name not known: the story's grey icon with a clock
constexpr Hash kModifierMission = 0x847B687A;  // joaat "blip_modifier_mission": on other styles the story uses
constexpr Hash kModifierHidden = 0xB946AEF0;   // joaat "blip_modifier_hidden"

// Where the missions are (game 1.0.2.1). The game has one table with everything the map can show or start: shops,
// races, collectibles, missions (3569 entries), by the hash of their name. It is a hash map of groups of 16: 16
// control bytes (the top bit set: free), then 16 entries of 0xD0 bytes. Each entry is in a category, categories have
// a parent, and bit 0 of its flags says it is on. With it off, the entry leaves the pause map's lists and the game
// takes its blip away; a shop that a job pointed at gets its own icon back or goes on as it was.
// BD255B9F is the category of the story's missions (with the heist's and the optional ones in categories under it),
// 86E92294 the one of the side characters' jobs.
constexpr uintptr_t kPlacesSize = 0x09E25070, kPlacesGroups = 0x09E25078;
constexpr uintptr_t kPlacesSizeSite = 0x02F04FE9, kPlacesGroupsSite = 0x02F04FF6;  // the game's own lookup reading both
constexpr uint8_t kPlacesSizeSiteBytes[] = {0x8B, 0x15, 0x81, 0x00, 0xF2, 0x06};
constexpr uint8_t kPlacesGroupsSiteBytes[] = {0x48, 0x8B, 0x05, 0x7B, 0x00, 0xF2, 0x06};
constexpr uint32_t kPlaceGroupSize = 0xD10, kPlaceSize = 0xD0, kPlaceCategory = 0x10, kPlaceFlags = 0x18;
constexpr uint32_t kCategoryParent = 8;
constexpr Hash kCategoryMissions = 0xBD255B9F, kCategorySideJobs = 0x86E92294;

int guardedPlacesKnown() {
    __try {
        const uint8_t* base = reinterpret_cast<const uint8_t*>(vimp::host::gameBase());
        return std::memcmp(base + kPlacesSizeSite, kPlacesSizeSiteBytes, sizeof kPlacesSizeSiteBytes) == 0 &&
                       std::memcmp(base + kPlacesGroupsSite, kPlacesGroupsSiteBytes, sizeof kPlacesGroupsSiteBytes) == 0
                   ? 1 : 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}

// Turns off the missions and side jobs that are on; how many, -1 on a fault or a table that does not look right.
int guardedMissionsOff() {
    int off = 0;
    __try {
        uintptr_t base = reinterpret_cast<uintptr_t>(vimp::host::gameBase());
        uint32_t size = *reinterpret_cast<uint32_t*>(base + kPlacesSize);
        uintptr_t groups = *reinterpret_cast<uintptr_t*>(base + kPlacesGroups);
        if (!size || !groups) return 0;  // before the game fills it
        if (size > 65536 || (size & (size - 1))) return -1;
        for (uint32_t i = 0; i < size; ++i) {
            uintptr_t group = groups + static_cast<uintptr_t>(i) * kPlaceGroupSize;
            for (uint32_t k = 0; k < 16; ++k) {
                if (*reinterpret_cast<uint8_t*>(group + k) & 0x80) continue;
                uintptr_t place = group + 16 + k * kPlaceSize;
                volatile long* flags = reinterpret_cast<volatile long*>(place + kPlaceFlags);
                if (!(*flags & 1)) continue;
                uintptr_t category = *reinterpret_cast<uintptr_t*>(place + kPlaceCategory);
                for (int depth = 0; category && depth < 12; ++depth) {
                    uint32_t name = *reinterpret_cast<uint32_t*>(category);
                    if (name == kCategoryMissions || name == kCategorySideJobs) {
                        _InterlockedAnd(flags, ~1L);
                        ++off;
                        break;
                    }
                    category = *reinterpret_cast<uintptr_t*>(category + kCategoryParent);
                }
            }
        }
        return off;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return -1; }
}

// Every 2 s with the icons: the game turns some on later (a save's, when the one before them is done).
void hideMissions() {
    if (g.missionFault) return;
    if (!g.missionPass++ && !guardedPlacesKnown()) {
        g.missionFault = true;
        logf("freeroam: missions: this build of the game keeps them elsewhere: they stay in the pause map's lists");
        return;
    }
    int off = guardedMissionsOff();
    if (off < 0) {
        g.missionFault = true;
        logf("freeroam: missions: the game's table could not be read: they stay in the pause map's lists from now on");
    } else if (off) {
        g.missionOff += off;
        logf("freeroam: missions: %d of the story's and side jobs off the map and its lists (%d so far)", off, g.missionOff);
    }
}

// 1: the pool is where this build has it. 0: another build, nothing is read.
int guardedBlipPoolKnown() {
    __try {
        const uint8_t* site = reinterpret_cast<const uint8_t*>(reinterpret_cast<uintptr_t>(vimp::host::gameBase()) + kBlipPoolSite);
        return std::memcmp(site, kBlipPoolSiteBytes, sizeof kBlipPoolSiteBytes) == 0 ? 1 : 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}

// Kept once seen: hideMissions() takes the blip away, and the mission's script must still be known by its place.
void addStoryAt(const Vector3& at) {
    for (auto& b : g.storyAt)
        if (std::hypot(b.x - at.x, b.y - at.y) < 1.0f) return;
    if (g.storyAt.size() < 64) g.storyAt.push_back(at);
}

// Hides the story's blips that are not hidden yet; how many it changed, -1 on a fault or a pool that does not look right.
int guardedHideStoryBlips() {
    int hidden = 0;
    __try {
        uintptr_t pool = *reinterpret_cast<uintptr_t*>(reinterpret_cast<uintptr_t>(vimp::host::gameBase()) + kBlipPool);
        if (!pool) return 0;  // before the map is up
        uintptr_t storage = *reinterpret_cast<uintptr_t*>(pool);
        uint32_t size = *reinterpret_cast<uint32_t*>(pool + 8), capacity = *reinterpret_cast<uint32_t*>(pool + 12);
        if (!storage || size != kBlipSize || capacity == 0 || capacity > 65536) return -1;
        // The game commits the pool's memory as it fills: past that, reading a slot faults.
        MEMORY_BASIC_INFORMATION mem{};
        if (!VirtualQuery(reinterpret_cast<const void*>(storage), &mem, sizeof mem) || mem.State != MEM_COMMIT) return -1;
        uintptr_t committed = (reinterpret_cast<uintptr_t>(mem.BaseAddress) + mem.RegionSize - storage) / size;
        if (committed < capacity) capacity = static_cast<uint32_t>(committed);
        for (uint32_t i = 0; i < capacity; ++i) {
            uintptr_t b = storage + static_cast<uintptr_t>(i) * size;
            uint32_t id = *reinterpret_cast<uint32_t*>(b + kBlipId);
            // A blip's id has its own slot in it.
            if (!id || (id >> 8) != i || *reinterpret_cast<uint8_t*>(b + kBlipRemoving)) continue;
            uint32_t type = *reinterpret_cast<uint32_t*>(b + kBlipType);
            uint32_t styles = *reinterpret_cast<uint32_t*>(b + kBlipStyleCount);
            const uint32_t* style = *reinterpret_cast<const uint32_t**>(b + kBlipStyles);
            bool story = type == kStyleMission || type == kStyleTimed, marked = false, already = false;
            for (uint32_t k = 0; style && k < styles && k < 16; ++k) {
                marked = marked || style[k] == kModifierMission;
                already = already || style[k] == kModifierHidden;
            }
            if (type == kStyleMission) addStoryAt(gta::invoke<Vector3>(0x684259FCDFE3CE68ull, static_cast<int>(id)));  // GET_BLIP_COORDS
            if ((story || marked) && !already)
                if (gta::invoke<BOOL>(0x40E921D099D2C9B5ull, static_cast<int>(id), kModifierHidden)) ++hidden;  // BLIP_ADD_MODIFIER
        }
        return hidden;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return -1; }
}

void hideStoryBlips() {
    if (g.blipFault) return;
    if (!g.blipPass++ && !guardedBlipPoolKnown()) {
        g.blipFault = true;
        logf("freeroam: map icons: this build of the game keeps its blips elsewhere: the story's are left on the map");
        return;
    }
    int hidden = guardedHideStoryBlips();
    if (hidden < 0) {
        g.blipFault = true;
        logf("freeroam: map icons: the blip pool could not be read: the story's are left on the map from now on");
        return;
    }
    if (hidden) {
        g.blipHidden += hidden;
        logf("freeroam: map icons: %d of the story's hidden (%d so far)", hidden, g.blipHidden);
    }
}

// The start report, for a player who is left in the prologue: one line 30 s after the world is up, which
// Settings > Save diagnostics also puts in its summary (cli/src/diag.rs start_report).
void report(Ped me, uint64_t now) {
    if (g.reported || now - g.upAt < 30000) return;
    g.reported = true;
    std::string prologue;
    char b[200];
    if (!g.prologueEnded) {
        prologue = "never seen (this game did not start it: a save past it, or a game whose prologue is another script)";
    } else {
        snprintf(b, sizeof b, "ended %d times, first %llu ms after the world was up%s", g.prologueEnded,
                 (unsigned long long)(g.prologueFirst - g.upAt),
                 g.prologueKept ? ", BUT it kept running after it was ended" : ", it stays ended");
        prologue = b;
    }
    const char* spawn = g.placed ? (g.spawnFailed ? "could not move there" : "at the server's spawn point")
                        : (g.haveLocalSpawn || g.serverSpawn) ? "still moving there"
                        : g.answered ? "the server has none (the player stays where the game put them)"
                                     : "the server did not answer";
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    logf("freeroam: start report: prologue (%08X) %s; spawn: %s; at %.0f %.0f %.0f; %zu scripts running, %d ended in all",
         kPrologue, prologue.c_str(), spawn, at.x, at.y, at.z, g.threads.size(), g.killed);
}

// A story script we ended may leave its cameras on and the player held.
void releasePlayer(Ped me) {
    vimp::gamehost::GameCamera::render_script_cameras_now(false);
    TASK::CLEAR_PED_TASKS_IMMEDIATELY(me, FALSE, FALSE);
    ENTITY::FREEZE_ENTITY_POSITION(me, FALSE);
    logf("freeroam: script cameras off, player tasks cleared");
}

// The prologue took the player to its place after a death: back to where they came back to life, once for each death.
void watchDeath(Ped me, uint64_t now) {
    bool dead = ENTITY::IS_ENTITY_DEAD(me) != 0;
    if (dead) g.goingBack = false;
    if (!dead && !g.afterDeath.watching()) return;
    Vector3 at = ENTITY::GET_ENTITY_COORDS(me, FALSE);
    bool ran = g.prologueSeen && now - g.prologueSeen < 2000;
    if (g.afterDeath.step(dead, ran, {at.x, at.y, at.z}, now)) {
        const AfterDeath::Place& to = g.afterDeath.last;
        logf("freeroam: the prologue took the player from %.1f %.1f %.1f after a death: going back", to.x, to.y, to.z);
        releasePlayer(me);
        g.back[0] = to.x;
        g.back[1] = to.y;
        g.back[2] = to.z;
        g.back[3] = ENTITY::GET_ENTITY_HEADING(me);
        g.goingBack = true;
        g.tries = 0;
        g.lastTry = 0;
    }
    // Moved somewhere else meanwhile (a resource): theirs to decide.
    if (g.goingBack && !AfterDeath::atPrologue({at.x, at.y, at.z}) && std::hypot(at.x - g.back[0], at.y - g.back[1]) > 3.0f)
        g.goingBack = false;
    if (g.goingBack) place(me, now);
}

// Every frame, from tick().
void step(Ped me, uint64_t now) {
    if (!g.loaded) load();
    if (!g.on) return;
    // Ask the server once, again every 2 s until it answers (10 times at most).
    if (!g.answered && g.asks < 10 && now - g.lastAsk >= 2000) {
        Writer w(6 /* INFO */);
        w.put<uint64_t>(now);
        sendMsg(w);
        g.lastAsk = now;
        ++g.asks;
    }
    // The world is up: our ped exists, no loading screen, the screen faded in, for 3 s.
    bool loading = DLC::GET_IS_LOADING_SCREEN_ACTIVE(), fadedIn = vimp::gamehost::GameCamera::is_screen_faded_in();
    bool up = me.valid() && !loading && fadedIn;
    if (me.valid() && !g.pedSince) g.pedSince = now;
    if (!up) g.readySince = 0;
    else if (!g.readySince) g.readySince = now;
    const bool shown = up && now - g.readySince >= 3000;
    // Once the world was up, a black screen is a death's (or a script's): the story's scripts are still ended.
    if (g.upAt && me.valid() && !loading) {
        if (!shown) scanScripts(me, now, false);
        watchDeath(me, now);
    }
    if (!up) {
        // Nothing of the story is ended before the world is up: say it when that takes long (a game held in a
        // loading screen or a faded-out cut scene would play its prologue).
        if (g.pedSince && !g.upAt && !g.notUpSaid && now - g.pedSince >= 60000) {
            g.notUpSaid = true;
            logf("freeroam: the world is not up 60 s after our ped exists (loading screen %s, screen faded in %s): "
                 "the story's scripts are not ended until it is",
                 loading ? "on" : "off", fadedIn ? "yes" : "no");
        }
        return;
    }
    if (!shown) return;
    if (!g.upAt) {
        g.upAt = now;
        if (g.notUpSaid) logf("freeroam: the world is up %llu s after our ped existed", (unsigned long long)((now - g.pedSince) / 1000));
    }
    static uint64_t lastWanted = 0;
    scanScripts(me, now, true);
    if (!g.wanted && now - lastWanted >= 1000) {
        lastWanted = now;
        PLAYER::SET_MAX_WANTED_LEVEL(0);
        PLAYER::CLEAR_PLAYER_WANTED_LEVEL(me);
    }
    // The first story script ended: the player is given back, then placed again.
    g.storyHandoff.afterScan(g.killed, [&] {
        releasePlayer(me);
        g.placed = g.spawnFailed = false;
        g.tries = 0;
    });
    if (!g.placed && !g.goingBack && (g.haveLocalSpawn || g.serverSpawn)) place(me, now);
    if (now >= g.blipNext) {
        g.blipNext = now + 2000;
        hideStoryBlips();  // first: it notes where the missions are before hideMissions() takes their blips
        hideMissions();
    }
    report(me, now);
}

// For the log of a cancelled enter (vimp.cpp enterWatch): what the story's script did around then.
std::string intruderText(uint64_t now) {
    if (!g.on || g.kill.empty()) return "none to end";
    if (!g.lastIntruderStart) return "none seen yet";
    char b[160];
    snprintf(b, sizeof b, "last started %llu ms ago, ran %llu ms%s; looked for every %d ms",
             (unsigned long long)(now - g.lastIntruderStart), (unsigned long long)g.lastIntruderRan,
             g.intruderSince ? " (one is running now)" : "", g.killMs);
    return b;
}

void setKillMs(int ms) { g.killMs = ms; }

}  // namespace freeroam
