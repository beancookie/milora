'use strict';

/* 知识库页：语料浏览、文本预览、导入/删除/重命名，以及索引维护。 */
const { $, t, esc, fmtSize, fmtTime } = KB;

const state = {
  snap: null,
  files: [],
  watch: [],
  query: '',
  collapsed: loadCollapsed(),
  previewPath: '',
  preview: null,
  logOpen: false,
  logSig: '',
  needsRebuild: false,
  confirmAction: null,
  renamePath: '',
};

/* ---------- 状态与索引 ---------- */

function pill(id, label, ok) {
  const el = $(id);
  if (!el) return;
  el.innerHTML = `<span aria-hidden="true">●</span><span>${label}</span>`;
  el.style.color = ok ? 'var(--color-muted)' : 'var(--color-bad)';
  el.firstElementChild.style.color = ok ? 'var(--color-ok)' : 'var(--color-bad)';
}

function pendingFile(file) {
  const index = state.snap && state.snap.index;
  if (!index || index.outcome !== 'ok' || !index.finished_at) return false;
  return file.modified > index.finished_at;
}

/** 转换失败码 → 树行徽标文案；未知码回落到「转换失败」。 */
function statusText(error) {
  const key = `corpus.status.${error}`;
  const text = t(key);
  return text === key ? t('corpus.status.failed') : text;
}

/** 扫描版 PDF 预览提示；`needsOcr` 表示后台还在识别。 */
function pdfNote(error) {
  switch (error) {
    case 'pdfOcrMissing':
      return t('corpus.pdfMissing');
    case 'pdfTooManyPages':
      return t('corpus.pdfTooMany');
    case 'pdfLocked':
      return t('corpus.pdfLocked');
    case 'pdfOcrEmpty':
    case 'pdfOcrFailed':
      return t('corpus.pdfFailed');
    case 'pdfCorrupt':
      return t('corpus.pdfCorrupt');
    default:
      return t('corpus.pdfPending');
  }
}

function renderStatus() {
  const snap = state.snap;
  if (!snap) return;
  pill('pill-xerj', 'xerj', snap.xerj_loaded);
  pill('pill-llama', 'llama', snap.llama_ok);
  $('status-left').textContent = t('status.left', { files: snap.corpus_files });
  const ctx = snap.llama_ctx != null ? t('ctx.known', { n: snap.llama_ctx }) : t('ctx.unknown');
  $('status-right').textContent = `${snap.current_label} · ${ctx}`;
}

function renderIndex() {
  const snap = state.snap;
  if (!snap) return;
  const index = snap.index || {};
  const running = Boolean(index.running);
  const outcome = index.outcome || 'idle';
  const percent = index.percent ?? 0;

  let text = t('index.idle');
  let color = 'var(--color-muted)';
  if (running) {
    text = `${t('index.running')} ${percent.toFixed(0)}%`;
    color = 'var(--color-accent)';
  } else if (outcome === 'ok') {
    text = t('index.ok');
    color = 'var(--color-ok)';
  } else if (outcome === 'failed') {
    text = t('index.failed');
    color = 'var(--color-bad)';
  } else if (outcome === 'cancelled') {
    text = t('index.cancelled');
    color = 'var(--color-muted)';
  }
  $('index-state').textContent = snap.corpus_files === 0 && !running ? t('index.idle') : text;
  $('index-state').style.color = snap.corpus_files === 0 && !running ? 'var(--color-muted)' : color;
  $('index-dot').style.background = snap.corpus_files === 0 && !running ? 'var(--color-muted)' : color;

  const parts = [];
  if (index.finished_at) parts.push(t('index.last', { time: fmtTime(index.finished_at) }));
  if (index.started_at && index.finished_at && index.finished_at > index.started_at) {
    parts.push(t('index.duration', { s: ((index.finished_at - index.started_at) / 1000).toFixed(1) }));
  }
  if (index.records != null) {
    parts.push(t('index.records', { n: Number(index.records).toLocaleString() }));
  }
  if (running && index.started_at) {
    parts.push(t('index.elapsed', { s: Math.max(0, Math.round((Date.now() - index.started_at) / 1000)) }));
  }
  $('index-sub').textContent =
    parts.join(' · ') || (snap.corpus_files === 0 ? t('index.emptyCorpus') : '');

  const progress = $('index-progress');
  progress.classList.toggle('hidden', !running);
  progress.classList.toggle('flex', running);
  if (running) {
    $('index-phase').textContent = index.phase || t('index.running');
    $('index-percent').textContent = `${percent.toFixed(1)}%`;
    $('index-bar').style.width = `${Math.min(100, Math.max(0, percent))}%`;
  }

  const pending = state.files.filter(pendingFile).length;
  const hint = $('index-hint');
  if (!running && (state.needsRebuild || pending > 0)) {
    hint.textContent = t('index.needsRebuild');
    hint.classList.remove('hidden');
  } else {
    hint.classList.add('hidden');
  }

  const warnings = index.warnings || [];
  const warnBox = $('index-warnings');
  if (warnings.length) {
    warnBox.classList.remove('hidden');
    warnBox.innerHTML =
      `<div class="font-medium">${esc(t('index.warnTitle'))}</div>` +
      `<ul class="mt-1 list-disc pl-4">${warnings
        .slice(-4)
        .map((warning) => `<li>${esc(warning)}</li>`)
        .join('')}</ul>`;
  } else {
    warnBox.classList.add('hidden');
  }

  $('index-build').disabled = running || snap.corpus_files === 0;
  $('rebuild').disabled = running;
  $('index-cancel').classList.toggle('hidden', !running);

  renderLog(index.log || []);
}

