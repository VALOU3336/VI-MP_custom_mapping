#include "freeroam_handoff.h"
#include <cstdio>

// The death in the log of 25 December: hospital, then a resource's clinic, then the prologue's place.
static int afterDeath() {
    using freeroam::AfterDeath;
    const AfterDeath::Place street{-1714.9f, -1974.7f, 4.6f}, hospital{-1662.4f, -2358.7f, 5.0f},
        clinic{-2004.1f, -5189.8f, 50.9f}, prologue{1828.5f, 139.7f, 2.8f};
    int failed = 0;
    auto check = [&](bool ok, const char* what) {
        if (!ok) { std::puts(what); ++failed; }
    };
    AfterDeath d;
    check(!d.step(false, true, street, 1000) && !d.step(false, true, prologue, 1020), "No death: nothing is put back");
    check(!d.step(true, true, street, 2000) && d.watching(), "A dead player is not moved");
    check(!d.step(false, true, hospital, 9500), "The game's hospital is a place to stay");
    check(!d.step(false, true, clinic, 12000), "A resource's own teleport is left alone");
    check(d.step(false, true, prologue, 18000), "The prologue took the player: put back");
    check(d.last.x == clinic.x && d.last.y == clinic.y && d.last.z == clinic.z, "Back to the clinic");
    check(!d.step(false, true, clinic, 18020) && !d.step(false, true, prologue, 18040), "Once for each death");
    d.step(true, true, clinic, 30000);
    d.step(false, true, hospital, 37000);
    check(d.step(false, true, prologue, 39000) && d.last.x == hospital.x, "And again after the next death");

    AfterDeath quiet;  // a player's own save: no prologue
    quiet.step(true, false, street, 0);
    quiet.step(false, false, hospital, 7000);
    check(!quiet.step(false, false, prologue, 8000), "Without the prologue a teleport there is someone's own");

    AfterDeath walker;
    walker.step(true, true, street, 0);
    walker.step(false, true, {1700.0f, 139.7f, 2.8f}, 7000);
    bool moved = false;
    for (int i = 1; i <= 128; ++i) moved = moved || walker.step(false, true, {1700.0f + i, 139.7f, 2.8f}, 7000 + i * 100);
    check(!moved, "Walking there is not a jump");

    AfterDeath late;
    late.step(true, true, street, 0);
    late.step(false, true, hospital, 7000);
    check(!late.step(false, true, prologue, 7001 + AfterDeath::kWatchMs) && !late.watching(), "Long after a death: left alone");
    return failed;
}

int main() {
    if (afterDeath()) return 1;
    freeroam::StoryHandoff handoff;
    int restores = 0;
    bool scriptCamRendering = true;  // The opening shot belongs to the story.
    auto restoreGameplay = [&] { ++restores; scriptCamRendering = false; };

    for (int i = 0; i < 60; ++i) handoff.afterScan(0, restoreGameplay);
    if (!scriptCamRendering || restores != 0) {
        std::puts("Disabled the camera before a story thread was ended");
        return 1;
    }

    handoff.afterScan(2, restoreGameplay);  // Two threads ended in the initial scan.
    if (scriptCamRendering || restores != 1) {
        std::puts("The opening shot was not released exactly once");
        return 1;
    }

    scriptCamRendering = true;  // A resource enables its own camera once, not every tick.
    for (int frame = 0; frame < 600; ++frame) {
        handoff.afterScan(2 + frame / 60, restoreGameplay);  // Idle scans and story respawns.
        if (!scriptCamRendering || restores != 1) {
            std::puts("A later scan reset a resource-owned camera");
            return 1;
        }
    }

    freeroam::StoryHandoff nextSession;
    nextSession.afterScan(1, restoreGameplay);
    if (scriptCamRendering || restores != 2) return 1;
    return 0;
}
