'use strict';

/* 设置页：读取后端字段元数据，渲染表单并保存到 sqlite。 */

const { $, t, esc, apiGet } = KB;

/** 和 `KB.apiPost` 相同，但保留后端返回的逐字段错误。 */
async function post(path, body) {
  const response = await fetch(path, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = new Error(data.error || `HTTP ${response.status}`);
    error.errors = data.errors || {};
    throw error;
  }
  return data;
}

const state = {
  data: null,
  edits: new Map(),
  errors: {},
  saving: false,
  restarting: false,
};

const GROUP_ORDER = ['paths', 'files', 'ports', 'index', 'pdf'];

function label(key) {
  return t(`settings.${key}`);
}

function hint(key) {
  const text = t(`settings.${key}.hint`);
  return text === `settings.${key}.hint` ? '' : text;
}

function currentValue(field) {
  if (state.edits.has(field.key)) return state.edits.get(field.key);
  return field.value;
}

function sameValue(a, b) {
  const left = a === null || a === undefined ? '' : a;
  const right = b === null || b === undefined ? '' : b;
  return String(left) === String(right);
}

function sourceText(field) {
  return t(`settings.source.${field.source}`);
}

function renderInput(field) {
  const key = field.key;
  const value = currentValue(field);
  const valueText = value === null || value === undefined ? '' : String(value);
  const id = `setting-${key}`;

  if (field.kind === 'bool') {
    return `<label class="settings-switch">
      <input id="${id}" data-key="${esc(key)}" data-kind="bool" type="checkbox" class="toggle toggle-sm" ${value ? 'checked' : ''} />
      <span>${value ? t('settings.on') : t('settings.off')}</span>
    </label>`;
  }

  if (field.kind === 'number' || field.kind === 'port') {
    const min = field.min === null || field.min === undefined ? '' : `min="${field.min}"`;
    const max = field.max === null || field.max === undefined ? '' : `max="${field.max}"`;
    return `<input id="${id}" data-key="${esc(key)}" data-kind="number" type="number" inputmode="numeric" ${min} ${max}
      class="input input-bordered input-sm w-40 text-right font-mono text-[12px]" value="${esc(valueText)}" />`;
  }

  const optional = field.optional ? t('settings.optionalEmpty') : '';
  const pick = field.pick
    ? `<button type="button" data-pick="${esc(key)}" class="btn btn-ghost btn-sm font-normal text-[11px]">${t('settings.pick')}</button>`
    : '';
  return `<div class="flex min-w-0 flex-1 items-center gap-1">
    <input id="${id}" data-key="${esc(key)}" data-kind="text" type="text" spellcheck="false"
      class="input input-bordered input-sm min-w-0 flex-1 font-mono text-[11px]" value="${esc(valueText)}"
      title="${esc(valueText)}"
      placeholder="${esc(optional)}" />
    ${pick}
  </div>`;
}

function renderField(field) {
  const dirty = state.edits.has(field.key) && !sameValue(state.edits.get(field.key), field.value);
  const error = state.errors[field.key] || '';
  const chips = [
    `<span class="settings-chip" data-source="${esc(field.source)}">${esc(sourceText(field))}</span>`,
    field.restart ? `<span class="settings-chip">${t('settings.restartBadge')}</span>` : '',
    field.pending ? `<span class="settings-chip settings-chip-pending">${t('settings.pendingBadge')}</span>` : '',
    dirty ? `<span class="settings-chip settings-chip-dirty">${t('settings.dirtyOne')}</span>` : '',
  ]
    .filter(Boolean)
    .join('');
  const fallback =
    field.overridden && !sameValue(field.fallback, field.value)
      ? `<span class="settings-fallback">${esc(t('settings.fallback', { v: String(field.fallback ?? '') || '—' }))}</span>`
      : '';
  const reset = field.overridden
    ? `<button type="button" data-reset="${esc(field.key)}" class="settings-reset" title="${esc(t('settings.resetField'))}">↺</button>`
    : '';

  return `<div class="settings-field" data-row="${esc(field.key)}" data-dirty="${dirty}">
    <div class="min-w-0 flex-1">
      <div class="flex flex-wrap items-center gap-1.5">
        <label for="setting-${esc(field.key)}" class="settings-label">${esc(label(field.key))}</label>
        ${chips}
        ${reset}
      </div>
      <p class="settings-hint">${esc(hint(field.key))} ${fallback}</p>
      <p class="settings-error ${error ? '' : 'hidden'}" data-error="${esc(field.key)}">${esc(error)}</p>
    </div>
    <div class="settings-control">${renderInput(field)}</div>
  </div>`;
}