function renderLog(lines) {
  const box = $('index-log');
  const toggle = $('log-toggle');
  toggle.textContent = state.logOpen ? t('index.hideLog') : t('index.showLog');
  box.classList.toggle('hidden', !state.logOpen);
  if (!state.logOpen) return;
  const shown = lines.slice(-160);
  const signature = shown.join('\n');
  if (signature === state.logSig) return;
  state.logSig = signature;
  box.innerHTML = shown.length
    ? shown.map((line) => `<div class="whitespace-pre-wrap break-all">${esc(line)}</div>`).join('')
    : `<div class="text-base-content/45">${esc(t('index.empty'))}</div>`;
  box.scrollTop = box.scrollHeight;
}

/* ---------- 语料列表 ---------- */

async function loadCorpus() {
  try {
    const data = await KB.apiGet('/api/corpus');
    state.files = data.files || [];
    renderCorpus();
    renderIndex();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

/* ---------- 关联目录 ---------- */

async function loadWatch() {
  try {
    const data = await KB.apiGet('/api/watch');
    state.watch = data.dirs || [];
  } catch {
    state.watch = [];
  }
  renderWatch();
}

function renderWatch() {
  const box = $('watch-list');
  if (!box) return;
  if (!state.watch.length) {
    box.innerHTML = `<div class="watch-empty">${esc(t('watch.empty'))}</div>`;
    return;
  }
  box.innerHTML = '';
  for (const dir of state.watch) {
    const row = document.createElement('div');
    row.className = 'watch-row';
    row.dataset.status = dir.status || 'ok';
    row.dataset.watchId = String(dir.id);
    row.tabIndex = 0;
    const status = t(`watch.status.${dir.status || 'ok'}`);
    row.innerHTML =
      `<div class="watch-main">
         <span class="watch-label">${ICON_LINK}<span>${esc(dir.label || dir.path)}</span></span>
         <span class="watch-meta" title="${esc(dir.path)}">${esc(dir.path)} · ${esc(
           t('watch.files', { n: dir.files }),
         )} · ${esc(status)}</span>
       </div>
       <button type="button" class="watch-remove">${esc(t('watch.remove'))}</button>`;
    row.querySelector('.watch-remove').addEventListener('click', () => askRemoveWatch(dir));
    box.appendChild(row);
  }
}

function showWatchError(message) {
  const box = $('watch-error');
  box.textContent = message;
  box.classList.remove('hidden');
}

function openWatchModal() {
  $('watch-error').classList.add('hidden');
  $('watch-path').value = '';
  $('watch-modal').showModal();
  setTimeout(() => $('watch-path').focus(), 40);
}

async function submitWatch() {
  const path = $('watch-path').value.trim();
  if (!path) {
    showWatchError(t('watch.pathPlaceholder'));
    return;
  }
  const button = $('watch-confirm');
  button.disabled = true;
  try {
    const data = await KB.apiPost('/api/watch', { path });
    if (!data.ok) throw new Error(data.error || '');
    $('watch-modal').close();
    KB.showNotice(t('watch.added', { name: (data.dir && data.dir.label) || path }), false);
    await loadWatch();
    await loadCorpus();
    pollState();
  } catch (error) {
    showWatchError(String(error.message || error));
  } finally {
    button.disabled = false;
  }
}

async function browseWatch() {
  try {
    const data = await KB.apiPost('/api/watch/pick', {});
    if (data.cancelled) return;
    if (!data.ok) throw new Error(data.error || '');
    KB.showNotice(t('watch.added', { name: (data.dir && data.dir.label) || '' }), false);
    await loadWatch();
    await loadCorpus();
    pollState();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

function askRemoveWatch(dir) {
  openConfirm({
    title: t('watch.removeTitle'),
    body: t('watch.removeBody', { name: dir.label || dir.path }),
    danger: true,
    confirmText: t('watch.remove'),
    onOk: async () => {
      const response = await fetch(`/api/watch/${dir.id}`, { method: 'DELETE' });
      const data = await response.json().catch(() => ({}));
      if (!response.ok || !data.ok) throw new Error(data.error || `HTTP ${response.status}`);
      KB.showNotice(t('watch.removed', { name: dir.label || dir.path }), false);
      await loadWatch();
      await loadCorpus();
      pollState();
    },
  });
}

/* ---------- 目录树 ---------- */

const COLLAPSED_KEY = 'milora.collapsed';

const ICON_CHEVRON =
  '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2" class="h-3 w-3" aria-hidden="true"><path d="m7.5 5 5 5-5 5" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const ICON_FOLDER =
  '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.4" class="h-4 w-4" aria-hidden="true"><path d="M2.5 5.5a1 1 0 0 1 1-1h3.3l1.6 1.8h7.1a1 1 0 0 1 1 1v7.2a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1Z" stroke-linejoin="round"/></svg>';
const ICON_FILE =
  '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.3" class="h-3.5 w-3.5" aria-hidden="true"><path d="M5.5 2.5h5.5l3.5 3.5v11.5h-9Z" stroke-linejoin="round"/><path d="M11 2.5V6h3.5" stroke-linejoin="round"/></svg>';
const ICON_LINK =
  '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.4" class="h-3.5 w-3.5" aria-hidden="true"><path d="M8 8.5a3 3 0 0 1 4.2 0l.8.8a3 3 0 0 1-4.2 4.2l-1-1" stroke-linecap="round"/><path d="M12 11.5a3 3 0 0 1-4.2 0l-.8-.8a3 3 0 0 1 4.2-4.2l1 1" stroke-linecap="round"/></svg>';

function loadCollapsed() {
  const server = KB.getCollapsed();
  if (Array.isArray(server)) return new Set(server);
  try {
    const raw = localStorage.getItem(COLLAPSED_KEY);
    // 没有记录时返回 null，表示「默认折叠」，等文件列表加载后再展开成集合。
    if (raw === null) return null;
    const parsed = JSON.parse(raw);
    return new Set(Array.isArray(parsed) ? parsed : []);
  } catch {
    return null;
  }
}

function saveCollapsed() {
  if (!state.collapsed) return;
  KB.setCollapsed([...state.collapsed]);
}

/** 把扁平的文件路径构建成目录树；`keyPrefix` 区分不同来源，避免折叠状态串台。 */
function buildTree(files, keyPrefix = '') {
  const root = { name: '', path: '', folders: new Map(), files: [] };
  for (const file of files) {
    const parts = String(file.display || file.path).split(/[\\/]/).filter(Boolean);
    let node = root;
    for (let i = 0; i < parts.length - 1; i += 1) {
      const name = parts[i];
      const path = `${keyPrefix}${parts.slice(0, i + 1).join('/')}`;
      if (!node.folders.has(name)) {
        node.folders.set(name, { name, path, folders: new Map(), files: [] });
      }
      node = node.folders.get(name);
    }
    node.files.push(file);
  }
  return root;
}

function countFiles(node) {
  let count = node.files.length;
  for (const child of node.folders.values()) count += countFiles(child);
  return count;
}

function collectFolders(node, out = []) {
  for (const child of node.folders.values()) {
    out.push(child.path);
    collectFolders(child, out);
  }
  return out;
}

/** 按来源（本地 / 各关联目录）分组。 */
function groupFiles(files) {
  const groups = new Map();
  for (const file of files) {
    const id = Number(file.link_id || 0);
    if (!groups.has(id)) {
      const dir = state.watch.find((item) => Number(item.id) === id);
      groups.set(id, {
        key: String(id),
        linked: id !== 0,
        label: id === 0 ? t('watch.local') : (dir && dir.label) || t('watch.linked'),
        files: [],
      });
    }
    groups.get(id).files.push(file);
  }
  return [...groups.values()].sort((a, b) => (a.linked ? 1 : 0) - (b.linked ? 1 : 0) || Number(a.key) - Number(b.key));
}

function renderCorpus() {
  const list = $('corpus-list');
  const query = state.query.trim().toLowerCase();
  const totalSize = state.files.reduce((sum, file) => sum + file.size, 0);
  $('corpus-meta').textContent = t('corpus.total', {
    n: state.files.length,
    size: fmtSize(totalSize),
  });

  if (!state.files.length) {
    list.innerHTML = `<div class="p-3 text-[11px] text-base-content/50">${esc(t('corpus.empty'))}</div>`;
    return;
  }

  // 搜索时用扁平结果，直接显示完整路径。
  if (query) {
    const matches = state.files.filter((file) =>
      String(file.display || file.path).toLowerCase().includes(query),
    );
    if (!matches.length) {
      list.innerHTML = `<div class="p-3 text-[11px] text-base-content/50">${esc(t('corpus.none'))}</div>`;
      return;
    }
    list.innerHTML = '';
    for (const file of matches) list.appendChild(fileRow(file, file.display, false));
    return;
  }

  const groups = groupFiles(state.files);
  const prefixOf = (group) => (group.linked ? `${group.key}:` : '');
  list.innerHTML = '';
  // 首次打开（没有本地偏好）默认全部折叠；这里不落盘，等用户真正改过再保存。
  if (state.collapsed === null) {
    const all = [];
    for (const group of groups) collectFolders(buildTree(group.files, prefixOf(group)), all);
    state.collapsed = new Set(all);
  }

  for (const group of groups) {
    const header = document.createElement('div');
    header.className = 'corpus-group';
    header.innerHTML =
      `<span class="corpus-group-icon">${group.linked ? ICON_LINK : ICON_FOLDER}</span>` +
      `<span class="corpus-group-name">${esc(group.label)}</span>` +
      `<span class="corpus-group-count">${group.files.length}</span>`;
    list.appendChild(header);
    renderTree(list, buildTree(group.files, prefixOf(group)), group.linked);
  }
}

function renderTree(container, node, readonly = false) {
  const folders = [...node.folders.values()].sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
  const files = node.files
    .slice()
    .sort((a, b) => String(a.display || a.path).localeCompare(String(b.display || b.path), 'zh-CN'));

  for (const folder of folders) {
    const open = !state.collapsed.has(folder.path);
    const wrap = document.createElement('div');
    wrap.className = 'tree-node';

    const row = document.createElement('div');
    row.className = 'tree-folder';
    row.dataset.open = String(open);
    row.dataset.folder = folder.path;
    row.dataset.count = String(countFiles(folder));
    row.dataset.readonly = String(Boolean(readonly));
    row.setAttribute('aria-expanded', String(open));
    row.tabIndex = 0;
    row.title = folder.name;
    const deleteButtonHtml = readonly
      ? ''
      : `<button type="button" class="tree-folder-action" data-act="delete" title="${esc(t('corpus.delete'))}">${esc(t('corpus.delete'))}</button>`;
    row.innerHTML =
      `<span class="tree-chevron">${ICON_CHEVRON}</span>` +
      `<span class="tree-folder-icon">${ICON_FOLDER}</span>` +
      `<span class="tree-name">${esc(folder.name)}</span>` +
      `<span class="tree-count">${countFiles(folder)}</span>` +
      deleteButtonHtml;

    const toggle = () => {
      if (state.collapsed.has(folder.path)) state.collapsed.delete(folder.path);
      else state.collapsed.add(folder.path);
      saveCollapsed();
      renderCorpus();
    };
    row.addEventListener('click', toggle);
    row.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        toggle();
      }
    });
    if (!readonly) {
      const deleteButton = row.querySelector('.tree-folder-action');
      deleteButton.addEventListener('click', (event) => {
        event.stopPropagation();
        askDelete(folder.path, true, countFiles(folder));
      });
      deleteButton.addEventListener('keydown', (event) => event.stopPropagation());
    }
    wrap.appendChild(row);

    if (open) {
      const children = document.createElement('div');
      children.className = 'tree-children';
      renderTree(children, folder, readonly);
      wrap.appendChild(children);
    }
    container.appendChild(wrap);
  }

  for (const file of files) {
    const label = String(file.display || file.path).split(/[\\/]/).pop() || file.path;
    container.appendChild(fileRow(file, label, true));
  }
}

function fileRow(file, label, tree) {
  const row = document.createElement('div');
  row.className = tree ? 'corpus-row tree-file' : 'corpus-row';
  row.dataset.active = String(file.path === state.previewPath);
  row.dataset.path = file.path;
  row.dataset.readonly = String(Boolean(file.readonly));
  row.title = file.path;
  const pending = pendingFile(file);
  const status = file.error
    ? ` · <span class="text-warning">${esc(statusText(file.error))}</span>`
    : '';
  const icon = tree ? `<span class="tree-file-icon">${ICON_FILE}</span>` : '';
  const readonlyBadge = file.readonly
    ? ` · <span class="text-base-content/40">${esc(t('watch.readonly'))}</span>`
    : '';
  const renameAction = file.readonly
    ? ''
    : `<button type="button" class="corpus-action" data-act="rename">${esc(t('corpus.rename'))}</button>`;
  const deleteAction = file.readonly
    ? ''
    : `<button type="button" class="corpus-action danger" data-act="delete">${esc(t('corpus.delete'))}</button>`;
  row.innerHTML =
    `<button type="button" class="corpus-main">
       <span class="corpus-title">${icon}<span class="corpus-name">${esc(label)}</span></span>
       <span class="corpus-meta">${fmtSize(file.size)} · ${fmtTime(file.modified)}${
         pending ? ` · <span class="text-warning">${esc(t('corpus.pending'))}</span>` : ''
       }${status}${readonlyBadge}</span>
     </button>
     <div class="corpus-actions">
       <button type="button" class="corpus-action" data-act="open">${esc(t('corpus.open'))}</button>
       ${renameAction}
       ${deleteAction}
     </div>`;
  row.querySelector('.corpus-main').addEventListener('click', () => loadPreview(file.path));
  for (const button of row.querySelectorAll('.corpus-action')) {
    button.addEventListener('click', (event) => {
      event.stopPropagation();
      const action = button.dataset.act;
      if (action === 'open') openFile(file.path);
      else if (action === 'rename') openRename(file.path);
      else if (action === 'delete') askDelete(file.path);
    });
  }
  return row;
}

/* ---------- 预览 ---------- */

async function loadPreview(path) {
  state.previewPath = path;
  state.preview = null;
  $('preview-path').textContent = path;
  $('preview-body').innerHTML = `<span class="text-[11px] text-base-content/50">${esc(t('corpus.previewLoading'))}</span>`;
  renderCorpus();
  try {
    const data = await KB.apiGet(`/api/corpus/file?path=${encodeURIComponent(path)}`);
    if (!data.ok) throw new Error(data.error || '');
    state.preview = data.file;
    renderPreview();
  } catch (error) {
    state.preview = null;
    $('preview-body').innerHTML = `<span class="text-[11px] text-error">${esc(
      t('corpus.previewFailed', { error: String(error.message || error) }),
    )}</span>`;
  }
}

function renderPreview() {
  const box = $('preview-body');
  const file = state.preview;
  if (!file) {
    $('preview-path').textContent = state.previewPath || '';
    box.innerHTML = `<span class="text-[11px] text-base-content/50">${esc(t('corpus.previewEmpty'))}</span>`;
    return;
  }
  $('preview-path').textContent = file.path;

  if (file.kind === 'markdown') {
    const note = file.truncated
      ? `<div class="mb-2 text-[10px] text-warning">${esc(t('corpus.previewTruncated'))}</div>`
      : '';
    box.innerHTML = `${note}<article class="preview-doc">${file.html}</article>`;
    return;
  }

  if (file.kind === 'pdf' || file.kind === 'image') {
    const src = `/api/corpus/raw?path=${encodeURIComponent(file.path)}`;
    if (file.kind === 'pdf') {
      const note = file.error
        ? `<div class="mb-2 text-[10px] text-warning">${esc(pdfNote(file.error))}</div>`
        : '';
      box.innerHTML = `${note}<iframe class="preview-frame" src="${esc(src)}" title="${esc(file.path)}"></iframe>`;
    } else {
      const imagePane = `<div data-image-pane="image"><img class="preview-image" src="${esc(src)}" alt="${esc(file.path)}" /></div>`;
      // 即使还没识别出文字，也保留页签，避免用户以为页签被移除了。
      const ocrPane = file.html
        ? `<div data-image-pane="ocr" class="hidden"><article class="preview-doc">${file.html}</article></div>`
        : `<div data-image-pane="ocr" class="hidden"><span class="text-[11px] text-base-content/50">${esc(
            t('corpus.ocrEmpty'),
          )}</span></div>`;
      box.innerHTML =
        `<nav class="nav-tabs sticky top-0 z-10 mb-2 w-fit" role="tablist" aria-label="${esc(t('corpus.previewTabs'))}">
           <button type="button" class="nav-tab is-active" data-image-tab="image" role="tab" aria-selected="true">${esc(t('corpus.tabImage'))}</button>
           <button type="button" class="nav-tab" data-image-tab="ocr" role="tab" aria-selected="false">${esc(t('corpus.tabOcr'))}</button>
         </nav>
         ${imagePane}
         ${ocrPane}`;
      bindImageTabs(box);
    }
    return;
  }

  box.innerHTML =
    `<div class="flex flex-col items-start gap-2 text-[11px] text-base-content/55">
       <span>${esc(t('corpus.previewBinary'))}</span>
       <button id="preview-open" type="button" class="source-open">${esc(t('corpus.open'))}</button>
     </div>`;
  $('preview-open').addEventListener('click', () => openFile(file.path));
}

/* 图片预览：原图 / 识别文字 两个页签 */
function bindImageTabs(box) {
  const tabs = Array.from(box.querySelectorAll('[data-image-tab]'));
  const panes = Array.from(box.querySelectorAll('[data-image-pane]'));
  const show = (name, focus = false) => {
    for (const tab of tabs) {
      const active = tab.dataset.imageTab === name;
      tab.classList.toggle('is-active', active);
      tab.setAttribute('aria-selected', active ? 'true' : 'false');
      tab.tabIndex = active ? 0 : -1;
      if (active && focus) tab.focus();
    }
    for (const pane of panes) {
      pane.classList.toggle('hidden', pane.dataset.imagePane !== name);
    }
  };
  tabs.forEach((tab, index) => {
    tab.addEventListener('click', () => show(tab.dataset.imageTab));
    tab.addEventListener('keydown', (event) => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
      event.preventDefault();
      const step = event.key === 'ArrowRight' ? 1 : tabs.length - 1;
      show(tabs[(index + step) % tabs.length].dataset.imageTab, true);
    });
  });
  const initial = tabs.find((tab) => tab.getAttribute('aria-selected') === 'true') || tabs[0];
  if (initial) show(initial.dataset.imageTab);
}

