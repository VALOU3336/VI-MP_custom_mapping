VI:MP @VERSION@ - experimental multiplayer for GTA VI running under larp
=====================================================================

This is an experimental build. Expect bugs, and back up your saves.

What you need
-------------
- Windows 10 or 11, 64-bit.
- A working larp setup that already starts GTA VI on your PC (larp folder with bin\larp.exe).
  larp forks (larp-amd...), VIctory forks (Raptor...) and Darner work too, untested: see docs/RUNTIMES.md
  in the source. VI:MP does not include the game or any of them.
- Microsoft Edge WebView2 Runtime for the VI:MP window (already part of Windows 10/11).
- Nothing else: the programs are built with the C runtime inside (no VC++ redistributable needed).

What is in this zip
-------------------
  vimp.exe          the VI:MP window and command line (installs the client, hosts, starts the game connected)
  vimp.asi          the VI:MP client, a ViceHook plugin loaded by the game
  ViceHook.dll      Original ViceHook 0.6.0 (MIT, https://github.com/0x000NULL/vicehook), needed by vimp.asi
  loader\           ViceHook's loader (xinput1_4.dll), only for game layers that load no mods by themselves,
                    such as VIctory forks (Raptor); vimp.exe puts it beside that layer's program
  vimp.ini.example  client settings; copied to larp\mods\vimp.ini on the first install
  vimp-server.exe   the server (the window's "Host server" runs it for you)
  server.cfg.example  every server setting with its default, commented: copy it to server.cfg
  vimp-bot.exe      test players for a server
  server\           an example server.cfg with the default resources (player blips, admin commands, hardcap...)
                    and one example resource
  licenses\, LICENSE, THIRD_PARTY.md   licences

Play (join a friend's server)
-----------------------------
1. Unzip this folder anywhere, for example C:\Games\VI-MP. Keep the files together.
2. Double-click vimp.exe. The VI:MP window opens.
3. The first time, a quick setup asks which build you play with (larp, VIctory or Darner), its folder,
   the game exe if the build does not know it, and your player name, with a tick on each one it finds.
   (Later: Settings > Run quick setup, or set the same fields in Settings and Save.)
   The window then copies ViceHook.dll and vimp.asi into larp\mods by itself (and vimp.ini the first time),
   and updates them when this zip has newer ones. The footer shows their state. Close the game first
   if it is open, or it cannot replace them.
4. Type the host's address (IP:7788, or just the IP) in "Direct connect" and press Enter, or select the
   server in the list. If the server is locked, type its password in the box that appears. Press Connect.

Same from a terminal:
    vimp config larp "D:\larp"
    vimp config name YourName
    vimp play 203.0.113.10:7788      (add --password P for a locked server)

By default you start in online freeroam with no save game (VI:MP uses a data folder of its own,
larp\vimp\<name>\data, and clears the game's autosaves there before each start; your story save is not
touched). Use --story to play from your save.
The world has only players by default (no ambient people or traffic, which each game would make on
its own): players_only=0 in vimp.ini brings them back.

Admin commands (the example server.cfg has the lines that give them to you, commented out):
  /players, /tp <id or name>, /bring <id or name>, /announce <text>, /kick, /ban, /unban, /banlist

In game:
  F2   settings menu (interface, chat, voice; changes are saved to vimp.ini at once)
  F3   show/hide the player list
  T    text chat (Enter sends, Esc closes)
  N    hold to talk (voice chat; or "Open microphone" in F2). Bottom right shows TALKING, your mic level
       and how many players hear you. Pick and test your microphone and speakers in F2 or in the
       window's Settings.
  /car in the chat: a car in front of you, with you at the wheel (/car 1-4 picks one); others see it
  F11  show/hide the debug panel, once "Debug panel" is turned on in F2 (off by default)
Client settings: larp\mods\vimp.ini (also in the window's Settings, which a running game picks up).
To take the client out of larp:  vimp remove

Updates
-------
When the window opens it asks GitHub for a newer VI:MP release and installs it over these files (your
config.ini, vimp.ini, server.cfg and resources are kept). Change it with
    vimp config auto_update auto|notify|off
or check by hand with  vimp update --check

Update channel: Stable (the default) gets only normal releases. Beta also gets test versions
(GitHub pre-releases such as X.Y.Z-beta.1) before everyone else. Pick it in the window under
Settings > Updates > Channel, or from a terminal:
    vimp config update_channel beta      (back to Stable: vimp config update_channel stable)
    vimp update --beta                   (look on the Beta channel for this one run)
Changing the channel alone does not downgrade: you stay on the beta until a newer stable release is out.

Version to play (to join a server that runs another version, or to go back from a beta): in the
window, Settings > Updates > Version to play, or press the VI:MP version in the footer. A server
that runs another version than yours also shows "Play vX.Y.Z" in its details. Stable or Staging
installs the newest release of that channel (older than yours too) and follows it from then on;
one version of its own stays until you pick Stable or Staging again (automatic updates wait
meanwhile). VI:MP restarts on the version you picked; your settings stay. From a terminal:
    vimp update --list                   the versions you can pick
    vimp update --to stable              (or --to staging, or --to 0.2.7)
If VI:MP cannot open itself again after an update, it shows "Restart now"; or just open vimp.exe
again.

Host a server
-------------
In the window press "Host server": name, port (default 7788), who can join ("This PC" or "Network and
internet"), max players, password, spawn point, resources and convars. It is saved as a FiveM-style
server.cfg and runs while the window is open. With a password the server shows as locked and players type it
when they connect. Under Advanced you can set the tick rate (10-30 Hz) and the streaming range (50-1000 m).
Saved servers: "Add server" keeps an IP or host in the list, and Refresh asks every server again.

From a terminal:
    vimp host --lan --name "My server"
or
    vimp-server --bind 0.0.0.0:7788 --name "My server" --cfg server\server.cfg

The server uses port 7788: UDP for the game (and voice), TCP on the same number for the server info.
Allow vimp-server.exe in the Windows firewall (Windows asks once). Players outside your network need
UDP 7788 and TCP 7788 forwarded on your router, or a VPN such as Tailscale/ZeroTier/Radmin VPN with its IP.

VI:MP is free software under the GNU General Public License, version 3 or later (see LICENSE).
Source code and more: https://github.com/VALOU3336/VI-MP_custom_mapping
Not affiliated with Rockstar Games or Take-Two Interactive.
