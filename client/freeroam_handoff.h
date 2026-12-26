#pragma once

#include <cmath>
#include <cstdint>

namespace freeroam {

// TERMINATE_THREAD can run again whenever the story restarts. Restoring gameplay
// cameras is global, not scoped to that thread: only do it on the first handoff.
struct StoryHandoff {
    template <class Restore>
    void afterScan(int totalEnded, Restore restore) {
        if (done || totalEnded == 0) return;
        done = true;
        restore();
    }

private:
    bool done = false;
};

// After a death the game's prologue may take the player to its own place, seconds after they came back to life (a
// hospital, or where a resource put them). Told apart from a resource's own teleport by all of these: soon after a
// death, the prologue ran just now, and one far jump that ends at the prologue's place. At most once for each death.
struct AfterDeath {
    struct Place { float x, y, z; };
    // Where the prologue puts the player: the same in the logs of two games (0.3.9-beta.1 and 0.3.10-beta.2).
    static constexpr float kPrologueX = 1828.5f, kPrologueY = 139.7f;
    static constexpr float kNear = 30.0f, kJump = 100.0f;  // m, on the map
    static constexpr uint64_t kWatchMs = 60000;            // from coming back to life

    Place last{};  // the last place of this new life: where to go back to when step() says so

    static bool atPrologue(Place at) { return std::hypot(at.x - kPrologueX, at.y - kPrologueY) < kNear; }
    bool watching() const { return died; }

    // Every frame. True: the prologue just took the player away from `last`.
    bool step(bool dead, bool prologueRan, Place at, uint64_t now) {
        if (dead) {
            died = true;
            have = false;
            return false;
        }
        if (!died) return false;
        if (!have) {
            have = true;
            aliveAt = now;
            last = at;
            return false;
        }
        if (now - aliveAt > kWatchMs) {
            died = false;
            return false;
        }
        if (prologueRan && std::hypot(at.x - last.x, at.y - last.y) > kJump &&
            atPrologue(at)) {
            died = false;
            return true;
        }
        last = at;
        return false;
    }

private:
    bool died = false, have = false;
    uint64_t aliveAt = 0;
};

}  // namespace freeroam