function openFile(path) {
  fetch('/api/source/open', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path }),
  }).catch(() => {});
}

/* ---------- 删除与重命名 ---------- */

function openConfirm({ title, body, danger, confirmText, onOk }) {
  $('confirm-title').textContent = title;
  $('confirm-body').textContent = body;
  const ok = $('confirm-ok');
  ok.textContent = confirmText || t('action.confirm');
  ok.className = danger ? 'btn btn-error btn-sm' : 'btn btn-primary btn-sm';
  state.confirmAction = onOk;
  $('confirm-modal').showModal();
}

function askDelete(path, isFolder = false, count = 0) {
  openConfirm({
    title: isFolder ? t('corpus.deleteFolderTitle') : t('corpus.deleteTitle'),
    body: isFolder
      ? t('corpus.deleteFolderBody', { name: path, n: count })
      : t('corpus.deleteBody', { name: path }),
    danger: true,
    confirmText: t('corpus.delete'),
    onOk: async () => {
      const data = await KB.apiPost('/api/corpus/delete', { path });
      if (!data.ok) throw new Error(data.error || '');
      const preview = state.previewPath;
      if (
        preview &&
        (preview === path ||
          (isFolder && (preview.startsWith(`${path}/`) || preview.startsWith(`${path}\\`))))
      ) {
        state.previewPath = '';
        state.preview = null;
        renderPreview();
      }
      KB.showNotice(t('corpus.deleteDone', { name: path }), false);
      await loadCorpus();
      startIndex(false, true);
      pollState();
    },
  });
}

