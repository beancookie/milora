'use strict';

/* 对话页：模型切换、检索来源、流式问答。 */
const { $, t, esc, clip, oneLine, fmtTime } = KB;

const state = {
  snap: null,
  sources: [],
  selected: null,
  sessionId: null,
  chats: [],
  streaming: false,
  controller: null,
  requestSeq: 0,
  drawerOpen: false,
  modelSig: '',
  pollTimer: null,
  polling: false,
  ticker: null,
  tickerMessage: null,
};

const SIDEBAR_KEY = 'milora.sidebar';

/* ---------- Markdown ---------- */

function renderMarkdown(source) {
  const blocks = [];
  const text = String(source ?? '').replace(/```([\s\S]*?)```/g, (_, code) => {
    blocks.push(`<pre class="code"><code>${esc(code.replace(/^\n/, ''))}</code></pre>`);
    return `\u0000${blocks.length - 1}\u0000`;
  });

  const inline = (raw) =>
    esc(raw)
      .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
      .replace(/`([^`]+)`/g, '<code class="inline-code">$1</code>')
      .replace(/\[(\d+)\]/g, '<button type="button" class="cite" data-i="$1">[$1]</button>');

  let html = '';
  let list = null;
  const closeList = () => {
    if (list) {
      html += `</${list}>`;
      list = null;
    }
  };

  for (const line of text.split('\n')) {
    const code = line.match(/^\u0000(\d+)\u0000$/);
    if (code) {
      closeList();
      html += blocks[Number(code[1])];
      continue;
    }
    if (/^\s*$/.test(line)) {
      closeList();
      continue;
    }
    const heading = line.match(/^(#{1,6})\s+(.*)$/);
    if (heading) {
      closeList();
      const level = Math.min(heading[1].length + 2, 6);
      html += `<h${level}>${inline(heading[2])}</h${level}>`;
      continue;
    }
    const bullet = line.match(/^\s*[-*]\s+(.*)$/);
    if (bullet) {
      if (list !== 'ul') {
        closeList();
        html += '<ul>';
        list = 'ul';
      }
      html += `<li>${inline(bullet[1])}</li>`;
      continue;
    }
    const ordered = line.match(/^\s*\d+\.\s+(.*)$/);
    if (ordered) {
      if (list !== 'ol') {
        closeList();
        html += '<ol>';
        list = 'ol';
      }
      html += `<li>${inline(ordered[1])}</li>`;
      continue;
    }
    closeList();
    html += `<p>${inline(line)}</p>`;
  }
  closeList();
  return html;
}

/* ---------- 渲染 ---------- */

function pill(id, label, ok) {
  const el = $(id);
  el.innerHTML = `<span aria-hidden="true">●</span><span>${label}</span>`;
  el.style.color = ok ? 'var(--color-muted)' : 'var(--color-bad)';
  el.firstElementChild.style.color = ok ? 'var(--color-ok)' : 'var(--color-bad)';
}

function modelLabel(snap, model) {
  const progress = snap.downloads[model.id];
  if (snap.switching === model.id) {
    return { text: t('model.switching'), color: 'var(--color-accent)' };
  }
  if (progress != null) {
    return { text: `${progress.toFixed(0)}%`, color: 'var(--color-accent)' };
  }
  if (snap.current === model.id) {
    return { text: t('model.active'), color: 'var(--color-ok)' };
  }
  if (model.installed) {
    return { text: t('model.installed'), color: 'var(--color-muted)' };
  }
  return { text: t('model.missing'), color: 'var(--color-muted)' };
}

function buildModelRow(model) {
  const item = document.createElement('li');
  const row = document.createElement('button');
  row.type = 'button';
  row.className = 'model-row';
  row.dataset.modelId = model.id;
  row.innerHTML =
    `<div class="flex items-center gap-1.5">
       <span class="model-row-name flex-1 truncate text-left text-[11.5px]"></span>
       <span class="model-row-state shrink-0 text-[9.5px]"></span>
     </div>
     <div class="model-row-meta text-left text-[9px] text-base-content/45"></div>
     <div class="model-row-bar mt-1 hidden h-[4px] w-full overflow-hidden rounded-full bg-base-300"><div class="h-full rounded-full bg-primary transition-all"></div></div>`;
  row.querySelector('.model-row-name').textContent = model.name;
  row.querySelector('.model-row-meta').textContent = `${Math.floor(model.ctx / 1024)}K · ${model.id}`;
  row.addEventListener('click', () => chooseModel(model.id));
  item.appendChild(row);
  return item;
}

function chooseModel(id) {
  if (state.streaming) {
    KB.showNotice(t('chat.switchBlocked'), true);
    return;
  }
  selectModel(id);
  if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
}

function renderModels(snap) {
  const menu = $('model-menu');
  if (!menu) return;
  // 只在模型列表 / 安装状态变化时重建，避免轮询把打开中的菜单关掉。
  const sig = snap.models
    .map((model) => `${model.id}:${model.name}:${model.ctx}:${model.installed ? 1 : 0}`)
    .join('|');
  if (sig !== state.modelSig || menu.children.length !== snap.models.length) {
    menu.innerHTML = '';
    state.modelSig = sig;
    for (const model of snap.models) menu.appendChild(buildModelRow(model));
  }

  const rows = menu.querySelectorAll('.model-row');
  snap.models.forEach((model, index) => {
    const row = rows[index];
    if (!row) return;
    const active = snap.current === model.id;
    const progress = snap.downloads[model.id];
    row.dataset.active = String(active);
    const name = row.querySelector('.model-row-name');
    name.classList.toggle('text-primary', active);
    name.classList.toggle('text-base-content', !active);
    const status = modelLabel(snap, model);
    const stateEl = row.querySelector('.model-row-state');
    stateEl.textContent = status.text;
    stateEl.style.color = status.color;
    const bar = row.querySelector('.model-row-bar');
    bar.classList.toggle('hidden', progress == null);
    if (progress != null) {
      bar.firstElementChild.style.width = `${Math.min(100, progress)}%`;
    }
    // 切换中或回答中不响应点击；正在下载的那一行也不允许重复触发。
    row.disabled = state.streaming || Boolean(snap.switching) || progress != null;
  });

  const label = $('model-label');
  if (!label) return;
  if (snap.switching) {
    label.textContent = t('model.switching');
  } else if (snap.pending_switch) {
    const percent = snap.downloads[snap.pending_switch];
    if (percent != null) {
      label.textContent = t('model.downloading', { pct: percent.toFixed(0) });
    } else {
      const target = snap.models.find((model) => model.id === snap.pending_switch);
      label.textContent = target ? clip(target.name, 24) : t('model.select');
    }
  } else {
    const current = snap.models.find((model) => model.id === snap.current);
    label.textContent = current ? clip(current.name, 24) : t('model.select');
  }
}

function chatBlock(snap) {
  if (!snap) return 'connecting';
  if (snap.switching) return 'switching';
  if (snap.downloads && Object.keys(snap.downloads).length) return 'downloadingModel';
  if (!snap.llama_ok) return 'llama';
  if (snap.index && snap.index.running && snap.index.rebuild) return 'rebuild';
  if (!snap.xerj_loaded) return 'xerj';
  // 空知识库时先说“先导入资料”，比“索引尚未就绪”更直白。
  if (!snap.corpus_files) return 'emptyCorpus';
  if (!snap.index_ready) return 'index';
  return null;
}

function renderComposerHint(reason) {
  const hint = $('composer-hint');
  if (!hint) return;
  let key = reason ? `chat.${reason}` : '';
  if (!key && state.snap?.index?.running) key = 'chat.indexUpdating';
  if (key) {
    hint.textContent = t(key);
    hint.classList.remove('hidden');
  } else {
    hint.textContent = '';
    hint.classList.add('hidden');
  }
}

function updateSend() {
  const button = $('send');
  if (!button) return;
  const reason = chatBlock(state.snap);
  renderComposerHint(reason);
  if (state.streaming) {
    button.textContent = t('stop');
    button.className = 'btn btn-error shrink-0 px-4 text-[12.5px]';
    button.disabled = false;
    return;
  }
  button.textContent = t('send');
  button.className = 'btn btn-primary shrink-0 px-4 text-[12.5px]';
  button.disabled = !$('input').value.trim() || Boolean(reason);
}

function renderSnapshot() {
  const snap = state.snap;
  if (!snap) return;

  pill('pill-xerj', 'xerj', snap.xerj_loaded);
  pill('pill-llama', 'llama', snap.llama_ok);
  KB.renderNotice(KB.activeNotice(snap.notice));
  renderModels(snap);

  $('status-left').textContent = t('status.left', { files: snap.corpus_files });
  const ctx = snap.llama_ctx != null ? t('ctx.known', { n: snap.llama_ctx }) : t('ctx.unknown');
  $('status-right').textContent = `${snap.current_label} · ${ctx}`;
  updateSend();
}

function renderSources() {
  const box = $('sources');
  $('source-count').textContent = t('sources.count', { n: state.sources.length });
  if (!state.sources.length) {
    box.innerHTML = `<p class="p-2.5 text-[11px] text-base-content/55">${esc(t('sources.empty'))}</p>`;
    return;
  }
  box.innerHTML = '';
  state.sources.forEach((hit, index) => {
    const selected = state.selected === index;
    const card = document.createElement('div');
    card.className = 'source-card';
    card.dataset.active = String(selected);
    card.innerHTML =
      `<button type="button" class="source-head">
         <span class="shrink-0 text-[10px] text-primary">[${index + 1}]</span>
         <span class="flex-1 truncate text-left text-[10.5px] ${selected ? 'text-primary' : 'text-base-content'}">${esc(clip(hit.location, 30))}</span>
         <span class="shrink-0 text-[9px] text-base-content/45">${Number(hit.score).toFixed(1)}</span>
       </button>
       <p class="text-[11px] leading-relaxed text-base-content/55">${esc(oneLine(hit.text, 420))}</p>
       <button type="button" class="source-open">${esc(t('source.open'))}</button>`;
    card.querySelector('.source-head').addEventListener('click', () => {
      state.selected = index;
      renderSources();
    });
    card.querySelector('.source-open').addEventListener('click', () => openSource(hit.path));
    box.appendChild(card);
  });
}

function renderWelcome() {
  const box = $('examples');
  box.innerHTML = '';
  for (const question of examples()) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'btn-chip';
    button.textContent = question;
    button.addEventListener('click', () => {
      $('input').value = question;
      autoGrow();
      updateSend();
      submit();
    });
    box.appendChild(button);
  }
}

function examples() {
  return [t('examples.a'), t('examples.b'), t('examples.c')];
}

/* ---------- 对话 ---------- */

function showChat() {
  $('welcome').classList.add('hidden');
  const messages = $('messages');
  messages.classList.remove('hidden');
  messages.classList.add('flex');
}

function scrollChat(force) {
  const chat = $('chat');
  const near = chat.scrollHeight - chat.scrollTop - chat.clientHeight < 140;
  if (force || near) chat.scrollTop = chat.scrollHeight;
}

function addUser(text) {
  showChat();
  const node = document.createElement('div');
  node.className = 'bubble-user';
  node.innerHTML = `<div class="text-[9.5px] text-base-content/50">${esc(t('msg.me'))}</div><div class="whitespace-pre-wrap break-words text-[13.5px] text-base-content">${esc(text)}</div>`;
  $('messages').appendChild(node);
  scrollChat(true);
}

function addAssistant() {
  showChat();
  const node = document.createElement('div');
  node.className = 'bubble-assistant';
  node.innerHTML =
    `<div class="text-[9.5px] text-primary">Milora</div>
     <div class="assistant-body break-words text-[13px]"></div>
     <div class="assistant-error hidden text-[11.5px] text-error"></div>
     <div class="assistant-cites flex flex-wrap items-center gap-1.5"></div>
     <div class="assistant-phase hidden text-[10.5px] text-base-content/45"></div>
     <div class="assistant-stats hidden text-[10px] text-base-content/45"></div>`;
  $('messages').appendChild(node);
  const message = {
    node,
    text: '',
    reasoning: '',
    error: null,
    hits: [],
    stats: null,
    phase: 'retrieving',
    phaseDetail: {},
    startedAt: performance.now(),
    streamStartedAt: null,
    ttftMs: null,
  };
  renderAssistant(message);
  scrollChat(true);
  return message;
}

function renderAssistant(message) {
  const body = message.node.querySelector('.assistant-body');
  const errorEl = message.node.querySelector('.assistant-error');
  const cites = message.node.querySelector('.assistant-cites');

  if (message.text.trim()) {
    body.innerHTML = renderMarkdown(message.text);
  } else if (message.error) {
    body.innerHTML = '';
  } else if (message.reasoning) {
    body.innerHTML = `<span class="text-[11px] text-base-content/55">${esc(t('msg.thinking'))}${esc(oneLine(message.reasoning, 240))}</span>`;
  } else {
    body.innerHTML = `<span class="text-[12.5px] text-base-content/55">${esc(statusText(message))}</span>`;
  }

  errorEl.textContent = message.error || '';
  errorEl.classList.toggle('hidden', !message.error);

  const phaseEl = message.node.querySelector('.assistant-phase');
  if (phaseEl) {
    const streaming =
      message.phase === 'streaming' && !message.stats && !message.error && Boolean(message.text.trim());
    phaseEl.textContent = streaming ? statusText(message) : '';
    phaseEl.classList.toggle('hidden', !streaming);
  }

  if (message.hits.length) {
    cites.innerHTML =
      message.hits.map((_, index) => `<button type="button" class="cite" data-i="${index}">[${index + 1}]</button>`).join('') +
      `<span class="text-[9.5px] text-base-content/45">${esc(t('cite.hint'))}</span>`;
  } else {
    cites.innerHTML = '';
  }

  const statsEl = message.node.querySelector('.assistant-stats');
  if (statsEl) {
    const line = formatStats(message.stats);
    statsEl.textContent = line;
    statsEl.classList.toggle('hidden', !line);
  }
  scrollChat(false);
}

/// 当前阶段的秒数（自本轮开始）。
function phaseSeconds(message) {
  return Math.max(0, (performance.now() - (message.startedAt || performance.now())) / 1000);
}

function fmtSeconds(seconds) {
  return seconds >= 10 ? `${seconds.toFixed(1)}s` : `${seconds.toFixed(2)}s`;
}

/// 粗略估算已生成 token 数（CJK≈1 token，其余约 4 字符≈1 token）。
function estimatedTokens(text) {
  let cjk = 0;
  for (const ch of text) {
    if (/[\u3400-\u9fff\uf900-\ufaff]/.test(ch)) cjk += 1;
  }
  const rest = Math.max(0, text.length - cjk);
  return cjk + Math.round(rest / 4);
}

/// 生成过程中的阶段提示文本。
function statusText(message) {
  const detail = message.phaseDetail || {};
  const phase = message.phase || 'retrieving';
  if (phase === 'retrieved') {
    return t('phase.retrieved', {
      n: detail.hits ?? 0,
      r: fmtSeconds((detail.retrieval_ms || 0) / 1000),
    });
  }
  if (phase === 'generating') {
    const base = t('phase.generating', { n: detail.passages ?? 0, v: fmtSeconds(phaseSeconds(message)) });
    return phaseSeconds(message) > 12 ? `${base} · ${t('phase.slow')}` : base;
  }
  if (phase === 'streaming') {
    const streamSec = Math.max(0.05, (performance.now() - (message.streamStartedAt || message.startedAt)) / 1000);
    const rate = estimatedTokens(message.text) / streamSec;
    return t('phase.streaming', { v: fmtSeconds((message.ttftMs || 0) / 1000), rate: rate.toFixed(1) });
  }
  return t('phase.retrieving', { v: fmtSeconds(phaseSeconds(message)) });
}

/// 每 200ms 刷新一次阶段秒表，直到该轮结束。
function startTicker(message) {
  stopTicker();
  state.tickerMessage = message;
  state.ticker = setInterval(() => {
    const active = state.tickerMessage;
    if (!active || active.stats || active.error) {
      stopTicker();
      return;
    }
    renderAssistant(active);
  }, 200);
}

function stopTicker() {
  if (state.ticker) {
    clearInterval(state.ticker);
    state.ticker = null;
  }
  state.tickerMessage = null;
}

/// 把一轮的统计对象格式化成一行小字；缺失项显示 `—`。
function formatStats(stats) {
  if (!stats) return '';
  const parts = [];
  const dur = (ms) => {
    const seconds = ms / 1000;
    return seconds >= 10 ? `${seconds.toFixed(1)}s` : `${seconds.toFixed(2)}s`;
  };
  const rate = (v) => (v >= 100 ? `${Math.round(v)} tok/s` : `${v.toFixed(1)} tok/s`);
  if (Number.isFinite(stats.elapsed_ms)) parts.push(t('stats.total', { v: dur(stats.elapsed_ms) }));
  if (Number.isFinite(stats.retrieval_ms)) parts.push(t('stats.retrieval', { v: dur(stats.retrieval_ms) }));
  if (Number.isFinite(stats.ttft_ms)) parts.push(t('stats.ttft', { v: dur(stats.ttft_ms) }));
  if (Number.isFinite(stats.output_tps)) parts.push(t('stats.output', { v: rate(stats.output_tps) }));
  if (Number.isFinite(stats.prompt_tps)) parts.push(t('stats.prompt', { v: rate(stats.prompt_tps) }));
  if (stats.total_tokens != null) {
    parts.push(
      t('stats.tokens', {
        p: stats.prompt_tokens ?? '—',
        c: stats.completion_tokens ?? '—',
        t: stats.total_tokens,
      }),
    );
  }
  return parts.join(' · ');
}

function handleEvent(event, data, message, token) {
  if (token !== state.requestSeq) return;
  let payload;
  try {
    payload = data ? JSON.parse(data) : {};
  } catch {
    return;
  }

  if (event === 'session') {
    if (payload.id) {
      state.sessionId = payload.id;
      const existing = state.chats.find((chat) => chat.id === payload.id);
      if (existing && payload.title) existing.title = payload.title;
      if (!existing) {
        state.chats.unshift({
          id: payload.id,
          title: payload.title || t('chat.untitled'),
          updated_at: Date.now(),
          messages: 2,
        });
      }
      renderHistory();
    }
  } else if (event === 'sources') {
    state.sources = Array.isArray(payload) ? payload : [];
    state.selected = state.sources.length ? 0 : null;
    message.hits = state.sources;
    renderSources();
    renderAssistant(message);
  } else if (event === 'status') {
    message.phase = payload.phase || message.phase;
    message.phaseDetail = payload.detail || {};
    if (message.phase === 'streaming') {
      message.streamStartedAt = performance.now();
      message.ttftMs = message.phaseDetail.ttft_ms ?? null;
    }
    renderAssistant(message);
  } else if (event === 'delta') {
    message.text += payload.content || '';
    message.reasoning += payload.reasoning || '';
    renderAssistant(message);
  } else if (event === 'done') {
    if (payload.stats) message.stats = payload.stats;
    stopTicker();
    renderAssistant(message);
  } else if (event === 'error') {
    message.error = payload.message || t('msg.unknown');
    stopTicker();
    renderAssistant(message);
  }
}

async function submit() {
  if (state.streaming) return;
  const snap = state.snap;
  const input = $('input');
  const question = input.value.trim();
  if (!question) return;
  const blocked = chatBlock(snap);
  if (blocked) {
    renderComposerHint(blocked);
    return;
  }

  input.value = '';
  autoGrow();
  updateSend();

  const token = ++state.requestSeq;
  const controller = new AbortController();
  state.controller = controller;
  state.streaming = true;
  addUser(question);
  const message = addAssistant();
  message.token = token;
  startTicker(message);
  state.sources = [];
  state.selected = null;
  renderSources();
  updateSend();
  renderModels(snap);

  let failed = false;
  try {
    const response = await fetch('/api/chat', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ question, session_id: state.sessionId }),
      signal: controller.signal,
    });
    if (!response.ok || !response.body) throw new Error(`HTTP ${response.status}`);

    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    let currentEvent = null;

    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });

      let newline;
      while ((newline = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, newline).replace(/\r$/, '');
        buffer = buffer.slice(newline + 1);
        if (!line || line.startsWith(':')) continue;
        if (line.startsWith('event:')) {
          currentEvent = line.slice(6).trim();
          continue;
        }
        if (!line.startsWith('data:')) continue;
        handleEvent(currentEvent, line.slice(5).trim(), message, token);
      }
    }
  } catch (error) {
    if (token !== state.requestSeq) return;
    if (error.name === 'AbortError') {
      if (!message.text.trim()) message.error = t('msg.stopped');
    } else {
      message.error = String(error.message || error);
      failed = true;
    }
    renderAssistant(message);
  } finally {
    // 新建会话 / 切换历史可能已经让旧请求失效，不能用旧请求的状态覆盖新页面。
    if (token !== state.requestSeq) return;
    stopTicker();
    state.streaming = false;
    if (state.controller === controller) state.controller = null;
    if (!message.text.trim() && !message.error) message.error = t('msg.empty');
    renderAssistant(message);
    if (message.error && failed) KB.flashNotice(message.error);
    if (state.snap) renderModels(state.snap);
    updateSend();
    pollState();
    fetchChats();
  }
}

function stop() {
  if (state.controller) state.controller.abort();
}

/// 让当前请求失效：即使旧请求稍后才结束，也不能再改新页面的状态。
function abortStream() {
  state.requestSeq += 1;
  stopTicker();
  if (state.controller) state.controller.abort();
  state.controller = null;
  state.streaming = false;
  if (state.snap) renderModels(state.snap);
}

function resetView() {
  stopTicker();
  state.sources = [];
  state.selected = null;
  setDrawer(false);
  $('messages').innerHTML = '';
  $('messages').classList.add('hidden');
  $('messages').classList.remove('flex');
  $('welcome').classList.remove('hidden');
  renderSources();
}

function newChat() {
  abortStream();
  state.sessionId = null;
  const input = $('input');
  input.value = '';
  autoGrow();
  resetView();
  updateSend();
  renderHistory();
  input.focus();
}

async function clearChat() {
  const id = state.sessionId;
  abortStream();
  state.sessionId = null;
  resetView();
  updateSend();
  if (id) {
    try {
      await fetch(`/api/chats/${encodeURIComponent(id)}`, { method: 'DELETE' });
    } catch {
      /* 忽略 */
    }
  }
  await fetchChats();
  renderHistory();
}

async function fetchChats() {
  try {
    const data = await KB.apiGet('/api/chats');
    if (Array.isArray(data.chats)) {
      state.chats = data.chats;
      renderHistory();
    }
  } catch {
    /* 服务尚未就绪 */
  }
}

async function deleteChat(id) {
  if (state.sessionId === id) {
    abortStream();
    state.sessionId = null;
    resetView();
    updateSend();
  }
  try {
    await fetch(`/api/chats/${encodeURIComponent(id)}`, { method: 'DELETE' });
  } catch {
    /* 忽略 */
  }
  await fetchChats();
  updateSend();
}

function historyBucket(ms) {
  const now = new Date();
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const time = Number(ms) || 0;
  if (time >= start) return 'today';
  if (time >= start - 86400000) return 'yesterday';
  if (time >= start - 7 * 86400000) return 'week';
  return 'earlier';
}

function historyItem(chat) {
  const item = document.createElement('div');
  item.className = 'history-item';
  item.dataset.active = String(chat.id === state.sessionId);
  const title = chat.title || t('chat.untitled');
  item.innerHTML =
    `<button type="button" class="history-main">
       <span class="history-title">${esc(title)}</span>
       <span class="history-meta">${esc(fmtTime(chat.updated_at))} · ${Number(chat.messages) || 0}</span>
     </button>
     <button type="button" class="history-delete" title="${esc(t('chat.deleteTitle'))}" aria-label="${esc(t('chat.deleteTitle'))}">×</button>`;
  item.querySelector('.history-main').addEventListener('click', () => loadChat(chat.id));
  item.querySelector('.history-delete').addEventListener('click', (event) => {
    event.stopPropagation();
    deleteChat(chat.id);
  });
  return item;
}

function renderHistory() {
  const box = $('chat-history');
  if (!box) return;
  box.innerHTML = '';
  if (!state.chats.length) {
    box.innerHTML = `<p class="history-empty">${esc(t('chat.empty'))}</p>`;
    return;
  }
  const groups = new Map([
    ['today', []],
    ['yesterday', []],
    ['week', []],
    ['earlier', []],
  ]);
  for (const chat of state.chats) {
    const bucket = groups.get(historyBucket(chat.updated_at));
    if (bucket) bucket.push(chat);
  }
  for (const [key, chats] of groups) {
    if (!chats.length) continue;
    const head = document.createElement('div');
    head.className = 'history-group';
    head.textContent = t(`history.${key}`);
    box.appendChild(head);
    for (const chat of chats) box.appendChild(historyItem(chat));
  }
}

async function loadChat(id) {
  abortStream();
  const token = state.requestSeq;
  try {
    const data = await KB.apiGet(`/api/chats/${encodeURIComponent(id)}`);
    if (token !== state.requestSeq) return;
    if (!data.ok || !data.chat) return;
    state.sessionId = data.chat.id;
    const input = $('input');
    input.value = '';
    autoGrow();
    resetView();
    for (const message of data.chat.messages) {
      if (message.role === 'user') {
        addUser(message.content);
      } else {
        const node = addAssistant();
        node.text = message.content;
        node.stats = message.stats || null;
        renderAssistant(node);
      }
    }
    if (data.chat.messages.length) showChat();
    renderHistory();
    updateSend();
    scrollChat(true);
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

/* ---------- 抽屉与侧栏 ---------- */

function setDrawer(open) {
  state.drawerOpen = Boolean(open);
  const drawer = $('sources-drawer');
  if (drawer) drawer.dataset.open = String(state.drawerOpen);
}

function setSidebar(collapsed) {
  const sidebar = $('sidebar');
  if (sidebar) sidebar.dataset.collapsed = String(collapsed);
  try {
    localStorage.setItem(SIDEBAR_KEY, collapsed ? 'closed' : 'open');
  } catch {
    /* 隐私模式忽略 */
  }
}

function restoreSidebar() {
  let collapsed = false;
  try {
    collapsed = localStorage.getItem(SIDEBAR_KEY) === 'closed';
  } catch {
    /* 隐私模式忽略 */
  }
  setSidebar(collapsed);
}

/* ---------- 动作 ---------- */

async function selectModel(id) {
  try {
    const data = await KB.apiPost('/api/models/select', { id });
    if (!data.ok) {
      if (data.error) KB.flashNotice(data.error);
      return;
    }
    if (data.status === 'busy') KB.showNotice(t('model.busy'), true);
    pollState();
  } catch (error) {
    KB.flashNotice(String(error.message || error));
  }
}

function openSource(path) {
  fetch('/api/source/open', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path }),
  }).catch(() => {});
}

/* ---------- 快捷键 ---------- */

function cycleSource(step) {
  if (!state.sources.length) return;
  const current = state.selected == null ? -1 : state.selected;
  state.selected = (current + step + state.sources.length) % state.sources.length;
  setDrawer(true);
  renderSources();
  const card = $('sources').children[state.selected];
  if (card) card.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

function openSelectedSource() {
  if (state.selected == null) return;
  const hit = state.sources[state.selected];
  if (hit) openSource(hit.path);
}

function stepChat(step) {
  if (!state.chats.length) return;
  let index = state.chats.findIndex((chat) => chat.id === state.sessionId);
  if (index < 0) index = step > 0 ? -1 : 0;
  const next = Math.min(state.chats.length - 1, Math.max(0, index + step));
  if (next === index && state.sessionId) return;
  loadChat(state.chats[next].id);
}

function focusExamples() {
  if ($('welcome').classList.contains('hidden')) return;
  const first = $('examples').querySelector('.btn-chip');
  if (first) first.focus();
}

function modelRows() {
  return Array.from(($('model-menu') || document).querySelectorAll('.model-row')).filter(
    (row) => !row.disabled,
  );
}

function openModelMenu() {
  const button = $('model-button');
  if (button) button.focus();
  // 下拉内容在 focus-within 之前是隐藏的，先聚焦按钮让菜单显示，再聚焦第一项。
  const focusRow = () => {
    const first = modelRows()[0];
    if (first) first.focus();
  };
  if (button) requestAnimationFrame(focusRow);
  else focusRow();
}

function wireModelKeys() {
  const menu = $('model-menu');
  if (!menu || !menu.parentElement) return;
  menu.parentElement.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const rows = modelRows();
    if (!rows.length) return;
    event.preventDefault();
    event.stopPropagation();
    const current = rows.indexOf(document.activeElement);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    const next = current < 0 ? 0 : (current + step + rows.length) % rows.length;
    rows[next].focus();
  });
}

KB.registerShortcuts('chat', [
  { combo: 'alt+n', labelKey: 'shortcuts.newChat', run: newChat },
  {
    combo: 'alt+b',
    labelKey: 'shortcuts.sidebar',
    run: () => setSidebar($('sidebar').dataset.collapsed !== 'true'),
  },
  { combo: 'alt+s', labelKey: 'shortcuts.sources', run: () => setDrawer(!state.drawerOpen) },
  { combo: 'alt+m', labelKey: 'shortcuts.model', run: openModelMenu },
  { combo: 'alt+[', labelKey: 'shortcuts.sourcePrev', run: () => cycleSource(-1) },
  { combo: 'alt+]', labelKey: 'shortcuts.sourceNext', run: () => cycleSource(1) },
  { combo: 'alt+o', labelKey: 'shortcuts.sourceOpen', run: openSelectedSource },
  { combo: 'alt+arrowup', labelKey: 'shortcuts.chatPrev', run: () => stepChat(-1), repeat: true },
  { combo: 'alt+arrowdown', labelKey: 'shortcuts.chatNext', run: () => stepChat(1), repeat: true },
  { combo: 'alt+e', labelKey: 'shortcuts.examples', run: focusExamples },
  { combo: 'enter', labelKey: 'shortcuts.send', docOnly: true },
  { combo: 'shift+enter', labelKey: 'shortcuts.newline', docOnly: true },
]);

KB.setTask({ isRunning: () => state.streaming, stop: () => stop() });

KB.onEscape(() => {
  const active = document.activeElement;
  if (
    active &&
    (active.id === 'model-button' ||
      active.id === 'model-menu' ||
      (active.closest && active.closest('#model-menu')))
  ) {
    active.blur();
    return true;
  }
  if (state.drawerOpen) {
    setDrawer(false);
    return true;
  }
  return false;
});

function nextPollDelay() {
  const snap = state.snap;
  if (!snap) return 800;
  if (snap.switching || !snap.llama_ok || !snap.xerj_loaded) return 800;
  if (snap.index && snap.index.running) return 1000;
  return 3000;
}

function schedulePoll() {
  if (state.pollTimer) clearTimeout(state.pollTimer);
  state.pollTimer = setTimeout(async () => {
    state.pollTimer = null;
    await pollState();
    schedulePoll();
  }, nextPollDelay());
}

async function pollState() {
  if (state.polling) return;
  state.polling = true;
  try {
    const response = await fetch('/api/state');
    if (!response.ok) return;
    state.snap = await response.json();
    renderSnapshot();
  } catch {
    /* 服务尚未就绪 */
  } finally {
    state.polling = false;
  }
}

/* ---------- 输入 ---------- */

function autoGrow() {
  const input = $('input');
  input.style.height = 'auto';
  input.style.height = `${Math.min(input.scrollHeight, 160)}px`;
}

/* ---------- 初始化 ---------- */

KB.init();
KB.setRefresh(() => {
  renderWelcome();
  renderSources();
  renderSnapshot();
  renderHistory();
  updateSend();
});

$('send').addEventListener('click', () => {
  if (state.streaming) stop();
  else submit();
});
$('input').addEventListener('input', () => {
  autoGrow();
  updateSend();
});
$('input').addEventListener('keydown', (event) => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault();
    submit();
  }
});
$('clear')?.addEventListener('click', clearChat);
$('chat-new').addEventListener('click', newChat);
$('sidebar-toggle').addEventListener('click', () => {
  setSidebar($('sidebar').dataset.collapsed !== 'true');
});
$('sources-toggle').addEventListener('click', () => setDrawer(!state.drawerOpen));
$('sources-close').addEventListener('click', () => setDrawer(false));
$('messages').addEventListener('click', (event) => {
  const button = event.target.closest('.cite');
  if (!button) return;
  state.selected = Number(button.dataset.i);
  setDrawer(true);
  renderSources();
  const card = $('sources').children[state.selected];
  if (card) card.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
});

restoreSidebar();
wireModelKeys();
setDrawer(false);
renderWelcome();
renderSources();
renderHistory();
updateSend();
autoGrow();
pollState();
schedulePoll();

// 恢复最近一次对话，历史列表由服务端数据库提供。
(async () => {
  await fetchChats();
  if (!state.sessionId && state.chats.length) loadChat(state.chats[0].id);
})();
