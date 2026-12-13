// The VI:MP window. It knows nothing about the game: it asks `host` for everything, the program that shows it
// (vimp.exe with a WebView). Without a host (opened in a browser) it uses sample data, for design work.
//
// Contract with the host (docs/IDENTITY.md):
//   host -> window:  window.vimp.state({ profile, game, client, vicehook, servers: [...] })
//                    window.vimp.server({ id, ...fields })        one server that changed (ping, players)
//                    window.vimp.notice({ kind: 'ok'|'bad'|'info', text })   a short notice, bottom left
//   window -> host:  { cmd: 'play', id } | { cmd: 'direct', addr } | { cmd: 'fav', id, on, name }
//                    { cmd: 'copy', text } | { cmd: 'win', what: 'min'|'max'|'close'|'drag' }
//                    { cmd: 'open', link: 'discord'|'fluxer'|'github' } opens one of the footer's links in the
//                    browser, by name: the host has the addresses and opens nothing else
//                    { cmd: 'host_save', name, port, lan, max, password, spawn, resources, ensure, convars, mappingFolder, mappingKit, mappingFacades, tickHz, range, start }
//                    (ensure: one resource a line; convars: one key=value a line) | { cmd: 'host_stop' }
//                    { cmd: 'play', id, password }: password only for a locked server
//                    { cmd: 'manual', host, port, name } adds a server by hand | { cmd: 'manual', addr, on: false } removes it
//                    { cmd: 'manual_clear' } removes every server added by hand
//                    { cmd: 'recent_remove', addr } takes one out of Recent | { cmd: 'recent_remove', all: true } empties it
//                    (state.servers[].manual: the address it was added as, or null)
//   Where a server comes from (Servers' tabs): servers[].public (on the masterlist), .manual, .local (this PC),
//                    .lan (local network), .fav, .recent, and .from: fav|manual|public|scan|recent, the first of them.
//                    state.publicList: { open, tried, count, error } how the last masterlist fetch went
//                    { cmd: 'public', on } the page shows Servers > Public (or left it): only then does the host
//                    fetch the masterlist (on opening the tab, every minute while open, and on Refresh) and ask
//                    its servers; meanwhile state.servers has none of them and publicList.count is the last count
//                    { cmd: 'refresh' } | { cmd: 'ready' } | { cmd: 'settings', name, larp, game, resolution, ... }
//                    { cmd: 'profile', name, remove } | { cmd: 'browse', what: 'larp'|'game'|'resources' }
//   state.host: the Host server screen's server.cfg; state.hosting: the server this window runs (or null)
//   host -> window:  window.vimp.picked({ what, path })   the file picked after 'browse'
//   Microphone and speakers (Settings): { cmd: 'audio_devices' } -> window.vimp.audio({ inputs, outputs: [{ id, name, default }] })
//                    { cmd: 'mic_test', on, input, output, monitor, gain } -> window.vimp.level(0..1) 25 times a second (-1: failed)
//                    { cmd: 'sound_test', output }   a two-note chime on those speakers
//   Updates (GitHub releases): { cmd: 'update_check' } | { cmd: 'update_install' } | { cmd: 'update_restart' }
//                    -> window.vimp.update({ status, current, latest, beta, page, notes, progress, error, mode, channel })
//                    status: checking|current|available|pinned|downloading|installing|restarting|updated|error|off|dev
//                    (updated: the new files are in place but it could not restart by itself: Restart now)
//                    (pin: the version picked to stay on, or null; pinned: a newer one is out, but it stays)
//   Versions (Settings > Updates > Version to play, and a server that runs another version):
//                    { cmd: 'versions', force } -> window.vimp.versions({ current, channel, pin, dev, stable, staging,
//                    list: [{ v, beta, date, page }], error })   stable/staging: what each would install
//                    { cmd: 'version_use', to: 'stable'|'staging'|'<version>' }: installs it, older ones too, and
//                    restarts. stable/staging follow that channel from then on; a version stays (pin) until the next pick
//   Quick setup (first run): state.setup is true until it is finished or skipped, while there is no game folder.
//                    { cmd: 'setup_check', seq, larp, game, runtime, name } -> window.vimp.setupCheck({ seq,
//                      layer: { ok, text, family, label, root, mods, other }, game: { ok, text, path, auto, warn },
//                      client: { ok, text }, name: { ok, text, value } })   nothing is saved
//                    { cmd: 'setup_scan' } -> window.vimp.setupFound([{ family, label, root, exe }])   builds on this PC
//                    Save: { cmd: 'settings', larp, game, runtime, name, setup: 'done' } | Skip: { cmd: 'setup_done' }
//                    { cmd: 'browse', what, runtime }: runtime narrows the picker to that build's program
(() => {
  const $ = (s) => document.querySelector(s);
  const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const webview = window.chrome && window.chrome.webview;
  const send = (m) => (window.ipc ? window.ipc.postMessage(JSON.stringify(m)) : webview ? webview.postMessage(m) : sample(m));

  // The community, in the footer: [name sent in 'open', label, address shown on hover]. The host keeps the
  // same list (LINKS in cli/src/window.rs).
  const LINKS = [['discord', 'Discord', 'discord.gg/PAAVfqVw6M'], ['fluxer', 'Fluxer', 'fluxer.gg/d1mOVKb1'], ['github', 'GitHub', 'github.com/bcortezf/VI-MP']];
  const MODES = { rp: ['Roleplay', 'rp'], free: ['Freeroam', 'free'], races: ['Racing', 'races'] };
  const FILTERS = [
    ['all', 'All', () => true], ['rp', 'Roleplay', (s) => s.mode === 'rp'], ['free', 'Freeroam', (s) => s.mode === 'free'],
    ['races', 'Racing', (s) => s.mode === 'races'], ['room', 'Has room', (s) => s.players < s.slots],
    ['open', 'No password', (s) => !s.locked],
  ];
  // Servers' tabs, by where a server comes from. A server can be in more than one (a public server you also
  // added); Favorites and Recent are views of their own, up in the title bar.
  const SOURCES = [
    ['public', 'Public', (s) => !!s.public],
    ['added', 'Added', (s) => !!s.manual],
    ['local', 'Local', (s) => (s.local || s.lan) && s.from !== 'recent'],
  ];
  let savedSrc = null;
  try { savedSrc = localStorage.getItem('vimp.source'); } catch (_) { /* no storage */ }
  const st = { servers: [], sel: null, view: 'all', src: SOURCES.some((x) => x[0] === savedSrc) ? savedSrc : null, filter: 'all', q: '', info: {}, update: null, updHidden: false, confirm: null, versions: null, verAsked: false, verPick: null, verConfirm: null, gone: { manual: new Set(), recent: new Set() }, join: null };

  const pingClass = (p) => (p == null ? '' : p < 80 ? 'p-ok' : p < 160 ? 'p-warn' : 'p-bad');
  const alive = (s) => s.ping != null;
  const inSource = (k) => SOURCES.find((x) => x[0] === k)[2];
  // The list the current view or tab shows, before the mode filter and the search.
  const inView = (s) => (st.view === 'favorites' ? s.fav : st.view === 'recent' ? s.recent : inSource(st.src || 'public')(s));
  // Which rows have a remove button: Added (out of the list for good) and Recent (forget it).
  const removable = (s) => (st.view === 'all' && st.src === 'added' && !!s.manual) || (st.view === 'recent' && s.recent);
  // Until a tab is picked: the first one with something in it.
  const pickSource = () => {
    if (st.src) return;
    const s = SOURCES.find((x) => st.servers.some(x[2]));
    if (s) st.src = s[0];
  };
  const setSource = (k) => {
    st.src = k; st.confirm = null;
    try { localStorage.setItem('vimp.source', k); } catch (_) { /* no storage */ }
    drawList();
  };

  function visible() {
    const f = FILTERS.find((x) => x[0] === st.filter)[2];
    const q = st.q.trim().toLowerCase();
    return st.servers
      .filter(inView)
      .filter(f)
      .filter((s) => !q || [s.name, s.sub, s.addr, ...(s.resources || [])].join(' ').toLowerCase().includes(q))
      .sort((a, b) => alive(b) - alive(a) || !!b.fav - !!a.fav || b.players - a.players);
  }

  function drawList() {
    const rows = visible();
    if (!rows.some((s) => s.id === st.sel)) st.sel = rows.length ? rows[0].id : null;
    const inAdded = st.view === 'all' && st.src === 'added';
    $('#rows').innerHTML = rows.map((s) => {
      const m = MODES[s.mode] || [s.mode || '', ''];
      const full = s.players >= s.slots;
      const rm = removable(s) ? `<span class="rm" data-rm title="${st.view === 'recent' ? 'Take it out of Recent' : 'Remove it from Added'}">✕</span>` : '';
      return `<tr data-id="${esc(s.id)}" class="${s.id === st.sel ? 'sel' : ''} ${alive(s) ? '' : 'offline'}">
        <td><span class="fav ${s.fav ? 'on' : ''}" data-fav title="${s.fav ? 'Take it out of Favorites' : 'Add to Favorites'}">${s.fav ? '★' : '☆'}</span></td>
        <td class="name"><b>${esc(s.name)}</b>${s.locked ? '<span class="lock">LOCKED</span>' : ''}${s.otherVersion ? `<span class="tag warn" title="This server runs ${esc(s.version)}; you have ${esc(st.info.clientVersion || 'another version')}.">v${esc(s.version)}</span>` : ''}${s.manual && !inAdded ? '<span class="tag" title="You added it by hand">ADDED</span>' : ''}<small>${esc(s.sub || s.addr)}${s.version && !s.otherVersion ? ` · v${esc(s.version)}` : ''}</small></td>
        <td class="mode ${m[1]}">${esc(m[0])}</td>
        <td><div class="players"><span class="num">${alive(s) ? `${s.players}<em>/${s.slots}</em>` : '–'}</span>
          <div class="slots ${full ? 'full' : ''}"><i style="width:${alive(s) ? Math.round((100 * s.players) / Math.max(1, s.slots)) : 0}%"></i></div></div></td>
        <td class="r"><span class="ping ${pingClass(s.ping)}">${alive(s) ? `${s.ping}<small>ms</small>` : '–'}</span></td>
        <td class="x">${rm}</td></tr>`;
    }).join('');
    const empty = $('#empty');
    empty.hidden = rows.length > 0;
    if (!rows.length) empty.innerHTML = emptyText();
    const shown = st.servers.filter(inView), on = shown.filter(alive);
    $('#count').textContent = `${on.length} online · ${on.reduce((n, s) => n + s.players, 0)} playing`;
    $('#filters').innerHTML = FILTERS.map((f) => `<span data-f="${f[0]}" class="${f[0] === st.filter ? 'on' : ''}">${f[1]}</span>`).join('');
    $('#sources').hidden = st.view !== 'all';
    // (After the first state: until then the tab is not picked yet.)
    const pubOn = !!st.got && st.view === 'all' && (st.src || 'public') === 'public';
    if (pubOn !== st.pubOn) { st.pubOn = pubOn; send({ cmd: 'public', on: pubOn }); }
    $('#sources').innerHTML = SOURCES.map(([k, label, f]) => `<a data-src="${k}" class="${k === (st.src || 'public') ? 'on' : ''}">${label}<em>${k === 'public' ? publicCount() : st.servers.filter(f).length}</em></a>`).join('')
      + `<span class="src-note">${esc(sourceNote())}</span>`;
    // Remove all (Added) or Clear (Recent), when there is something to take out.
    const clr = $('#btn-clear');
    const n = shown.filter(removable).length;
    clr.hidden = !n;
    clr.textContent = st.view === 'recent' ? 'Clear recent' : 'Remove all';
    if (!n && st.confirm) st.confirm = null;
    drawConfirm();
    drawDetail();
  }
  // Public's number: the list's own, the last one fetched while the tab is closed (nothing until it is opened).
  const publicCount = () => {
    const p = st.info.publicList || {};
    return p.open ? st.servers.filter(inSource('public')).length : p.tried ? p.count : '';
  };
  // A line under the tabs: what the tab is.
  function sourceNote() {
    if ((st.src || 'public') === 'public') {
      const p = st.info.publicList || {};
      return p.error ? `The public list did not answer: ${p.error}` : 'Servers that announce themselves on the VI:MP masterlist.';
    }
    if (st.src === 'added') return 'Servers you added by IP or host name. They stay until you remove them.';
    return 'Servers on this PC and on your local network, found by themselves.';
  }
  function emptyText() {
    const searching = st.q.trim() || st.filter !== 'all';
    if (searching && st.servers.some(inView)) return '<b>Nothing matches</b>Change the filter or the search.';
    if (st.view === 'favorites') return '<b>No favorites</b>Star a server in any list (☆) to keep it here.';
    if (st.view === 'recent') return '<b>Nothing played yet</b>The servers you join show here.';
    if (st.src === 'added') return '<b>Nothing added</b>Add a server by its IP or host name with + Add server. It stays here until you remove it.';
    if (st.src === 'local') return '<b>Nothing on this PC</b>Run a server with Host server, or start vimp-server. Servers on your local network show up here by themselves.';
    const p = st.info.publicList || {};
    if (!p.tried) return '<b>Loading</b>Asking the masterlist for the public servers.';
    if (p.error && !p.count) return `<b>No public list</b>The masterlist did not answer (${esc(p.error)}). Refresh to try again; Added and Local still work.`;
    return '<b>No public servers yet</b>Servers show here when they announce themselves on the masterlist. Know one? Add it by IP under Added.';
  }
  // Remove all / Clear recent, asked first.
  function drawConfirm() {
    const el = $('#confirm'), c = st.confirm;
    el.hidden = !c;
    if (!c) { el.innerHTML = ''; return; }
    const n = st.servers.filter(inView).filter(removable).length;
    const favs = st.servers.filter(inView).filter((s) => removable(s) && s.fav).length;
    el.innerHTML = c === 'recent'
      ? `<div><b>Clear Recent?</b><span>Forgets the ${n} server${n === 1 ? '' : 's'} you played on. Favorites and Added stay.</span></div>
         <div class="btn2 danger" id="confirm-ok">Clear recent</div><div class="btn2 ghost" id="confirm-no">Cancel</div>`
      : `<div><b>Remove all ${n} added server${n === 1 ? '' : 's'}?</b><span>They leave the list for good, also after a restart.${favs ? ` ${favs} ${favs === 1 ? 'is a favorite and keeps' : 'are favorites and keep'} its star.` : ''}</span></div>
         <div class="btn2 danger" id="confirm-ok">Remove all</div><div class="btn2 ghost" id="confirm-no">Cancel</div>`;
  }
  // What was just removed: a state the host was already making may still have it. Kept out until a state
  // comes without it.
  const hide = (list) => {
    ['manual', 'recent'].forEach((k) => {
      const key = (s) => (k === 'manual' ? s.manual : s.addr);
      const still = new Set(list.filter((s) => s[k]).map(key));
      st.gone[k].forEach((a) => { if (!still.has(a)) st.gone[k].delete(a); });
      list.forEach((s) => { if (s[k] && st.gone[k].has(key(s))) s[k] = k === 'manual' ? null : false; });
    });
    return list;
  };
  const removeOne = (s) => {
    if (!s) return;
    if (st.view === 'recent') send({ cmd: 'recent_remove', addr: s.addr });
    else if (s.manual) send({ cmd: 'manual', addr: s.manual, on: false });
    // Gone from the list now; the host's next state agrees (see hide()).
    const i = st.servers.indexOf(s);
    if (st.view === 'recent') { st.gone.recent.add(s.addr); s.recent = false; } else { st.gone.manual.add(s.manual); s.manual = null; }
    if (st.sel === s.id) { const v = visible(); st.sel = v.length ? v[Math.min(i, v.length - 1)].id : null; }
    drawList();
  };
  const clearAll = () => {
    const c = st.confirm; st.confirm = null;
    if (c === 'recent') { send({ cmd: 'recent_remove', all: true }); st.servers.forEach((s) => { if (s.recent) st.gone.recent.add(s.addr); s.recent = false; }); }
    else { send({ cmd: 'manual_clear' }); st.servers.forEach((s) => { if (s.manual) st.gone.manual.add(s.manual); s.manual = null; }); }
    drawList();
  };

  function drawDetail() {
    const s = st.servers.find((x) => x.id === st.sel);
    const d = $('#detail');
    if (!s) { d.innerHTML = ''; return; }
    const m = MODES[s.mode] || [s.mode || '', ''];
    const can = alive(s) && s.players < s.slots;
    const res = s.resources || [];
    const who = alive(s) ? s.who || [] : [];
    // Up to 10 names (two columns of five); the ping only when the server gives one.
    const shown = who.slice(0, 10);
    const more = Math.max(s.players || 0, who.length) - shown.length;
    d.innerHTML = `
      <div class="photo" style="${s.photo ? `background-image:url('${esc(s.photo)}')` : ''}"><div class="over"><div class="mode">${esc([m[0], s.language].filter(Boolean).join(' · '))}</div><h2>${esc(s.name)}</h2></div></div>
      <div class="stripe"><i></i><i></i><i></i></div>
      <div class="body-pane">
        <div class="stats">
          <div><small>Players</small><b>${alive(s) ? `${s.players}<em>/${s.slots}</em>` : '–'}</b></div>
          <div><small>Ping</small><b class="${pingClass(s.ping)}">${alive(s) ? `${s.ping}<em> ms</em>` : '–'}</b></div>
          <div><small>Resources</small><b>${res.length}</b></div>
          <div><small>Version</small><b class="${s.otherVersion ? 'warn' : ''}" style="font-size:20px">${s.version ? esc(s.version) : '–'}</b></div>
        </div>
        <p>${esc(s.description || (alive(s) ? 'This server has no description.' : 'No answer. It may be off or behind a firewall.'))}</p>
        ${s.otherVersion && s.version ? serverVersion(s) : ''}
        ${res.length ? `<div><h3>Resources it downloads</h3><div class="resources">${res.slice(0, 5).map((r) => `<span>${esc(r)}</span>`).join('')}${res.length > 5 ? `<span>+${res.length - 5}</span>` : ''}</div></div>` : ''}
        ${shown.length ? `<div><h3>Playing now</h3><div class="who">${shown.map((p) => `<div>${esc(p.name)}${p.ping > 0 ? ` <span>${p.ping} ms</span>` : ''}</div>`).join('')}${more > 0 ? `<div>and ${more} more</div>` : ''}</div></div>` : ''}
      </div>
      <div class="enter">
        ${s.locked && can ? '<label class="field pw"><input id="join-pw" type="password" placeholder="Server password" spellcheck="false"></label>' : ''}
        <div class="connect ${can ? '' : 'no'}" id="connect"><span>${!alive(s) ? 'No answer' : can ? 'Connect' : 'Full'}</span><small>${can ? 'ENTER' : ''}</small></div>
        <div class="btn2" id="copy">Copy IP</div>
        ${st.view === 'recent' && s.recent ? '<div class="btn2 rm" id="rm-one" title="Take it out of Recent">Forget</div>'
          : s.manual ? '<div class="btn2 rm" id="rm-one" title="Remove it from Added, for good">Remove</div>' : ''}
      </div>`;
  }

  // ---- settings ----
  const OPTS = {
    resolution: [['', "The game's default"], ['1920x1080', '1920 × 1080'], ['2560x1440', '2560 × 1440'], ['3440x1440', '3440 × 1440'], ['3840x2160', '3840 × 2160']],
    upscaler: [['', "The game's default"], ['off', 'Off'], ['dlss', 'DLSS'], ['fsr', 'FSR'], ['dittosr', 'DittoSR']],
    quality: [['', "The game's default"], ['native', 'Native'], ['quality', 'Quality'], ['balanced', 'Balanced'], ['performance', 'Performance'], ['ultra-performance', 'Ultra performance']],
    fg: [['', "The game's default"], ['off', 'Off'], ['2x', '2×'], ['3x', '3×'], ['4x', '4×']],
    controls: [['', "The game's default"], ['mnk', 'Mouse and keyboard'], ['pad', 'Controller']],
    runtime: [['', 'Find it in the folder'], ['larp', 'larp or a larp fork (larp-amd, GIMZZY, VODKA...)'], ['victory', 'VIctory or a fork (Raptor...)'], ['darner', 'Darner'], ['custom', 'Custom command (config.ini)']],
    skip_intro: [['on', 'Skip'], ['off', 'Play them']],
    auto_update: [['auto', 'Install automatically'], ['notify', 'Tell me first'], ['off', 'Never check']],
    update_channel: [['stable', 'Stable'], ['beta', 'Beta (test versions)']],
  };
  // In game (the client's vimp.ini; the game's F2 menu has the same rows and picks a change up while playing).
  const ONOFF = [['1', 'On'], ['0', 'Off']];
  const PCT = (vs) => vs.map((v) => [String(v), Math.round(v * 100) + '%']);
  const GAME = [
    ['debug', 'Debug panel', ONOFF, 'The network and sync panel, top left.'],
    ['tags', 'Name tags', ONOFF],
    ['tag_range', 'Name tag distance', [50, 100, 150, 250, 500].map((v) => [String(v), v + ' m'])],
    ['players_list', 'Player list', ONOFF],
    ['notices', 'Notices', ONOFF],
    ['chat', 'Text chat', ONOFF],
    ['ui_scale', 'Interface size', PCT([0.75, 0.9, 1, 1.1, 1.25, 1.5])],
    ['voice', 'Voice chat', ONOFF],
    ['voice_mode', 'Talk', [['ptt', 'Push to talk'], ['open', 'Open microphone']]],
    ['voice_volume', 'Voice volume', PCT([0, 0.25, 0.5, 0.75, 1, 1.25, 1.5, 2])],
    ['mic_gain', 'Microphone gain', PCT([0.5, 0.75, 1, 1.5, 2, 3])],
  ];
  const gamePick = (g, [k, label, opts, hint]) => {
    const cur = g[k] ?? '';
    const list = opts.some(([val]) => val === cur) || cur === '' ? opts : [[cur, cur], ...opts];
    return `<div class="row"><label for="g-${k}">${label}</label>
      <select id="g-${k}" data-game>${list.map(([val, l]) => `<option value="${esc(val)}" ${cur === val ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select><span></span>
      ${hint ? `<div class="hint">${hint}</div>` : ''}</div>`;
  };
  function drawSettings() {
    const v = st.info.settings || {};
    const text = (k, label, hint, browse) => `<div class="row"><label for="s-${k}">${label}</label>
      <label class="field"><input id="s-${k}" value="${esc(v[k])}" spellcheck="false"></label>${browse ? `<div class="btn2" data-browse="${k}">Browse</div>` : '<span></span>'}
      ${hint ? `<div class="hint">${hint}</div>` : ''}</div>`;
    const pick = (k, label, hint) => `<div class="row"><label for="s-${k}">${label}</label>
      <select id="s-${k}">${OPTS[k].map(([val, l]) => `<option value="${val}" ${(v[k] || ({ skip_intro: 'on', auto_update: 'auto', update_channel: 'stable' }[k] || '')) === val ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select><span></span>
      ${hint ? `<div class="hint">${hint}</div>` : ''}</div>`;
    $('#settings').innerHTML = `<h1>Settings</h1>
      <div class="row"><label>Quick setup</label><span class="note">Build, game folder, game and name, one step at a time, with a check on each.</span><div class="btn2" id="s-setup">Run quick setup</div></div>
      <h2>Profile</h2>${text('name', 'Name', 'Shown over your head and in the player list.')}
      <h2>Game</h2>${text('larp', 'Game folder', 'The folder of larp (or a fork of it, such as VODKA), VIctory or Darner: the one with bin\\larp.exe, vodka.exe, bin\\darner.exe or victory.exe. Browse: pick the program.', true)}
      ${pick('runtime', 'Build', 'Which one that folder is. Found by itself; pick one when a folder has more than one. Custom: runtime_command and runtime_mods in config.ini.')}
      ${text('game', 'Game', 'game_scarlett_master.exe (1.0.2.1). Empty: the one the build knows (game-dir.txt or game-path.txt).', true)}
      <h2>Graphics and controls</h2><div class="hint">larp and Darner. VIctory forks such as Raptor keep their own graphics switches.</div>${pick('resolution', 'Resolution')}${pick('upscaler', 'Upscaler')}${pick('quality', 'Upscaler quality')}
      ${pick('fg', 'Frame generation', 'Needs DLSS or FSR.')}${pick('controls', 'Controls')}
      ${pick('skip_intro', 'Intro movies', 'The logos and movies when the game starts. Skip goes straight to the game (larp and its forks).')}
      <h2>Updates</h2>${pick('auto_update', 'New versions', 'VI:MP looks for a new release on GitHub when it opens. Your config.ini, vimp.ini and server.cfg are never touched.')}
      ${pick('update_channel', 'Channel', 'Stable: the releases everyone plays. Beta: test versions from the develop branch before they reach Stable; they can break. The channel alone never goes back to an older version: Version to play does.')}
      <div class="row"><label>Version</label><span class="note" id="upd-note">${esc(updNote())}</span><div class="btn2" id="upd-check2">Check now</div></div>
      <div id="ver-row">${versionRow()}</div>
      <h2>In game</h2>${v.ingame ? '<div class="hint">Also in the game: F2. Saving here changes a running game within a second.</div>' + GAME.map((r) => gamePick(v.ingame, r)).join('') + audioRows(v.ingame) : '<div class="hint">Pick the game folder first: these live in vimp.ini, in its mods folder.</div>'}
      <div class="save"><div class="connect" id="s-save"><span>Save</span></div></div>`;
  }
  // ---- microphone and speakers ----
  // Device ids are Windows' (the game's vimp.ini keeps the same ones); '' follows Windows' default.
  const devPick = (g, k, label, list, hint) => {
    const cur = g[k] ?? '';
    const def = (list || []).find((d) => d.default);
    const opts = [['', def ? `Windows default: ${def.name}` : 'Windows default'], ...(list || []).map((d) => [d.id, d.name])];
    if (cur && !opts.some(([id]) => id === cur)) opts.push([cur, list ? 'Not connected' : 'Saved device']);
    return `<div class="row"><label for="g-${k}">${label}</label>
      <select id="g-${k}" data-game data-dev>${opts.map(([id, l]) => `<option value="${esc(id)}" ${cur === id ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select><span></span>
      ${hint ? `<div class="hint">${hint}</div>` : ''}</div>`;
  };
  const audioRows = (g) => {
    const a = st.audio || {};
    return `<h2>Microphone and speakers</h2>
      ${devPick(g, 'voice_input_device', 'Microphone', a.inputs, 'Where your voice comes from.')}
      ${devPick(g, 'voice_output_device', 'Speakers or headphones', a.outputs, 'Where the others\' voices play.')}
      <div class="row"><label>Microphone test</label>
        <div class="meter" id="a-meter">${'<i></i>'.repeat(30)}</div>
        <div class="btn2 ${st.micOn ? 'on' : ''}" id="a-mic">${st.micOn ? 'Stop' : 'Test'}</div>
        <div class="hint"><label class="check"><input type="checkbox" id="a-monitor" ${st.monitor ? 'checked' : ''}> Hear yourself (use headphones)</label> · Speak: the bar should move. Saved or not, this tests the device picked above.</div></div>
      <div class="row"><label>Speakers test</label><span class="note">Two short notes on the speakers picked above.</span><div class="btn2" id="a-play">Play</div></div>`;
  };
  const micTest = (on) => {
    st.micOn = on;
    const v = (id) => ($(id) || {}).value || '';
    send(on ? { cmd: 'mic_test', on: true, input: v('#g-voice_input_device'), output: v('#g-voice_output_device'), monitor: !!st.monitor, gain: v('#g-mic_gain') || '1' } : { cmd: 'mic_test', on: false });
    const b = $('#a-mic'); if (b) { b.textContent = on ? 'Stop' : 'Test'; b.classList.toggle('on', on); }
    if (!on) drawLevel(0);
  };
  const drawLevel = (x) => {
    const bars = document.querySelectorAll('#a-meter i');
    const lit = Math.round(Math.max(0, x) * bars.length);
    bars.forEach((b, i) => { b.className = i < lit ? (i / bars.length < 0.65 ? 'ok' : i / bars.length < 0.85 ? 'warn' : 'bad') : ''; });
  };

  const saveSettings = () => {
    const m = { cmd: 'settings' };
    ['name', 'larp', 'runtime', 'game', 'resolution', 'upscaler', 'quality', 'fg', 'controls', 'skip_intro', 'auto_update', 'update_channel'].forEach((k) => { m[k] = $(`#s-${k}`).value; });
    document.querySelectorAll('[data-game]').forEach((el) => { m[el.id.slice(2)] = el.value; });
    send(m);
  };


  // ---- host server ----
  // The form lives in st.hf while the screen is open: the state that comes every few seconds only
  // updates the status column, not what is being typed.
  const fmtUp = (s) => (s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m ${s % 60}s` : `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`);
  function openHost() {
    const h = st.info.host || {};
    const sp = String(h.spawn || h.defaultSpawn || '').split(',').map((x) => x.trim());
    st.hf = { ...h, advOpen: !!st.advOpen, spawnParts: [0, 1, 2, 3].map((i) => sp[i] ?? (i === 3 ? '0' : '')), ensure: [...(h.ensure || [])], convars: (h.convars || []).map((c) => [...c]), errors: {} };
    drawHost();
  }
  function drawHost() {
    const f = st.hf;
    const err = (k) => (f.errors[k] ? `<div class="hint err">${esc(f.errors[k])}</div>` : '');
    const bad = (k) => (f.errors[k] ? 'bad' : '');
    const running = st.info.hosting && st.info.hosting.running;
    $('#host-form').innerHTML = `<h1>Host server</h1>
      <p class="lead">Runs <b>vimp-server</b> on this PC with these settings. They are saved as a FiveM-style <b>server.cfg</b>, so the same file works from the command line.</p>
      <h2>Server</h2>
      <div class="row"><label for="h-name">Name</label><label class="field ${bad('name')}"><input id="h-name" value="${esc(f.name)}" maxlength="64" spellcheck="false"></label><span></span>
        ${err('name') || '<div class="hint">sv_hostname. What the server list shows.</div>'}</div>
      <div class="row"><label for="h-password">Password</label><label class="field ${bad('password')}"><input id="h-password" type="password" value="${esc(f.password)}" maxlength="64" placeholder="None: anyone can join" spellcheck="false"></label><div class="btn2" id="h-showpw">Show</div>
        ${err('password') || '<div class="hint">Private servers require a TLS certificate and key in Convars (vimp_tls_cert and vimp_tls_key).</div>'}</div>
      <h2>Network</h2>
      <div class="row"><label for="h-port">Port</label><label class="field ${bad('port')}" style="width:140px"><input id="h-port" type="number" min="1" max="65535" value="${esc(f.port)}"></label><span></span>
        ${err('port') || '<div class="hint">UDP for players and the same TCP port for info.json. Default 7788.</div>'}</div>
      <div class="row"><label>Who can join</label><div class="seg" id="h-lan"><span data-lan="0" class="${f.lan ? '' : 'on'}">This PC</span><span data-lan="1" class="${f.lan ? 'on' : ''}">Network and internet</span></div><span></span>
        <div class="hint">${f.lan ? 'Listens on 0.0.0.0. Windows asks once to let it through the firewall; for the internet, forward the UDP and TCP port on your router.' : 'Listens on 127.0.0.1: only this PC sees it, and no firewall prompt.'}</div></div>
      <h2>Players</h2>
      <div class="row"><label for="h-max">Max players</label><label class="field ${bad('max')}" style="width:140px"><input id="h-max" type="number" min="1" max="255" value="${esc(f.max)}"></label><span></span>
        ${err('max') || '<div class="hint">sv_maxclients, 1 to 255.</div>'}</div>
      <div class="row"><label>Spawn</label><div class="xyz">${['X', 'Y', 'Z', 'Heading'].map((l, i) => `<label class="field ${bad('spawn')}"><em>${l}</em><input id="h-sp${i}" value="${esc(f.spawnParts[i])}" spellcheck="false"></label>`).join('')}</div><div class="btn2" id="h-spreset">Default</div>
        ${err('spawn') || '<div class="hint">Where freeroam players start (vimp_spawn). Default: the beach in Vice City.</div>'}</div>
      <h2 id="h-mapping">Mapping</h2>
      <div class="row"><label for="h-map-folder">Mapping folder</label><label class="field ${bad('mapping')}"><input id="h-map-folder" value="${esc(f.mappingFolder || '')}" placeholder="Optional" spellcheck="false"></label><button type="button" class="btn2" data-browse="mapping-folder">Browse</button>
        ${err('mapping') || '<div class="hint">Choose the folder created by Export game. VI:MP reads mapping.rmp and manifest.json there.</div>'}</div>
      <div class="row"><label for="h-map-kit">Mapping kit</label><label class="field"><input id="h-map-kit" value="${esc(f.mappingKit || '')}" placeholder="Use the configured kit" spellcheck="false"></label><button type="button" class="btn2" data-browse="mapping-kit">Browse</button>
        <div class="hint">Choose the folder with MapLoader, ViceHook and VODKA once, then reuse it for other exports.</div></div>
      <div class="row"><label for="h-map-facades">Facades</label><select id="h-map-facades"><option value="true"${f.mappingFacades === false ? '' : ' selected'}>Include exported facades</option><option value="false"${f.mappingFacades === false ? ' selected' : ''}>Placements only</option></select><span></span>
        <div class="hint">Facades and collisions come from mapping.rpfmod and require VODKA compact.</div></div>
      <h2>Resources</h2>
      <div class="row"><label for="h-res">Folder</label><label class="field ${bad('resources')}"><input id="h-res" value="${esc(f.resources)}" placeholder="${esc(f.resdir ? `Default: ${f.resdir}` : '')}" spellcheck="false"></label><div class="btn2" data-browse="res">Browse</div>
        ${err('resources') || `<div class="hint">A folder per resource, with its fxmanifest.lua; [category] folders work. Empty: the resources folder beside server.cfg.</div>`}</div>
      <div class="row" style="margin-bottom:0"><label>Start, in order</label><span></span><span></span></div>
      <div class="ensure" id="h-ensure"></div>
      <div class="avail" id="h-avail"></div>
      ${err('ensure')}
      <h2>Convars</h2>
      <div class="convars" id="h-convars"></div>
      ${err('convars')}
      ${drawAdvanced(f, err, bad)}
      <div class="host-actions">
        <div class="btn2" id="h-back">Back</div><div class="btn2" id="h-save">Save</div>
        <span class="path" title="${esc(f.path || '')}">${esc(f.path || '')}</span>
        <div class="connect" id="h-start"><span>${running ? 'Save & restart' : 'Save & start'}</span></div>
      </div>`;
    drawEnsure(); drawConvars(); drawHostStatus();
  }
  // Advanced: the tick rate and the range (vimp_tick_hz, vimp_range), folded unless open or changed.
  function drawAdvanced(f, err, bad) {
    const a = f.advanced || { tickHz: [10, 20, 30], range: [50, 300, 1000] };
    const changed = Number(f.tickHz) !== a.tickHz[1] || Number(f.range) !== a.range[1];
    const open = f.advOpen || !!(f.errors.tickHz || f.errors.range);
    return `<h2 class="adv-head ${open ? 'open' : ''}" id="h-adv"><i class="chev">▸</i>Advanced<small>${open ? '' : changed ? `${esc(f.tickHz)} Hz · ${esc(f.range)} m` : 'Defaults'}</small></h2>
      <div class="adv-body" ${open ? '' : 'hidden'}>
      <div class="row"><label for="h-hz">Tick rate</label><label class="field ${bad('tickHz')}" style="width:140px"><input id="h-hz" type="number" min="${a.tickHz[0]}" max="${a.tickHz[2]}" value="${esc(f.tickHz)}"><span class="unit">HZ</span></label><span></span>
        ${err('tickHz') || `<div class="hint">vimp_tick_hz, ${a.tickHz[0]} to ${a.tickHz[2]}; default ${a.tickHz[1]}. How many times a second the server sends everyone where the others are. Players send their own position 20 times a second, so above 20 there is little to gain and more upload; below 20 the others move less smoothly.</div>`}</div>
      <div class="row"><label for="h-range">Range</label><label class="field ${bad('range')}" style="width:140px"><input id="h-range" type="number" min="${a.range[0]}" max="${a.range[2]}" step="10" value="${esc(f.range)}"><span class="unit">M</span></label><div class="btn2" id="h-advreset">Defaults</div>
        ${err('range') || `<div class="hint">vimp_range, ${a.range[0]} to ${a.range[2]} metres; default ${a.range[1]}. Players see each other (and their cars) within this distance, and stop past it plus 50 m. Larger: seen from farther, more upload for the server.</div>`}</div>
      </div>`;
  }
  function drawEnsure() {
    const f = st.hf;
    const avail = f.available || [];
    $('#h-ensure').innerHTML = f.ensure.length
      ? f.ensure.map((r, i) => `<div class="res" data-i="${i}"><span><b>${esc(r)}</b>${avail.includes(r) ? '' : '<span class="missing">not in the folder</span>'}</span>
          <i data-mv="-1" title="Earlier">▲</i><i data-mv="1" title="Later">▼</i><i class="x" data-rm title="Do not start">✕</i></div>`).join('')
      : '<div class="none">None: players get plain freeroam. Add resources from the folder below.</div>';
    const rest = avail.filter((r) => !f.ensure.includes(r));
    $('#h-avail').innerHTML = `<small>${avail.length ? 'In the folder:' : 'Nothing in the folder yet.'}</small>${rest.map((r) => `<span data-add="${esc(r)}">${esc(r)}</span>`).join('')}
      <label class="field"><input id="h-addres" placeholder="Add by name, then Enter" spellcheck="false"></label>`;
  }
  function syncConvars() {
    document.querySelectorAll('#h-convars .cv').forEach((row, i) => { st.hf.convars[i] = [row.querySelector('.k').value, row.querySelector('.v').value]; });
  }
  function drawConvars() {
    $('#h-convars').innerHTML = st.hf.convars.map(([k, v]) => `<div class="cv"><label class="field"><input class="k" value="${esc(k)}" placeholder="key" spellcheck="false"></label>
      <label class="field"><input class="v" value="${esc(v)}" placeholder="value" spellcheck="false"></label><i data-cvrm title="Remove">✕</i></div>`).join('')
      + '<div class="btn2" id="h-addcv">+ Add convar</div><div class="hint" style="margin-top:8px;color:var(--mist-2);font-size:12px">set key "value". Scripts read them with GetConvar.</div>';
  }
  function drawHostStatus() {
    if (st.view !== 'host') return;
    const h = st.info.hosting;
    const run = h && h.running;
    const srv = run && st.servers.find((s) => s.local && String(s.addr).endsWith(`:${h.port}`));
    const state = run ? ['on', 'Running'] : h && h.exit ? ['bad', 'Stopped'] : ['', 'Stopped'];
    $('#host-status').innerHTML = `
      <div class="head"><small>Your server</small><div class="state ${state[0]}"><i></i>${state[1]}</div>
        <span class="who">${run ? `<b>${esc(h.name)}</b> · ${esc(h.addr)}` : h && h.exit ? `${esc(h.name)} ${esc(h.exit)}.` : 'Not running.'}</span></div>
      <div class="stripe"><i></i><i></i><i></i></div>
      ${run ? `<div class="stats" style="margin-top:18px"><div><small>Players</small><b>${srv && srv.ping != null ? `${srv.players}<em>/${srv.slots}</em>` : '–'}</b></div>
        <div><small>Port</small><b>${esc(h.port)}</b></div><div><small>Uptime</small><b>${fmtUp(h.uptime || 0)}</b></div></div>` : ''}
      <div class="body">
        ${run ? '' : '<p>Save &amp; start runs it with the settings on the left. It shows in the server list under My server, and stops when you close VI:MP.</p>'}
        ${h && h.log && h.log.length ? `<h3>Server log</h3><div class="log">${h.log.map((l) => `<span>${esc(l)}</span>`).join('')}</div>` : ''}
      </div>
      <div class="enter">${run ? `<div class="btn2" id="h-play">Play on it</div><div class="btn2 stop" id="h-stop">Stop</div>` : ''}</div>`;
    const lg = document.querySelector('#host-status .log'); if (lg) lg.scrollTop = lg.scrollHeight;
  }
  // Reads the form into st.hf, checks it here (the host checks again), and marks what is wrong.
  function readHost() {
    const f = st.hf;
    syncConvars();
    f.name = $('#h-name').value; f.password = $('#h-password').value; f.port = $('#h-port').value; f.max = $('#h-max').value;
    if ($('#h-hz')) { f.tickHz = $('#h-hz').value; f.range = $('#h-range').value; }
    f.mappingFolder = $('#h-map-folder').value; f.mappingKit = $('#h-map-kit').value;
    f.mappingFacades = $('#h-map-facades').value === 'true';
    f.resources = $('#h-res').value; f.spawnParts = [0, 1, 2, 3].map((i) => $(`#h-sp${i}`).value.trim());
    const e = {};
    if (!f.name.trim()) e.name = 'It needs a name.';
    const port = Number(f.port);
    if (!Number.isInteger(port) || port < 1 || port > 65535) e.port = 'A port is a whole number from 1 to 65535.';
    const max = Number(f.max);
    if (!Number.isInteger(max) || max < 1 || max > 255) e.max = 'From 1 to 255 players.';
    if (f.spawnParts.slice(0, 3).some((v) => v === '' || !Number.isFinite(Number(v))) || (f.spawnParts[3] !== '' && !Number.isFinite(Number(f.spawnParts[3])))) e.spawn = 'X, Y and Z must be numbers (heading too, or empty).';
    const a = f.advanced || { tickHz: [10, 20, 30], range: [50, 300, 1000] };
    const hz = Number(f.tickHz), range = Number(f.range);
    if (!Number.isInteger(hz) || hz < a.tickHz[0] || hz > a.tickHz[2]) e.tickHz = `A whole number from ${a.tickHz[0]} to ${a.tickHz[2]}.`;
    if (!Number.isInteger(range) || range < a.range[0] || range > a.range[2]) e.range = `Whole metres from ${a.range[0]} to ${a.range[2]}.`;
    const word = /^[A-Za-z0-9_.:-]+$/;
    const cv = f.convars.filter(([k, v]) => k.trim() || v.trim());
    const badk = cv.find(([k]) => !word.test(k.trim()));
    if (badk) e.convars = `"${badk[0]}" is not a convar name: letters, digits and - _ . : only.`;
    f.errors = e;
    return Object.keys(e).length === 0;
  }
  function saveHost(start) {
    if (!readHost()) { drawHost(); return; }
    const f = st.hf;
    const sp = f.spawnParts[3] === '' ? f.spawnParts.slice(0, 3) : f.spawnParts;
    send({ cmd: 'host_save', name: f.name.trim(), port: String(Number(f.port)), lan: !!f.lan, max: String(Number(f.max)), password: f.password,
      spawn: sp.join(','), resources: f.resources.trim(), ensure: f.ensure.join('\n'),
      convars: f.convars.filter(([k, v]) => k.trim() || v.trim()).map(([k, v]) => `${k.trim()}=${v}`).join('\n'),
      mappingFolder: f.mappingFolder.trim(), mappingKit: f.mappingKit.trim(), mappingFacades: f.mappingFacades,
      tickHz: String(Number(f.tickHz)), range: String(Number(f.range)), start: !!start });
    drawHost();
  }
  function showView(view) {
    st.view = view;
    st.confirm = null;
    document.querySelectorAll('#nav a').forEach((a) => a.classList.toggle('on', a.dataset.view === view));
    const set = view === 'settings', host = view === 'host';
    const m = document.querySelector('main');
    m.classList.toggle('only-settings', set); m.classList.toggle('only-host', host);
    $('#settings').hidden = !set; $('#hostpage').hidden = !host;
    if (!set && st.micOn) micTest(false);
    if (set) { send({ cmd: 'audio_devices' }); askVersions(); st.verPick = null; if (st.verConfirm && st.verConfirm.from === 'settings') st.verConfirm = null; }
    if (set) drawSettings(); else if (host) openHost();
    else { $('#title').textContent = document.querySelector(`#nav a[data-view="${view}"]`).textContent; drawList(); }
  }

  // ---- profiles ----
  function drawProfiles() {
    const cur = st.info.profile;
    $('#profiles').innerHTML = (st.info.profiles || [cur]).map((p) => `<div class="who-row ${p === cur ? 'on' : ''}" data-profile="${esc(p)}">
      <div class="av">${esc(p.charAt(0).toUpperCase())}</div><b>${esc(p)}</b>${p === cur ? '' : '<span class="x" data-remove>✕</span>'}</div>`).join('')
      + '<label class="field"><input id="new-profile" placeholder="New profile, then Enter" spellcheck="false" maxlength="24"></label>';
  }

  // ---- quick setup (first run) ----
  // What Connect needs, one step at a time, each ticked off when the host finds it: the build ("port") that starts
  // the game, its folder, the game and a name. It opens by itself on the first run and from Settings.
  const SETUP_STEPS = ['Build', 'Game folder', 'Game', 'Name', 'Ready'];
  const BUILDS = [
    ['larp', 'larp', 'larp and its forks: larp-amd, GIMZZY, VODKA.', 'bin\\larp.exe · vodka.exe'],
    ['victory', 'VIctory', 'VIctory and its forks, such as Raptor.', 'victory.exe'],
    ['darner', 'Darner', 'The Darner build.', 'bin\\darner.exe'],
    ['', 'Not sure', 'Pick the folder and VI:MP finds out which one it is.', 'any of them'],
  ];
  const buildName = (k) => (BUILDS.find((b) => b[0] === k) || [])[1] || k;
  const FOLDER_HINT = {
    larp: 'The folder with <b>bin\\larp.exe</b> (larp, larp-amd, GIMZZY) or <b>vodka.exe</b> (VODKA). Browse and pick the program: VI:MP takes its folder.',
    victory: 'The folder with <b>victory.exe</b> (in it, in bin\\ or in target\\release\\). Forks such as Raptor too.',
    darner: 'The folder with <b>bin\\darner.exe</b>.',
    '': 'The folder of your build: the one with bin\\larp.exe, vodka.exe, victory.exe or bin\\darner.exe. VI:MP finds out which one it is.',
  };
  // Whether step i is done: a build picked, then what the host's last check says.
  const suOk = (i) => {
    const s = st.setup, c = s.check || {};
    if (i === 0) return s.runtime != null;
    if (i === 4) return [0, 1, 2, 3].every(suOk);
    return !!(c[['', 'layer', 'game', 'name'][i]] || {}).ok;
  };
  const suReach = (i) => i <= st.setup.step || [...Array(i).keys()].every(suOk);
  const suCanNext = () => {
    const s = st.setup;
    return s.step === 0 ? suOk(0) : !s.pending && suOk(s.step);
  };
  function openSetup(manual) {
    const v = st.info.settings || {};
    if (st.micOn) micTest(false);
    st.setupSeen = true;
    st.setup = { step: 0, manual: !!manual, runtime: manual ? (v.runtime === 'custom' ? '' : v.runtime || '') : null,
      larp: v.larp || '', game: v.game || '', name: v.name || st.info.profile || '', check: null, seq: 0, pending: false, found: null };
    send({ cmd: 'setup_scan' });
    setupCheck();
    drawSetup();
  }
  const closeSetup = () => { clearTimeout(st.setupT); st.setup = null; drawSetup(); };
  // The host checks everything the setup has; an answer to an older question (typed over since) is dropped.
  const setupCheck = () => {
    const s = st.setup; if (!s) return;
    clearTimeout(st.setupT);
    s.seq += 1; s.pending = true;
    send({ cmd: 'setup_check', seq: s.seq, larp: s.larp, game: s.game, runtime: s.runtime || '', name: s.name });
  };
  const setupCheckSoon = () => { st.setup.pending = true; drawSetupLive(); clearTimeout(st.setupT); st.setupT = setTimeout(setupCheck, 250); };

  function suRail() {
    const s = st.setup, c = s.check || {};
    const L = c.layer || {}, G = c.game || {}, N = c.name || {};
    const sub = [
      s.runtime == null ? '' : s.runtime === '' && L.ok ? `${buildName(L.family)} · found` : buildName(s.runtime),
      L.ok ? L.root : '', G.ok ? (G.auto ? 'Found by itself' : String(G.path).split('\\').pop()) : '', N.ok ? N.value : '', '',
    ];
    return SETUP_STEPS.map((label, i) => {
      const ok = suOk(i), cur = i === s.step;
      return `<div class="su-step ${ok ? 'ok' : ''} ${cur ? 'cur' : ''} ${!cur && suReach(i) ? 'go' : ''}" data-su-step="${i}">
        <span class="n">${ok ? '✓' : i + 1}</span><div><b>${label}</b>${sub[i] ? `<em title="${esc(sub[i])}">${esc(sub[i])}</em>` : ''}</div></div>`;
    }).join('');
  }
  // The line under a field: ✓ found, ✕ what is wrong, or checking.
  function suStatus(key, empty) {
    const s = st.setup, c = (s.check || {})[key];
    if (empty) return `<div class="su-status"><i class="ic">·</i><div>${empty}</div></div>`;
    if (s.pending || !c) return '<div class="su-status wait"><i class="ic">…</i><div>Checking…</div></div>';
    const more = key === 'layer' && c.ok ? `<small>VI:MP's client goes to ${esc(c.mods)}</small>` : '';
    const sw = key === 'layer' && !c.ok && c.other ? `<div class="btn2" data-su-switch="${esc(c.other)}">Use ${esc(buildName(c.other))}</div>` : '';
    const kind = c.ok ? (c.warn ? 'warn' : 'ok') : 'bad';
    return `<div class="su-status ${kind}"><i class="ic">${{ ok: '✓', warn: '!', bad: '✕' }[kind]}</i><div>${esc(c.text)}${more}</div>${sw}</div>`;
  }
  const suLive = () => {
    const s = st.setup;
    if (s.step === 1) return suStatus('layer', s.larp.trim() ? '' : 'Type the folder, or press Browse and pick the program.');
    return s.step === 2 ? suStatus('game') : s.step === 3 ? suStatus('name') : '';
  };
  const suField = (k, ph, browse, more = '') => `<div class="su-field"><label class="field"><input id="su-${k}" value="${esc(st.setup[k])}" placeholder="${esc(ph)}" spellcheck="false" ${more}></label>${browse ? `<div class="btn2" data-su-browse="${k}">Browse</div>` : ''}</div>`;
  function suBody() {
    const s = st.setup, c = s.check || {};
    const head = (q, lead) => `<div class="su-kicker">Step ${s.step + 1} of ${SETUP_STEPS.length}</div><h2 class="su-q">${q}</h2><p class="su-lead">${lead}</p>`;
    if (s.step === 0) {
      const f = s.found;
      return `${head('Which build do you play with?', 'VI:MP rides on the program that starts GTA VI for you. Pick yours: the next steps look for its files and tick each one off.')}
        <div class="su-builds">${BUILDS.map(([k, n, d, exe]) => `<div class="su-build ${s.runtime === k ? 'on' : ''} ${k ? '' : 'unsure'}" data-build="${k}">
          <b>${esc(n)}</b><span>${esc(d)}</span><small>${esc(exe)}</small><i class="tick">✓</i></div>`).join('')}</div>
        <div class="su-found">${f == null ? '<h3>Looking for builds on this PC…</h3>'
          : f.length ? `<h3>Found on this PC</h3>${f.map((x, i) => `<div class="su-hit"><div><b>${esc(x.label)}</b><small>${esc(x.root)}</small></div><div class="btn2" data-su-use="${i}">Use this</div></div>`).join('')}` : ''}</div>`;
    }
    if (s.step === 1) return `${head(`Where is ${esc(s.runtime ? buildName(s.runtime) : 'your build')}?`, FOLDER_HINT[s.runtime || ''])}
      ${suField('larp', 'C:\\Games\\larp', true)}<div id="su-live">${suLive()}</div>`;
    if (s.step === 2) return `${head('Where is the game?', '<b>game_scarlett_master.exe</b>, GTA VI 1.0.2.1. Most builds already know where it is; if yours does not, pick it.')}
      ${suField('game', (c.game || {}).auto ? 'Empty: the one found by itself' : 'D:\\GTA VI\\game_scarlett_master.exe', true)}<div id="su-live">${suLive()}</div>`;
    if (s.step === 3) return `${head('What do they call you?', 'Your name over your head and in the player list. Change it any time from the profile menu, top right.')}
      ${suField('name', 'Your name', false, 'maxlength="24"')}<div id="su-live">${suLive()}</div>`;
    const L = c.layer || {}, G = c.game || {}, C = c.client || {}, N = c.name || {};
    const line = (ok, label, val, small, go) => `<div class="line"><i class="ic ${ok ? 'ok' : 'bad'}">${ok ? '✓' : '✕'}</i><b>${label}</b>
      <span>${esc(val)}${small ? `<small>${esc(small)}</small>` : ''}</span>${go == null ? '<i></i>' : `<a data-su-step="${go}">Change</a>`}</div>`;
    const all = suOk(4) && C.ok;
    return `${head(all ? 'All set' : 'Almost there', all ? 'Save, pick a server and press Connect. VI:MP puts its client into the game the first time you connect.' : 'Something still needs a look: change the line with the ✕.')}
      <div class="su-summary">
        ${line(L.ok, 'Build', L.ok ? L.label : buildName(s.runtime), L.ok && s.runtime === '' ? 'Found in the folder' : '', 0)}
        ${line(L.ok, 'Game folder', L.ok ? L.root : L.text || 'Not picked', '', 1)}
        ${line(G.ok, 'Game', G.ok ? G.path : G.text || 'Not found', G.ok && G.auto ? 'Found by itself' : '', 2)}
        ${line(C.ok, 'VI:MP client', C.text || 'Pick the game folder first.', '', null)}
        ${line(N.ok, 'Name', N.ok ? N.value : N.text || 'Not set', '', 3)}
      </div>
      <p class="su-note">All of this is in Settings too, to change later.</p>`;
  }
  const suActions = () => `<a class="skip" id="su-skip" title="${st.setup.manual ? 'Nothing changes' : 'Set it up later in Settings'}">${st.setup.manual ? 'Close' : 'Skip for now'}</a>
    ${st.setup.step ? '<div class="btn2" id="su-back">Back</div>' : ''}
    <div class="connect ${suCanNext() ? '' : 'no'}" id="su-next"><span>${st.setup.step === SETUP_STEPS.length - 1 ? 'Save' : 'Next'}</span><small>ENTER</small></div>`;
  function drawSetup() {
    const el = $('#setup'), s = st.setup;
    document.body.classList.toggle('in-setup', !!s);
    if (!s) { el.hidden = true; el.innerHTML = ''; return; }
    el.hidden = false;
    el.innerHTML = `<div class="su-card">
      <aside class="su-rail"><div class="stripe"><i></i><i></i><i></i></div>
        <div class="su-brand"><small>Quick setup</small><b>Get in game</b></div>
        <div class="su-steps" id="su-steps">${suRail()}</div>
        <div class="su-foot">Each step gets a ✓ once VI:MP finds what it needs.</div></aside>
      <section class="su-body" id="su-body">${suBody()}</section>
      <div class="su-actions" id="su-actions">${suActions()}</div></div>`;
    const inp = el.querySelector('.su-field input');
    if (inp) { inp.focus(); inp.setSelectionRange(inp.value.length, inp.value.length); }
  }
  // After a check, or while typing: the ticks, the line under the field and Next, not the field itself.
  function drawSetupLive() {
    const s = st.setup; if (!s) return;
    $('#su-steps').innerHTML = suRail();
    $('#su-actions').innerHTML = suActions();
    if (s.step === 0 || s.step === 4) { $('#su-body').innerHTML = suBody(); return; }
    $('#su-live').innerHTML = suLive();
    const g = $('#su-game'); if (g) g.placeholder = ((s.check || {}).game || {}).auto ? 'Empty: the one found by itself' : 'D:\\GTA VI\\game_scarlett_master.exe';
  }
  const suGo = (i) => { const s = st.setup; if (i !== s.step && suReach(i)) { s.step = i; drawSetup(); } };
  function suNext() {
    const s = st.setup;
    if (!suCanNext()) return;
    if (s.step === SETUP_STEPS.length - 1) return suSave();
    // From the build to its folder: one found on this PC is filled in already.
    if (s.step === 0 && !s.larp.trim()) {
      const hit = (s.found || []).find((x) => !s.runtime || x.family === s.runtime);
      if (hit) { s.larp = hit.root; setupCheck(); }
    }
    s.step += 1;
    drawSetup();
  }
  function suSave() {
    const s = st.setup, c = s.check;
    send({ cmd: 'settings', larp: c.layer.root, game: s.game.trim(), runtime: s.runtime || '', name: c.name.value, setup: 'done' });
    closeSetup();
    showView('all');
  }
  function setupClick(t) {
    const s = st.setup;
    const step = t.closest('[data-su-step]'); if (step) return suGo(Number(step.dataset.suStep));
    const b = t.closest('[data-build]');
    if (b) { if (s.runtime !== b.dataset.build) { s.runtime = b.dataset.build; setupCheck(); } return drawSetup(); }
    const use = t.closest('[data-su-use]');
    if (use) { const x = s.found[Number(use.dataset.suUse)]; Object.assign(s, { runtime: x.family, larp: x.root, step: 1 }); setupCheck(); return drawSetup(); }
    const sw = t.closest('[data-su-switch]'); if (sw) { s.runtime = sw.dataset.suSwitch; setupCheck(); return drawSetup(); }
    const br = t.closest('[data-su-browse]'); if (br) return send({ cmd: 'browse', what: br.dataset.suBrowse, runtime: s.runtime || '' });
    if (t.closest('#su-back')) { s.step = Math.max(0, s.step - 1); return drawSetup(); }
    if (t.closest('#su-next')) return suNext();
    if (t.closest('#su-skip')) { if (!s.manual) send({ cmd: 'setup_done' }); return closeSetup(); }
  }

  function drawFooter() {
    const i = st.info;
    $('#profile').textContent = i.profile || 'Player';
    $('#av').textContent = (i.profile || '?').trim().charAt(0).toUpperCase();
    $('#footer').innerHTML = `
      <span><i class="p" style="${i.game ? '' : 'background:var(--danger)'}"></i>${i.game ? `Game found · <b>${esc(i.game)}</b>` : 'Game not found: <a class="upd" id="f-setup">run the quick setup</a> or pick the game folder in Settings'}</span>
      ${i.client ? `<span>Client <b>${esc(i.client)}</b></span>` : ''}${i.vicehook ? `<span ${/^missing:/.test(i.vicehook) ? 'style="color:var(--danger)"' : ''}>ViceHook <b>${esc(i.vicehook)}</b></span>` : ''}
      ${updFooter()}<span class="links">${LINKS.map(([k, label, addr]) => `<a data-open="${k}" title="${addr}">${label}</a>`).join('')}</span>
      <span class="end">Fan project, not affiliated with Rockstar Games or Take-Two</span>`;
  }

  // ---- updates ----
  const pct = (p) => `${Math.round((p || 0) * 100)}%`;
  function updNote() {
    const u = st.update; if (!u) return '';
    const cur = `You have v${u.current}.`;
    return {
      checking: `${cur} Checking GitHub...`, current: u.pin ? `${cur} You picked it, so it stays.` : `${cur} It is the latest.`, available: `${cur} v${u.latest} is out.`,
      pinned: `${cur} You picked it, so it stays (v${u.latest} is out).`,
      downloading: `Downloading v${u.latest}: ${pct(u.progress)}`, installing: `Installing v${u.latest}...`, restarting: 'Restarting...',
      updated: `v${u.latest} is installed. Restart VI:MP to use it.`,
      error: `${cur} Could not check: ${u.error || 'no answer'}`, off: `${cur} Checking is off.`, dev: `${cur} A build from the repo: it does not update itself.`,
    }[u.status] || cur;
  }
  function updFooter() {
    const u = st.update; if (!u) return '';
    const link = u.status === 'available' ? `<a class="upd new" id="upd-install">Update to v${esc(u.latest)}</a>`
      : u.status === 'pinned' ? `<a class="upd" data-veropen title="Settings > Updates > Version to play">v${esc(u.latest)} is out · Change version</a>`
      : u.status === 'downloading' ? `<a class="upd">Downloading ${pct(u.progress)}</a>`
      : u.status === 'updated' ? `<a class="upd new" id="upd-restart">Restart now for v${esc(u.latest)}</a>`
      : u.status === 'installing' || u.status === 'restarting' ? `<a class="upd">${u.status === 'installing' ? 'Installing...' : 'Restarting...'}</a>`
      : u.status === 'checking' ? '<a class="upd">Checking...</a>' : u.status === 'dev' ? '<a class="upd">Dev build</a>' : '<a class="upd" id="upd-check">Check for updates</a>';
    const chip = u.pin ? ' <em class="beta pin" title="The version you picked: it stays until you pick Stable or Staging">Pinned</em>'
      : u.channel === 'beta' ? ' <em class="beta">Beta</em>' : '';
    return `<span>VI:MP <a class="ver" data-veropen title="Version to play"><b>v${esc(u.current)}</b></a>${chip} · ${link}</span>`;
  }

  // ---- version to play (Settings > Updates, and a server that runs another version) ----
  const bare = (v) => String(v || '').trim().replace(/^v/i, '');
  // Semver order, as cli/src/update.rs: 0.2.8-beta.2 < 0.2.8-beta.10 < 0.2.8.
  const cmpVer = (a, b) => {
    const parse = (v) => { const [core, pre] = bare(v).split('+')[0].split(/-(.*)/s); return [core.split('.').map((n) => Number(n) || 0), pre ? pre.split('.') : []]; };
    const [an, ap] = parse(a), [bn, bp] = parse(b);
    for (let i = 0; i < Math.max(an.length, bn.length); i++) { const d = (an[i] || 0) - (bn[i] || 0); if (d) return Math.sign(d); }
    if (!ap.length || !bp.length) return ap.length === bp.length ? 0 : ap.length ? -1 : 1;
    for (let i = 0; i < Math.min(ap.length, bp.length); i++) {
      const x = ap[i], y = bp[i], nx = /^\d+$/.test(x), ny = /^\d+$/.test(y);
      const d = nx && ny ? Number(x) - Number(y) : nx ? -1 : ny ? 1 : x < y ? -1 : x > y ? 1 : 0;
      if (d) return Math.sign(d);
    }
    return Math.sign(ap.length - bp.length);
  };
  const sameVer = (a, b) => !!bare(a) && !!bare(b) && cmpVer(a, b) === 0;
  // What a pick installs: stable / staging are the newest release of that channel.
  const verOf = (pick) => { const v = st.versions || {}; return pick === 'stable' ? v.stable : pick === 'staging' ? v.staging : pick; };
  // The pick the settings say now: the pinned version, else the channel.
  const verNow = () => { const v = st.versions || {}; return v.pin ? bare(v.pin) : v.channel === 'beta' ? 'staging' : 'stable'; };
  // A server's version as a pick: its channel when it is the newest of it, so VI:MP keeps following.
  const pickFor = (ver) => { const v = st.versions || {}; return sameVer(ver, v.stable) ? 'stable' : sameVer(ver, v.staging) ? 'staging' : bare(ver); };
  const askVersions = (force) => { st.verAsked = true; send({ cmd: 'versions', force: !!force }); };
  const hostingNote = () => (st.info.hosting && st.info.hosting.running ? '; the server you host stops' : '');
  function verConfirm(c) {
    const cur = (st.versions || {}).current || st.info.clientVersion;
    const back = cur && cmpVer(c.v, cur) < 0;
    return `<div class="ver-confirm"><span>VI:MP restarts as <b>v${esc(bare(c.v))}</b>${back ? ', older than yours' : ''}${c.from === 'server' ? ', then press Connect again' : ''}. Your settings stay${hostingNote()}.</span>
      <div class="btn2 sm" id="ver-yes">Switch</div><div class="btn2 sm ghost" id="ver-no">Cancel</div></div>`;
  }
  function versionRow() {
    const v = st.versions, label = '<label for="s-version">Version to play</label>';
    if (!v) return `<div class="row">${label}<select id="s-version" disabled><option>Asking GitHub for its versions...</option></select><span></span></div>`;
    if (!(v.list || []).length) return `<div class="row">${label}<span class="note err">Could not get the versions: ${esc(v.error || 'GitHub listed none')}</span><div class="btn2" id="ver-retry">Retry</div></div>`;
    const pick = st.verPick || verNow(), target = verOf(pick);
    const yours = (x) => (sameVer(x, v.current) ? ' · yours' : '');
    const opt = ([val, l]) => `<option value="${esc(val)}" ${val === pick ? 'selected' : ''}>${esc(l)}</option>`;
    const main = [v.stable && ['stable', `Stable · v${v.stable}${yours(v.stable)}`], v.staging && ['staging', `Staging (beta) · v${v.staging}${yours(v.staging)}`]].filter(Boolean);
    const others = v.list.map((r) => [r.v, `v${r.v} · ${r.beta ? 'beta' : 'stable'}${r.date ? ` · ${r.date}` : ''}${yours(r.v)}`]);
    // In use: this version, picked the way the settings already say. The same version picked another way (a
    // pin, or following a channel) only changes the settings.
    const inUse = sameVer(target, v.current) && pick === verNow();
    const c = st.verConfirm && st.verConfirm.from === 'settings' ? st.verConfirm : null;
    const btn = v.dev ? '<div class="btn2 off" title="A build from the repo does not switch versions">Switch</div>'
      : inUse ? '<div class="btn2 off">In use</div>'
      : c ? '<div class="btn2 off">Switch</div>'
      : `<div class="btn2" id="ver-use">${sameVer(target, v.current) ? 'Use' : 'Switch'}</div>`;
    const what = pick === 'stable' || pick === 'staging'
      ? `Installs the newest ${pick === 'stable' ? 'stable release' : 'beta'}${target && cmpVer(target, v.current) < 0 ? ', going back from yours,' : ''} and follows that channel from then on.`
      : `Stays on v${esc(pick)}: no updates until you pick Stable or Staging again.`;
    return `<div class="row">${label}<select id="s-version">${main.map(opt).join('')}<optgroup label="Another version">${others.map(opt).join('')}</optgroup></select>${btn}
      ${c ? verConfirm(c) : `<div class="hint">${what} To join a server, play the version it runs. Older than 0.2.2 cannot be picked.</div>`}</div>`;
  }
  function drawVersionRow() { const el = $('#ver-row'); if (el) el.innerHTML = versionRow(); }
  // In a server's details: it runs another version than yours, and a button to play that one.
  function serverVersion(s) {
    const v = st.versions;
    if (!v && !st.verAsked) askVersions();
    const mine = (v && v.current) || st.info.clientVersion || '';
    const known = !!v && (v.list || []).some((r) => sameVer(r.v, s.version));
    const c = st.verConfirm && st.verConfirm.from === 'server' && sameVer(st.verConfirm.v, s.version) ? st.verConfirm : null;
    const act = c ? '' : !v ? '<span class="note">Looking for it on GitHub...</span>'
      : !(v.list || []).length ? `<span class="note">Could not ask GitHub: ${esc(v.error || 'no answer')}</span>`
      : v.dev ? '<span class="note">A build from the repo does not switch versions.</span>'
      : known ? `<div class="btn2 sm" id="srv-ver" data-v="${esc(s.version)}">Play v${esc(s.version)}</div>`
      : '<span class="note">Not among the releases on GitHub.</span>';
    return `<div class="vermatch"><div class="vm-row"><div><b>Runs VI:MP v${esc(s.version)}</b><span>You have v${esc(mine)}</span></div>${act}</div>${c ? verConfirm(c) : ''}</div>`;
  }
  function drawUpdate() {
    const u = st.update || {}, bar = $('#updbar');
    const busy = ['downloading', 'installing', 'restarting'].includes(u.status);
    if (u.status === 'updated') {
      bar.hidden = false;
      bar.innerHTML = `<div class="upd-head"><b>VI:MP v${esc(u.latest)}</b>${u.beta ? '<em class="beta">Beta</em>' : ''}<span>is installed</span></div>
        <div class="upd-btns"><div class="connect" id="upd-restart2"><span>Restart now</span></div></div>`;
      return;
    }
    if (!(busy || (u.status === 'available' && !st.updHidden))) { bar.hidden = true; return; }
    // The release notes: their first lines, as text.
    const notes = String(u.notes || '').split(/\r?\n/).filter((l) => !/^\s*#/.test(l)).map((l) => l.replace(/^[#>*\-\s]+/, '').trim()).filter(Boolean).slice(0, 4);
    bar.hidden = false;
    bar.innerHTML = `<div class="upd-head"><b>VI:MP v${esc(u.latest)}</b>${u.beta ? '<em class="beta">Beta</em>' : ''}<span>${busy ? esc(updNote()) : `is out · you have v${esc(u.current)}`}</span></div>
      ${busy ? `<div class="upd-bar"><i style="width:${u.status === 'downloading' ? pct(u.progress) : '100%'}"></i></div>`
        : `${notes.length ? `<ul>${notes.map((n) => `<li>${esc(n)}</li>`).join('')}</ul>` : ''}
        ${u.error ? `<div class="upd-err">${esc(u.error)}</div>` : ''}
        <div class="upd-btns"><div class="connect" id="upd-install2"><span>Update now</span></div><div class="btn2 ghost" id="upd-later">Later</div></div>
        <div class="upd-foot">VI:MP restarts to finish${st.info.hosting && st.info.hosting.running ? ', and the server you host stops' : ''}. Your settings stay.</div>`}`;
  }

  const joinMode = () => {
    if (st.join.error) return 'Refused';
    const s = String(st.join.step || '').toLowerCase();
    if (s.includes('download') || s.includes('resource') || s.includes('mapping') || s.includes('facades')) return 'Resources';
    if (s.includes('install') || s.includes('prepar')) return 'Client';
    if (s.includes('game') || s.includes('start') || s.includes('finish')) return 'Launch';
    if (s.includes('connect')) return 'Network';
    return 'Network';
  };
  const drawJoin = () => {
    const el = $('#joinflow');
    if (!st.join || !st.join.active) { if (el) el.hidden = true; return; }
    el.hidden = false;
    el.classList.toggle('err', !!st.join.error);
    const pct = Math.round(Math.min(100, Math.max(0, (st.join.progress || 0) * 100)));
    const log = st.join.log || [];
    const step = st.join.step || 'Connecting';
    const name = st.join.server || st.join.addr || 'Server';
    const m = MODES[st.join.mode] || [st.join.mode || joinMode(), ''];
    const modeLine = [m[0], st.join.language].filter(Boolean).join(' · ') || joinMode();
    const res = st.join.resources || [];
    const photo = st.join.photo ? `background-image:url('${esc(st.join.photo)}')` : '';
    el.innerHTML = `<div class="join-backdrop" aria-hidden="true"></div>
      <aside class="detail join-panel">
      <div class="photo" style="${photo}"><div class="over"><div class="mode">${esc(modeLine)}</div><h2>${esc(name)}</h2></div></div>
      <div class="stripe"><i></i><i></i><i></i></div>
      <div class="body-pane">
        <div class="stats">
          <div><small>Progress</small><b class="num">${pct}<em>%</em></b></div>
          <div><small>Resources</small><b>${res.length || st.join.resourceCount || 0}</b></div>
          <div><small>Phase</small><b style="font-size:22px">${esc(joinMode())}</b></div>
        </div>
        <p>${esc(st.join.sub || step)}</p>
        ${res.length ? `<div><h3>Resources it downloads</h3><div class="resources">${res.slice(0, 5).map((r) => `<span>${esc(r)}</span>`).join('')}${res.length > 5 ? `<span>+${res.length - 5}</span>` : ''}</div></div>` : ''}
        <div><h3>Session log</h3><div class="join-log">${log.length ? log.map((l, i) => `<div class="${i === log.length - 1 ? 'cur' : ''}">${esc(l)}</div>`).join('') : '<div class="cur">Waiting for the server…</div>'}</div></div>
        <div class="join-bar"><div class="slots"><i style="width:${pct}%"></i></div></div>
      </div>
      <div class="enter"><div class="connect no"><span>${esc(step)}</span><small class="num">${pct}%</small></div></div>
      </aside>`;
  };
  const endJoin = (err) => {
    if (err) {
      st.join = { ...(st.join || {}), active: true, error: true, sub: err, step: 'Could not connect' };
      drawJoin();
      setTimeout(() => { st.join = null; drawJoin(); }, 9000);
      return;
    }
    if (st.join) {
      st.join.progress = 1;
      st.join.step = 'Game started';
      st.join.sub = 'The in-game overlay shows the rest of the connection.';
      st.join.log = [...(st.join.log || []), 'Client handed off to the game'];
      drawJoin();
    }
    setTimeout(() => { st.join = null; drawJoin(); }, 5000);
  };
  const startJoin = (s) => {
    const res = (s.resources || []).filter(Boolean);
    st.join = {
      active: true, server: s.name, addr: s.addr, resources: res, resourceCount: res.length,
      photo: s.photo, mode: s.mode, language: s.language,
      progress: 0.06, step: 'Connecting', sub: 'Checking the server and its mapping requirements…',
      log: [`Connecting to ${s.addr}`, `Server: ${s.name}`],
    };
    drawJoin();
  };
  const connect = () => {
    const s = st.servers.find((x) => x.id === st.sel);
    if (!s || !alive(s) || s.players >= s.slots) return;
    const pw = s.locked ? ($('#join-pw') || {}).value || '' : '';
    if (s.locked && !pw) { $('#join-pw').focus(); return window.vimp.notice({ kind: 'info', text: `${s.name} needs a password.` }); }
    startJoin(s);
    const payload = { cmd: 'play', id: s.id, serverName: s.name, resources: (s.resources || []).join('\n') };
    if (s.locked) payload.password = pw;
    send(payload);
  };
  // Refresh: the host asks every server again and answers with a new state; the button spins until then
  // (or 5 s, if no answer comes).
  const refresh = () => {
    if (st.refreshing) return;
    st.refreshing = setTimeout(doneRefresh, 5000);
    $('#btn-refresh').classList.add('busy'); $('#btn-refresh span').textContent = 'Refreshing';
    send({ cmd: 'refresh' });
  };
  const doneRefresh = () => {
    clearTimeout(st.refreshing); st.refreshing = null;
    $('#btn-refresh').classList.remove('busy'); $('#btn-refresh span').textContent = 'Refresh';
  };
  const toggleAdd = (on) => {
    const el = $('#addsrv'); el.hidden = on === undefined ? !el.hidden : !on;
    if (!el.hidden) $('#add-host').focus();
  };
  const addServer = () => {
    const host = $('#add-host').value.trim();
    if (!host) { $('#add-host').focus(); return; }
    send({ cmd: 'manual', host, port: $('#add-port').value.trim(), name: $('#add-name').value.trim() });
    st.added = host.includes(':') ? host : `${host}:${$('#add-port').value.trim() || 7788}`;
    st.gone.manual.delete(st.added);
    // Show it where it lands: Servers > Added.
    if (st.view !== 'all') showView('all');
    setSource('added');
    ['#add-host', '#add-port', '#add-name'].forEach((k) => { $(k).value = ''; });
    toggleAdd(false);
  };
  const direct = () => {
    const a = $('#direct').value.trim();
    if (!a) return;
    startJoin({ name: a, addr: a, resources: [] });
    send({ cmd: 'direct', addr: a, serverName: a });
  };

  document.addEventListener('click', (e) => {
    const t = e.target;
    // The quick setup covers the window: only it and the window buttons answer.
    if (st.setup) {
      const w = t.closest('[data-win]'); if (w) return send({ cmd: 'win', what: w.dataset.win });
      if (t.closest('#setup')) setupClick(t);
      return;
    }
    if (t.closest('#s-setup') || t.closest('#f-setup')) return openSetup(true);
    const tr = t.closest('tr[data-id]');
    if (t.closest('[data-fav]') && tr) {
      const s = st.servers.find((x) => x.id === tr.dataset.id); s.fav = !s.fav; send({ cmd: 'fav', id: s.id, on: s.fav, name: s.name }); drawList(); return;
    }
    if (t.closest('[data-rm]') && tr) return removeOne(st.servers.find((x) => x.id === tr.dataset.id));
    if (tr) { st.sel = tr.dataset.id; drawList(); return; }
    if (t.closest('[data-f]')) { st.filter = t.closest('[data-f]').dataset.f; drawList(); return; }
    if (t.closest('[data-src]')) return setSource(t.closest('[data-src]').dataset.src);
    if (t.closest('[data-open]')) return send({ cmd: 'open', link: t.closest('[data-open]').dataset.open });
    if (t.closest('#btn-clear')) { st.confirm = st.confirm ? null : st.view === 'recent' ? 'recent' : 'added'; drawConfirm(); return; }
    if (t.closest('#confirm-ok')) return clearAll();
    if (t.closest('#confirm-no')) { st.confirm = null; return drawConfirm(); }
    const nav = t.closest('#nav a');
    if (nav) return showView(nav.dataset.view);
    if (st.view === 'host') {
      const f = st.hf;
      if (t.closest('#h-back')) return showView('all');
      if (t.closest('#h-save')) return saveHost(false);
      if (t.closest('#h-start')) return saveHost(true);
      if (t.closest('#h-stop')) return send({ cmd: 'host_stop' });
      if (t.closest('#h-play')) {
        const h = st.info.hosting;
        const addr = `127.0.0.1:${h.port}`;
        startJoin({ name: h.name, addr, resources: st.info.host.ensure || [] });
        return send({ cmd: 'play', id: addr, serverName: h.name, password: st.info.host.password || '' });
      }
      if (t.closest('#h-showpw')) { const i = $('#h-password'); i.type = i.type === 'password' ? 'text' : 'password'; t.closest('#h-showpw').textContent = i.type === 'password' ? 'Show' : 'Hide'; return; }
      if (t.closest('#h-adv')) { readHost(); f.errors = {}; f.advOpen = st.advOpen = !f.advOpen; return drawHost(); }
      if (t.closest('#h-advreset')) { const a = f.advanced || { tickHz: [10, 20, 30], range: [50, 300, 1000] }; $('#h-hz').value = a.tickHz[1]; $('#h-range').value = a.range[1]; return; }
      if (t.closest('#h-spreset')) { (f.defaultSpawn || '').split(',').forEach((v, i) => { $(`#h-sp${i}`).value = v.trim(); }); return; }
      const lan = t.closest('[data-lan]'); if (lan) { readHost(); f.errors = {}; f.lan = lan.dataset.lan === '1'; return drawHost(); }
      const add = t.closest('[data-add]'); if (add) { f.ensure.push(add.dataset.add); return drawEnsure(); }
      const res = t.closest('#h-ensure .res');
      if (res) {
        const i = Number(res.dataset.i);
        if (t.closest('[data-rm]')) { f.ensure.splice(i, 1); return drawEnsure(); }
        const mv = t.closest('[data-mv]');
        if (mv) { const j = i + Number(mv.dataset.mv); if (j >= 0 && j < f.ensure.length) [f.ensure[i], f.ensure[j]] = [f.ensure[j], f.ensure[i]]; return drawEnsure(); }
        return;
      }
      if (t.closest('#h-addcv')) { syncConvars(); f.convars.push(['', '']); drawConvars(); const k = document.querySelectorAll('#h-convars .k'); k[k.length - 1].focus(); return; }
      if (t.closest('[data-cvrm]')) { syncConvars(); f.convars.splice([...document.querySelectorAll('#h-convars .cv')].indexOf(t.closest('.cv')), 1); return drawConvars(); }
      if (t.closest('[data-browse="res"]')) return send({ cmd: 'browse', what: 'resources' });
      const browse = t.closest('[data-browse="mapping-folder"], [data-browse="mapping-kit"]');
      if (browse) return send({ cmd: 'browse', what: browse.dataset.browse });
    }
    if (t.closest('#upd-check') || t.closest('#upd-check2')) { st.updHidden = false; return send({ cmd: 'update_check' }); }
    if (t.closest('#upd-restart') || t.closest('#upd-restart2')) return send({ cmd: 'update_restart' });
    if (t.closest('#upd-install') || t.closest('#upd-install2')) { st.updHidden = false; return send({ cmd: 'update_install' }); }
    if (t.closest('#upd-later')) { st.updHidden = true; return drawUpdate(); }
    if (t.closest('[data-veropen]')) { if (st.view !== 'settings') showView('settings'); const r = $('#ver-row'); if (r) r.scrollIntoView({ block: 'center' }); return; }
    if (t.closest('#ver-retry')) { st.versions = null; drawVersionRow(); return askVersions(true); }
    if (t.closest('#ver-use')) {
      const p = ($('#s-version') || {}).value; if (!p) return;
      st.verPick = p;
      // Only the settings change (same version): no restart, nothing to confirm.
      if (sameVer(verOf(p), (st.versions || {}).current)) { st.verPick = null; return send({ cmd: 'version_use', to: p }); }
      st.verConfirm = { to: p, v: verOf(p), from: 'settings' }; return drawVersionRow();
    }
    if (t.closest('#srv-ver')) { const v = t.closest('#srv-ver').dataset.v; st.verConfirm = { to: pickFor(v), v, from: 'server' }; return drawDetail(); }
    if (t.closest('#ver-yes')) { const c = st.verConfirm; st.verConfirm = null; st.verPick = null; drawVersionRow(); drawDetail(); if (c) send({ cmd: 'version_use', to: c.to }); return; }
    if (t.closest('#ver-no')) { st.verConfirm = null; drawVersionRow(); return drawDetail(); }
    if (t.closest('#s-save')) return saveSettings();
    if (t.closest('#a-mic')) return micTest(!st.micOn);
    if (t.closest('#a-play')) return send({ cmd: 'sound_test', output: ($('#g-voice_output_device') || {}).value || '' });
    const br = t.closest('[data-browse]'); if (br) return send({ cmd: 'browse', what: br.dataset.browse });
    const pr = t.closest('[data-profile]');
    if (pr) { send({ cmd: 'profile', name: pr.dataset.profile, remove: !!t.closest('[data-remove]') }); $('#profiles').hidden = true; return; }
    if (t.closest('#profiles')) return;
    if (t.closest('#profile-btn')) { drawProfiles(); $('#profiles').hidden = !$('#profiles').hidden; if (!$('#profiles').hidden) $('#new-profile').focus(); return; }
    $('#profiles').hidden = true;
    if (t.closest('#connect')) return connect();
    if (t.closest('#copy')) { const s = st.servers.find((x) => x.id === st.sel); if (s) send({ cmd: 'copy', text: s.addr }); return; }
    if (t.closest('#btn-direct')) return direct();
    if (t.closest('#btn-refresh')) return refresh();
    if (t.closest('#btn-add')) return toggleAdd();
    if (t.closest('#add-ok')) return addServer();
    if (t.closest('#add-cancel')) return toggleAdd(false);
    if (t.closest('#rm-one')) return removeOne(st.servers.find((x) => x.id === st.sel));
    if (t.closest('#btn-host')) return showView('host');
    const w = t.closest('[data-win]'); if (w) send({ cmd: 'win', what: w.dataset.win });
  });
  document.addEventListener('dblclick', (e) => {
    if (st.setup && e.target.closest('#setup')) { if (e.target.closest('[data-build]')) suNext(); return; }
    if (e.target.closest('tr[data-id]')) return connect();
    if (e.target.closest('.titlebar') && !e.target.closest('nav, .profile, .win')) send({ cmd: 'win', what: 'max' });
  });
  // The title bar moves the window (the host has no frame of its own).
  document.addEventListener('mousedown', (e) => {
    if (e.button === 0 && e.detail === 1 && e.target.closest('.titlebar') && !e.target.closest('nav, .profile, .win')) send({ cmd: 'win', what: 'drag' });
  });
  $('#search').addEventListener('input', (e) => { st.q = e.target.value; drawList(); });
  // The quick setup's fields: checked a moment after the typing stops.
  document.addEventListener('input', (e) => {
    const k = st.setup && { 'su-larp': 'larp', 'su-game': 'game', 'su-name': 'name' }[e.target.id];
    if (k) { st.setup[k] = e.target.value; setupCheckSoon(); }
  });
  // Another microphone or speakers, hearing yourself or the gain: the running test follows.
  document.addEventListener('change', (e) => {
    if (e.target.id === 's-version') { st.verPick = e.target.value; st.verConfirm = null; drawVersionRow(); return; }
    if (e.target.id === 'a-monitor') st.monitor = e.target.checked;
    if (st.micOn && (e.target.id === 'a-monitor' || e.target.matches('[data-dev]') || e.target.id === 'g-mic_gain')) micTest(true);
  });
  document.addEventListener('keydown', (e) => {
    if (st.setup) { if (e.key === 'Enter') { e.preventDefault(); suNext(); } return; }
    if (e.ctrlKey && e.key.toLowerCase() === 'k') { e.preventDefault(); $('#search').focus(); return; }
    if (e.target.id === 'direct') { if (e.key === 'Enter') direct(); return; }
    if (e.target.id === 'new-profile') {
      if (e.key === 'Enter' && e.target.value.trim()) { send({ cmd: 'profile', name: e.target.value.trim() }); $('#profiles').hidden = true; }
      if (e.key === 'Escape') $('#profiles').hidden = true;
      return;
    }
    if (e.target.id === 'h-addres' && e.key === 'Enter') {
      const n = e.target.value.trim();
      if (n && !st.hf.ensure.includes(n)) { st.hf.ensure.push(n); drawEnsure(); $('#h-addres').focus(); }
      return;
    }
    if (e.target.closest && e.target.closest('#addsrv')) { if (e.key === 'Enter') addServer(); if (e.key === 'Escape') toggleAdd(false); return; }
    if (e.target.id === 'join-pw') { if (e.key === 'Enter') connect(); return; }
    if (st.view === 'settings' || st.view === 'host') return;
    // Remove all waits for its button: Escape cancels, nothing else does anything meanwhile.
    if (st.confirm) { if (e.key === 'Escape') { st.confirm = null; drawConfirm(); } return; }
    if (e.key === 'Delete' && e.target.tagName !== 'INPUT') { const s = st.servers.find((x) => x.id === st.sel); if (s && removable(s)) removeOne(s); return; }
    if (e.key === 'Enter') return connect();
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const v = visible(); const i = v.findIndex((s) => s.id === st.sel);
      const n = v[Math.min(v.length - 1, Math.max(0, i + (e.key === 'ArrowDown' ? 1 : -1)))];
      if (n) { st.sel = n.id; drawList(); e.preventDefault(); }
    }
  });

  window.vimp = {
    state(e) {
      st.info = e; st.servers = hide(e.servers || []);
      if (st.refreshing) doneRefresh();
      pickSource(); st.got = true;
      // A server just added: select it, so its details (and Remove) show.
      if (st.added) { const s = st.servers.find((x) => x.manual === st.added); if (s) { st.sel = s.id; st.added = null; } }
      drawFooter();
      // First run: the quick setup, once per window (Skip leaves it for good).
      if (e.setup && !st.setupSeen && !st.setup) openSetup(false);
      $('#btn-host').classList.toggle('on', !!(e.hosting && e.hosting.running));
      if (st.view === 'host' && st.hf) {
        // What the folder holds may have changed (saved, or resources added by hand).
        const h = e.host || {};
        if (($('#h-res') || {}).value === (h.resources || '')) { st.hf.available = h.available || []; st.hf.resdir = h.resdir; drawEnsure(); }
        st.hf.path = h.path;
        const btn = document.querySelector('#h-start span'); if (btn) btn.textContent = e.hosting && e.hosting.running ? 'Save & restart' : 'Save & start';
        drawHostStatus();
      } else if (st.view !== 'settings') drawList();
    },
    audio(a) {
      st.audio = a;
      if (st.view !== 'settings' || !(st.info.settings || {}).ingame) return;
      // Fill the two lists in place: the rest of the form may hold changes not saved yet.
      const g = { ...st.info.settings.ingame };
      ['voice_input_device', 'voice_output_device'].forEach((k) => { const el = $(`#g-${k}`); if (el) g[k] = el.value; });
      const tmp = document.createElement('div');
      tmp.innerHTML = audioRows(g);
      ['voice_input_device', 'voice_output_device'].forEach((k) => { const el = $(`#g-${k}`), nu = tmp.querySelector(`#g-${k}`); if (el && nu) el.replaceWith(nu); });
    },
    level(x) {
      if (x < 0) { st.micOn = false; const b = $('#a-mic'); if (b) { b.textContent = 'Test'; b.classList.remove('on'); } return drawLevel(0); }
      drawLevel(x);
    },
    setupCheck(c) {
      const s = st.setup;
      if (!s || c.seq !== s.seq) return;
      s.check = c; s.pending = false;
      drawSetupLive();
    },
    setupFound(list) {
      if (!st.setup) return;
      st.setup.found = list || [];
      if (st.setup.step === 0) drawSetupLive();
    },
    picked(p) {
      if (st.setup && (p.what === 'larp' || p.what === 'game')) {
        st.setup[p.what] = p.path;
        const i = $(`#su-${p.what}`); if (i) i.value = p.path;
        setupCheck(); drawSetupLive(); return;
      }
      if (p.what === 'resources') { const i = $('#h-res'); if (i) { i.value = p.path; st.hf.resources = p.path; } return; }
      if (p.what === 'mapping-folder' || p.what === 'mapping-kit') {
        const i = $(p.what === 'mapping-folder' ? '#h-map-folder' : '#h-map-kit');
        if (i) i.value = p.path;
        return;
      }
      const i = $(`#s-${p.what}`); if (i) i.value = p.path;
    },
    mappingError(error) {
      if (st.view !== 'host') return window.vimp.notice({ kind: 'bad', text: error });
      readHost();
      st.hf.errors.mapping = error;
      drawHost();
      $('#h-mapping').scrollIntoView({ block: 'center' });
    },
    join(j) {
      if (!st.join) return;
      if (j.active === false) return endJoin();
      if (j.step) st.join.step = j.step;
      if (j.sub) st.join.sub = j.sub;
      if (j.progress != null) st.join.progress = j.progress;
      if (j.log && j.log.length) st.join.log = j.log.slice(-14);
      drawJoin();
    },
    notice(n) {
      if (st.join) {
        if (n.kind === 'bad') return endJoin(n.text);
        if (n.kind === 'ok' && /game|starting/i.test(n.text || '')) {
          st.join.progress = Math.max(st.join.progress || 0, 0.94);
          st.join.log = [...(st.join.log || []), n.text];
          drawJoin();
        }
      }
      const el = document.createElement('div');
      el.className = `toast ${n.kind || 'info'}`; el.textContent = n.text;
      $('#toasts').appendChild(el);
      setTimeout(() => { el.classList.add('gone'); setTimeout(() => el.remove(), 450); }, n.kind === 'bad' ? 9000 : 5000);
    },
    update(u) {
      const was = st.update && st.update.status;
      st.update = u;
      if (u.status === 'available' && was !== 'available' && was !== 'checking') st.updHidden = false;
      drawFooter(); drawUpdate();
      const n = $('#upd-note'); if (n) n.textContent = updNote();
      // config.ini changed under the form (a version picked: channel, or auto -> notify for a pin): Settings
      // follows, so Save does not write the old values back. Only what changed there, not what is being edited.
      const had = st.updCfg; st.updCfg = { mode: u.mode, channel: u.channel };
      if (had) [['mode', 'auto_update'], ['channel', 'update_channel']].forEach(([k, id]) => {
        const el = $(`#s-${id}`);
        if (u[k] && had[k] !== u[k] && el) el.value = u[k];
        if (u[k] && st.info.settings) st.info.settings[id] = u[k];
      });
    },
    versions(v) {
      st.versions = v;
      drawVersionRow();
      if (st.view !== 'settings' && st.view !== 'host') drawDetail();
    },
    server(s) { const i = st.servers.findIndex((x) => x.id === s.id); if (i < 0) st.servers.push(s); else Object.assign(st.servers[i], s); drawList(); },
  };

  if (webview) { webview.addEventListener('message', (e) => { const m = e.data; if (m && window.vimp[m.fn]) window.vimp[m.fn](m.arg); }); send({ cmd: 'ready' }); }
  else {
    // Sample data, and a pretend host that keeps it (opened in a browser, for design work).
    window.vimp.update({ status: 'available', current: '0.2.8-beta.5', latest: '0.2.8-beta.6', mode: 'auto', channel: 'beta', pin: null, beta: true,
      page: 'https://github.com/bcortezf/VI-MP/releases/tag/v0.2.8-beta.6',
      notes: "## What's new\n- Updates itself from GitHub\n- Voice: mic test in Settings\n- Fixes for the server list" });
    window.vimp.audio({ inputs: [{ id: 'mic-1', name: 'Headset Microphone (Arctis 7 Chat)', default: true }, { id: 'mic-2', name: 'Microphone (Realtek(R) Audio)' }],
      outputs: [{ id: 'spk-1', name: 'Speakers (Realtek(R) Audio)', default: true }, { id: 'spk-2', name: 'Headphones (Arctis 7 Game)' }] });
    sampleState();
  }

  // ---- sample data (no host) ----
  // ?sample=empty: nothing at all; ?sample=offline: the masterlist does not answer.
  function sampleData() {
    const kind = new URLSearchParams(location.search).get('sample') || '';
    const pub = (x) => ({ public: true, from: 'public', ...x });
    const servers = kind === 'empty' ? [] : [
      { id: 'home', name: 'Home', addr: '192.168.1.10:7788', sub: '192.168.1.10:7788 · local network', mode: 'free', players: 3, slots: 32, ping: 2, fav: true, recent: true, lan: true, from: 'fav' },
      pub({ id: 'leonida', version: '0.2.8-beta.5', name: 'Leonida Roleplay', addr: '203.0.113.7:7788', sub: '203.0.113.7:7788 · internet', mode: 'rp', language: 'English', players: 48, slots: 64, ping: 38, fav: true, recent: true, from: 'fav',
        description: 'Roleplay across all of Leonida. Proximity voice, radio and phone. Bring your character or make one when you arrive.',
        resources: ['pma-voice', 'chat', 'spawnmanager', 'economy', 'jobs', ...Array(18).fill('x')],
        who: [{ name: 'Lucia', ping: 12 }, { name: 'Mateo', ping: 44 }, { name: 'Sofia', ping: 31 }, { name: 'Tomas R.', ping: 58 }, { name: 'Vale', ping: 27 }] }),
      { id: 'friend', name: "Lucia's server", addr: 'play.example.com:7788', sub: 'play.example.com:7788 · internet', mode: 'free', players: 2, slots: 32, ping: 74, manual: 'play.example.com:7788', from: 'manual' },
      { id: 'm2', name: '198.51.100.40:7788', addr: '198.51.100.40:7788', sub: '198.51.100.40:7788 · internet', mode: 'free', players: 0, slots: 0, ping: null, manual: '198.51.100.40:7788', from: 'manual' },
      { id: 'm3', name: 'Garage (Nico)', addr: '198.51.100.77:7790', sub: '198.51.100.77:7790 · internet', mode: 'free', players: 0, slots: 0, ping: null, manual: '198.51.100.77:7790', from: 'manual', fav: true },
      pub({ id: 'ocean', version: '0.2.7', name: 'Ocean Beach Freeroam', addr: '203.0.113.9:7788', sub: 'no police · free cars · events every hour', mode: 'free', players: 31, slots: 48, ping: 61, manual: '203.0.113.9:7788' }),
      pub({ id: 'drag', name: 'Port Gellhorn Drag Club', addr: '203.0.113.3:7788', sub: 'quarter-mile races · leaderboard', mode: 'races', players: 16, slots: 16, ping: 112, locked: true }),
      pub({ id: 'grass', version: '0.2.8-beta.7', name: 'Grassrivers Survival', addr: '198.51.100.2:7788', sub: 'swamp · survival', mode: 'Survival', players: 22, slots: 40, ping: 148 }),
      pub({ id: 'nights', name: 'Vice City Nights', addr: '198.51.100.1:7788', sub: 'serious roleplay · waiting list', mode: 'rp', players: 20, slots: 64, ping: 203 }),
      { id: 'local', name: 'Test server', addr: '127.0.0.1:7799', sub: '127.0.0.1:7799 · this PC', mode: 'free', players: 3, slots: 8, ping: 0, recent: true, local: true, from: 'scan' },
      pub({ id: 'keys', name: 'Keys Cruisers', addr: '198.51.100.22:7788', sub: 'no answer since yesterday', mode: 'free', players: 0, slots: 32, ping: null, fav: true, from: 'fav' }),
      { id: 'old', name: '198.51.100.90:7788', addr: '198.51.100.90:7788', sub: '198.51.100.90:7788 · internet', mode: 'free', players: 0, slots: 0, ping: null, recent: true, from: 'recent' },
    ];
    const publicList = kind === 'offline' ? { open: true, tried: true, count: 0, error: 'Could not resolve host: masterlist.vimp.app' } : { open: true, tried: true, count: servers.filter((x) => x.public).length, error: null };
    if (kind === 'offline') servers.forEach((x) => { x.public = false; });
    return { servers, publicList, current: '0.2.8-beta.5' };
  }
  function sampleState() {
    if (!st.sample) st.sample = sampleData();
    const d = st.sample;
    // ?setup: a first run, with the quick setup.
    if (st.sampleSetup == null) st.sampleSetup = new URLSearchParams(location.search).has('setup');
    window.vimp.state({ profile: 'Alex', setup: st.sampleSetup, settings: { name: 'Alex', update_channel: (st.update || {}).channel || 'stable', ingame: { debug: '0', tags: '1', tag_range: '150', players_list: '1', notices: '1', chat: '1', ui_scale: '1', voice: '1', voice_mode: 'ptt', voice_volume: '1', mic_gain: '1', voice_input_device: 'mic-2', voice_output_device: '' } },
      game: 'larp 1.3.0 · GTA VI 1.0.2.1', client: 'vimp.asi 0.1 installed', vicehook: '0.3.2',
      host: { name: "Alex's server", port: 7788, lan: false, max: 32, password: '', spawn: '-2283.9,-5936.5,2.9,0', defaultSpawn: '-2283.9,-5936.5,2.9,0', resources: '',
        ensure: ['chat', 'hello'], convars: [['game_mode', 'freeroam']], path: 'C:\\Users\\alex\\AppData\\Roaming\\ViMP\\server\\server.cfg', saved: true,
        resdir: 'C:\\Users\\alex\\AppData\\Roaming\\ViMP\\server\\resources', available: ['chat', 'hello', 'pma-voice', 'spawnmanager'],
        tickHz: 20, range: 300, advanced: { tickHz: [10, 20, 30], range: [50, 300, 1000] } },
      hosting: null, publicList: d.publicList, clientVersion: d.current,
      servers: d.servers.map((x) => ({ ...x, otherVersion: !!x.version && !sameVer(x.version, d.current) })).filter((x) => x.fav || x.manual || x.public || x.recent || x.local || x.lan) });
  }
  // GitHub's releases, as the host would list them (?sample=noversions: GitHub does not answer).
  function sampleVersions() {
    const d = st.sample, u = st.update || {};
    const head = { current: d.current, channel: u.channel || 'stable', pin: u.pin || null, dev: false };
    if (new URLSearchParams(location.search).get('sample') === 'noversions') return { ...head, list: [], error: 'GitHub said too many checks from this network; try again in an hour' };
    const list = [6, 5, 4, 3, 2, 1].map((n) => ({ v: `0.2.8-beta.${n}`, beta: true, date: '2026-12-12' }))
      .concat([{ v: '0.2.7', beta: false, date: '2026-12-12' }], [10, 9, 8, 7].map((n) => ({ v: `0.2.7-beta.${n}`, beta: true, date: '2026-12-12' })),
        [{ v: '0.2.6', beta: false, date: '2026-12-11' }, { v: '0.2.5', beta: false, date: '2026-12-11' }, { v: '0.2.4', beta: false, date: '2026-12-10' }]);
    return { ...head, stable: '0.2.7', staging: '0.2.8-beta.6', list };
  }
  // A pretend switch: download, restart, and the new version's state.
  function sampleSwitch(to) {
    const d = st.sample, v = verOf(to) || to, u = st.update || {};
    const channel = to === 'staging' ? 'beta' : to === 'stable' ? 'stable' : u.channel, pin = to === 'stable' || to === 'staging' ? null : v;
    const done = () => {
      d.current = v;
      window.vimp.update({ status: 'current', current: v, mode: pin ? 'notify' : 'auto', channel, pin });
      window.vimp.versions(sampleVersions()); sampleState();
    };
    if (sameVer(v, d.current)) { window.vimp.notice({ kind: 'ok', text: `You have VI:MP ${v} already.` }); return setTimeout(done, 100); }
    window.vimp.notice({ kind: 'info', text: `Switching to VI:MP ${v}...` });
    let p = 0;
    const tick = () => {
      p = Math.min(1, p + 0.25);
      window.vimp.update({ ...u, status: p < 1 ? 'downloading' : 'restarting', latest: v, progress: p, beta: /-/.test(v) });
      if (p < 1) setTimeout(tick, 300); else setTimeout(done, 700);
    };
    tick();
  }
  // The quick setup on sample data: a folder is the build its name says (larp, vodka, raptor, victory, darner);
  // VODKA knows the game, the others need it picked.
  function sampleSetup(m) {
    const later = (f) => setTimeout(f, 180);
    if (m.cmd === 'setup_scan') {
      later(() => window.vimp.setupFound([{ family: 'larp', label: 'vodka · VODKA', root: 'C:\\Games\\VODKA', exe: 'C:\\Games\\VODKA\\vodka.exe' }]));
    } else if (m.cmd === 'browse' && (m.what === 'larp' || m.what === 'game')) {
      const path = m.what === 'game' ? 'D:\\XboxGames\\GTA VI\\Content\\game_scarlett_master.exe'
        : { victory: 'C:\\Games\\VIctory-Raptor', darner: 'C:\\Games\\Darner' }[m.runtime] || 'C:\\Larp';
      later(() => window.vimp.picked({ what: m.what, path }));
    } else if (m.cmd === 'setup_check') {
      const p = m.larp.trim(), names = { larp: 'larp', victory: 'VIctory', darner: 'Darner' };
      const fam = /vodka|larp/i.test(p) ? 'larp' : /raptor|victory/i.test(p) ? 'victory' : /darner/i.test(p) ? 'darner' : null;
      let layer;
      if (!p) layer = { ok: false, text: 'No folder yet.', other: null };
      else if (!fam) layer = { ok: false, text: `${p} is not a game folder VI:MP knows: no bin\\larp.exe, vodka.exe, bin\\darner.exe or victory.exe`, other: null };
      else if (m.runtime && m.runtime !== fam) layer = { ok: false, text: `This is a ${names[fam]} folder, not ${names[m.runtime]}.`, other: fam };
      else {
        const exe = fam === 'victory' ? 'victory.exe' : fam === 'darner' ? 'bin\\darner.exe' : /vodka/i.test(p) ? 'vodka.exe' : 'bin\\larp.exe';
        layer = { ok: true, text: `${names[fam]} found: ${p}\\${exe}`, family: fam, label: `${exe.replace(/^bin\\|\.exe$/g, '')} · ${p.split('\\').pop()}`, root: p, mods: `${p}\\mods` };
      }
      const first = { ok: false, text: 'Pick the game folder first.' };
      const game = !layer.ok ? first : m.game.trim() ? (/\.exe$/i.test(m.game) ? { ok: true, text: 'game_scarlett_master.exe picked.', path: m.game.trim(), auto: false } : { ok: false, text: `${m.game} is not a file.` })
        : /vodka/i.test(p) ? { ok: true, text: 'Found by itself: D:\\XboxGames\\GTA VI\\Content\\game_scarlett_master.exe', path: 'D:\\XboxGames\\GTA VI\\Content\\game_scarlett_master.exe', auto: true }
        : { ok: false, text: `${names[fam]} does not say where the game is: pick game_scarlett_master.exe.` };
      const client = layer.ok ? { ok: true, text: `ViceHook.dll, vimp.asi: VI:MP puts them in ${layer.mods} when you connect.` } : first;
      const n = m.name.replace(/[=[\];#"]/g, '').trim().slice(0, 24);
      const name = !n ? { ok: false, text: 'Type a name: up to 24 letters and numbers.' } : { ok: true, text: `The others see ${n} over your head and in the player list.`, value: n };
      later(() => window.vimp.setupCheck({ seq: m.seq, layer, game, client, name }));
    } else if (m.cmd === 'setup_done' || (m.cmd === 'settings' && m.setup)) {
      st.sampleSetup = false;
      if (m.setup) later(() => window.vimp.notice({ kind: 'ok', text: 'All set. Pick a server and press Connect.' }));
    } else return false;
    return true;
  }
  // What the host would do with a message, on the sample data.
  function sample(m) {
    console.log('to host:', m);
    if (m.cmd === 'open') { const l = LINKS.find((x) => x[0] === m.link); if (l) window.open(`https://${l[2]}`, '_blank', 'noopener'); return; }
    if (sampleSetup(m)) return;
    const d = st.sample; if (!d) return;
    if (m.cmd === 'versions') { setTimeout(() => window.vimp.versions(sampleVersions()), 500); return; }
    if (m.cmd === 'version_use') return sampleSwitch(m.to);
    const by = (a) => d.servers.find((x) => x.addr === a || x.manual === a);
    if (m.cmd === 'manual' && m.on === false) { const x = by(m.addr); if (x) x.manual = null; }
    else if (m.cmd === 'manual') {
      const a = m.host.includes(':') ? m.host : `${m.host}:${m.port || 7788}`;
      const x = by(a);
      if (x) x.manual = a; else d.servers.push({ id: a, name: m.name || a, addr: a, sub: `${a} · internet`, mode: 'free', players: 0, slots: 0, ping: null, manual: a, from: 'manual' });
    } else if (m.cmd === 'manual_clear') d.servers.forEach((x) => { x.manual = null; });
    else if (m.cmd === 'recent_remove') d.servers.forEach((x) => { if (m.all || x.addr === m.addr) x.recent = false; });
    else if (m.cmd === 'fav') { const x = by(m.id); if (x) x.fav = m.on; }
    else if (m.cmd !== 'refresh') return;
    setTimeout(sampleState, 150);
  }
})();