function openRename(path) {
  state.renamePath = path;
  $('rename-input').value = path.split(/[\\/]/).pop();
  $('rename-error').classList.add('hidden');
  $('rename-modal').showModal();
  setTimeout(() => {
    $('rename-input').focus();
    $('rename-input').select();
  }, 30);
}

function showRenameError(message) {
  const box = $('rename-error');
  box.textContent = message;
  box.classList.remove('hidden');
}

/* ---------- 导入 ---------- */

async function uploadFiles(files) {
  const list = Array.from(files || []);
  if (!list.length) {
    KB.showNotice(t('import.none'), true);
    return;
  }
  let ok = 0;
  let renamed = 0;
  let failed = 0;
  let firstError = '';
  for (let i = 0; i < list.length; i += 1) {
    KB.showNotice(t('import.uploading', { done: i + 1, total: list.length }), false);
    const file = list[i];
    const rel = file.webkitRelativePath || file.name;
    try {
      const response = await fetch(`/api/import/file?path=${encodeURIComponent(rel)}`, {
        method: 'POST',
        headers: { 'content-type': 'application/octet-stream' },
        body: file,
      });
      const data = await response.json().catch(() => ({}));
      if (response.ok && data.ok) {
        ok += 1;
        if (data.renamed) renamed += 1;
      } else {
        failed += 1;
        if (!firstError) firstError = data.error || `HTTP ${response.status}`;
      }
    } catch (error) {
      failed += 1;
      if (!firstError) firstError = String(error.message || error);
    }
  }
  finishImport(ok, renamed, failed, firstError);
}