function renderGroup(title, body, note = '') {
  return `<section class="panel p-3">
    <div class="flex items-baseline justify-between gap-2">
      <div class="section">${esc(title)}</div>
      ${note ? `<span class="text-[10px] text-base-content/40">${esc(note)}</span>` : ''}
    </div>
    <div class="mt-2 flex flex-col gap-1">${body}</div>
  </section>`;
}

function renderUiGroup() {
  const themeOptions = KB.THEMES.map(
    (theme) => `<option value="${theme}" ${KB.state.theme === theme ? 'selected' : ''}>${esc(t(`theme.${theme}`))}</option>`,
  ).join('');
  const body = `<div class="settings-field" data-dirty="false">
      <div class="min-w-0 flex-1">
        <div class="settings-label">${t('settings.ui.theme')}</div>
        <p class="settings-hint">${t('settings.ui.note')}</p>
      </div>
      <select id="ui-theme" class="select select-bordered select-sm text-[12px]">${themeOptions}</select>
    </div>
    <div class="settings-field" data-dirty="false">
      <div class="min-w-0 flex-1">
        <div class="settings-label">${t('settings.ui.lang')}</div>
        <p class="settings-hint">${t('settings.ui.langNote')}</p>
      </div>
      <select id="ui-lang" class="select select-bordered select-sm text-[12px]">
        <option value="zh" ${KB.state.lang === 'zh' ? 'selected' : ''}>中文</option>
        <option value="en" ${KB.state.lang === 'en' ? 'selected' : ''}>English</option>
      </select>
    </div>`;
  return renderGroup(t('settings.group.ui'), body);
}

function renderInfoGroup() {
  if (!state.data) return '';
  const degraded = state.data.degraded
    ? `<p class="mt-2 rounded-field border border-error/40 bg-error/10 px-2 py-1 text-[10.5px] text-error">${t('settings.dbDegraded')}</p>`
    : '';
  return `<section class="panel p-3">
    <div class="section">${t('settings.info')}</div>
    <div class="mt-2 flex flex-col gap-1 text-[10.5px] text-base-content/55">
      <div class="flex gap-2"><span class="w-16 shrink-0 text-base-content/40">${t('settings.rootPath')}</span><span class="min-w-0 break-all font-mono">${esc(state.data.root)}</span></div>
      <div class="flex gap-2"><span class="w-16 shrink-0 text-base-content/40">${t('settings.dbPath')}</span><span class="min-w-0 break-all font-mono">${esc(state.data.db)}</span></div>
    </div>
    ${degraded}
  </section>`;
}

function render() {
  const container = $('settings-groups');
  if (!container) return;
  if (!state.data) {
    container.innerHTML = '';
    $('settings-empty').classList.remove('hidden');
    return;
  }
  $('settings-empty').classList.add('hidden');

  const groups = new Map(state.data.groups.map((group) => [group.id, group]));
  const sections = [];
  for (const id of GROUP_ORDER) {
    const group = groups.get(id);
    if (!group || !group.fields.length) continue;
    const note = id === 'paths' || id === 'ports' ? t('settings.restartNote') : '';
    sections.push(renderGroup(t(`settings.group.${id}`), group.fields.map(renderField).join(''), note));
  }
  sections.push(renderUiGroup());
  sections.push(renderInfoGroup());
  container.innerHTML = sections.join('');
  bindUi();
  renderRestartBar();
  updateFooter();
}

