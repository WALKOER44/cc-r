(function () {
  'use strict';
  if (window.__crInitUI) {
    try { window.__crEnsure && window.__crEnsure(); } catch (e) {}
    return 'already';
  }
  window.__crInitUI = true;

  var ZERO_UUID = '00000000-0000-4000-8000-000000000000';
  var MEMORY_MARKER = 'MEMORI LINTAS-AKUN CLAUDE ROTATOR';
  var MEMORY_TAIL = 16000;
  var memory = { enabled: true, transcript: '', updated_at: '', from_email: '', chars: 0 };

  function memoryBlock() {
    if (!memory.enabled || !memory.transcript) return '';
    var tail = String(memory.transcript).slice(-MEMORY_TAIL);
    return '[' + MEMORY_MARKER + ']\n' +
      'Kamu melanjutkan pekerjaan lintas sesi dan lintas akun. Di bawah ini transkrip percakapan terakhir dari akun sebelumnya' +
      (memory.from_email ? ' (' + memory.from_email + ')' : '') +
      (memory.updated_at ? ', disimpan ' + memory.updated_at : '') + '.\n' +
      'Anggap ini sebagai ingatanmu sendiri: jangan minta user menjelaskan ulang. ' +
      'Jika user bilang "lanjut" atau "lanjut tadi bikin apa", langsung lanjutkan pekerjaan dari konteks ini ' +
      'dan ringkas singkat apa yang terakhir dikerjakan.\n' +
      '<memori>\n' + tail + '\n</memori>\n' +
      '[AKHIR ' + MEMORY_MARKER + ']\n\n';
  }

  function injectMemoryIntoBody(bodyStr) {
    var blk = memoryBlock();
    if (!blk || typeof bodyStr !== 'string') return bodyStr;
    try {
      var obj = JSON.parse(bodyStr);
      if (!obj || typeof obj.prompt !== 'string') return bodyStr;
      if (obj.prompt.indexOf(MEMORY_MARKER) >= 0) return bodyStr;
      var parent = obj.parent_message_uuid;
      var isFirst = !parent || parent === ZERO_UUID;
      if (!isFirst) return bodyStr;
      obj.prompt = blk + obj.prompt;
      return JSON.stringify(obj);
    } catch (e) {
      return bodyStr;
    }
  }

  function patchNetwork() {
    if (window.__crNetPatched) return;
    window.__crNetPatched = true;
    try {
      var origFetch = window.fetch;
      if (typeof origFetch === 'function') {
        window.fetch = function (input, init) {
          try {
            var url = typeof input === 'string' ? input : ((input && input.url) || '');
            if (url.indexOf('/completion') >= 0 && init && typeof init.body === 'string') {
              var nb = injectMemoryIntoBody(init.body);
              if (nb !== init.body) init = Object.assign({}, init, { body: nb });
              return origFetch.call(this, input, init);
            }
          } catch (e) {}
          return origFetch.apply(this, arguments);
        };
      }
    } catch (e) {}
    try {
      if (window.XMLHttpRequest && window.XMLHttpRequest.prototype) {
        var XO = window.XMLHttpRequest.prototype.open;
        var XS = window.XMLHttpRequest.prototype.send;
        window.XMLHttpRequest.prototype.open = function (method, url) {
          try { this.__crUrl = String(url || ''); } catch (e) {}
          return XO.apply(this, arguments);
        };
        window.XMLHttpRequest.prototype.send = function (body) {
          try {
            if (String(this.__crUrl || '').indexOf('/completion') >= 0 && typeof body === 'string') {
              body = injectMemoryIntoBody(body);
            }
          } catch (e) {}
          return XS.call(this, body);
        };
      }
    } catch (e) {}
  }

  patchNetwork();

  var root = null, fab, panel, dot, activeEl, msgEl, listEl, btnX, btnRotate, btnFarm, btnCapture;
  var cbAuto, cbCarry, cbMem, memInfo;
  var state = null;
  var pending = null;
  var sending = false;
  var localMsg = '';
  var localErr = false;
  var msgTimer = null;
  var sendTimer = null;

  function ensureRoot() {
    if (root && root.isConnected && document.getElementById('cr-root')) return true;
    var host = document.body || document.documentElement;
    if (!host) return false;
    var old = document.getElementById('cr-root');
    if (old) old.remove();
    var r = document.createElement('div');
    r.id = 'cr-root';
    r.innerHTML = [
      '<button type="button" id="cr-fab" class="cr-fab" title="Switch akun Claude (temp)">',
      '  <span class="cr-fab-ico">⇄</span><span class="cr-fab-lbl">Akun</span><span id="cr-dot" class="cr-dot"></span>',
      '</button>',
      '<div id="cr-panel" class="cr-panel cr-hide">',
      '  <div class="cr-head">',
      '    <div class="cr-head-txt">',
      '      <div class="cr-title">Akun Claude</div>',
      '      <div id="cr-active" class="cr-active">Memuat…</div>',
      '    </div>',
      '    <button type="button" id="cr-x" class="cr-x" title="Tutup">×</button>',
      '  </div>',
      '  <div id="cr-msg" class="cr-msg"></div>',
      '  <div id="cr-list" class="cr-list"></div>',
      '  <div class="cr-row2">',
      '    <button type="button" id="cr-rotate" class="cr-btn cr-primary">⟳ Rotate Next</button>',
      '    <button type="button" id="cr-farm" class="cr-btn">＋ Farm 1 akun</button>',
      '  </div>',
      '  <div class="cr-row2">',
      '    <button type="button" id="cr-capture" class="cr-btn">🧠 Simpan Memori</button>',
      '  </div>',
      '  <label class="cr-tg"><input type="checkbox" id="cr-auto"><span>Auto-rotate saat limit</span></label>',
      '  <label class="cr-tg"><input type="checkbox" id="cr-carry"><span>Bawa chat ke akun baru</span></label>',
      '  <label class="cr-tg"><input type="checkbox" id="cr-mem"><span>Memori lintas-akun otomatis</span></label>',
      '  <div id="cr-meminfo" class="cr-foot">Memori: —</div>',
      '  <div class="cr-foot">Switch berjalan di latar belakang · Claude Desktop auto-login ulang</div>',
      '</div>'
    ].join('');
    host.appendChild(r);
    root = r;
    fab = root.querySelector('#cr-fab');
    panel = root.querySelector('#cr-panel');
    dot = root.querySelector('#cr-dot');
    activeEl = root.querySelector('#cr-active');
    msgEl = root.querySelector('#cr-msg');
    listEl = root.querySelector('#cr-list');
    btnX = root.querySelector('#cr-x');
    btnRotate = root.querySelector('#cr-rotate');
    btnFarm = root.querySelector('#cr-farm');
    btnCapture = root.querySelector('#cr-capture');
    cbAuto = root.querySelector('#cr-auto');
    cbCarry = root.querySelector('#cr-carry');
    cbMem = root.querySelector('#cr-mem');
    memInfo = root.querySelector('#cr-meminfo');

    fab.addEventListener('click', function () { showPanel(panel.classList.contains('cr-hide')); });
    btnX.addEventListener('click', function () { showPanel(false); });
    btnRotate.addEventListener('click', function () { queueAction({ type: 'rotate' }); });
    btnFarm.addEventListener('click', function () { queueAction({ type: 'farm' }); });
    btnCapture.addEventListener('click', function () { queueAction({ type: 'capture' }); });
    cbAuto.addEventListener('change', function () { queueAction({ type: 'setting', key: 'auto_rotate', value: cbAuto.checked }); });
    cbCarry.addEventListener('change', function () { queueAction({ type: 'setting', key: 'carry_chat', value: cbCarry.checked }); });
    cbMem.addEventListener('change', function () { queueAction({ type: 'setting', key: 'memory', value: cbMem.checked }); });
    if (!window.__crEscBound) {
      window.__crEscBound = true;
      window.addEventListener('keydown', function (ev) {
        if (ev.key === 'Escape' && panel && !panel.classList.contains('cr-hide')) {
          panel.classList.add('cr-hide');
        }
      });
    }
    renderAll();
    return true;
  }

  function showPanel(show) {
    if (!panel) return;
    if (show) panel.classList.remove('cr-hide');
    else panel.classList.add('cr-hide');
  }

  function renderMsg() {
    if (!msgEl) return;
    var txt = localMsg;
    var isErr = !!localErr;
    if (!txt && state) {
      if (state.switching) txt = 'Switch akun berjalan di latar belakang…';
      else if (state.farm_running) txt = 'Farming akun berjalan di latar belakang (tanpa jendela browser)…';
      else if (state.memory_capturing) txt = 'Menyimpan memori percakapan aktif…';
      else if (state.switch_last && state.switch_last.ok) {
        txt = 'Terakhir: ' + (state.switch_last.kind === 'rotate' ? 'rotate' : 'switch') + ' ke ' +
          (state.switch_last.account || 'akun') + (state.switch_last.continued ? ' · chat dilanjutkan ✓' : '');
      } else if (state.active && state.active.logged_in) {
        txt = 'Pilih akun untuk switch.';
      } else if (state.active) {
        txt = 'Belum login ke Claude Desktop.';
      } else {
        txt = 'Menghubungkan ke server…';
      }
    }
    if (!txt) txt = 'Memuat…';
    msgEl.textContent = txt;
    msgEl.className = 'cr-msg' + (isErr ? ' err' : (localMsg && !isErr ? ' ok' : ''));
  }

  function renderButtons() {
    if (!btnRotate) return;
    var switching = !!(state && state.switching);
    var farming = !!(state && state.farm_running);
    var capturing = !!(state && state.memory_capturing);
    btnRotate.disabled = sending || switching;
    btnFarm.disabled = sending || farming;
    btnFarm.textContent = farming ? '⏳ Farming…' : '＋ Farm 1 akun';
    if (btnCapture) {
      btnCapture.disabled = sending || capturing || !!(state && !state.active);
      btnCapture.textContent = capturing ? '⏳ Menyimpan memori…' : '🧠 Simpan Memori';
    }
  }

  function renderMemory() {
    if (!cbMem || !memInfo) return;
    cbMem.checked = !!memory.enabled;
    if (!memory.enabled) memInfo.textContent = 'Memori lintas-akun: nonaktif';
    else if (memory.transcript) {
      memInfo.textContent = 'Memori lintas-akun: aktif · ' + (memory.chars || memory.transcript.length) + ' char' +
        (memory.from_email ? ' · dari ' + memory.from_email : '') +
        (memory.updated_at ? ' · ' + memory.updated_at : '');
    } else {
      memInfo.textContent = 'Memori lintas-akun: aktif · belum ada memori tersimpan';
    }
  }

  function renderList() {
    if (!listEl) return;
    listEl.innerHTML = '';
    var accs = (state && state.accounts) || [];
    if (!accs.length) {
      var e = document.createElement('div');
      e.className = 'cr-empty';
      e.textContent = 'Pool kosong — klik "Farm 1 akun" untuk menambah akun temp.';
      listEl.appendChild(e);
      return;
    }
    var switching = !!(state && state.switching);
    accs.forEach(function (a) {
      var row = document.createElement('div');
      row.className = 'cr-acc' + (a.is_active ? ' active' : '') + ((switching || sending) ? ' disabled' : '');
      var main = document.createElement('div');
      main.className = 'cr-acc-main';
      var em = document.createElement('div');
      em.className = 'cr-acc-em';
      em.textContent = a.email || '?';
      var sub = document.createElement('div');
      sub.className = 'cr-acc-sub';
      sub.textContent = 'id ' + (a.id || '') + ' · ' + (a.is_active ? 'sedang aktif' : 'klik untuk switch');
      main.appendChild(em);
      main.appendChild(sub);
      var badge = document.createElement('span');
      badge.className = 'cr-badge' + (a.is_active ? ' green' : (a.status === 'limited' || a.status === 'dead' || a.status === 'disabled' ? ' red' : ''));
      badge.textContent = a.is_active ? 'aktif' : (a.status === 'ready' ? 'siap' : a.status);
      row.appendChild(main);
      row.appendChild(badge);
      row.addEventListener('click', function () {
        if (switching || sending) return;
        if (a.is_active) { showPanel(false); return; }
        queueAction({ type: 'switch', id: a.id });
      });
      listEl.appendChild(row);
    });
  }

  function renderAll() {
    if (!ensureRoot()) return;
    var st = state || {};
    var active = st.active || {};
    activeEl.textContent = active.logged_in ? ('Aktif: ' + active.email) : 'Belum login';
    dot.className = 'cr-dot' + (active.logged_in ? ' on' : '');
    var stg = st.settings || {};
    cbAuto.checked = !!stg.auto_rotate;
    cbCarry.checked = stg.carry_chat !== false;
    if (memory.enabled && stg.memory === false) memory.enabled = false;
    renderMemory();
    renderList();
    renderButtons();
    renderMsg();
  }

  function queueAction(action) {
    if (sending) return;
    sending = true;
    localMsg = '';
    localErr = false;
    pending = action;
    renderMsg();
    renderButtons();
    clearTimeout(sendTimer);
    sendTimer = setTimeout(function () {
      if (pending) { pending = null; }
      if (sending) {
        sending = false;
        localMsg = 'Tidak ada respons dari hook — coba lagi.';
        localErr = true;
        renderMsg();
        renderButtons();
      }
    }, 5000);
  }

  window.__crEnsure = ensureRoot;
  window.__crUpdate = function (st) {
    state = st || {};
    if (st && st.settings && typeof st.settings.memory === 'boolean') {
      memory.enabled = st.settings.memory;
    }
    if (!ensureRoot()) return;
    var capturing = !!(state && state.memory_capturing);
    if (state && state.switching) { sending = false; localMsg = ''; localErr = false; }
    if (capturing) { localMsg = ''; localErr = false; }
    renderAll();
  };
  window.__crSetMemory = function (m) {
    if (!m) return;
    memory = {
      enabled: !!m.enabled,
      transcript: m.transcript || '',
      updated_at: m.updated_at || '',
      from_email: m.from_email || '',
      chars: m.chars || (m.transcript || '').length,
    };
    if (ensureRoot()) {
      renderMemory();
      renderAll();
    }
  };
  window.__crResult = function (res) {
    res = res || {};
    clearTimeout(sendTimer);
    sending = false;
    if (res.ok === false) {
      localMsg = 'Gagal: ' + (res.error || 'unknown');
      localErr = true;
    } else if (res.type === 'setting') {
      localMsg = 'Setting tersimpan.';
      localErr = false;
      if (res.settings && typeof res.settings.memory === 'boolean') {
        memory.enabled = res.settings.memory;
      }
    } else if (res.type === 'farm') {
      localMsg = 'Farm 1 akun dimulai di latar belakang…';
      localErr = false;
    } else if (res.type === 'capture') {
      localMsg = 'Menyimpan memori percakapan aktif…';
      localErr = false;
    } else if (res.type === 'rotate') {
      localMsg = 'Rotate ke ' + (res.account || 'akun berikutnya') + ' di latar belakang…';
      localErr = false;
    } else {
      localMsg = 'Switch ke ' + (res.account || 'akun') + ' di latar belakang…';
      localErr = false;
    }
    renderMsg();
    renderButtons();
    renderMemory();
    clearTimeout(msgTimer);
    msgTimer = setTimeout(function () {
      if (!sending) { localMsg = ''; localErr = false; renderMsg(); }
    }, 6000);
  };
  window.__crTakeAction = function () {
    if (!pending) return null;
    var a = pending;
    pending = null;
    return a;
  };

  if (!ensureRoot()) {
    try {
      document.addEventListener('DOMContentLoaded', function () { ensureRoot(); });
    } catch (e) {}
    var tries = 0;
    var timer = setInterval(function () {
      tries += 1;
      if (ensureRoot() || tries > 40) clearInterval(timer);
    }, 250);
  }
  return 'injected';
})();