function finishImport(ok, renamed, failed, firstError) {
  const running = Boolean(state.snap && state.snap.index.running);
  if (!ok) {
    KB.showNotice(t('import.failed', { error: firstError || t('msg.unknown') }), true);
    return;
  }
  if (failed) {
    KB.showNotice(t('import.partial', { n: ok, failed, error: firstError }), true);
  } else if (running) {
    KB.showNotice(t('import.indexLater', { n: ok }), false);
  } else {
    const renamedText = renamed ? t('import.renamed', { n: renamed }) : '';
    KB.showNotice(t('import.done', { n: ok, renamed: renamedText }), false);
  }
  loadCorpus();
  if (running) pollState();
  else startIndex(false, true);
}

function openTextModal() {
  $('text-error').classList.add('hidden');
  $('text-modal').showModal();
  setTimeout(() => $('text-name').focus(), 40);
}

async function submitTextImport() {
  const name = $('text-name').value.trim();
  const content = $('text-content').value;
  const errorEl = $('text-error');
  if (!name || !content.trim()) {
    errorEl.textContent = t('import.emptyText');
    errorEl.classList.remove('hidden');
    return;
  }
  const button = $('text-confirm');
  button.disabled = true;
  try {
    const data = await KB.apiPost('/api/import/text', { name, content });
    if (!data.ok) throw new Error(data.error || '');
    $('text-modal').close();
    $('text-name').value = '';
    $('text-content').value = '';
    const running = Boolean(state.snap && state.snap.index.running);
    if (running) {
      KB.showNotice(t('import.indexLater', { n: 1 }), false);
    } else {
      const renamedText = data.renamed ? t('import.renamed', { n: 1 }) : '';
      KB.showNotice(t('import.done', { n: 1, renamed: renamedText }), false);
      startIndex(false, true);
    }
    loadCorpus();
    pollState();
  } catch (error) {
    errorEl.textContent = String(error.message || error);
    errorEl.classList.remove('hidden');
  } finally {
    button.disabled = false;
  }
}

