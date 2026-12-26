(() => {
  'use strict';

  const TAURI = window.__TAURI__;
  const hasTauri = Boolean(TAURI && TAURI.core && typeof TAURI.core.invoke === 'function');
  const invoke = (cmd, args) => TAURI.core.invoke(cmd, args);

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const pad = (n) => String(n).padStart(2, '0');
  const esc = (value) => String(value ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const get = (obj, path, fallback = undefined) => {
    let cur = obj;
    for (const key of String(path).split('.')) {
      if (cur === null || cur === undefined || typeof cur !== 'object') return fallback;
      cur = cur[key];
    }
    return cur === undefined ? fallback : cur;
  };
  const text = (value, fallback = '—') => value === null || value === undefined || value === '' ? fallback : String(value);
  const setText = (id, value) => { const el = document.getElementById(id); if (el) el.textContent = value; };

  // Inline SVG icons: no <use href="#symbol"> lookups, so icons never depend on a
  // separate symbol tree being present/repainted by WebView2.
  const ICON_PATHS = {
    calendar: '<rect x="3.5" y="5" width="17" height="15.5" rx="3"></rect><path d="M3.5 9.5h17M8 3v4M16 3v4M8 13h2M14 13h2M8 16.6h2M14 16.6h2"></path>',
    shield: '<path d="M12 3.2 19 6v5.4c0 4.4-2.8 7.5-7 9.4-4.2-1.9-7-5-7-9.4V6l7-2.8Z"></path><path d="m8.8 12 2.1 2.1 4.4-4.4"></path>',
    bell: '<path d="M18 9.5a6 6 0 0 0-12 0c0 6-2.5 6-2.5 7.5h17C20.5 15.5 18 15.5 18 9.5Z"></path><path d="M9.6 20a2.6 2.6 0 0 0 4.8 0"></path>',
    moon: '<path d="M20.2 14.4A8.7 8.7 0 0 1 9.6 3.8 8.7 8.7 0 1 0 20.2 14.4Z"></path>',
  };
  const iconSvg = (name) => `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">${ICON_PATHS[String(name || '').replace(/^i-/, '')] || ''}</svg>`;

  const pad2 = (n) => String(n).padStart(2, '0');
  const now = new Date();
  const todayKey = `${now.getFullYear()}-${pad2(now.getMonth() + 1)}-${pad2(now.getDate())}`;

  const DEMO_STATE = {
    _demo: true,
    project_root: 'C:\\project\\fzu-checkin（演示数据）',
    config_path: 'C:\\project\\fzu-checkin\\config.yaml',
    config_error: '',
    desktop_version: '2.7.0',
    project_version: '1.6.7',
    cli_version: 'fzu-checkin 2.7.0（演示）',
    cli_present: true,
    engine_present: true,
    local_src_present: true,
    profiles: [
      { id: 'default', name: '默认配置' },
      { id: 'p2', name: '配置 2' },
    ],
    active_profile: 'default',
    profile_id: 'default',
    fmaa_allowed: true,
    settings: {
      last_checkin: { date: todayKey, time: '21:35', status: 'success' },
      scheduled_tasks: ['21:35', '21:50'],
      theme: 'light', silent_start: true, minimize_to_tray: true, confirm_exit: false,
      tray_notifications: false, autostart: false, check_updates_on_start: true,
      autostart_time_limit: false, quit_after_checkin: 'auto', shutdown_after_checkin: false,
      startup_page: 'overview', window_opacity: 1.0,
      active_profile: 'default',
    },
    config: {
      user: { username: '2020000000', token: 'demo-token-value', password: 'demo-password', phone: 'enc:v1:demo' },
      checkin: {
        longitude: '119.20463', latitude: '26.04920', actual_location: '旗山校区 示例地址',
        location_jitter_m: 200,
        schedule: { window_start: '21:00', window_end: '23:59', times: ['21:35', '21:50'], time_jitter_minutes: 5, max_wait_minutes: 12, tolerance_minutes: 5 },
        locations: [],
      },
      vacation: { enabled: true, notify: false, skip_ranges: [{ name: '示例假期', start: '2027-01-23', end: '2027-02-21' }] },
      notify: { enabled: true, type: 'serverchan', serverchan_key: 'SCT-demo', pushplus_token: '', bark_url: '', wecom_webhook: '' },
      fmaa: { mode: 'fallback', login: 'quick', instance: '1', address: '127.0.0.1:16416', adb_path: 'C:\\Program Files\\Netease\\MuMu Player 12\\nx_main\\adb.exe', mumu_path: 'C:\\Program Files\\Netease\\MuMu Player 12', auto_detect: true, launch_on_failure: true, restart_adb_server: true, restart_adb_process: false, minimize_emulator: true, shutdown_after: true },
    },
    config_yaml: 'user:\n  token: "demo-token-value"\n  username: "2020000000"\n  password: "demo-password"\n  phone: "enc:v1:demo"\nfmaa:\n  mode: fallback\nnotify:\n  type: serverchan\n  serverchan_key: "SCT-demo"\n',
    log_files: [{ name: 'scheduled-20261221.log', size: 924, modified: Math.floor(Date.now() / 1000) - 3600 }, { name: 'scheduled-20261220.log', size: 511, modified: Math.floor(Date.now() / 1000) - 90000 }],
  };
  const DEMO_LOG = '=== 系统计划任务检查 2026-12-21 21:35:01 ===\n桌面自动调度：当前北京时间 2026-12-21 21:35:03，签到窗口 21:00-23:59（窗口内）。\n新 token 已回写 config.yaml\ntoken 已自动刷新并保存，正在重新查询并重试\n智汇福大晚点名：签到成功 ✅\n退出码 0\n';

  let state = null;
  let currentPage = 'overview';
  let activeLog = null;
  let yamlMasked = true;
  let yamlDirty = false;
  let yamlFont = 13;

  // ───────────── 多配置档案（v2.7.0） ─────────────
  let profilePointerDrag = null;
  let profileOrderSaving = false;
  let dragJustEnded = false;
  let profileMenuProfileId = '';
  let profileDialogResolve = null;
  let vacationDialogResolve = null;

  function activeProfileInfo() {
    const list = state && Array.isArray(state.profiles) ? state.profiles : [];
    const id = (state && (state.active_profile || state.profile_id)) || 'default';
    return list.find((p) => p.id === id) || { id, name: id === 'default' ? '默认配置' : id };
  }

  function fmaaLocked() { return !!(state && state.fmaa_allowed === false); }

  function renderProfiles() {
    const bar = $('#profileBar');
    if (!bar || !state) return;
    const list = Array.isArray(state.profiles) ? state.profiles : [];
    const activeId = state.active_profile || state.profile_id || 'default';
    bar.innerHTML = list.map((p) => `<button type="button" class="profile-btn${p.id === activeId ? ' active' : ''}" role="tab" aria-selected="${p.id === activeId ? 'true' : 'false'}" data-profile-id="${esc(p.id)}" title="${esc(p.name)}${p.id === 'default' ? '（默认配置）' : ''} · 按住拖动调整顺序">${esc(p.name)}</button>`).join('');
    const activeBtn = bar.querySelector('.profile-btn.active');
    if (activeBtn) {
      const br = bar.getBoundingClientRect();
      const ar = activeBtn.getBoundingClientRect();
      if (ar.left < br.left || ar.right > br.right) bar.scrollLeft += (ar.left - br.left) - 8;
    }
  }

  function profileOrderIds() {
    const bar = $('#profileBar');
    if (!bar) return [];
    return [...bar.querySelectorAll('.profile-btn')].map((b) => b.dataset.profileId).filter(Boolean);
  }

  async function saveProfileOrderFromDom() {
    if (profileOrderSaving) return;
    const ids = profileOrderIds();
    const before = (state && Array.isArray(state.profiles) ? state.profiles : []).map((p) => p.id);
    if (JSON.stringify(ids) === JSON.stringify(before)) return;
    profileOrderSaving = true;
    try {
      const res = await invoke('profile_reorder', { order: ids });
      if (!res || !res.ok) { showToast((res && res.message) || '调整顺序失败'); renderProfiles(); return; }
      applyProfileMeta(res);
      showToast('已调整配置顺序');
    } catch (err) {
      showToast('调整顺序失败：' + err);
      renderProfiles();
    } finally {
      profileOrderSaving = false;
    }
  }

  function cancelProfilePointerDrag() {
    const drag = profilePointerDrag;
    if (!drag) return;
    profilePointerDrag = null;
    drag.button.classList.remove('dragging');
    document.body.classList.remove('profile-dragging');
    try {
      if (drag.button.hasPointerCapture && drag.button.hasPointerCapture(drag.pointerId)) drag.button.releasePointerCapture(drag.pointerId);
    } catch (_) {}
    renderProfiles();
  }

  function endProfilePointerDrag(e, cancelled) {
    const drag = profilePointerDrag;
    if (!drag || drag.pointerId !== e.pointerId) return;
    profilePointerDrag = null;
    document.body.classList.remove('profile-dragging');
    drag.button.classList.remove('dragging');
    try {
      if (drag.button.hasPointerCapture && drag.button.hasPointerCapture(e.pointerId)) drag.button.releasePointerCapture(e.pointerId);
    } catch (_) {}
    if (cancelled) {
      if (drag.dragging) {
        dragJustEnded = true;
        setTimeout(() => { dragJustEnded = false; }, 250);
      }
      renderProfiles();
      return;
    }
    if (!drag.dragging) return;
    dragJustEnded = true;
    setTimeout(() => { dragJustEnded = false; }, 250);
    saveProfileOrderFromDom();
  }

  function applyProfileMeta(res) {
    if (!res || !res.ok || !state) return false;
    if (Array.isArray(res.profiles)) state.profiles = res.profiles;
    if (res.active_profile) {
      state.active_profile = res.active_profile;
      state.profile_id = res.active_profile;
      if (state.settings) state.settings.active_profile = res.active_profile;
    }
    if (typeof res.fmaa_allowed === 'boolean') state.fmaa_allowed = res.fmaa_allowed;
    if (res.settings) state.settings = res.settings;
    renderProfiles();
    if (fmaaLocked() && fmaaSaveTimer) { clearTimeout(fmaaSaveTimer); fmaaSaveTimer = 0; }
    renderFmaa();
    setFmaaState(fmaaLocked() ? '仅排序第一的配置可使用 FMAA' : '修改后自动保存');
    updateRunButtons(runWasRunning === true);
    return true;
  }

  async function flushFmaaPending() {
    if (fmaaSaveTimer) { clearTimeout(fmaaSaveTimer); fmaaSaveTimer = 0; await saveFmaaAuto(); }
    for (let i = 0; i < 40 && fmaaSaving; i++) await new Promise((resolve) => setTimeout(resolve, 50));
  }

  function closeProfileMenu() {
    const menu = $('#profileMenu');
    if (menu) menu.hidden = true;
    profileMenuProfileId = '';
  }

  function openProfileMenu(id, x, y) {
    const menu = $('#profileMenu');
    if (!menu) return;
    profileMenuProfileId = id;
    const del = menu.querySelector('[data-profile-action="delete"]');
    if (del) { del.disabled = id === 'default'; del.title = id === 'default' ? '默认配置不能删除' : ''; }
    menu.hidden = false;
    menu.style.left = '0px';
    menu.style.top = '0px';
    const rect = menu.getBoundingClientRect();
    menu.style.left = Math.max(8, Math.min(x, window.innerWidth - rect.width - 8)) + 'px';
    menu.style.top = Math.max(8, Math.min(y, window.innerHeight - rect.height - 8)) + 'px';
  }

  function openProfileDialog(opts = {}) {
    return new Promise((resolve) => {
      const dialog = $('#profileDialog');
      if (!dialog) { resolve({ action: 'cancel', value: '' }); return; }
      if (dialog.open) { resolve({ action: 'cancel', value: '' }); return; }
      if (profileDialogResolve) { profileDialogResolve({ action: 'cancel', value: '' }); profileDialogResolve = null; }
      setText('profileDialogTitle', opts.title || '配置');
      setText('profileDialogMsg', opts.message || '');
      const inputRow = $('#profileDialogInputRow');
      const input = $('#profileNameInput');
      if (inputRow) inputRow.hidden = !opts.input;
      if (input) input.value = opts.value || '';
      const extra = $('#profileDialogExtraBtn');
      const hasExtra = Boolean(opts.extraText);
      if (extra) {
        extra.hidden = !hasExtra;
        extra.disabled = !hasExtra;
        extra.tabIndex = hasExtra ? 0 : -1;
        extra.textContent = hasExtra ? opts.extraText : '';
      }
      const ok = $('#profileDialogOkBtn');
      if (ok) ok.textContent = opts.okText || '确定';
      const cancel = $('#profileDialogCancelBtn');
      if (cancel) cancel.textContent = opts.cancelText || '取消';
      profileDialogResolve = resolve;
      if (typeof dialog.showModal === 'function') { if (!dialog.open) dialog.showModal(); }
      else dialog.setAttribute('open', '');
      setTimeout(() => {
        try {
          if (opts.input && input) { input.focus(); input.select(); }
          else if (opts.focusCancel && cancel) cancel.focus();
          else if (ok) ok.focus();
        } catch (_) {}
      }, 30);
    });
  }

  function closeProfileDialog(action = 'cancel') {
    const dialog = $('#profileDialog');
    const input = $('#profileNameInput');
    const value = input ? String(input.value || '').trim() : '';
    const fn = profileDialogResolve;
    profileDialogResolve = null;
    if (dialog && dialog.open) dialog.close();
    if (fn) fn({ action, value });
  }

  function openVacationDialog() {
    return new Promise((resolve) => {
      const dialog = $('#vacationDialog');
      if (!dialog) { resolve({ action: 'cancel' }); return; }
      if (dialog.open) { resolve({ action: 'cancel' }); return; }
      if (vacationDialogResolve) { vacationDialogResolve({ action: 'cancel' }); vacationDialogResolve = null; }
      for (const id of ['vacNameInput', 'vacStartInput', 'vacEndInput']) {
        const el = document.getElementById(id);
        if (el) el.value = '';
      }
      vacationDialogResolve = resolve;
      if (typeof dialog.showModal === 'function') { if (!dialog.open) dialog.showModal(); }
      else dialog.setAttribute('open', '');
      setTimeout(() => { try { const name = $('#vacNameInput'); if (name) name.focus(); } catch (_) {} }, 30);
    });
  }

  function closeVacationDialog(action = 'cancel') {
    const dialog = $('#vacationDialog');
    const nameEl = $('#vacNameInput');
    const startEl = $('#vacStartInput');
    const endEl = $('#vacEndInput');
    const result = {
      action,
      name: nameEl ? String(nameEl.value || '').trim() : '',
      start: startEl ? String(startEl.value || '') : '',
      end: endEl ? String(endEl.value || '') : '',
    };
    const fn = vacationDialogResolve;
    vacationDialogResolve = null;
    if (dialog && dialog.open) dialog.close();
    if (fn) fn(result);
  }

  async function switchProfile(id) {
    if (!state) return;
    const activeId = state.active_profile || state.profile_id || 'default';
    if (id === activeId) return;
    if (runWasRunning || startBusy) { showToast('签到任务运行中，完成后再切换配置'); return; }
    const list = Array.isArray(state.profiles) ? state.profiles : [];
    const target = list.find((p) => p.id === id);
    if (!target) { showToast('找不到该配置'); return; }
    await flushFmaaPending();
    if (formDirty || yamlDirty) {
      if (formDirty && yamlDirty) { showToast('普通表单和 YAML 都有修改，请先点击「保存配置」处理后切换'); return; }
      const answer = await openProfileDialog({
        title: '切换配置',
        message: `「${activeProfileInfo().name}」有未保存的修改。\n切换到「${target.name}」前，是否保存这些修改？`,
        extraText: '放弃修改并切换',
        okText: '保存并切换',
        cancelText: '取消',
        focusCancel: true,
      });
      if (answer.action === 'cancel') return;
      if (answer.action === 'ok') {
        const saved = await saveActiveConfig();
        if (!saved) return;
      }
    }
    try {
      const res = await invoke('profile_switch', { profileId: id });
      if (!res || !res.ok) { showToast((res && res.message) || '切换配置失败'); return; }
      runStateRev = null;
      runWasRunning = false;
      activeLog = null;
      showLogEmpty();
      await refreshState(false);
      showToast(`已切换到「${target.name}」`);
    } catch (err) {
      showToast('切换配置失败：' + err);
    }
  }

  async function createProfile() {
    if (!hasTauri) { showToast('演示模式：不会新增配置'); return; }
    if (runWasRunning || startBusy) { showToast('签到任务运行中，完成后再新增配置'); return; }
    await flushFmaaPending();
    try {
      const res = await invoke('profile_create');
      if (!res || !res.ok) { showToast((res && res.message) || '新增配置失败'); return; }
      await refreshState(false);
      const entry = (state && state.profiles || []).find((p) => p.id === res.created);
      showToast(entry ? `已新增「${entry.name}」` : '已新增配置');
    } catch (err) {
      showToast('新增配置失败：' + err);
    }
  }

  async function duplicateProfile(id) {
    if (!hasTauri) { showToast('演示模式：不会复制配置'); return; }
    if (runWasRunning || startBusy) { showToast('签到任务运行中，完成后再复制配置'); return; }
    await flushFmaaPending();
    try {
      const res = await invoke('profile_duplicate', { profileId: id });
      if (!res || !res.ok) { showToast((res && res.message) || '复制配置失败'); return; }
      await refreshState(false);
      const entry = (state && state.profiles || []).find((p) => p.id === res.created);
      showToast(entry ? `已复制为「${entry.name}」` : '已复制配置');
    } catch (err) {
      showToast('复制配置失败：' + err);
    }
  }

  async function renameProfile(id) {
    if (!hasTauri || !state) return;
    const entry = (state.profiles || []).find((p) => p.id === id);
    if (!entry) return;
    const answer = await openProfileDialog({
      title: '重命名配置',
      message: '输入新的配置名称（最多 24 个字符）：',
      input: true,
      value: entry.name,
      okText: '保存',
    });
    if (answer.action !== 'ok') return;
    if (!answer.value) { showToast('配置名称不能为空'); return; }
    try {
      const res = await invoke('profile_rename', { profileId: id, name: answer.value });
      if (!res || !res.ok) { showToast((res && res.message) || '重命名失败'); return; }
      applyProfileMeta(res);
      showToast('已重命名配置');
    } catch (err) {
      showToast('重命名失败：' + err);
    }
  }

  async function deleteProfile(id) {
    if (!hasTauri || !state) return;
    if (id === 'default') { showToast('默认配置不能删除'); return; }
    const entry = (state.profiles || []).find((p) => p.id === id);
    if (!entry) return;
    if (runWasRunning || startBusy) { showToast('签到任务运行中，完成后再删除配置'); return; }
    const answer = await openProfileDialog({
      title: '删除配置',
      message: `确定删除配置「${entry.name}」吗？\n将同时删除它的配置、备份、日志、数据和该配置的 Windows 计划任务，此操作无法恢复。`,
      okText: '删除',
      focusCancel: true,
    });
    if (answer.action !== 'ok') return;
    await flushFmaaPending();
    const activeBefore = state.active_profile || state.profile_id || 'default';
    try {
      const res = await invoke('profile_delete', { profileId: id });
      if (!res || !res.ok) { showToast((res && res.message) || '删除配置失败'); return; }
      if (res.active_profile !== activeBefore) {
        runStateRev = null;
        runWasRunning = false;
        activeLog = null;
        showLogEmpty();
        await refreshState(false);
      } else {
        applyProfileMeta(res);
      }
      showToast(`已删除配置「${entry.name}」`);
    } catch (err) {
      showToast('删除配置失败：' + err);
    }
  }

  // ───────────── theme ─────────────
  function themePreference() {
    try { return localStorage.getItem('fzu-next-theme') === 'dark' ? 'dark' : 'light'; } catch (_) { return 'light'; }
  }

  function applyThemePreference(pref) {
    const safe = pref === 'dark' ? 'dark' : 'light';
    const dark = safe === 'dark';
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    document.documentElement.dataset.themePref = safe;
    try { localStorage.setItem('fzu-next-theme', safe); } catch (_) {}
    $$('.seg-btn').forEach((btn) => {
      const active = btn.dataset.themeChoice === safe;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    });
    const toggle = $('#themeToggle');
    if (toggle) {
      const label = dark ? '切换到浅色主题' : '切换到深色主题';
      toggle.setAttribute('aria-label', label);
      toggle.setAttribute('title', label);
    }
  }

  // ───────────── toast / navigation ─────────────
  let toastTimer = 0;
  function showToast(message) {
    const el = $('#toast');
    if (!el) return;
    el.textContent = message;
    el.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('show'), 2400);
  }

  let navScrollLockUntil = 0;
  const CONFIG_SECTIONS = ['account', 'location', 'schedule', 'vacation', 'notify', 'tasks', 'yaml'];

  function syncActiveConfigNav() {
    const pane = $('#configScroll');
    if (!pane) return;
    const top = pane.scrollTop + 18;
    let current = 'account';
    for (const sec of CONFIG_SECTIONS) {
      const el = document.getElementById('cfg-' + sec);
      if (el && el.offsetTop - pane.offsetTop <= top) current = sec;
    }
    if (pane.scrollTop + pane.clientHeight >= pane.scrollHeight - 4) current = 'yaml';
    setActiveConfigNav(current);
  }

  function scrollToSection(section) {
    if (!section) return;
    const pane = $('#configScroll');
    const target = document.getElementById('cfg-' + section);
    if (!pane || !target) return;
    // 直接定位（不走平滑滚动），并短暂锁定 scroll-spy，避免导航高亮在途中逐个闪烁。
    navScrollLockUntil = performance.now() + 200;
    setActiveConfigNav(section);
    pane.scrollTop = Math.max(0, target.offsetTop - pane.offsetTop - 2);
  }

  function setActiveConfigNav(section) {
    $$('.config-nav-item').forEach((item) => {
      item.classList.toggle('active', item.dataset.section === section);
    });
  }

  function navigate(page, section) {
    const pages = ['overview', 'config', 'fmaa', 'logs', 'settings'];
    if (!pages.includes(page)) page = 'overview';
    currentPage = page;
    $$('.page').forEach((panel) => { panel.hidden = panel.dataset.pagePanel !== page; });
    $$('.tab').forEach((tab) => {
      if (tab.dataset.page === page) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    });
    try { if (!hasTauri) history.replaceState(null, '', '#' + page); } catch (_) {}
    if (page === 'config') {
      if (section) {
        scrollToSection(section);
      } else {
        navScrollLockUntil = performance.now() + 80;
        requestAnimationFrame(syncActiveConfigNav);
      }
    }
    if (page === 'logs') ensureLogLoaded();
  }

  // ───────────── overview ─────────────
  const WEEKDAYS = ['星期日', '星期一', '星期二', '星期三', '星期四', '星期五', '星期六'];
  function updateClock() {
    const d = new Date();
    setText('clock', `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`);
    setText('dateLine', `${d.getFullYear()} 年 ${d.getMonth() + 1} 月 ${d.getDate()} 日 · ${WEEKDAYS[d.getDay()]}`);
  }

  function localTodayKey() {
    const d = new Date();
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
  }

  function notifyLabel(type) {
    const map = { serverchan: 'Server酱', windows: 'Windows 系统', none: '不推送', pushplus: 'PushPlus（已下线）', bark: 'Bark（已下线）', wecom: '企业微信（已下线）' };
    return map[type] || type || '不推送';
  }

  function notifyInfo(cfg) {
    const type = text(get(cfg, 'notify.type', 'none'), 'none');
    const enabled = get(cfg, 'notify.enabled', true) !== false;
    const label = notifyLabel(type);
    const on = enabled && type !== 'none';
    return { type, enabled, label, on, text: type === 'none' ? '不推送' : (enabled ? label : `${label} · 已关闭`) };
  }

  function modeLabel(mode) {
    const map = {
      disabled: { text: '未启用', on: false },
      fallback: { text: 'FMAA 兜底', on: true },
      fallback_skip_sms: { text: 'FMAA 兜底 · 跳过验证', on: true },
      takeover: { text: 'FMAA 完全接管', on: true },
    };
    return map[mode] || { text: '未启用', on: false };
  }

  function taskItems(cfg) {
    const times = get(cfg, 'checkin.schedule.times', []);
    const timeList = Array.isArray(times) ? times.map(String) : [];
    const mode = text(get(cfg, 'fmaa.mode', 'disabled'), 'disabled');
    const m = modeLabel(mode);
    const n = notifyInfo(cfg);
    const vac = get(cfg, 'vacation.enabled', true) !== false;
    return [
      { id: 'schedule', title: '定时签到', sub: timeList.length ? timeList.join(' · ') : '未设置签到时间', on: timeList.length > 0, icon: 'i-calendar', tone: 'tone-blue', page: 'config', section: 'schedule' },
      { id: 'fallback', title: '失败时兜底', sub: m.text, on: m.on, icon: 'i-shield', tone: 'tone-green', page: 'fmaa' },
      { id: 'notify', title: '结果推送', sub: n.on ? n.label : (n.type === 'none' ? '不推送' : `${n.label} · 已关闭`), on: n.on, icon: 'i-bell', tone: 'tone-amber', page: 'config', section: 'notify' },
      { id: 'vacation', title: '假期免签', sub: vac ? '已开启' : '已关闭', on: vac, icon: 'i-moon', tone: 'tone-slate', page: 'config', section: 'vacation' },
    ];
  }

  function renderOverview() {
    const cfg = state.config || {};
    const items = taskItems(cfg);
    const tasksEl = $('#taskList');
    if (tasksEl) {
      tasksEl.innerHTML = items.map((t) => `
        <button class="task-row" type="button" data-page="${esc(t.page)}" ${t.section ? `data-section="${esc(t.section)}"` : ''}>
          <span class="task-icon ${t.tone}">${iconSvg(t.icon)}</span>
          <span class="task-copy"><span class="task-title">${esc(t.title)}</span><span class="task-sub">${esc(t.sub)}</span></span>
          <span class="task-status ${t.on ? 'on' : 'off'}" aria-label="${t.on ? '已启用' : '未启用'}">${t.on ? '✓' : '–'}</span>
        </button>`).join('');
      const active = items.filter((t) => t.on).length;
      setText('taskCount', `${active} 项已启用`);
    }

    const n = notifyInfo(cfg);
    setText('notifyValue', n.text);
    const pill = $('#notifyPill');
    if (pill) { pill.textContent = n.on ? '已开启' : '未开启'; pill.classList.toggle('off', !n.on); }

    const badge = $('#todayBadge');
    if (badge) {
      const rec = state.settings && state.settings.last_checkin;
      const map = { success: '签到成功', vacation: '假期免签', failed: '任务未完成', stopped: '已停止' };
      let label = '配置就绪'; let warn = false;
      if (state.config_error) { label = '待完善'; warn = true; }
      else if (rec && rec.date === localTodayKey() && map[rec.status]) { label = `${map[rec.status]} ${rec.time || ''}`.trim(); warn = rec.status === 'failed' || rec.status === 'stopped'; }
      badge.textContent = label;
      badge.classList.toggle('warn', warn);
    }
  }

  // ───────────── config ─────────────
  const YAML_MASK = '••••';
  const SENSITIVE_KEYS = ['token', 'password', 'cookie', 'phone', 'serverchan_key', 'pushplus_token', 'bark_url', 'wecom_webhook'];
  let formDraft = null;
  let formDirty = false;

  function maskSecretsText(raw) {
    return String(raw || '').split(/\r?\n/).map((line) => {
      const m = line.match(/^(\s*)([A-Za-z_][\w-]*)(\s*:\s*)(.*)$/);
      if (!m || !SENSITIVE_KEYS.includes(m[2])) return line;
      const value = m[4];
      const trimmed = value.trim();
      if (!trimmed || trimmed.replace(/^['"]|['"]$/g, '') === YAML_MASK) return line;
      let comment = '';
      let quote = null;
      let prev = '';
      for (let i = 0; i < value.length; i++) {
        const ch = value[i];
        if (ch === '"' || ch === "'") {
          if (!quote) quote = ch; else if (quote === ch) quote = null;
        } else if (ch === '#' && !quote && (i === 0 || /\s/.test(prev))) {
          comment = '  ' + value.slice(i).replace(/\s+$/, '');
          break;
        }
        prev = ch;
      }
      return `${m[1]}${m[2]}${m[3]}"${YAML_MASK}"${comment}`;
    }).join('\n');
  }

  function yamlSource(masked) {
    return masked ? maskSecretsText(state.config_yaml || '') : (state.config_yaml || '');
  }

  function yamlZoomLabel() { return Math.round(yamlFont / 13 * 100) + '%'; }

  function applyYamlZoom() {
    const ed = $('#yamlEditor');
    if (ed) ed.style.fontSize = yamlFont + 'px';
    const z = $('#yamlZoomReset');
    if (z) z.textContent = yamlZoomLabel();
  }

  function resetYamlEditor() {
    const ed = $('#yamlEditor');
    if (!ed) return;
    yamlMasked = true;
    yamlDirty = false;
    yamlFont = 13;
    ed.value = yamlSource(true);
    ed.scrollTop = 0;
    ed.style.height = '';
    const btn = $('#yamlRevealBtn');
    if (btn) btn.textContent = '显示原值';
    applyYamlZoom();
  }

  function timeInputValue(value) {
    const s = String(value ?? '').trim().replace('：', ':');
    const m = s.match(/^(\d{1,2}):(\d{2})(?::\d{2})?$/);
    if (!m) return '';
    const hour = Number(m[1]);
    const minute = Number(m[2]);
    if (hour > 23 || minute > 59) return '';
    return `${String(hour).padStart(2, '0')}:${String(minute).padStart(2, '0')}`;
  }

  function dateInputValue(value) {
    const s = String(value ?? '').trim().replace(/[./]/g, '-');
    const m = s.match(/^(\d{4})-(\d{1,2})-(\d{1,2})$/);
    if (!m) return '';
    const month = Number(m[2]);
    const day = Number(m[3]);
    if (month < 1 || month > 12 || day < 1 || day > 31) return '';
    return `${m[1]}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
  }

  function loadFormDraft() {
    const c = state.config || {};
    const user = c.user || {};
    const checkin = c.checkin || {};
    const sched = checkin.schedule || {};
    const vac = c.vacation || {};
    const notify = c.notify || {};
    formDraft = {
      user: {
        token: user.token ? YAML_MASK : '',
        username: text(user.username, ''),
        password: user.password ? YAML_MASK : '',
        phone: user.phone ? YAML_MASK : '',
      },
      checkin: {
        longitude: text(checkin.longitude, ''),
        latitude: text(checkin.latitude, ''),
        actual_location: text(checkin.actual_location, ''),
        location_jitter_m: text(checkin.location_jitter_m, ''),
        locations: Array.isArray(checkin.locations) ? checkin.locations.map((l) => ({
          longitude: text(l.longitude, ''), latitude: text(l.latitude, ''), actual_location: text(l.actual_location, ''), weight: text(l.weight, '1'),
        })) : [],
        schedule: {
          window_start: text(sched.window_start, ''),
          window_end: text(sched.window_end, ''),
          times: Array.isArray(sched.times) ? sched.times.map(String) : [],
          time_jitter_minutes: text(sched.time_jitter_minutes, ''),
          max_wait_minutes: text(sched.max_wait_minutes, ''),
          tolerance_minutes: text(sched.tolerance_minutes, ''),
        },
      },
      vacation: {
        enabled: vac.enabled !== false,
        notify: vac.notify === true,
        skip_ranges: Array.isArray(vac.skip_ranges) ? vac.skip_ranges.map((r) => ({ name: text(r.name, ''), start: text(r.start, ''), end: text(r.end, '') })) : [],
      },
      notify: {
        enabled: notify.enabled !== false,
        type: text(notify.type, 'serverchan'),
        serverchan_key: notify.serverchan_key ? YAML_MASK : '',
      },
    };
    formDirty = false;
  }

  function setByPath(obj, path, value) {
    const keys = String(path).split('.');
    let cur = obj;
    for (let i = 0; i < keys.length - 1; i++) {
      const key = keys[i];
      if (cur[key] === null || cur[key] === undefined || typeof cur[key] !== 'object') {
        cur[key] = /^\d+$/.test(keys[i + 1]) ? [] : {};
      }
      cur = cur[key];
    }
    cur[keys[keys.length - 1]] = value;
  }

  function setInputValue(id, value) {
    const el = document.getElementById(id);
    if (el) el.value = value === undefined || value === null ? '' : value;
  }

  function renderConfig() {
    if (!formDraft && state) loadFormDraft();
    if (!formDraft) return;
    const d = formDraft;
    const fieldMap = {
      'cfg-token': 'user.token', 'cfg-username': 'user.username', 'cfg-password': 'user.password', 'cfg-phone': 'user.phone',
      'cfg-lon': 'checkin.longitude', 'cfg-lat': 'checkin.latitude', 'cfg-actual': 'checkin.actual_location', 'cfg-loc-jitter': 'checkin.location_jitter_m',
      'cfg-window-start': 'checkin.schedule.window_start', 'cfg-window-end': 'checkin.schedule.window_end',
      'cfg-time-jitter': 'checkin.schedule.time_jitter_minutes', 'cfg-max-wait': 'checkin.schedule.max_wait_minutes', 'cfg-tolerance': 'checkin.schedule.tolerance_minutes',
      'cfg-notify-key': 'notify.serverchan_key',
    };
    for (const [id, path] of Object.entries(fieldMap)) {
      const el = document.getElementById(id);
      if (!el) continue;
      el.dataset.form = path;
      const raw = get(d, path, '');
      el.value = (id === 'cfg-window-start' || id === 'cfg-window-end') ? timeInputValue(raw) : raw;
    }
    const notifyType = $('#cfg-notify-type');
    if (notifyType) { notifyType.dataset.form = 'notify.type'; notifyType.value = d.notify.type === 'windows' || d.notify.type === 'none' ? d.notify.type : 'serverchan'; }
    const keyRow = $('#cfg-notify-key-row');
    if (keyRow) keyRow.style.display = d.notify.type === 'serverchan' ? '' : 'none';

    const poolEl = $('#cfg-pool');
    if (poolEl) {
      poolEl.innerHTML = d.checkin.locations.length ? d.checkin.locations.map((loc, i) => `
        <div class="pool-item loc-edit-row">
          <input class="form-field loc-input" data-form="checkin.locations.${i}.longitude" value="${esc(loc.longitude)}" placeholder="经度" aria-label="备选经度">
          <input class="form-field loc-input" data-form="checkin.locations.${i}.latitude" value="${esc(loc.latitude)}" placeholder="纬度" aria-label="备选纬度">
          <input class="form-field loc-input loc-place" data-form="checkin.locations.${i}.actual_location" value="${esc(loc.actual_location)}" placeholder="上报地点" aria-label="备选上报地点">
          <input class="form-field loc-input loc-weight" data-form="checkin.locations.${i}.weight" value="${esc(loc.weight)}" placeholder="权重" aria-label="权重">
          <button class="icon-remove" type="button" data-remove-loc="${i}" aria-label="删除位置">−</button>
        </div>`).join('') : '';
    }
    const timesEl = $('#cfg-times');
    if (timesEl) {
      timesEl.innerHTML = d.checkin.schedule.times.length ? d.checkin.schedule.times.map((t, i) => `<div class="time-row"><span>${esc(t)}</span><button class="icon-remove" type="button" data-remove-time="${i}" aria-label="删除签到时刻">−</button></div>`).join('') : '<div class="time-row empty">未设置</div>';
    }
    const vacEl = $('#cfg-vac-ranges');
    if (vacEl) {
      vacEl.innerHTML = d.vacation.skip_ranges.map((r, i) => `
        <div class="vac-row">
          <input class="form-field vac-name" data-form="vacation.skip_ranges.${i}.name" value="${esc(r.name)}" placeholder="名称" aria-label="假期名称">
          <input class="form-field" type="date" data-form="vacation.skip_ranges.${i}.start" value="${esc(dateInputValue(r.start))}" aria-label="开始日期">
          <input class="form-field" type="date" data-form="vacation.skip_ranges.${i}.end" value="${esc(dateInputValue(r.end))}" aria-label="结束日期">
          <button class="icon-remove" type="button" data-remove-vac="${i}" aria-label="删除假期">−</button>
        </div>`).join('');
    }
    const vacCheck = $('#cfg-vac-check'); if (vacCheck) vacCheck.classList.toggle('on', d.vacation.enabled);
    const vacNotifyCheck = $('#cfg-vac-notify-check'); if (vacNotifyCheck) vacNotifyCheck.classList.toggle('on', d.vacation.notify && d.vacation.enabled);
    const notifyCheck = $('#cfg-notify-check'); if (notifyCheck) notifyCheck.classList.toggle('on', d.notify.enabled);
    resetYamlEditor();
  }

  // ───────────── fmaa ─────────────
  let fmaaDraft = null;
  let fmaaSaveTimer = 0;
  let fmaaSaving = false;
  let fmaaSaveQueued = false;

  // FMAA 工具栏不再显示「修改后自动保存 / 正在自动保存…」等状态文字。
  function setFmaaState() {}

  // FMAA 所有修改自动写回 config.yaml；成功不弹提示，只更新工具栏的轻量状态文字。
  async function saveFmaaAuto() {
    if (!fmaaDraft) return;
    if (fmaaSaveTimer) { clearTimeout(fmaaSaveTimer); fmaaSaveTimer = 0; }
    if (fmaaLocked()) { setFmaaState('仅排序第一的配置可使用 FMAA'); return; }
    if (!hasTauri) return;
    if (fmaaSaving) { fmaaSaveQueued = true; return; }
    fmaaSaving = true;
    const draft = { ...fmaaDraft };
    setFmaaState('正在自动保存…');
    try {
      const res = await invoke('save_fmaa', { draft });
      if (res && res.ok) {
        if (state) {
          state.config = state.config || {};
          state.config.fmaa = { ...(state.config.fmaa || {}), ...draft };
          if (typeof res.config_yaml === 'string') state.config_yaml = res.config_yaml;
          const ed = $('#yamlEditor');
          if (ed && !yamlDirty) {
            const scrollTop = ed.scrollTop;
            ed.value = yamlSource(yamlMasked);
            ed.scrollTop = scrollTop;
          }
        }
        renderOverview();
      } else {
        setFmaaState('自动保存失败');
        showToast((res && res.message) || 'FMAA 自动保存失败');
      }
    } catch (err) {
      setFmaaState('自动保存失败');
      showToast('FMAA 自动保存失败：' + err);
    } finally {
      fmaaSaving = false;
      if (fmaaSaveQueued) { fmaaSaveQueued = false; saveFmaaAuto(); }
    }
  }

  function scheduleFmaaSave(delay = 650) {
    if (!hasTauri || !fmaaDraft || fmaaLocked()) return;
    if (fmaaSaveTimer) clearTimeout(fmaaSaveTimer);
    setFmaaState('正在输入…');
    fmaaSaveTimer = setTimeout(() => { fmaaSaveTimer = 0; saveFmaaAuto(); }, delay);
  }

  function checkRowHtml(label, checked, toggle) {
    return `<button type="button" class="check-row ${checked ? 'on' : ''}" role="checkbox" aria-checked="${checked ? 'true' : 'false'}" data-fmaa-toggle="${escapeAttr(toggle)}"><span class="check-box"></span><span class="check-label">${esc(label)}</span></button>`;
  }

  function escapeAttr(v) { return String(v ?? '').replace(/[^a-zA-Z0-9_-]/g, ''); }

  function loadFmaaDraft() {
    const f = get(state, 'config.fmaa', {}) || {};
    fmaaDraft = {
      mode: text(f.mode, 'disabled'),
      login: f.login === 'password' ? 'password' : 'quick',
      auto_detect: f.auto_detect !== false,
      instance: text(f.instance, '1'),
      address: text(f.address, ''),
      adb_path: text(f.adb_path, ''),
      mumu_path: text(f.mumu_path, ''),
      launch_on_failure: f.launch_on_failure !== false,
      restart_adb_server: f.restart_adb_server !== false,
      restart_adb_process: f.restart_adb_process === true,
      minimize_emulator: f.minimize_emulator === true,
      shutdown_after: f.shutdown_after === true,
    };
  }

  function renderFmaa() {
    if (!fmaaDraft && state) loadFmaaDraft();
    if (!fmaaDraft) return;
    const d = fmaaDraft;
    const locked = fmaaLocked();
    const chip = $('#fmaaProfileChip');
    if (chip) {
      const firstProfile = state && Array.isArray(state.profiles) ? state.profiles[0] : null;
      chip.textContent = firstProfile ? firstProfile.name : '未配置';
      chip.title = firstProfile ? `FMAA 当前执行配置（排序第一）：${firstProfile.name}` : '没有可用的配置';
    }
    const notice = $('#fmaaFirstOnlyNotice');
    if (notice) notice.hidden = !locked;
    const page = $('#page-fmaa');
    if (page) page.classList.toggle('is-locked', locked);
    const grid = $('#page-fmaa .fmaa-grid');
    if (grid) { grid.inert = locked; grid.setAttribute('aria-disabled', locked ? 'true' : 'false'); }
    const previewBtn = $('#fmaaPreviewBtn');
    if (previewBtn) previewBtn.disabled = locked || runWasRunning === true;
    const testBtn = $('#fmaaTestBtn');
    if (testBtn) testBtn.disabled = locked || fmaaTestBusy === true;
    const modes = [
      ['disabled', '关闭', '只用常规签到'],
      ['fallback', '失败时兜底', '常规失败后改用 MuMu'],
      ['fallback_skip_sms', '失败时兜底且跳过验证', '常规失败后改用 MuMu，不弹窗验证码'],
      ['takeover', '完全接管', '直接通过 MuMu 完成签到'],
    ];
    const modesEl = $('#fmaaModes');
    if (modesEl) {
      modesEl.innerHTML = modes.map(([id, title, desc]) => `
        <button type="button" class="mode-item ${d.mode === id ? 'selected' : ''}" data-fmaa-mode="${id}">
          <span class="mode-radio" aria-hidden="true"></span>
          <span class="mode-copy"><span class="mode-title">${esc(title)}</span><span class="mode-desc">${esc(desc)}</span></span>
        </button>`).join('');
    }

    const loginEl = $('#fmaaLoginOptions');
    if (loginEl) {
      loginEl.innerHTML = [
        ['quick', '优先用上次账号一键登录'],
        ['password', '使用配置页的学号和密码'],
      ].map(([id, label]) => `<button type="button" class="choice-item ${d.login === id ? 'selected' : ''}" data-fmaa-login="${id}"><span class="mode-radio" aria-hidden="true"></span><span class="choice-label">${esc(label)}</span></button>`).join('');
    }

    const emuEl = $('#fmaaEmulatorOptions');
    if (emuEl) {
      emuEl.innerHTML = [
        checkRowHtml('签到过程中最小化模拟器窗口', d.minimize_emulator, 'minimize_emulator'),
        checkRowHtml('签到完成后自动关闭模拟器', d.shutdown_after, 'shutdown_after'),
      ].join('');
    }
    const failEl = $('#fmaaFailOptions');
    if (failEl) {
      failEl.innerHTML = [
        checkRowHtml('尝试启动 MuMu', d.launch_on_failure, 'launch_on_failure'),
        checkRowHtml('尝试重启 ADB 服务', d.restart_adb_server, 'restart_adb_server'),
        checkRowHtml('尝试结束并重启 ADB 进程', d.restart_adb_process, 'restart_adb_process'),
      ].join('');
    }

    const autoEl = $('#fmaaAutoCheck');
    if (autoEl) autoEl.classList.toggle('on', d.auto_detect);
    const setInput = (id, value, disabled = false, title = '') => {
      const el = document.getElementById(id);
      if (!el) return;
      el.value = value;
      el.disabled = disabled;
      if (title) el.title = title;
    };
    setInput('fmaaAddress', d.address, d.auto_detect);
    setInput('fmaaInstance', d.instance);
    setInput('fmaaAdbPath', d.adb_path, false, d.adb_path);
    setInput('fmaaMumuPath', d.mumu_path, false, d.mumu_path);
  }

  // ───────────── logs / real run ─────────────
  let logText = '';
  let logRenderKey = '';
  let runPollBusy = false;
  let runPollTimer = 0;
  let runWasRunning = false;
  let startBusy = false;
  let stopBusy = false;
  let runStateRev = null;

  function showLogEmpty() {
    const el = $('#logContent');
    if (el) el.innerHTML = '<div class="log-empty-state"><strong>暂无日志</strong><span>启动签到或 FMAA 预演后，进度会显示在这里。</span></div>';
    logText = '';
    logRenderKey = '';
  }

  function renderRunLines(lines) {
    const el = $('#logContent');
    if (!el) return;
    if (!Array.isArray(lines) || !lines.length) { showLogEmpty(); return; }
    const next = lines.map((l) => `${l.time || ''}  ${l.text || ''}`).join('\n');
    if (next === logRenderKey) return;
    const stick = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    logText = next;
    logRenderKey = next;
    el.textContent = next;
    if (stick) el.scrollTop = el.scrollHeight;
  }

  function updateRunButtons(running) {
    const busy = running === true || startBusy;
    const now = $('#logCheckinBtn');
    if (now) { now.disabled = busy; now.textContent = running ? '运行中…' : (startBusy ? '正在启动…' : '立即签到'); }
    const planned = $('#logPlannedBtn'); if (planned) planned.disabled = busy;
    const stop = $('#logStopBtn'); if (stop) { stop.disabled = !running || stopBusy; stop.textContent = stopBusy ? '正在停止…' : '停止'; }
    const preview = $('#fmaaPreviewBtn'); if (preview) preview.disabled = busy || fmaaLocked();
    const overview = $('#checkinBtn'); if (overview) overview.disabled = busy;
  }

  function applyRunState(st) {
    if (!st) return;
    const wasRunning = runWasRunning;
    runWasRunning = st.running === true;
    setText('logState', st.state || (st.running ? '正在运行' : '任务空闲'));
    if (Array.isArray(st.lines)) renderRunLines(st.lines);
    updateRunButtons(st.running === true);
    if (wasRunning && !st.running && st.last_exit === 0 && st.mode !== 'preview' && state && state.settings) {
      const quitMode = state.settings.quit_after_checkin;
      if (quitMode === 'always' || (quitMode === 'auto' && st.mode === 'planned')) {
        setTimeout(() => { if (hasTauri) invoke('quit_app_now').catch(() => {}); }, 900);
      }
    }
  }

  async function refreshRunState(force = false) {
    if (!hasTauri || runPollBusy) return;
    runPollBusy = true;
    try {
      const st = await invoke('get_run_state', { sinceRev: force ? null : runStateRev });
      if (st && typeof st.rev === 'number') runStateRev = st.rev;
      applyRunState(st);
    } catch (_) {
      // keep the current view
    } finally {
      runPollBusy = false;
      if (runWasRunning) scheduleRunPoll(600);
    }
  }

  // 只在任务运行期间轮询；空闲时完全停止 IPC 唤醒，降低后台 CPU/内存开销。
  function scheduleRunPoll(delay = 600) {
    if (!hasTauri || runPollTimer) return;
    runPollTimer = setTimeout(async () => {
      runPollTimer = 0;
      await refreshRunState();
      if (runWasRunning) scheduleRunPoll(600);
    }, delay);
  }

  async function ensureLogLoaded() {
    if (!hasTauri) { showLogEmpty(); return; }
    await refreshRunState();
  }

  async function startCheckin(mode) {
    if (!hasTauri) { showToast('演示模式：未连接实际签到引擎'); return; }
    if (mode === 'preview' && fmaaLocked()) { showToast('仅排序第一的配置可以使用 FMAA'); return; }
    if (startBusy) return;
    startBusy = true;
    updateRunButtons(runWasRunning === true);
    showToast('正在启动签到…');
    try {
      const res = await invoke('start_checkin', { mode });
      if (res && res.ok) {
        navigate('logs');
        await refreshRunState(true);
      } else {
        window.alert((res && res.message) || '启动签到失败');
      }
    } catch (err) {
      window.alert('启动签到失败：' + err);
    } finally {
      startBusy = false;
      updateRunButtons(runWasRunning === true);
    }
  }

  async function stopCheckin() {
    if (!hasTauri || stopBusy) return;
    stopBusy = true;
    updateRunButtons(runWasRunning === true);
    try {
      const res = await invoke('stop_checkin');
      if (res && res.ok) { showToast('正在停止任务…'); await refreshRunState(true); }
      else showToast((res && res.message) || '停止失败');
    } catch (err) {
      showToast('停止失败：' + err);
    } finally {
      stopBusy = false;
      updateRunButtons(runWasRunning === true);
    }
  }

  async function clearLogsAndFiles() {
    try {
      if (hasTauri) {
        const res = await invoke('clear_logs');
        if (res && res.ok) {
          if (state) state.log_files = [];
          activeLog = null;
          showLogEmpty();
          runStateRev = null;
          updateRunButtons(runWasRunning === true);
          showToast(res.removed ? `已清空 ${res.removed} 个日志文件` : '已清空日志');
        } else {
          showToast('清空失败：' + ((res && res.errors) || []).join('；'));
        }
      } else {
        showLogEmpty();
        showToast('已清空日志（演示）');
      }
    } catch (err) {
      showToast('清空失败：' + err);
    }
  }

  // ───────────── about ─────────────
  let updateInfo = { state: '尚未检查更新', detail: '点击「检查更新」查询上游版本。', progress: 0, busy: false, hasUpdate: false };
  let tasksBusy = false;

  const PREF_REQUIRES = { autostart_time_limit: 'autostart', tray_notifications: 'minimize_to_tray' };
  const PREF_LABELS = {
    autostart: '开机自启', minimize_to_tray: '关闭窗口时最小化到托盘',
    autostart_time_limit: '限时开机自启', tray_notifications: '最小化到托盘时显示提示',
  };

  function aboutCheck(label, key, checked, options = {}) {
    const locked = options.locked === true;
    const sub = locked && options.lockHint
      ? `<small class="check-sub">${esc(options.lockHint)}</small>`
      : (options.hint ? `<small class="check-sub">${esc(options.hint)}</small>` : '');
    return `<button type="button" class="check-row ${checked ? 'on' : ''}${locked ? ' is-locked' : ''}" role="checkbox" aria-checked="${checked ? 'true' : 'false'}" data-pref-toggle="${escapeAttr(key)}"${locked ? ` disabled aria-disabled="true" title="${esc(options.lockHint || '需先开启前置设置')}"` : ''}><span class="check-box"></span><span class="check-label">${esc(label)}${sub}</span></button>`;
  }

  function aboutSelect(key, value, options) {
    return `<select class="about-select" data-pref-select="${escapeAttr(key)}">${options.map(([v, label]) => `<option value="${escapeAttr(v)}" ${v === value ? 'selected' : ''}>${esc(label)}</option>`).join('')}</select>`;
  }

  function renderAutoPill() {
    const pill = $('#autoPill');
    if (!pill) return;
    const s = (state && state.settings) || {};
    const profiles = Array.isArray(s.profiles) ? s.profiles : [];
    const activeTasks = Array.isArray(s.scheduled_tasks) ? s.scheduled_tasks.map(String).filter(Boolean) : [];
    const taskEntries = profiles.length
      ? profiles.filter((p) => p && Array.isArray(p.scheduled_tasks) && p.scheduled_tasks.length > 0)
      : (activeTasks.length ? [{ scheduled_tasks: activeTasks }] : []);
    const taskCount = taskEntries.reduce((n, p) => n + p.scheduled_tasks.length, 0);
    const autostart = s.autostart === true;
    const on = taskCount > 0 || autostart;
    pill.classList.toggle('off', !on);
    pill.setAttribute('aria-label', on ? '自动调度已开启' : '自动调度未开启');
    if (on) {
      const parts = [];
      if (taskCount > 0) parts.push(`${taskEntries.length} 个配置已安装计划任务（共 ${taskCount} 个时刻）`);
      if (autostart) parts.push('已开启开机自启（后台静默调度）');
      pill.title = `自动调度已开启：${parts.join('；')}。`;
    } else {
      pill.title = '尚未安装 Windows 计划任务，也未开启开机自启。可到「配置 → Windows 计划任务」安装，或在「关于 → 程序设置」开启开机自启。';
    }
  }

  function renderUpdateCard() {
    setText('aboutUpdateState', updateInfo.state);
    setText('aboutUpdateDetail', updateInfo.detail);
    const fill = $('#aboutUpdateProgress');
    if (fill) fill.style.width = `${updateInfo.progress || 0}%`;
    const btn = $('#checkUpdatesBtn');
    if (btn) { btn.disabled = updateInfo.busy === true; btn.textContent = updateInfo.busy ? '检查中…' : '检查更新'; }
    const apply = $('#applyUpdatesBtn');
    if (apply) apply.disabled = !(updateInfo.hasUpdate === true) || updateInfo.busy === true;
  }

  function renderSettings() {
    const s = state.settings || {};
    setText('aboutVersion', `桌面版本 v${text(state.desktop_version, '未知')}    项目版本 v${text(state.project_version, '未知')}`);
    const tasks = Array.isArray(s.scheduled_tasks) ? s.scheduled_tasks.map(String).filter(Boolean) : [];
    setText('aboutScheduledState', tasks.length ? `当前计划时间：${tasks.join('、')}` : '未安装计划任务');
    const theme = document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light';
    const startupValue = s.startup_page === 'settings' ? 'about' : text(s.startup_page, 'overview');
    const quitValue = text(s.quit_after_checkin, 'auto');
    const autostart = s.autostart === true;
    const tray = s.minimize_to_tray === true;
    const el = $('#aboutSettings');
    if (el) {
      el.innerHTML = [
        '<div class="about-group-title">启动与关闭</div>',
        aboutCheck('静默启动（仅显示托盘图标）', 'silent_start', s.silent_start === true),
        aboutCheck('关闭窗口时最小化到托盘', 'minimize_to_tray', tray),
        aboutCheck('最小化到托盘时显示提示', 'tray_notifications', tray && s.tray_notifications === true, { locked: !tray, lockHint: '需先开启「关闭窗口时最小化到托盘」' }),
        aboutCheck('退出前确认', 'confirm_exit', s.confirm_exit === true),
        aboutCheck('开机自启（登录 Windows 后静默运行）', 'autostart', autostart),
        aboutCheck('限时开机自启（仅 18:00–23:00）', 'autostart_time_limit', autostart && s.autostart_time_limit === true, { locked: !autostart, lockHint: '需先开启「开机自启」' }),
        aboutCheck('启动时检查更新', 'check_updates_on_start', s.check_updates_on_start !== false),
        '<div class="about-group-title">签到完成后的动作</div>',
        '<p class="about-group-desc">决定签到成功后本程序如何收尾；预演签到不会触发以下动作。</p>',
        `<div class="about-setting about-inline"><span class="about-setting-label">关闭本程序</span>${aboutSelect('quit_after_checkin', quitValue, [['never', '不自动关闭'], ['auto', '仅「按计划运行」后'], ['always', '「立即签到」和「按计划运行」后']])}</div>`,
        '<p class="about-hint">只对从本界面发起的签到生效；Windows 计划任务在后台独立运行，不会关闭本程序。</p>',
        '<p class="about-hint">每天签到成功一次后，当天后续计划时刻会自动跳过，不会重复签到。</p>',
        aboutCheck('签到成功后关机（仅 Windows 计划任务）', 'shutdown_after_checkin', s.shutdown_after_checkin === true, { hint: '计划任务签到成功后弹出 120 秒关机倒计时，可随时取消。' }),
        '<div class="about-group-title">窗口与外观</div>',
        `<div class="about-setting about-inline"><span class="about-setting-label">打开窗口时显示</span>${aboutSelect('startup_page', startupValue, [['overview', '概览'], ['config', '配置'], ['fmaa', 'FMAA'], ['logs', '运行日志'], ['about', '关于']])}</div>`,
        `<div class="about-setting about-inline"><span class="about-setting-label">界面主题</span><span class="theme-options theme-options-compact"><button type="button" class="seg-btn ${theme === 'light' ? 'active' : ''}" data-theme-choice="light">浅色</button><button type="button" class="seg-btn ${theme === 'dark' ? 'active' : ''}" data-theme-choice="dark">深色</button></span></div>`,
        `<div class="about-setting about-inline"><span class="about-setting-label">窗口透明度</span><input class="about-number" type="number" min="0.4" max="1" step="0.05" data-pref-number="window_opacity" value="${esc(text(s.window_opacity, '1'))}" aria-label="窗口透明度"></div>`,
      ].join('');
    }
    $$('.seg-btn').forEach((btn) => {
      const active = btn.dataset.themeChoice === theme;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    });
    renderUpdateCard();
    renderAutoPill();
  }

  const prefPending = [];
  let prefChain = Promise.resolve();

  async function savePreference(key, value) {
    if (!state) return;
    const patch = { [key]: value };
    // Prerequisite switches: turning a parent off also turns its dependents off,
    // so a stale "true" can never come back when the parent is re-enabled.
    if (key === 'autostart' && value === false) patch.autostart_time_limit = false;
    if (key === 'minimize_to_tray' && value === false) patch.tray_notifications = false;
    // Optimistic UI update: toggles respond immediately even if a CLI call is slow.
    state.settings = { ...(state.settings || {}), ...patch };
    renderSettings();
    if (!hasTauri) return;
    prefPending.push(patch);
    prefChain = prefChain.then(async () => {
      try {
        const res = await invoke('save_preferences', { patch });
        prefPending.shift();
        if (res && res.ok) {
          state.settings = res.settings || state.settings;
          for (const pending of prefPending) Object.assign(state.settings, pending);
          renderSettings();
        } else {
          prefPending.length = 0;
          showToast((res && res.message) || '保存偏好失败');
          await refreshState(false);
        }
      } catch (err) {
        prefPending.length = 0;
        showToast('保存偏好失败：' + err);
        await refreshState(false);
      }
    });
    return prefChain;
  }

  async function checkUpdates() {
    if (updateInfo.busy) return;
    if (!hasTauri) { showToast('演示模式：未连接更新检查'); return; }
    updateInfo = { state: '正在检查更新…', detail: '正在查询上游版本，请稍候…', progress: 35, busy: true, hasUpdate: false };
    renderUpdateCard();
    try {
      const res = await invoke('check_updates');
      const output = (res && res.output) ? res.output.trim() : '';
      if (res && res.ok) {
        updateInfo = { state: '检查完成', detail: output || '（无输出）', progress: 100, busy: false, hasUpdate: output.includes('发现更新') };
      } else {
        updateInfo = { state: '检查未完成', detail: output || '检查更新失败', progress: 100, busy: false, hasUpdate: false };
      }
    } catch (err) {
      updateInfo = { state: '检查失败', detail: String(err), progress: 100, busy: false, hasUpdate: false };
    }
    renderUpdateCard();
  }

  async function manageTasks(action) {
    if (!hasTauri) { showToast('演示模式：未连接计划任务管理'); return; }
    if (tasksBusy) return;
    tasksBusy = true;
    const installBtn = $('#installTasksBtn');
    const removeBtn = $('#removeTasksBtn');
    const clicked = action === 'install' ? installBtn : removeBtn;
    const originalText = clicked ? clicked.textContent : '';
    if (installBtn) installBtn.disabled = true;
    if (removeBtn) removeBtn.disabled = true;
    if (clicked) clicked.textContent = action === 'install' ? '正在安装…' : '正在移除…';
    try {
      const res = await invoke(action === 'install' ? 'install_tasks' : 'remove_tasks');
      const output = (res && res.output) ? res.output.trim() : '';
      if (res && res.ok) {
        await refreshState(false);
        showToast(action === 'install' ? '已安装 / 更新计划任务' : '已移除计划任务');
      } else {
        window.alert(output || (action === 'install' ? '安装计划任务失败' : '移除计划任务失败'));
      }
    } catch (err) {
      window.alert('计划任务操作失败：' + err);
    } finally {
      tasksBusy = false;
      if (installBtn) installBtn.disabled = false;
      if (removeBtn) removeBtn.disabled = false;
      if (clicked) clicked.textContent = originalText;
    }
  }

  // ───────────── token login / calendar / fmaa test / updates ─────────────
  let tokenPollTimer = null;
  let calendarItems = [];
  let calendarBusy = false;
  let fmaaTestBusy = false;

  async function pollTokenState() {
    if (!hasTauri) return;
    try {
      const st = await invoke('get_token_state');
      if (!st) return;
      const dialog = $('#smsDialog');
      const msg = $('#smsDialogMsg');
      const lines = st.lines || [];
      let message = st.message || '正在登录…';
      if (st.waiting_code) {
        message = '验证码已发送，请输入短信验证码。';
        if (dialog && !dialog.open) dialog.showModal();
        const input = $('#smsCodeInput');
        if (input && document.activeElement !== input) input.focus();
      }
      if (msg && (st.waiting_code || !st.running)) msg.textContent = message;
      if (st.done && !st.running) {
        if (tokenPollTimer) { clearInterval(tokenPollTimer); tokenPollTimer = null; }
        if (st.success) {
          if (dialog && dialog.open) dialog.close();
          await refreshState(false);
          setText('configState', '已保存');
          showToast('Token 已获取并写回 config.yaml');
        } else {
          const tail = lines.slice(-2).join(' ').replace(/\s+/g, ' ').trim();
          if (msg) msg.textContent = tail || message || '登录失败';
          showToast('获取 Token 未完成');
        }
      }
    } catch (_) {}
  }

  async function startTokenLogin() {
    if (!hasTauri) { showToast('演示模式：未连接登录接口'); return; }
    if (tokenPollTimer) { const d = $('#smsDialog'); if (d && !d.open) d.showModal(); return; }
    const dialog = $('#smsDialog');
    const msg = $('#smsDialogMsg');
    if (msg) msg.textContent = '正在登录…';
    const code = $('#smsCodeInput'); if (code) code.value = '';
    if (dialog && !dialog.open) dialog.showModal();
    try {
      const res = await invoke('start_token_login');
      if (!res || !res.ok) {
        if (msg) msg.textContent = (res && res.message) || '启动登录失败';
        return;
      }
      if (tokenPollTimer) clearInterval(tokenPollTimer);
      tokenPollTimer = setInterval(pollTokenState, 650);
      pollTokenState();
    } catch (err) {
      if (msg) msg.textContent = '启动登录失败：' + err;
    }
  }

  async function submitSmsCode() {
    const input = $('#smsCodeInput');
    const code = input ? input.value.trim() : '';
    if (!code) { showToast('请输入短信验证码'); return; }
    if (!hasTauri) return;
    try {
      const res = await invoke('submit_token_code', { code });
      if (res && res.ok) {
        if (input) input.value = '';
        const msg = $('#smsDialogMsg'); if (msg) msg.textContent = '正在验证验证码…';
        pollTokenState();
      } else {
        const msg = $('#smsDialogMsg'); if (msg) msg.textContent = (res && res.message) || '提交验证码失败';
      }
    } catch (err) {
      const msg = $('#smsDialogMsg'); if (msg) msg.textContent = '提交验证码失败：' + err;
    }
  }

  async function cancelTokenLogin() {
    if (tokenPollTimer) { clearInterval(tokenPollTimer); tokenPollTimer = null; }
    const dialog = $('#smsDialog');
    if (dialog && dialog.open) dialog.close();
    if (hasTauri) {
      try { await invoke('cancel_token_login'); } catch (_) {}
    }
  }

  async function openCalendarDialog() {
    if (!hasTauri) { showToast('演示模式：未连接校历接口'); return; }
    const dialog = $('#calendarDialog');
    const msg = $('#calendarMsg');
    const list = $('#calendarList');
    const apply = $('#calendarApplyBtn');
    const trigger = $('#cfg-fetch-calendar');
    if (calendarBusy) {
      if (dialog && !dialog.open) dialog.showModal();
      showToast('正在获取校历，请稍候…');
      return;
    }
    calendarBusy = true;
    if (trigger) { trigger.disabled = true; trigger.textContent = '正在获取…'; }
    if (msg) msg.textContent = '正在获取教务处校历…';
    if (list) list.innerHTML = '';
    if (apply) apply.disabled = true;
    if (dialog && !dialog.open) dialog.showModal();
    try {
      const res = await invoke('fetch_calendar');
      const output = (res && res.output) ? res.output : '';
      const items = [];
      for (const line of output.split(/\r?\n/)) {
        const m = line.match(/^(.+?)[：:]\s*(\d{4}-\d{2}-\d{2})\s*~\s*(\d{4}-\d{2}-\d{2})/);
        if (m) items.push({ name: m[1].trim(), start: m[2], end: m[3] });
      }
      calendarItems = items;
      if (items.length && list) {
        list.innerHTML = items.map((it, i) => `<label class="calendar-item"><input type="checkbox" checked value="${i}"><span>${esc(it.name)}：${esc(it.start)} ~ ${esc(it.end)}</span></label>`).join('');
        if (msg) msg.textContent = `已获取 ${items.length} 个假期，选择后添加到假期列表：`;
        if (apply) apply.disabled = false;
      } else if (msg) {
        msg.textContent = output.trim() || '未获取到校历假期';
      }
    } catch (err) {
      if (msg) msg.textContent = '获取校历失败：' + err;
    } finally {
      calendarBusy = false;
      if (trigger) { trigger.disabled = false; trigger.textContent = '获取校历寒暑假'; }
    }
  }

  async function applyCalendarSelection() {
    const checked = [...document.querySelectorAll('#calendarList input[type=checkbox]:checked')].map((c) => calendarItems[Number(c.value)]).filter(Boolean);
    if (!checked.length) { showToast('请至少选择一个假期'); return; }
    if (!hasTauri) return;
    try {
      const res = await invoke('apply_calendar_ranges', { ranges: checked });
      if (res && res.ok) {
        const dialog = $('#calendarDialog'); if (dialog && dialog.open) dialog.close();
        await refreshState(false);
        setText('configState', '已保存');
        showToast(res.message || '已添加校历假期');
      } else {
        window.alert((res && res.message) || '添加假期失败');
      }
    } catch (err) {
      window.alert('添加假期失败：' + err);
    }
  }

  async function testFmaa() {
    if (!hasTauri) { showToast('演示模式：未连接 MuMu 测试'); return; }
    if (fmaaLocked()) { showToast('仅排序第一的配置可以使用 FMAA'); return; }
    if (fmaaTestBusy) return;
    fmaaTestBusy = true;
    const btn = $('#fmaaTestBtn');
    if (btn) { btn.disabled = true; btn.textContent = '测试中…'; }
    const statusEl = $('#fmaaTestStatus');
    const timingEl = $('#fmaaTiming');
    if (statusEl) statusEl.textContent = '正在连接 MuMu…';
    if (timingEl) timingEl.textContent = '—';
    try {
      const res = await invoke('fmaa_test');
      const lines = ((res && res.output) || '').trim().split(/\r?\n/).filter((x) => x.trim());
      if (res && res.ok) {
        if (timingEl) timingEl.textContent = lines[0] || '—';
        if (statusEl) statusEl.textContent = lines[1] || '连接成功';
        showToast('FMAA 连接测试成功');
      } else {
        if (statusEl) statusEl.textContent = lines[0] || '连接失败';
        if (timingEl) timingEl.textContent = '—';
        showToast('FMAA 连接失败，详情见状态');
      }
    } catch (err) {
      if (statusEl) statusEl.textContent = '连接失败：' + err;
      if (timingEl) timingEl.textContent = '—';
    } finally {
      fmaaTestBusy = false;
      if (btn) { btn.disabled = fmaaLocked(); btn.textContent = '截图测试'; }
    }
  }

  async function applyUpdates() {
    if (!hasTauri) { showToast('演示模式：未连接更新接口'); return; }
    if (!updateInfo.hasUpdate) { showToast('当前没有可用更新'); return; }
    if (!window.confirm('确认下载并应用上游更新？\n更新只写入 fzu-auto-checkin-main，不会改动 config.yaml、local-src 中的本地覆盖层、数据与备份。')) return;
    updateInfo = { ...updateInfo, state: '正在下载并应用更新…', detail: '正在下载上游源码并应用，请稍候…', progress: 50, busy: true };
    renderUpdateCard();
    try {
      const res = await invoke('apply_updates');
      const output = (res && res.output) ? res.output.trim() : '';
      updateInfo = {
        state: res && res.ok ? '更新完成' : '更新失败',
        detail: output || (res && res.ok ? '更新完成' : '更新失败'),
        progress: 100,
        busy: false,
        hasUpdate: false,
      };
      renderUpdateCard();
      if (res && res.ok) {
        await refreshState(false);
        showToast('上游更新已应用');
      }
    } catch (err) {
      updateInfo = { state: '更新失败', detail: String(err), progress: 100, busy: false, hasUpdate: false };
      renderUpdateCard();
    }
  }

  // ───────────── state load / actions ─────────────
  function setStatus() {
    const statusEl = $('#statusText');
    if (statusEl) statusEl.textContent = '就绪';
  }

  function renderAll() {
    if (!state) return;
    renderProfiles();
    renderOverview();
    loadFormDraft();
    renderConfig();
    loadFmaaDraft();
    renderFmaa();
    if (!fmaaSaving) setFmaaState(fmaaLocked() ? '仅排序第一的配置可使用 FMAA' : '修改后自动保存');
    renderSettings();
    setStatus();
  }

  async function refreshState(showMessage = false) {
    try {
      if (!hasTauri) {
        state = structuredClone(DEMO_STATE);
        state._demo = true;
      } else {
        state = await invoke('get_state');
        state._demo = false;
      }
    } catch (err) {
      if (!hasTauri) {
        state = structuredClone(DEMO_STATE);
        state._demo = true;
      } else {
        if (!state) state = structuredClone(DEMO_STATE);
        showToast(`读取真实配置失败：${err}`);
      }
    }
    renderAll();
    if (currentPage === 'logs') await ensureLogLoaded();
    setText('configState', '已从磁盘读取');
    if (showMessage) showToast(state._demo ? '已重新加载演示数据' : '已重新读取真实配置与偏好');
  }

  async function saveActiveConfig() {
    const btn = $('#saveConfigBtn');
    const ed = $('#yamlEditor');
    if (!hasTauri) { showToast('演示模式：不会写回配置'); return false; }
    if (!ed) return false;
    let mode = 'yaml';
    if (formDirty && yamlDirty) {
      mode = window.confirm('普通表单和 YAML 编辑器都有修改。\n确定：保存 YAML；取消：保存普通表单。') ? 'yaml' : 'form';
    } else if (formDirty) {
      mode = 'form';
    } else if (!yamlDirty) {
      mode = 'form';
    }
    if (btn) { btn.disabled = true; btn.textContent = '保存中…'; }
    let ok = false;
    try {
      const res = mode === 'form'
        ? await invoke('save_config_form', { form: formDraft })
        : await invoke('save_config_yaml', { rawText: ed.value, masked: yamlMasked });
      if (res && res.ok) {
        ok = true;
        if (res.saved) {
          await refreshState(false);
          resetYamlEditor();
          setText('configState', '已保存');
          showToast(res.message || '配置已保存并生成备份');
        } else {
          setText('configState', '已从磁盘读取');
          showToast(res.message || '配置未变化');
        }
        formDirty = false;
        yamlDirty = false;
      } else {
        showToast((res && res.message) || '无法保存配置');
      }
    } catch (err) {
      showToast('无法保存配置：' + err);
    } finally {
      if (btn) { btn.disabled = false; btn.textContent = '保存配置'; }
    }
    return ok;
  }

  async function restoreBackup() {
    if (!hasTauri) { showToast('演示模式：不会恢复备份'); return; }
    if (!window.confirm('恢复上一份配置备份？当前配置会被覆盖。')) return;
    try {
      const res = await invoke('restore_config_backup');
      if (res && res.ok) {
        await refreshState(false);
        setText('configState', '已恢复备份');
        showToast(res.message || '已恢复上一份配置备份');
      } else {
        window.alert((res && res.message) || '没有可回退的配置备份。');
      }
    } catch (err) {
      window.alert('恢复备份失败：' + err);
    }
  }

  // ───────────── events ─────────────
  function bindEvents() {
    const nativeWin = (() => {
      try { return window.__TAURI__ && window.__TAURI__.window && window.__TAURI__.window.getCurrentWindow ? window.__TAURI__.window.getCurrentWindow() : null; } catch (_) { return null; }
    })();
    const minBtn = $('#winMinBtn');
    if (minBtn) minBtn.addEventListener('click', () => { if (nativeWin && nativeWin.minimize) nativeWin.minimize(); else showToast('窗口控制仅在桌面应用中可用'); });
    const maxBtn = $('#winMaxBtn');
    if (maxBtn) maxBtn.addEventListener('click', () => { if (nativeWin && nativeWin.toggleMaximize) nativeWin.toggleMaximize(); else showToast('窗口控制仅在桌面应用中可用'); });
    const closeBtn = $('#winCloseBtn');
    if (closeBtn) closeBtn.addEventListener('click', () => { if (nativeWin && nativeWin.close) nativeWin.close(); else showToast('窗口控制仅在桌面应用中可用'); });
    $$('.tab').forEach((tab) => {
      tab.addEventListener('click', (e) => {
        e.preventDefault();
        navigate(tab.dataset.page);
      });
    });

    const themeToggle = $('#themeToggle');
    if (themeToggle) {
      themeToggle.addEventListener('click', () => {
        const current = document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light';
        const next = current === 'dark' ? 'light' : 'dark';
        applyThemePreference(next);
        if (hasTauri) savePreference('theme', next);
        else if (currentPage === 'settings') renderSettings();
      });
    }
    document.addEventListener('click', (e) => {
      const seg = e.target.closest('.seg-btn[data-theme-choice]');
      if (seg) {
        applyThemePreference(seg.dataset.themeChoice);
        if (hasTauri) savePreference('theme', seg.dataset.themeChoice);
        else { renderSettings(); showToast(`主题已切换为「${seg.textContent}」`); }
        return;
      }
      const fMode = e.target.closest('[data-fmaa-mode]');
      if (fMode && fmaaDraft) {
        fmaaDraft.mode = fMode.dataset.fmaaMode;
        renderFmaa();
        saveFmaaAuto();
        return;
      }
      const fLogin = e.target.closest('[data-fmaa-login]');
      if (fLogin && fmaaDraft) {
        fmaaDraft.login = fLogin.dataset.fmaaLogin;
        renderFmaa();
        saveFmaaAuto();
        return;
      }
      const fToggle = e.target.closest('[data-fmaa-toggle]');
      if (fToggle && fmaaDraft) {
        const key = fToggle.dataset.fmaaToggle;
        if (Object.prototype.hasOwnProperty.call(fmaaDraft, key)) {
          fmaaDraft[key] = !fmaaDraft[key];
          renderFmaa();
          saveFmaaAuto();
        }
        return;
      }
      const prefToggle = e.target.closest('[data-pref-toggle]');
      if (prefToggle && state) {
        if (prefToggle.disabled) return;
        const key = prefToggle.dataset.prefToggle;
        const required = PREF_REQUIRES[key];
        if (required && !(state.settings && state.settings[required] === true)) {
          showToast(`请先开启「${PREF_LABELS[required] || required}」`);
          return;
        }
        const value = !(state.settings && state.settings[key] === true);
        savePreference(key, value);
        return;
      }
      const proto = e.target.closest('[data-proto-action]');
      if (proto) showToast(`${proto.dataset.protoAction}尚未接入。`);
    });

    document.addEventListener('change', (e) => {
      const sel = e.target.closest('select[data-pref-select]');
      if (sel) { savePreference(sel.dataset.prefSelect, sel.value); return; }
      const num = e.target.closest('input[data-pref-number]');
      if (num) {
        const n = Math.max(0.4, Math.min(1, Number(num.value) || 1));
        num.value = n;
        savePreference(num.dataset.prefNumber, n);
      }
    });

    const taskList = $('#taskList');
    if (taskList) {
      taskList.addEventListener('click', (e) => {
        const row = e.target.closest('.task-row');
        if (!row) return;
        navigate(row.dataset.page, row.dataset.section || '');
      });
    }
    const checkinBtn = $('#checkinBtn');
    if (checkinBtn) checkinBtn.addEventListener('click', () => startCheckin('now'));

    $$('.config-nav-item').forEach((item) => {
      item.addEventListener('click', () => scrollToSection(item.dataset.section));
    });
    const pane = $('#configScroll');
    if (pane) {
      const onConfigField = (e) => {
        const el = e.target.closest('[data-form]');
        if (!el || !formDraft) return;
        setByPath(formDraft, el.dataset.form, el.value);
        formDirty = true;
        setText('configState', '有未保存修改');
        if (el.dataset.form === 'notify.type') {
          const keyRow = $('#cfg-notify-key-row');
          if (keyRow) keyRow.style.display = el.value === 'serverchan' ? '' : 'none';
        }
      };
      pane.addEventListener('input', onConfigField);
      pane.addEventListener('change', onConfigField);
      pane.addEventListener('click', async (e) => {
        const btn = e.target.closest('button');
        if (!btn || !formDraft) return;
        const markDirty = () => { formDirty = true; setText('configState', '有未保存修改'); };
        if (btn.id === 'cfg-vac-check') {
          formDraft.vacation.enabled = !formDraft.vacation.enabled;
          markDirty(); renderConfig(); return;
        }
        if (btn.id === 'cfg-vac-notify-check') {
          formDraft.vacation.notify = !formDraft.vacation.notify;
          markDirty(); renderConfig(); return;
        }
        if (btn.id === 'cfg-notify-check') {
          formDraft.notify.enabled = !formDraft.notify.enabled;
          markDirty(); renderConfig(); return;
        }
        if (btn.id === 'addTimeBtn') {
          const inp = $('#cfg-new-time');
          const raw = inp ? inp.value.trim() : '';
          const val = timeInputValue(raw);
          if (!val) { showToast('请选择签到时刻'); if (inp && typeof inp.showPicker === 'function') { try { inp.showPicker(); } catch (_) {} } return; }
          if (formDraft.checkin.schedule.times.includes(val)) { showToast('签到时刻已存在'); return; }
          formDraft.checkin.schedule.times.push(val);
          if (inp) inp.value = '';
          markDirty(); renderConfig(); return;
        }
        if (btn.id === 'addLocBtn') {
          formDraft.checkin.locations.push({ longitude: '', latitude: '', actual_location: '', weight: '1' });
          markDirty(); renderConfig(); return;
        }
        if (btn.id === 'cfg-add-vacation') {
          const answer = await openVacationDialog();
          if (answer.action !== 'ok') return;
          formDraft.vacation.skip_ranges.push({ name: answer.name, start: answer.start, end: answer.end });
          markDirty(); renderConfig(); return;
        }
        if (btn.dataset.removeTime !== undefined) {
          formDraft.checkin.schedule.times.splice(Number(btn.dataset.removeTime), 1);
          markDirty(); renderConfig(); return;
        }
        if (btn.dataset.removeLoc !== undefined) {
          formDraft.checkin.locations.splice(Number(btn.dataset.removeLoc), 1);
          markDirty(); renderConfig(); return;
        }
        if (btn.dataset.removeVac !== undefined) {
          formDraft.vacation.skip_ranges.splice(Number(btn.dataset.removeVac), 1);
          markDirty(); renderConfig(); return;
        }
        if (btn.dataset.configUrl) {
          const url = text(get(state.config, btn.dataset.configUrl, ''), '');
          if (!url) { showToast('高级编辑中尚未配置该学校网址。'); return; }
          if (hasTauri) {
            try { const res = await invoke('open_url', { url }); if (res && !res.ok) showToast(res.message || '打开网址失败'); }
            catch (_) { showToast('打开网址失败'); }
          } else {
            window.open(url, '_blank');
          }
          return;
        }
        if (btn.id === 'fetchTokenBtn') { startTokenLogin(); return; }
        if (btn.id === 'cfg-fetch-calendar') { openCalendarDialog(); return; }
        if (btn.id === 'amapPickerBtn') {
          if (hasTauri) {
            try { const res = await invoke('open_url', { url: 'https://lbs.amap.com/tools/picker' }); if (res && !res.ok) showToast(res.message || '无法打开高德选点'); }
            catch (_) { showToast('无法打开高德选点'); }
          } else {
            window.open('https://lbs.amap.com/tools/picker', '_blank');
          }
          return;
        }
      });
      let ticking = false;
      pane.addEventListener('scroll', () => {
        if (performance.now() < navScrollLockUntil) return;
        if (ticking) return;
        ticking = true;
        requestAnimationFrame(() => {
          ticking = false;
          if (performance.now() < navScrollLockUntil) return;
          syncActiveConfigNav();
        });
      });
    }

    const reloadConfig = $('#reloadConfigBtn');
    if (reloadConfig) reloadConfig.addEventListener('click', async () => {
      await refreshState(true);
      setText('configState', '已从磁盘读取');
    });
    const restoreBtn = $('#restoreBackupBtn');
    if (restoreBtn) restoreBtn.addEventListener('click', restoreBackup);
    const saveConfig = $('#saveConfigBtn');
    if (saveConfig) saveConfig.addEventListener('click', saveActiveConfig);

    const yamlEditor = $('#yamlEditor');
    if (yamlEditor) yamlEditor.addEventListener('input', () => {
      yamlDirty = true;
      setText('configState', '有未保存修改');
    });
    const revealBtn = $('#yamlRevealBtn');
    if (revealBtn) revealBtn.addEventListener('click', () => {
      const ed = $('#yamlEditor');
      if (!ed) return;
      if (yamlDirty && !window.confirm('切换显示方式会重新载入 YAML，放弃未保存修改吗？')) return;
      yamlMasked = !yamlMasked;
      yamlDirty = false;
      ed.value = yamlSource(yamlMasked);
      ed.scrollTop = 0;
      revealBtn.textContent = yamlMasked ? '显示原值' : '隐藏敏感值';
      setText('configState', '已从磁盘读取');
      applyYamlZoom();
    });
    const zoom = (delta) => {
      if (delta === 0) yamlFont = 13;
      else yamlFont = Math.max(9, Math.min(22, yamlFont + delta));
      applyYamlZoom();
    };
    const zm = $('#yamlZoomMinus'); if (zm) zm.addEventListener('click', () => zoom(-1));
    const zr = $('#yamlZoomReset'); if (zr) zr.addEventListener('click', () => zoom(0));
    const zp = $('#yamlZoomPlus'); if (zp) zp.addEventListener('click', () => zoom(1));

    const previewFmaa = $('#fmaaPreviewBtn');
    if (previewFmaa) previewFmaa.addEventListener('click', () => startCheckin('preview'));
    const testFmaa = $('#fmaaTestBtn');
    if (testFmaa) testFmaa.addEventListener('click', testFmaa);
    [['fmaaAddress', 'address'], ['fmaaInstance', 'instance'], ['fmaaAdbPath', 'adb_path'], ['fmaaMumuPath', 'mumu_path']].forEach(([id, key]) => {
      const el = document.getElementById(id);
      if (!el) return;
      el.addEventListener('input', () => {
        if (!fmaaDraft) return;
        fmaaDraft[key] = el.value;
        scheduleFmaaSave(650);
      });
      el.addEventListener('change', () => {
        if (!fmaaDraft) return;
        fmaaDraft[key] = el.value;
        saveFmaaAuto();
      });
    });

    const copyLogs = $('#copyLogsBtn');
    if (copyLogs) copyLogs.addEventListener('click', async () => {
      if (!logText) { showToast('暂无日志'); return; }
      try { await navigator.clipboard.writeText(logText); showToast('已复制日志'); }
      catch (_) { showToast('复制失败'); }
    });
    const logCheckin = $('#logCheckinBtn');
    if (logCheckin) logCheckin.addEventListener('click', () => startCheckin('now'));
    const logPlanned = $('#logPlannedBtn');
    if (logPlanned) logPlanned.addEventListener('click', () => startCheckin('planned'));
    const logStop = $('#logStopBtn');
    if (logStop) logStop.addEventListener('click', stopCheckin);
    const clearBtn = $('#clearLogsBtn');
    if (clearBtn) clearBtn.addEventListener('click', clearLogsAndFiles);

    const openRepo = $('#openRepoBtn');
    if (openRepo) openRepo.addEventListener('click', async () => {
      if (hasTauri) {
        try { const res = await invoke('open_project'); if (res && !res.ok) showToast(res.message || '打开项目主页失败'); }
        catch (_) { showToast('打开项目主页失败'); }
      } else {
        try { const w = window.open('https://github.com/Mahiroa/fzu-auto-checkin', '_blank'); if (!w) showToast('请在浏览器中打开项目主页'); }
        catch (_) { showToast('请在浏览器中打开项目主页'); }
      }
    });
    const copyRepo = $('#copyRepoBtn');
    if (copyRepo) copyRepo.addEventListener('click', async () => {
      try { await navigator.clipboard.writeText('https://github.com/Mahiroa/fzu-auto-checkin'); showToast('已复制项目地址'); }
      catch (_) { showToast('复制失败'); }
    });
    const installTasks = $('#installTasksBtn');
    if (installTasks) installTasks.addEventListener('click', () => manageTasks('install'));
    const removeTasks = $('#removeTasksBtn');
    if (removeTasks) removeTasks.addEventListener('click', () => manageTasks('remove'));
    const checkUpdatesBtn = $('#checkUpdatesBtn');
    if (checkUpdatesBtn) checkUpdatesBtn.addEventListener('click', checkUpdates);
    const applyUpdatesBtn = $('#applyUpdatesBtn');
    if (applyUpdatesBtn) applyUpdatesBtn.addEventListener('click', applyUpdates);
    const smsSubmit = $('#smsSubmitBtn');
    if (smsSubmit) smsSubmit.addEventListener('click', submitSmsCode);
    const smsClose = $('#smsCloseBtn');
    if (smsClose) smsClose.addEventListener('click', cancelTokenLogin);
    const smsCode = $('#smsCodeInput');
    if (smsCode) smsCode.addEventListener('keydown', (e) => { if (e.key === 'Enter') submitSmsCode(); });
    const calendarClose = () => { const d = $('#calendarDialog'); if (d && d.open) d.close(); };
    const calCloseBtn = $('#calendarCloseBtn'); if (calCloseBtn) calCloseBtn.addEventListener('click', calendarClose);
    const calCancelBtn = $('#calendarCancelBtn'); if (calCancelBtn) calCancelBtn.addEventListener('click', calendarClose);
    const calApplyBtn = $('#calendarApplyBtn'); if (calApplyBtn) calApplyBtn.addEventListener('click', applyCalendarSelection);

    // 配置档案按钮：点击切换、拖动排序、右键菜单、+ 新增。
    const profileBarEl = $('#profileBar');
    if (profileBarEl) {
      profileBarEl.addEventListener('click', (e) => {
        const btn = e.target.closest('.profile-btn');
        if (!btn || dragJustEnded) return;
        switchProfile(btn.dataset.profileId || '');
      });
      profileBarEl.addEventListener('contextmenu', (e) => {
        const btn = e.target.closest('.profile-btn');
        if (!btn) return;
        e.preventDefault();
        openProfileMenu(btn.dataset.profileId || '', e.clientX, e.clientY);
      });
      // 用 Pointer Events 实现拖动排序，监听 window 的移动/抬起事件，
      // 即使鼠标拖出窄配置条区域也能正常落位，避免 HTML5 拖放丢 drop 的问题。
      profileBarEl.addEventListener('pointerdown', (e) => {
        if (e.button !== 0 || profilePointerDrag) return;
        const btn = e.target.closest('.profile-btn');
        if (!btn) return;
        profilePointerDrag = {
          pointerId: e.pointerId,
          button: btn,
          startX: e.clientX,
          startY: e.clientY,
          dragging: false,
        };
        try { btn.setPointerCapture(e.pointerId); } catch (_) {}
      });
    }
    window.addEventListener('pointermove', (e) => {
      const drag = profilePointerDrag;
      if (!drag || drag.pointerId !== e.pointerId || !profileBarEl) return;
      if (!drag.dragging) {
        if (Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) < 6) return;
        drag.dragging = true;
        drag.button.classList.add('dragging');
        document.body.classList.add('profile-dragging');
      }
      e.preventDefault();
      const siblings = [...profileBarEl.querySelectorAll('.profile-btn')].filter((b) => b !== drag.button);
      let insertBefore = null;
      for (const sib of siblings) {
        const rect = sib.getBoundingClientRect();
        if (e.clientX < rect.left + rect.width / 2) { insertBefore = sib; break; }
      }
      if (insertBefore) {
        if (drag.button.nextElementSibling !== insertBefore) profileBarEl.insertBefore(drag.button, insertBefore);
      } else if (profileBarEl.lastElementChild !== drag.button) {
        profileBarEl.appendChild(drag.button);
      }
      const barRect = profileBarEl.getBoundingClientRect();
      if (e.clientX < barRect.left + 22) profileBarEl.scrollLeft -= 14;
      else if (e.clientX > barRect.right - 22) profileBarEl.scrollLeft += 14;
    });
    window.addEventListener('pointerup', (e) => endProfilePointerDrag(e, false));
    window.addEventListener('pointercancel', (e) => endProfilePointerDrag(e, true));
    const profileAddEl = $('#profileAddBtn');
    if (profileAddEl) profileAddEl.addEventListener('click', () => createProfile());
    const profileMenuEl = $('#profileMenu');
    if (profileMenuEl) {
      profileMenuEl.addEventListener('click', async (e) => {
        const item = e.target.closest('.profile-menu-item');
        if (!item || item.disabled) return;
        const id = profileMenuProfileId;
        const action = item.dataset.profileAction;
        closeProfileMenu();
        if (!id) return;
        if (action === 'rename') await renameProfile(id);
        else if (action === 'duplicate') await duplicateProfile(id);
        else if (action === 'delete') await deleteProfile(id);
      });
    }
    document.addEventListener('click', (e) => {
      const menu = $('#profileMenu');
      if (menu && !menu.hidden && !menu.contains(e.target)) closeProfileMenu();
    });
    window.addEventListener('blur', () => { closeProfileMenu(); cancelProfilePointerDrag(); });
    document.addEventListener('keydown', (e) => { if (e.key === 'Escape') closeProfileMenu(); });
    const profileDialogEl = $('#profileDialog');
    if (profileDialogEl) {
      profileDialogEl.addEventListener('cancel', (e) => { e.preventDefault(); closeProfileDialog('cancel'); });
      profileDialogEl.addEventListener('close', () => {
        if (profileDialogResolve) { const fn = profileDialogResolve; profileDialogResolve = null; fn({ action: 'cancel', value: '' }); }
      });
    }
    const profileDialogCloseEl = $('#profileDialogCloseBtn');
    if (profileDialogCloseEl) profileDialogCloseEl.addEventListener('click', () => closeProfileDialog('cancel'));
    const profileDialogCancelEl = $('#profileDialogCancelBtn');
    if (profileDialogCancelEl) profileDialogCancelEl.addEventListener('click', () => closeProfileDialog('cancel'));
    const profileDialogExtraEl = $('#profileDialogExtraBtn');
    if (profileDialogExtraEl) profileDialogExtraEl.addEventListener('click', () => closeProfileDialog('extra'));
    const profileDialogOkEl = $('#profileDialogOkBtn');
    if (profileDialogOkEl) profileDialogOkEl.addEventListener('click', () => {
      const inputRow = $('#profileDialogInputRow');
      const input = $('#profileNameInput');
      if (inputRow && !inputRow.hidden && input && !String(input.value || '').trim()) {
        showToast('配置名称不能为空');
        try { input.focus(); } catch (_) {}
        return;
      }
      closeProfileDialog('ok');
    });
    const profileNameInputEl = $('#profileNameInput');
    if (profileNameInputEl) profileNameInputEl.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') { e.preventDefault(); if (profileDialogOkEl) profileDialogOkEl.click(); }
    });

    const vacationDialogEl = $('#vacationDialog');
    if (vacationDialogEl) {
      vacationDialogEl.addEventListener('cancel', (e) => { e.preventDefault(); closeVacationDialog('cancel'); });
      vacationDialogEl.addEventListener('close', () => {
        if (vacationDialogResolve) { const fn = vacationDialogResolve; vacationDialogResolve = null; fn({ action: 'cancel' }); }
      });
    }
    const vacationCloseEl = $('#vacationDialogCloseBtn');
    if (vacationCloseEl) vacationCloseEl.addEventListener('click', () => closeVacationDialog('cancel'));
    const vacationCancelEl = $('#vacationDialogCancelBtn');
    if (vacationCancelEl) vacationCancelEl.addEventListener('click', () => closeVacationDialog('cancel'));
    const vacationOkEl = $('#vacationDialogOkBtn');
    if (vacationOkEl) vacationOkEl.addEventListener('click', () => {
      const startEl = $('#vacStartInput');
      const endEl = $('#vacEndInput');
      const start = startEl ? String(startEl.value || '') : '';
      const end = endEl ? String(endEl.value || '') : '';
      if (!start || !end) { showToast('请选择开始日期和结束日期'); return; }
      if (start > end) { showToast('结束日期不能早于开始日期'); return; }
      closeVacationDialog('ok');
    });
    const vacNameInputEl = $('#vacNameInput');
    if (vacNameInputEl) vacNameInputEl.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') { e.preventDefault(); if (vacationOkEl) vacationOkEl.click(); }
    });

    // 点击原生时间/日期输入框时主动弹出系统选择器（WebView2/Chromium 支持 showPicker）。
    document.addEventListener('click', (e) => {
      const picker = e.target.closest('input[type="time"], input[type="date"]');
      if (!picker || picker.disabled || picker.readOnly) return;
      if (typeof picker.showPicker === 'function') {
        try { picker.showPicker(); } catch (_) {}
      }
    });
  }

  async function init() {
    applyThemePreference(themePreference());
    updateClock();
    setInterval(() => { if (!document.hidden) updateClock(); }, 1000);
    bindEvents();
    await refreshState(false);
    if (hasTauri) {
      let stored = null;
      try { stored = localStorage.getItem('fzu-next-theme'); } catch (_) {}
      if (!stored && state && state.settings && state.settings.theme) {
        applyThemePreference(state.settings.theme);
        renderSettings();
      }
      refreshRunState();
      const map = { overview: 'overview', config: 'config', fmaa: 'fmaa', logs: 'logs', about: 'settings', settings: 'settings' };
      navigate(map[state && state.settings && state.settings.startup_page] || 'overview');
      if (state && state.settings && state.settings.check_updates_on_start !== false) {
        setTimeout(() => { checkUpdates(); }, 1200);
      }
    } else {
      const hash = (location.hash || '').replace('#', '');
      if (['overview', 'config', 'fmaa', 'logs', 'settings'].includes(hash)) navigate(hash);
      else navigate('overview');
    }
  }

  init();
})();