function bindUi() {
  const theme = $('ui-theme');
  if (theme) theme.addEventListener('change', () => KB.setTheme(theme.value));
  const lang = $('ui-lang');
  if (lang) lang.addEventListener('change', () => KB.setLang(lang.value));
}

function fieldByKey(key) {
  if (!state.data) return null;
  for (const group of state.data.groups) {
    const found = group.fields.find((field) => field.key === key);
    if (found) return found;
  }
  return null;
}

function setEdit(key, value) {
  const field = fieldByKey(key);
  if (!field) return;
  if (sameValue(value, field.value)) {
    state.edits.delete(key);
  } else {
    state.edits.set(key, value);
  }
  delete state.errors[key];
  updateRow(key);
  updateFooter();
}

function updateRow(key) {
  const row = document.querySelector(`[data-row="${CSS.escape(key)}"]`);
  if (!row) return;
  const field = fieldByKey(key);
  const dirty = state.edits.has(key) && !sameValue(state.edits.get(key), field.value);
  row.dataset.dirty = String(dirty);
  const chip = row.querySelector('.settings-chip-dirty');
  if (chip) chip.remove();
  if (dirty) {
    const label = row.querySelector('.settings-label');
    if (label) {
      label.insertAdjacentHTML('afterend', `<span class="settings-chip settings-chip-dirty">${t('settings.dirtyOne')}</span>`);
    }
  }
  const error = row.querySelector('[data-error]');
  const message = state.errors[key] || '';
  if (error) {
    error.textContent = message;
    error.classList.toggle('hidden', !message);
  }
}

function updateFooter() {
  const count = state.edits.size;
  const dirty = $('dirty-count');
  const save = $('save');
  if (dirty) {
    dirty.textContent = t('settings.dirty', { n: count });
    dirty.classList.toggle('hidden', count === 0);
  }
  if (save) save.disabled = count === 0 || state.saving;
  if (count === 0 && !state.saving && !state.restarting) {
    const status = $('save-status');
    if (status && !status.dataset.locked) status.textContent = '';
  }
}

function renderRestartBar() {
  const bar = $('restart-bar');
  if (!bar) return;
  const keys = state.data?.pending_restart || [];
  if (!keys.length) {
    bar.classList.add('hidden');
    bar.classList.remove('flex');
    return;
  }
  const names = keys.map((key) => label(key)).join(' · ');
  $('restart-text').textContent = t('settings.pending', { n: keys.length, keys: names });
  bar.classList.remove('hidden');
  bar.classList.add('flex');
}

function setStatus(message) {
  const status = $('save-status');
  if (!status) return;
  status.textContent = message;
  status.dataset.locked = message ? '1' : '';
}

async function load() {
  try {
    const data = await apiGet('/api/settings');
    state.data = data;
    state.errors = {};
    state.edits.clear();
    render();
  } catch (error) {
    const empty = $('settings-empty');
    empty.classList.remove('hidden');
    empty.textContent = t('settings.loadFailed', { v: String(error.message || error) });
  }
}

async function save() {
  if (!state.edits.size || state.saving) return;
  state.saving = true;
  setStatus(t('settings.saving'));
  updateFooter();
  const values = {};
  for (const [key, value] of state.edits) {
    const field = fieldByKey(key);
    if (!field) continue;
    if (field.kind === 'number' || field.kind === 'port') {
      const number = Number(value);
      if (!Number.isFinite(number)) continue;
      values[key] = number;
    } else if (field.kind === 'bool') {
      values[key] = Boolean(value);
    } else {
      values[key] = String(value ?? '');
    }
  }
  try {
    const result = await post('/api/settings', { values });
    state.saving = false;
    state.edits.clear();
    await load();
    const pending = result.pending_restart || [];
    setStatus(pending.length ? t('settings.savedPending', { n: pending.length }) : t('settings.saved'));
    if (!pending.length) {
      setTimeout(() => {
        if (!state.edits.size) setStatus('');
      }, 2500);
    }
    if (result.applied?.length) KB.flashNotice(t('settings.saved'), false);
  } catch (error) {
    state.saving = false;
    const errors = error.errors || {};
    state.errors = errors;
    if (!Object.keys(errors).length) {
      setStatus(t('settings.saveFailed', { v: String(error.message || error) }));
    } else {
      setStatus('');
    }
    for (const key of state.edits.keys()) updateRow(key);
    for (const key of Object.keys(errors)) updateRow(key);
    updateFooter();
  }
}