/* ---------- 索引动作 ---------- */

function startIndex(rebuild, silent = false) {
  if (rebuild) {
    openConfirm({
      title: t('index.rebuildTitle'),
      body: t('index.rebuildBody'),
      danger: true,
      confirmText: t('index.rebuild'),
      onOk: () => scanThenStart(true),
    });
  } else {
    scanThenStart(false, silent);
  }
}

async function scanThenStart(rebuild, silent = false) {
  let scan = null;
  try {
    const data = await KB.apiGet('/api/corpus/scan');
    scan = data.scan;
  } catch {
    /* 预检失败不阻塞索引 */
  }
  // 自动触发的增量索引不弹大文件确认，警告仍在状态卡里展示。
  if (!silent && scan && scan.large && scan.large.length) {
    const names = scan.large
      .slice(0, 6)
      .map((file) => `${file.path} (${fmtSize(file.size)})`)
      .join('\n');
    openConfirm({
      title: t('index.scanTitle'),
      body: `${t('index.scanBody')}\n${names}`,
      danger: false,
      confirmText: t('index.scanContinue'),
      onOk: () => doStart(rebuild),
    });
    return;
  }
  doStart(rebuild);
}

async function doStart(rebuild) {
  try {
    const data = await KB.apiPost('/api/index', { rebuild });
    if (!data.ok) throw new Error(data.error || '');
    if (data.reason === 'xerj-not-ready') {
      KB.showNotice(t('index.notReady'), true);
      return;
    }
    if (!data.started) KB.showNotice(t('index.running'), false);
    pollState();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

async function cancelIndex() {
  try {
    await KB.apiPost('/api/index/cancel', {});
    pollState();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

/* ---------- 快捷键 ---------- */

function isReadonlyPath(path) {
  return String(path || '').replace(/\\/g, '/').startsWith('_linked_/');
}

function focusedTreeRow() {
  const active = document.activeElement;
  if (!active || !active.closest) return null;
  return active.closest('#corpus-list .corpus-row, #corpus-list .tree-folder');
}

/// 快捷键作用对象：优先当前聚焦的行，其次当前预览。
function shortcutTarget() {
  const row = focusedTreeRow();
  if (row) {
    if (row.classList.contains('tree-folder')) {
      return {
        kind: 'folder',
        path: row.dataset.folder,
        count: Number(row.dataset.count) || 0,
        readonly: row.dataset.readonly === 'true',
      };
    }
    return {
      kind: 'file',
      path: row.dataset.path,
      readonly: row.dataset.readonly === 'true' || isReadonlyPath(row.dataset.path),
    };
  }
  if (state.preview) {
    return {
      kind: 'file',
      path: state.preview.path,
      readonly: isReadonlyPath(state.preview.path),
    };
  }
  return null;
}

function renameShortcut() {
  const target = shortcutTarget();
  if (!target || target.kind !== 'file') return;
  if (target.readonly) {
    KB.showNotice(t('corpus.readonlyAction'), true);
    return;
  }
  openRename(target.path);
}

function deleteShortcut() {
  const active = document.activeElement;
  const watchRow = active && active.closest && active.closest('#watch-list .watch-row');
  if (watchRow) {
    const dir = state.watch.find((item) => String(item.id) === watchRow.dataset.watchId);
    if (dir) askRemoveWatch(dir);
    return;
  }

  const target = shortcutTarget();
  if (!target) return;
  if (target.readonly) {
    KB.showNotice(t('corpus.readonlyAction'), true);
    return;
  }
  if (target.kind === 'folder') {
    askDelete(target.path, true, target.count);
    return;
  }
  askDelete(target.path);
}

function openExternalShortcut() {
  const target = shortcutTarget();
  if (target && target.kind === 'file') openFile(target.path);
}

function cycleImageTab(step) {
  const tabs = Array.from(document.querySelectorAll('#preview-body [data-image-tab]'));
  if (tabs.length < 2) return;
  const current = tabs.findIndex((tab) => tab.getAttribute('aria-selected') === 'true');
  const next = tabs[(Math.max(0, current) + step + tabs.length) % tabs.length];
  if (next) next.click();
}

function treeItems() {
  return Array.from(document.querySelectorAll('#corpus-list .tree-folder, #corpus-list .corpus-main'));
}

function moveTreeFocus(step) {
  const items = treeItems();
  if (!items.length) return;
  const current = items.indexOf(document.activeElement);
  const next = Math.min(items.length - 1, Math.max(0, (current < 0 ? -1 : current) + step));
  if (items[next] === document.activeElement) return;
  items[next].focus();
  items[next].scrollIntoView({ block: 'nearest' });
}

function focusTreeEdge(last) {
  const items = treeItems();
  if (!items.length) return;
  const item = items[last ? items.length - 1 : 0];
  item.focus();
  item.scrollIntoView({ block: 'nearest' });
}

function onTreeKeydown(event) {
  if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
  const folder = event.target.closest && event.target.closest('.tree-folder');
  if (folder && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
    const open = folder.dataset.open === 'true';
    if ((event.key === 'ArrowRight' && !open) || (event.key === 'ArrowLeft' && open)) {
      event.preventDefault();
      folder.click();
    }
    return;
  }
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    moveTreeFocus(1);
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    moveTreeFocus(-1);
  } else if (event.key === 'Home') {
    event.preventDefault();
    focusTreeEdge(false);
  } else if (event.key === 'End') {
    event.preventDefault();
    focusTreeEdge(true);
  }
}

KB.registerShortcuts('library', [
  { combo: 'alt+v', labelKey: 'shortcuts.importText', run: () => $('import-text').click() },
  { combo: 'alt+o', labelKey: 'shortcuts.importFiles', run: () => $('import-files-btn').click() },
  { combo: 'alt+u', labelKey: 'shortcuts.importDir', run: () => $('import-dir-btn').click() },
  {
    combo: 'alt+w',
    labelKey: 'shortcuts.watch',
    run: () => {
      $('watch-menu').open = true;
      $('watch-pick-btn').focus();
    },
  },
  { combo: 'alt+i', labelKey: 'shortcuts.index', run: () => $('index-build').click() },
  { combo: 'alt+r', labelKey: 'shortcuts.rebuild', run: () => $('rebuild').click() },
  { combo: 'alt+g', labelKey: 'shortcuts.log', run: () => $('log-toggle').click() },
  { combo: 'alt+enter', labelKey: 'shortcuts.openExternal', run: openExternalShortcut },
  { combo: 'f2', labelKey: 'shortcuts.rename', run: renameShortcut },
  { combo: 'delete', labelKey: 'shortcuts.delete', run: deleteShortcut },
  { combo: 'alt+[', labelKey: 'shortcuts.tabPrev', run: () => cycleImageTab(-1) },
  { combo: 'alt+]', labelKey: 'shortcuts.tabNext', run: () => cycleImageTab(1) },
  { combo: null, keys: '↑ / ↓ / Home / End', labelKey: 'shortcuts.treeNav', docOnly: true },
  { combo: null, keys: '← / →', labelKey: 'shortcuts.treeExpand', docOnly: true },
  { combo: 'enter', labelKey: 'shortcuts.openPreview', docOnly: true },
]);

KB.setTask({
  isRunning: () => Boolean(state.snap && state.snap.index && state.snap.index.running),
  stop: cancelIndex,
});

KB.onEscape(() => {
  const active = document.activeElement;
  if (active && active.id === 'corpus-search' && active.value) {
    active.value = '';
    state.query = '';
    renderCorpus();
    return true;
  }
  return false;
});

/* ---------- 轮询 ---------- */

async function pollState() {
  try {
    const response = await fetch('/api/state');
    if (!response.ok) return;
    state.snap = await response.json();
    renderIndex();
    renderStatus();
  } catch {
    /* 服务尚未就绪 */
  }
}

/* ---------- 初始化 ---------- */

KB.init();
KB.setRefresh(() => {
  state.collapsed = loadCollapsed();
  renderIndex();
  renderWatch();
  renderCorpus();
  renderPreview();
});

$('corpus-search').addEventListener('input', (event) => {
  state.query = event.target.value;
  renderCorpus();
});
$('corpus-search').addEventListener('keydown', (event) => {
  if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    const first = treeItems()[0];
    if (first) first.focus();
  }
});
$('corpus-list').addEventListener('keydown', onTreeKeydown);

$('watch-pick-btn').addEventListener('click', () => {
  $('watch-menu').open = false;
  browseWatch();
});
$('watch-input-btn').addEventListener('click', () => {
  $('watch-menu').open = false;
  openWatchModal();
});
$('watch-confirm').addEventListener('click', submitWatch);
$('watch-path').addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    event.preventDefault();
    submitWatch();
  }
});