async function resetKeys(keys) {
  try {
    await post('/api/settings/reset', keys ? { keys } : {});
    await load();
    setStatus(t('settings.resetDone'));
    setTimeout(() => {
      if (!state.edits.size) setStatus('');
    }, 2500);
  } catch (error) {
    setStatus(t('settings.saveFailed', { v: String(error.message || error) }));
  }
}

async function pick(fieldKey, row) {
  const button = row.querySelector(`[data-pick="${CSS.escape(fieldKey)}"]`);
  if (button) button.disabled = true;
  try {
    const data = await post('/api/settings/pick', { field: fieldKey });
    if (data.cancelled) return;
    const input = row.querySelector('input[data-key]');
    if (input && data.path !== undefined) {
      input.value = data.path;
      setEdit(fieldKey, data.path);
    }
  } catch (error) {
    setStatus(t('settings.saveFailed', { v: String(error.message || error) }));
  } finally {
    if (button) button.disabled = false;
  }
}

async function restart() {
  if (state.restarting) return;
  if (state.edits.size && !window.confirm(t('settings.unsaved'))) return;
  state.edits.clear();
  updateFooter();
  state.restarting = true;
  const button = $('restart-now');
  if (button) button.disabled = true;
  setStatus(t('settings.restarting'));
  let base = '';
  try {
    const data = await post('/api/restart', {});
    base = data.url;
  } catch (error) {
    state.restarting = false;
    if (button) button.disabled = false;
    setStatus(t('settings.restartFailed', { v: String(error.message || error) }));
    return;
  }
  // 等新进程真正开始监听，再跳到新地址，避免浏览器抢先打开报连接失败。
  // 先等旧进程退出，避免同端口时探测到的是正在关闭的旧实例。
  await new Promise((resolve) => setTimeout(resolve, 1600));
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${base}/api/state`, { cache: 'no-store' });
      if (response.ok) {
        window.location.assign(`${base}/settings`);
        return;
      }
    } catch {
      /* 新进程还没起来 */
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  state.restarting = false;
  if (button) button.disabled = false;
  setStatus(t('settings.restartFailed', { v: base }));
}

const container = $('settings-groups');

container.addEventListener('input', (event) => {
  const input = event.target.closest('input[data-key]');
  if (!input) return;
  if (input.dataset.kind === 'bool') {
    setEdit(input.dataset.key, input.checked);
  } else {
    setEdit(input.dataset.key, input.value);
  }
});

container.addEventListener('change', (event) => {
  const input = event.target.closest('input[data-kind="bool"]');
  if (!input) return;
  setEdit(input.dataset.key, input.checked);
  const toggle = input.closest('.settings-switch')?.querySelector('span');
  if (toggle) toggle.textContent = input.checked ? t('settings.on') : t('settings.off');
});

container.addEventListener('click', (event) => {
  const reset = event.target.closest('[data-reset]');
  if (reset) {
    if (state.edits.size && !window.confirm(t('settings.resetFieldUnsaved'))) return;
    resetKeys([reset.dataset.reset]);
    return;
  }
  const picker = event.target.closest('[data-pick]');
  if (picker) pick(picker.dataset.pick, picker.closest('[data-row]'));
});

$('save').addEventListener('click', save);
$('reset-all').addEventListener('click', () => {
  if (!window.confirm(t('settings.resetAllConfirm'))) return;
  resetKeys(null);
});
$('restart-now').addEventListener('click', restart);

window.addEventListener('beforeunload', (event) => {
  if (!state.edits.size) return;
  event.preventDefault();
  event.returnValue = t('settings.unsaved');
  return event.returnValue;
});

KB.init();
KB.setRefresh(render);
load();