$('log-toggle').addEventListener('click', () => {
  state.logOpen = !state.logOpen;
  state.logSig = '';
  renderIndex();
});

$('index-build').addEventListener('click', () => startIndex(false));
$('rebuild').addEventListener('click', () => startIndex(true));
$('index-cancel').addEventListener('click', cancelIndex);

$('import-text').addEventListener('click', () => {
  $('import-menu').open = false;
  openTextModal();
});
$('import-files-btn').addEventListener('click', () => {
  $('import-menu').open = false;
  $('import-files').click();
});
$('import-dir-btn').addEventListener('click', () => {
  $('import-menu').open = false;
  $('import-dir').click();
});
for (const id of ['import-files', 'import-dir']) {
  $(id).addEventListener('change', (event) => {
    uploadFiles(event.target.files);
    event.target.value = '';
  });
}

$('text-confirm').addEventListener('click', submitTextImport);
$('text-content').addEventListener('keydown', (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') {
    event.preventDefault();
    submitTextImport();
  }
});

$('confirm-ok').addEventListener('click', async () => {
  const action = state.confirmAction;
  state.confirmAction = null;
  $('confirm-modal').close();
  if (!action) return;
  try {
    await action();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
});

$('rename-input').addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    event.preventDefault();
    $('rename-confirm').click();
  }
});

$('rename-confirm').addEventListener('click', async () => {
  const name = $('rename-input').value.trim();
  if (!name) {
    showRenameError(t('corpus.renameLabel'));
    return;
  }
  const button = $('rename-confirm');
  button.disabled = true;
  try {
    const data = await KB.apiPost('/api/corpus/rename', { path: state.renamePath, name });
    if (!data.ok) throw new Error(data.error || '');
    $('rename-modal').close();
    KB.showNotice(t('corpus.renameDone', { name: data.path }), false);
    const renamedFrom = state.renamePath;
    await loadCorpus();
    if (state.previewPath === renamedFrom) {
      await loadPreview(data.path);
    }
    startIndex(false, true);
    pollState();
  } catch (error) {
    showRenameError(String(error.message || error));
  } finally {
    button.disabled = false;
  }
});

async function boot() {
  // 先拿到关联目录，语料分组才能显示正确的目录名。
  await loadWatch();
  renderPreview();
  await loadCorpus();
  pollState();
  setInterval(pollState, 1000);
  // 关联目录状态（同步中 / 不可用）单独低频刷新，避免每秒重建列表。
  setInterval(loadWatch, 5000);
}

boot();