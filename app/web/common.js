'use strict';

/* 两个页面共享的词典、主题、语言与工具函数。 */
const KB = (() => {
  const $ = (id) => document.getElementById(id);

  /* ---------- 快捷键 ---------- */

  const SHORTCUTS = [];
  let shortcutScope = 'global';
  let taskHandlers = null;
  let escapeHandler = null;

  function isEditable(target) {
    return Boolean(
      target &&
        target.closest &&
        target.closest('input, textarea, select, [contenteditable="true"], [contenteditable=""]'),
    );
  }

  /// 组合键统一成 `alt+n` / `shift+enter` / `?` 这样的字符串。
  /// 可打印字符直接用 `event.key`，避免不同键盘布局下 `Shift+1` 变成 `!` 的问题。
  function comboOf(event) {
    const parts = [];
    if (event.ctrlKey) parts.push('ctrl');
    if (event.altKey) parts.push('alt');
    if (event.metaKey) parts.push('meta');
    const key = String(event.key || '').toLowerCase();
    if (event.shiftKey && key.length > 1) parts.push('shift');
    parts.push(key);
    return parts.join('+');
  }

  function prettyCombo(combo) {
    if (!combo) return '';
    return String(combo)
      .split('+')
      .map((part) => {
        if (part === 'alt') return 'Alt';
        if (part === 'ctrl') return 'Ctrl';
        if (part === 'meta') return 'Meta';
        if (part === 'shift') return 'Shift';
        if (part === 'arrowup') return '↑';
        if (part === 'arrowdown') return '↓';
        if (part === 'arrowleft') return '←';
        if (part === 'arrowright') return '→';
        if (part === 'enter') return 'Enter';
        if (part === 'escape') return 'Esc';
        if (part === 'delete') return 'Delete';
        if (part.length === 1) return part.toUpperCase();
        return part.charAt(0).toUpperCase() + part.slice(1);
      })
      .join(' + ');
  }

  function matchesCombo(item, combo) {
    return Array.isArray(item.combo) ? item.combo.includes(combo) : item.combo === combo;
  }

  function registerShortcuts(scope, list) {
    for (const item of list) SHORTCUTS.push({ scope, repeat: false, ...item });
  }

  /// 页面注册自己的“停止当前任务”，供 Alt+X 调用。
  function setTask(handlers) {
    taskHandlers = handlers && typeof handlers.isRunning === 'function' ? handlers : null;
  }

  /// 页面注册 Esc 的额外层级（例如来源抽屉、模型菜单）。
  function onEscape(fn) {
    escapeHandler = typeof fn === 'function' ? fn : null;
  }

  function closeLayers() {
    // 原生 <dialog> 自己处理 Esc，交给浏览器关闭。
    if (document.querySelector('dialog[open]')) return false;

    let closed = false;
    for (const dropdown of document.querySelectorAll('details.dropdown[open]')) {
      dropdown.open = false;
      closed = true;
    }
    if (closed) {
      if (document.activeElement && document.activeElement.closest('details.dropdown')) {
        document.activeElement.blur();
      }
      return true;
    }

    if (escapeHandler && escapeHandler()) return true;

    const notice = $('notice');
    if (notice && !notice.classList.contains('hidden')) {
      const button = $('notice-close');
      if (button) button.click();
      return true;
    }
    return false;
  }

  function onShortcutKey(event) {
    if (event.defaultPrevented) return;
    if (event.isComposing || event.keyCode === 229) return;

    if (event.key === 'Escape' && !event.ctrlKey && !event.altKey && !event.metaKey) {
      if (closeLayers()) event.preventDefault();
      return;
    }

    if (document.querySelector('dialog[open]')) return;

    const combo = comboOf(event);
    const editable = isEditable(event.target);
    const plain = !event.altKey && !event.ctrlKey && !event.metaKey;
    for (const item of SHORTCUTS) {
      if (item.docOnly) continue;
      if (item.scope !== 'global' && item.scope !== shortcutScope) continue;
      if (!matchesCombo(item, combo)) continue;
      if (item.when && !item.when()) continue;
      if (editable && plain && !item.allowInInput) continue;
      if (event.repeat && !item.repeat) {
        event.preventDefault();
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      item.run(event);
      return;
    }
  }

  function initShortcuts() {
    shortcutScope =
      document.body.dataset.page ||
      (location.pathname.replace(/\/+$/, '') === '/library' ? 'library' : 'chat');
    document.addEventListener('keydown', onShortcutKey, true);
  }

  function togglePage() {
    const path = location.pathname.replace(/\/+$/, '');
    if (path === '' || path === '/') location.assign('/library');
    else if (path === '/library') location.assign('/settings');
    else location.assign('/');
  }

  function openSettings() {
    location.assign('/settings');
  }

  function focusPrimary() {
    const el = $('corpus-search') || $('input');
    if (!el) return;
    el.focus();
    if (el.tagName === 'INPUT' && el.select) el.select();
  }

  function cycleTheme() {
    const index = THEMES.indexOf(state.theme);
    setTheme(THEMES[(index + 1) % THEMES.length]);
  }

  function ensureHelpDialog() {
    let dialog = $('shortcuts-modal');
    if (dialog) return dialog;
    dialog = document.createElement('dialog');
    dialog.id = 'shortcuts-modal';
    dialog.className = 'modal';
    dialog.innerHTML =
      `<div class="modal-box w-11/12 max-w-xl bg-base-200">
         <div class="flex items-center justify-between gap-2">
           <h3 class="text-[15px] font-semibold" data-shortcuts-title></h3>
           <button type="button" id="shortcuts-close" class="btn btn-ghost btn-sm px-1.5 font-normal text-[15px]">×</button>
         </div>
         <p class="mt-1 text-[11px] leading-relaxed text-base-content/55" data-shortcuts-hint></p>
         <div id="shortcuts-body" class="shortcut-list mt-3 max-h-[65vh] overflow-y-auto pr-1"></div>
       </div>
       <form method="dialog" class="modal-backdrop"><button>close</button></form>`;
    document.body.appendChild(dialog);
    dialog.querySelector('#shortcuts-close').addEventListener('click', () => dialog.close());
    return dialog;
  }

  function renderShortcutHelp() {
    const dialog = ensureHelpDialog();
    const title = dialog.querySelector('[data-shortcuts-title]');
    if (title) title.textContent = t('shortcuts.title');
    const hint = dialog.querySelector('[data-shortcuts-hint]');
    if (hint) hint.textContent = t('shortcuts.hint');
    const close = dialog.querySelector('#shortcuts-close');
    if (close) {
      close.title = t('shortcuts.close');
      close.setAttribute('aria-label', t('shortcuts.close'));
    }

    const scopes = ['global'];
    if (shortcutScope !== 'global') scopes.push(shortcutScope);
    const body = dialog.querySelector('#shortcuts-body');
    if (!body) return;
    body.innerHTML = scopes
      .map((scope) => {
        const items = SHORTCUTS.filter((item) => item.scope === scope);
        if (!items.length) return '';
        const labelKey = scope === 'global' ? 'shortcuts.global' : `shortcuts.${scope}`;
        const rows = items
          .map((item) => {
            const keys =
              item.keys ||
              (Array.isArray(item.combo)
                ? item.combo.map(prettyCombo).join(' / ')
                : prettyCombo(item.combo));
            const keyHtml = keys
              .split(' / ')
              .map((part) => `<kbd class="shortcut-key">${esc(part)}</kbd>`)
              .join('<span class="text-[9px] text-base-content/35">/</span>');
            return `<div class="shortcut-row"><span>${esc(t(item.labelKey))}</span><span class="shortcut-keys">${keyHtml}</span></div>`;
          })
          .join('');
        return `<section><div class="shortcut-group-title">${esc(t(labelKey))}</div>${rows}</section>`;
      })
      .join('');
  }

  function openShortcuts() {
    renderShortcutHelp();
    const dialog = ensureHelpDialog();
    if (!dialog.open) dialog.showModal();
  }

  const STR = {
    zh: {
      'app.title': 'Milora 知识库',
      'app.subtitle': '私有文档问答 · 完全离线',
      'app.quitTitle': '退出 Milora',
      'app.quitBody': '退出后本地服务会停止，确定退出吗？',
      'app.quitDone': 'Milora 已退出，可以关闭此页面。',
      'library.title': 'Milora 知识库',
      'library.subtitle': '浏览资料，维护知识库',
      'nav.chat': '对话',
      'nav.library': '知识库',
      'nav.settings': '设置',
      'sidebar.toggle': '收起 / 展开历史',
      clear: '清空对话',
      'section.models': '模型',
      'section.history': '历史对话',
      'history.today': '今天',
      'history.yesterday': '昨天',
      'history.week': '最近 7 天',
      'history.earlier': '更早',
      'chat.new': '新对话',
      'chat.empty': '还没有历史对话',
      'chat.untitled': '未命名对话',
      'chat.deleteTitle': '删除该对话',
      'chat.connecting': '正在连接本地服务…',
      'chat.xerj': '检索服务初始化中…',
      'chat.llama': '本地模型启动中…',
      'chat.downloadingModel': '正在下载本地模型，完成后会自动加载…',
      'chat.switching': '正在切换模型…',
      'chat.rebuild': '知识库正在重建，暂时无法提问',
      'chat.index': '知识库索引尚未就绪',
      'chat.emptyCorpus': '知识库为空，先导入资料',
      'chat.switchBlocked': '回答进行中，请先停止或等待完成再切换模型',
      'chat.indexUpdating': '知识库正在增量更新，新内容可能暂时搜不到',
      'section.corpus': '资料',
      'section.index': '知识库状态',
      'section.documents': '文档',
      'section.preview': '预览',
      'section.sources': '来源',
      'section.watch': '关联目录',
      'watch.add': '关联目录',
      'watch.addTitle': '关联本地目录',
      'watch.hint': '关联后，目录里的文件会自动同步到知识库；源目录只读，不会被修改。',
      'watch.pathPlaceholder': '例如：D:\\资料\\合同',
      'watch.pick': '选择文件夹…',
      'watch.inputPath': '输入路径…',
      'watch.empty': '还没有关联目录',
      'watch.local': '本地知识库',
      'watch.linked': '关联目录',
      'watch.files': '{n} 个文件',
      'watch.remove': '移除',
      'watch.removeTitle': '移除关联目录',
      'watch.removeBody': '移除「{name}」的关联？只会从知识库中移除，不会删除源目录里的文件。',
      'watch.added': '已关联 {name}，正在同步知识库',
      'watch.removed': '已移除 {name} 的关联',
      'watch.status.ok': '正常',
      'watch.status.syncing': '同步中',
      'watch.status.unavailable': '目录不可用',
      'watch.readonly': '只读',
      'index.build': '更新知识库',
      'index.rebuild': '重新整理',
      'index.running': '正在更新',
      'index.cancel': '取消',
      'index.empty': '更新过程会显示在这里',
      'index.idle': '还没有内容',
      'index.ok': '已是最新',
      'index.failed': '更新失败',
      'index.cancelled': '已取消',
      'index.last': '上次更新 {time}',
      'index.elapsed': '已用 {s}s',
      'index.records': '{n} 段内容',
      'index.duration': '{s}s',
      'index.showLog': '查看详情',
      'index.hideLog': '隐藏详情',
      'index.warn': '{n} 个文件需要注意',
      'index.warnTitle': '部分内容没能加入',
      'index.rebuildTitle': '重新整理知识库',
      'index.rebuildBody': '会先清空现有内容再重新读取全部文档，整理期间暂时无法搜索。要继续吗？',
      'index.scanTitle': '文件比较大',
      'index.scanBody': '这些文件比较大，后面的内容可能暂时搜不到。仍要继续吗？',
      'index.scanContinue': '继续更新',
      'index.emptyCorpus': '知识库还是空的，先导入一些文档',
      'index.notReady': '检索服务还在启动，请稍候再试',
      'index.needsRebuild': '资料有变化，建议更新一下',
      'import.menu': '导入',
      'import.hint': '保存到知识库',
      'import.text': '粘贴文本',
      'import.files': '导入文件',
      'import.dir': '导入目录',
      'import.title': '导入文本',
      'import.name': '标题',
      'import.namePlaceholder': '例如：项目笔记',
      'import.content': '正文',
      'import.contentPlaceholder': '粘贴 Markdown 或纯文本…',
      'import.cancel': '取消',
      'import.confirm': '导入',
      'import.none': '没有可导入的文件',
      'import.uploading': '正在导入 {done}/{total}…',
      'import.done': '已导入 {n} 个文件{renamed}，正在更新知识库',
      'import.renamed': '（{n} 个重名已改名）',
      'import.partial': '已导入 {n} 个文件，{failed} 个失败：{error}',
      'import.failed': '导入失败：{error}',
      'import.indexLater': '已导入 {n} 个文件；正在更新知识库，完成后即可搜索',
      'import.emptyText': '请填写标题和正文',
      'corpus.manage': '管理',
      'corpus.files': '{n} 个文件',
      'corpus.pending': '待更新',
      'corpus.indexed': '已加入',
      'corpus.search': '搜索文件…',
      'corpus.empty': '还没有文档，先导入一些资料。',
      'corpus.none': '没有匹配的文件',
      'corpus.import': '导入',
      'corpus.delete': '删除',
      'corpus.rename': '重命名',
      'corpus.open': '打开',
      'corpus.size': '大小',
      'corpus.modified': '修改时间',
      'corpus.total': '{n} 个文件 · {size}',
      'corpus.deleteTitle': '删除文件',
      'corpus.deleteBody': '确定删除「{name}」？删除后将从知识库中移除。',
      'corpus.deleteFolderTitle': '删除文件夹',
      'corpus.deleteFolderBody': '确定删除「{name}」及其中的 {n} 个文件？删除后将从知识库中移除。',
      'corpus.deleteDone': '已删除 {name}，正在更新知识库',
      'corpus.renameTitle': '重命名',
      'corpus.renameLabel': '新文件名',
      'corpus.renameDone': '已重命名为 {name}，正在更新知识库',
      'corpus.previewEmpty': '选择一个文件查看预览。',
      'corpus.previewBinary': '该格式不支持在这里预览，请用系统程序打开。',
      'corpus.previewTruncated': '文件较大，只显示开头一部分。',
      'corpus.previewLoading': '正在加载…',
      'corpus.previewFailed': '预览失败：{error}',
      'corpus.previewTabs': '预览切换',
      'corpus.tabImage': '图片',
      'corpus.tabOcr': '识别文字',
      'corpus.ocrEmpty': '还没有识别出文字。如果图片刚导入，可以等索引完成后再打开预览。',
      'corpus.status.failed': '转换失败',
      'corpus.status.needsOcr': '待识别',
      'corpus.status.ocrMissing': '识别组件缺失',
      'corpus.status.ocrEmpty': '未识别到文字',
      'corpus.status.pdfOcrMissing': '识别组件缺失',
      'corpus.status.pdfOcrEmpty': '未识别到文字',
      'corpus.status.pdfOcrFailed': '识别失败',
      'corpus.status.pdfCorrupt': 'PDF 损坏',
      'corpus.status.pdfTooManyPages': '页数过多',
      'corpus.status.pdfLocked': '已加密',
      'corpus.pdfPending': '扫描版 PDF 正在后台识别，完成后打开即可查看文字版；这里先显示原文。',
      'corpus.pdfMissing': 'PDF 识别组件缺失（models/pdfium 或 models/ocr），暂时无法提取文字。',
      'corpus.pdfTooMany': 'PDF 页数超过识别上限，暂不提取文字。',
      'corpus.pdfLocked': 'PDF 已加密，无法提取文字。',
      'corpus.pdfFailed': 'PDF 暂时无法提取文字，请稍后重试。',
      'corpus.pdfCorrupt': 'PDF 结构损坏或不是有效的 PDF，无法提取文字。',
      'welcome.title': '问点关于这份资料的问题',
      'welcome.body': '答案只来自你导入的文档，并在句末标注来源编号。',
      'input.placeholder': '输入问题，Enter 发送…',
      send: '发送',
      stop: '停止',
      'sources.empty': '回答后，这里会显示引用到的原文。',
      'sources.close': '关闭',
      'source.open': '打开文件',
      'cite.hint': '点击编号查看来源',
      'model.select': '模型',
      'model.switching': '切换中…',
      'model.downloading': '下载中 {pct}%',
      'model.busy': '正在下载其他模型，请稍候',
      'model.active': '使用中',
      'model.installed': '已安装',
      'model.missing': '未下载',
      'ctx.short': '上下文',
      'ctx.known': '{n} 上下文',
      'ctx.unknown': '上下文未知',
      'kb.meta': '{files} 个文件',
      'status.left': '知识库 · {files} 个文件',
      'sources.count': '{n} 条',
      'msg.me': '我',
      'msg.thinking': '思考：',
      'msg.retrieving': '检索资料中…',
      'msg.unknown': '未知错误',
      'msg.wait': '本地模型还在启动，请稍候',
      'msg.stopped': '已停止',
      'msg.empty': '模型没有返回内容',
      'stats.total': '总耗时 {v}',
      'stats.retrieval': '检索 {v}',
      'stats.ttft': '首字 {v}',
      'stats.output': '输出 {v}',
      'stats.prompt': '预填 {v}',
      'stats.tokens': '输入 {p} / 输出 {c} / 合计 {t} tok',
      'phase.retrieving': '检索资料中… {v}',
      'phase.retrieved': '检索完成 {r} · 已找到 {n} 条资料',
      'phase.generating': '已找到 {n} 条资料，正在生成… {v}',
      'phase.slow': '上下文较长，模型仍在处理…',
      'phase.streaming': '首字 {v} · 生成中… {rate} tok/s',
      'theme.title': '切换皮肤',
      theme: '主题',
      'theme.milora': 'Milora 暗夜',
      'theme.light': '明亮',
      'theme.nord': '北欧',
      'theme.dracula': '吸血鬼',
      'theme.sunset': '落日',
      'theme.forest': '森林',
      'lang.title': 'Switch to English',
      'examples.a': '这份资料主要讲了什么？',
      'examples.b': '有哪些关键结论？',
      'examples.c': '怎么快速上手？',
      'shortcuts.open': '快捷键帮助',
      'shortcuts.title': '键盘快捷键',
      'shortcuts.hint': '当前页面可用的快捷键，按 Esc 关闭。',
      'shortcuts.global': '通用',
      'shortcuts.chat': '对话',
      'shortcuts.library': '知识库',
      'shortcuts.close': '关闭',
      'shortcuts.help': '打开快捷键帮助',
      'shortcuts.focus': '聚焦输入框 / 搜索框',
      'shortcuts.page': '切换页面（对话 / 知识库 / 设置）',
      'shortcuts.settings': '打开设置页',
      'shortcuts.theme': '切换主题',
      'shortcuts.lang': '切换中文 / English',
      'shortcuts.stop': '停止生成 / 取消索引',
      'shortcuts.escape': '关闭下拉、抽屉或提示',
      'shortcuts.newChat': '新对话',
      'shortcuts.sidebar': '收起 / 展开历史',
      'shortcuts.sources': '展开 / 收起来源',
      'shortcuts.model': '打开模型菜单（↑↓ 选择）',
      'shortcuts.sourcePrev': '上一个来源',
      'shortcuts.sourceNext': '下一个来源',
      'shortcuts.sourceOpen': '用系统程序打开当前来源',
      'shortcuts.chatPrev': '上一条历史会话',
      'shortcuts.chatNext': '下一条历史会话',
      'shortcuts.examples': '聚焦示例问题',
      'shortcuts.send': '发送',
      'shortcuts.newline': '换行',
      'shortcuts.search': '搜索文件',
      'shortcuts.importText': '粘贴文本导入',
      'shortcuts.importFiles': '导入文件',
      'shortcuts.importDir': '导入目录',
      'shortcuts.watch': '关联本地目录（↑↓ 选择）',
      'shortcuts.index': '更新知识库',
      'shortcuts.rebuild': '重新整理知识库',
      'shortcuts.log': '展开 / 收起索引日志',
      'shortcuts.openExternal': '用系统程序打开当前预览',
      'shortcuts.rename': '重命名',
      'shortcuts.delete': '删除',
      'shortcuts.tabPrev': '图片页签：上一个',
      'shortcuts.tabNext': '图片页签：下一个',
      'shortcuts.treeNav': '在文档树中移动',
      'shortcuts.treeExpand': '折叠 / 展开文件夹',
      'shortcuts.openPreview': '打开预览',
      'shortcuts.watchRemove': '移除关联目录',
      'corpus.readonlyAction': '关联目录中的文件只读，请在源目录操作',
      'settings.title': 'Milora 设置',
      'settings.subtitle': '调整服务、检索与识别参数',
      'settings.loading': '正在读取配置…',
      'settings.save': '保存',
      'settings.saving': '保存中…',
      'settings.saved': '已保存',
      'settings.savedPending': '已保存，{n} 项需要重启后生效',
      'settings.saveFailed': '保存失败：{v}',
      'settings.loadFailed': '读取配置失败：{v}',
      'settings.resetAll': '恢复全部默认',
      'settings.resetAllConfirm': '恢复全部默认？网页保存的所有配置都会被删除，回到 kb.toml 或内置默认值。',
      'settings.resetDone': '已恢复默认',
      'settings.resetField': '恢复此字段默认',
      'settings.resetFieldUnsaved': '恢复此字段默认会丢弃其他未保存的修改，继续？',
      'settings.restartNow': '立即重启',
      'settings.restarting': '正在重启…',
      'settings.restartFailed': '重启失败：{v}',
      'settings.pending': '{n} 项配置需要重启后生效：{keys}',
      'settings.pendingBadge': '待重启',
      'settings.restartBadge': '重启后生效',
      'settings.restartNote': '路径和端口修改后需要重启',
      'settings.dirty': '{n} 项未保存',
      'settings.dirtyOne': '未保存',
      'settings.unsaved': '有未保存的修改，确定离开？',
      'settings.source.custom': '已自定义',
      'settings.source.toml': 'kb.toml',
      'settings.source.default': '内置默认',
      'settings.pick': '选择…',
      'settings.optionalEmpty': '留空表示自动',
      'settings.fallback': '默认：{v}',
      'settings.on': '已开启',
      'settings.off': '已关闭',
      'settings.info': '关于',
      'settings.rootPath': '程序目录',
      'settings.dbPath': '数据库',
      'settings.dbDegraded': '数据库不可用，配置无法持久化；重启后会回到 kb.toml 的设置。',
      'settings.group.paths': '路径',
      'settings.group.files': '可执行文件与模型',
      'settings.group.ports': '端口',
      'settings.group.index': '索引与检索',
      'settings.group.pdf': 'PDF 与 OCR',
      'settings.group.ui': '界面',
      'settings.ui.theme': '主题',
      'settings.ui.lang': '语言',
      'settings.ui.note': '立即生效，保存在本机。',
      'settings.ui.langNote': '切换后整个界面立即更新。',
      'settings.kb_dir': '知识库目录',
      'settings.kb_dir.hint': '存放原始文档的目录；导入的文件会复制到这里。',
      'settings.index_dir': '派生 Markdown 目录',
      'settings.index_dir.hint': '预览和索引使用的中间文件；留空时放在数据目录下的 markdown。',
      'settings.data_dir': '数据目录',
      'settings.data_dir.hint': 'xerj 的索引和状态文件。修改后旧索引不会自动迁移。',
      'settings.models_dir': '模型目录',
      'settings.models_dir.hint': 'GGUF 模型存放位置。',
      'settings.log_dir': '日志目录',
      'settings.log_dir.hint': '运行日志写入位置，超过 2 MB 会自动轮换。',
      'settings.models_json': '模型注册表',
      'settings.models_json.hint': 'models.json 路径，决定可切换的模型列表。',
      'settings.xerj_exe': 'xerj 可执行文件',
      'settings.xerj_exe.hint': '检索服务程序。',
      'settings.llama_server_exe': 'llama-server 可执行文件',
      'settings.llama_server_exe.hint': '本地生成服务程序。',
      'settings.facts_model_dir': 'facts 模型目录',
      'settings.facts_model_dir.hint': '可选；留空时不传 --facts-model-dir。',
      'settings.pdfium_lib': 'PDFium 动态库',
      'settings.pdfium_lib.hint': '留空自动在 models/pdfium 下按平台查找。',
      'settings.web_port': '网页端口',
      'settings.web_port.hint': '浏览器访问 http://127.0.0.1:该端口。',
      'settings.xerj_port': 'xerj 端口',
      'settings.xerj_port.hint': '检索服务端口，还会占用后面两个端口。',
      'settings.llm_port': 'llama 端口',
      'settings.llm_port.hint': 'llama-server 监听端口。',
      'settings.index_prefix': '索引前缀',
      'settings.index_prefix.hint': '决定 xerj 索引名；修改后下次索引按新前缀重建。',
      'settings.threads': '生成线程数',
      'settings.threads.hint': 'llama-server 的 --threads 参数。',
      'settings.top_k': '检索片段数',
      'settings.top_k.hint': '每次提问送入提示词的片段数量，立即生效。',
      'settings.snippet_chars': '片段字符数',
      'settings.snippet_chars.hint': '单个片段的最大字符数，立即生效。',
      'settings.history_limit': '历史消息数',
      'settings.history_limit.hint': '提示词里保留的最近对话条数，立即生效。',
      'settings.pdf_ocr': '扫描版 PDF OCR',
      'settings.pdf_ocr.hint': '打开后，没有文字层的 PDF 会自动识别；保存后触发一次增量索引。',
      'settings.pdf_ocr_dpi': 'OCR 分辨率',
      'settings.pdf_ocr_dpi.hint': '96–300 DPI；越高越清晰，也越慢。',
      'settings.pdf_ocr_max_pages': 'OCR 最大页数',
      'settings.pdf_ocr_max_pages.hint': '0 表示不限制。',
      'action.cancel': '取消',
      'action.confirm': '确定',
    },
    en: {
      'app.title': 'Milora Knowledge Base',
      'app.subtitle': 'Private document Q&A · fully offline',
      'app.quitTitle': 'Quit Milora',
      'app.quitBody': 'Quitting stops the local service. Continue?',
      'app.quitDone': 'Milora has quit. You can close this page.',
      'library.title': 'Milora Knowledge Base',
      'library.subtitle': 'Browse documents and maintain the knowledge base',
      'nav.chat': 'Chat',
      'nav.library': 'Library',
      'nav.settings': 'Settings',
      'sidebar.toggle': 'Collapse / expand history',
      clear: 'Clear chat',
      'section.models': 'Models',
      'section.history': 'History',
      'history.today': 'Today',
      'history.yesterday': 'Yesterday',
      'history.week': 'Previous 7 days',
      'history.earlier': 'Earlier',
      'chat.new': 'New chat',
      'chat.empty': 'No saved chats yet',
      'chat.untitled': 'Untitled chat',
      'chat.deleteTitle': 'Delete this chat',
      'chat.connecting': 'Connecting to local services…',
      'chat.xerj': 'Starting the search service…',
      'chat.llama': 'Starting the local model…',
      'chat.downloadingModel': 'Downloading the local model; it will load automatically…',
      'chat.switching': 'Switching model…',
      'chat.rebuild': 'Rebuilding the knowledge base; chat is temporarily unavailable',
      'chat.index': 'The knowledge base index is not ready',
      'chat.emptyCorpus': 'The knowledge base is empty. Import documents first.',
      'chat.switchBlocked': 'Finish or stop the current answer before switching models',
      'chat.indexUpdating': 'The knowledge base is updating; new content may not be searchable yet',
      'section.corpus': 'Documents',
      'section.index': 'Knowledge base',
      'section.documents': 'Documents',
      'section.preview': 'Preview',
      'section.sources': 'Sources',
      'section.watch': 'Linked folders',
      'watch.add': 'Link folder',
      'watch.addTitle': 'Link a local folder',
      'watch.hint': 'Files in linked folders are synced into the knowledge base automatically. Source folders stay read-only and are never modified.',
      'watch.pathPlaceholder': 'e.g. D:\\Documents\\contracts',
      'watch.pick': 'Choose folder…',
      'watch.inputPath': 'Enter path…',
      'watch.empty': 'No linked folders yet',
      'watch.local': 'Local knowledge base',
      'watch.linked': 'Linked folder',
      'watch.files': '{n} files',
      'watch.remove': 'Remove',
      'watch.removeTitle': 'Remove linked folder',
      'watch.removeBody': 'Remove the link to "{name}"? Its files are removed from the knowledge base, but the source folder is not deleted.',
      'watch.added': 'Linked {name}; syncing the knowledge base',
      'watch.removed': 'Removed the link to {name}',
      'watch.status.ok': 'OK',
      'watch.status.syncing': 'Syncing',
      'watch.status.unavailable': 'Folder unavailable',
      'watch.readonly': 'Read-only',
      'index.build': 'Update',
      'index.rebuild': 'Reorganize',
      'index.running': 'Updating',
      'index.cancel': 'Cancel',
      'index.empty': 'Update details will appear here',
      'index.idle': 'Nothing added yet',
      'index.ok': 'Up to date',
      'index.failed': 'Update failed',
      'index.cancelled': 'Cancelled',
      'index.last': 'Last updated {time}',
      'index.elapsed': '{s}s elapsed',
      'index.records': '{n} passages',
      'index.duration': '{s}s',
      'index.showLog': 'Show details',
      'index.hideLog': 'Hide details',
      'index.warn': '{n} file issues',
      'index.warnTitle': 'Some content could not be added',
      'index.rebuildTitle': 'Reorganize the knowledge base',
      'index.rebuildBody': 'This clears the current content and reads all documents again. Search is unavailable until it finishes. Continue?',
      'index.scanTitle': 'Large files',
      'index.scanBody': 'These files are large, so some later content may not be searchable. Continue?',
      'index.scanContinue': 'Continue',
      'index.emptyCorpus': 'The knowledge base is empty. Import some documents first.',
      'index.notReady': 'The search service is still starting; please try again shortly.',
      'index.needsRebuild': 'Documents changed; an update is recommended',
      'import.menu': 'Import',
      'import.hint': 'Saved to the knowledge base',
      'import.text': 'Paste text',
      'import.files': 'Import files',
      'import.dir': 'Import folder',
      'import.title': 'Import text',
      'import.name': 'Title',
      'import.namePlaceholder': 'e.g. Project notes',
      'import.content': 'Content',
      'import.contentPlaceholder': 'Paste Markdown or plain text…',
      'import.cancel': 'Cancel',
      'import.confirm': 'Import',
      'import.none': 'No files to import',
      'import.uploading': 'Importing {done}/{total}…',
      'import.done': 'Imported {n} files{renamed}, updating the knowledge base',
      'import.renamed': ' ({n} renamed)',
      'import.partial': 'Imported {n} files, {failed} failed: {error}',
      'import.failed': 'Import failed: {error}',
      'import.indexLater': 'Imported {n} files; a knowledge base update is running, so they will be searchable when it finishes',
      'import.emptyText': 'Please fill in both the title and the content',
      'corpus.manage': 'Manage',
      'corpus.files': '{n} files',
      'corpus.pending': 'Needs update',
      'corpus.indexed': 'Added',
      'corpus.search': 'Search files…',
      'corpus.empty': 'No documents yet. Import some files.',
      'corpus.none': 'No matching files',
      'corpus.import': 'Import',
      'corpus.delete': 'Delete',
      'corpus.rename': 'Rename',
      'corpus.open': 'Open',
      'corpus.size': 'Size',
      'corpus.modified': 'Modified',
      'corpus.total': '{n} files · {size}',
      'corpus.deleteTitle': 'Delete file',
      'corpus.deleteBody': 'Delete "{name}"? It will be removed from the knowledge base.',
      'corpus.deleteFolderTitle': 'Delete folder',
      'corpus.deleteFolderBody': 'Delete "{name}" and the {n} file(s) inside? It will be removed from the knowledge base.',
      'corpus.deleteDone': 'Deleted {name}; updating the knowledge base',
      'corpus.renameTitle': 'Rename',
      'corpus.renameLabel': 'New name',
      'corpus.renameDone': 'Renamed to {name}; updating the knowledge base',
      'corpus.previewEmpty': 'Select a file to preview it.',
      'corpus.previewBinary': 'This format cannot be previewed here. Open it with the system app.',
      'corpus.previewTruncated': 'The file is large; only the beginning is shown.',
      'corpus.previewLoading': 'Loading…',
      'corpus.previewFailed': 'Preview failed: {error}',
      'corpus.previewTabs': 'Preview tabs',
      'corpus.tabImage': 'Image',
      'corpus.tabOcr': 'Recognized text',
      'corpus.ocrEmpty': 'No text recognized yet. If the image was just imported, reopen the preview after indexing finishes.',
      'corpus.status.failed': 'Conversion failed',
      'corpus.status.needsOcr': 'Needs OCR',
      'corpus.status.ocrMissing': 'OCR model missing',
      'corpus.status.ocrEmpty': 'No text found',
      'corpus.status.pdfOcrMissing': 'OCR components missing',
      'corpus.status.pdfOcrEmpty': 'No text found',
      'corpus.status.pdfOcrFailed': 'Recognition failed',
      'corpus.status.pdfCorrupt': 'Damaged PDF',
      'corpus.status.pdfTooManyPages': 'Too many pages',
      'corpus.status.pdfLocked': 'Encrypted',
      'corpus.pdfPending': 'This scanned PDF is being recognized in the background. Open it again after indexing finishes to see the text version; the original is shown below.',
      'corpus.pdfMissing': 'PDF OCR is unavailable (models/pdfium or models/ocr is missing), so text cannot be extracted yet.',
      'corpus.pdfTooMany': 'The PDF exceeds the OCR page limit, so text is not extracted.',
      'corpus.pdfLocked': 'The PDF is encrypted and text cannot be extracted.',
      'corpus.pdfFailed': 'Text could not be extracted from this PDF. Try again later.',
      'corpus.pdfCorrupt': 'The PDF is damaged or is not a valid PDF, so text cannot be extracted.',
      'welcome.title': 'Ask something about these documents',
      'welcome.body': 'Answers come only from the documents you imported, with source numbers at the end.',
      'input.placeholder': 'Type a question, press Enter to send. e.g. Which model is the default?',
      send: 'Send',
      stop: 'Stop',
      'sources.empty': 'Sources will appear here after an answer.',
      'sources.close': 'Close',
      'source.open': 'Open file',
      'cite.hint': 'Click a number to view its source',
      'model.select': 'Model',
      'model.switching': 'Switching…',
      'model.downloading': 'Downloading {pct}%',
      'model.busy': 'Another model is downloading; please wait',
      'model.active': 'Active',
      'model.installed': 'Installed',
      'model.missing': 'Not downloaded',
      'ctx.short': 'context',
      'ctx.known': '{n} context',
      'ctx.unknown': 'context unknown',
      'kb.meta': '{files} files',
      'status.left': 'Knowledge base · {files} files',
      'sources.count': '{n} items',
      'msg.me': 'You',
      'msg.thinking': 'Thinking: ',
      'msg.retrieving': 'Retrieving sources…',
      'msg.unknown': 'Unknown error',
      'msg.wait': 'The local model is still starting; please wait',
      'msg.stopped': 'Stopped',
      'msg.empty': 'The model returned nothing',
      'stats.total': 'Total {v}',
      'stats.retrieval': 'Retrieve {v}',
      'stats.ttft': 'First token {v}',
      'stats.output': 'Output {v}',
      'stats.prompt': 'Prefill {v}',
      'stats.tokens': 'In {p} / Out {c} / Total {t} tok',
      'phase.retrieving': 'Searching sources… {v}',
      'phase.retrieved': 'Search done {r} · {n} sources',
      'phase.generating': '{n} sources found, generating… {v}',
      'phase.slow': 'Long context — the model is still working…',
      'phase.streaming': 'First token {v} · generating… {rate} tok/s',
      'theme.title': 'Switch theme',
      theme: 'Theme',
      'theme.milora': 'Milora Night',
      'theme.light': 'Light',
      'theme.nord': 'Nord',
      'theme.dracula': 'Dracula',
      'theme.sunset': 'Sunset',
      'theme.forest': 'Forest',
      'lang.title': '切换到中文',
      'examples.a': 'What are these documents about?',
      'examples.b': 'What are the key takeaways?',
      'examples.c': 'How do I get started?',
      'shortcuts.open': 'Keyboard shortcuts',
      'shortcuts.title': 'Keyboard shortcuts',
      'shortcuts.hint': 'Shortcuts available on this page. Press Esc to close.',
      'shortcuts.global': 'General',
      'shortcuts.chat': 'Chat',
      'shortcuts.library': 'Library',
      'shortcuts.close': 'Close',
      'shortcuts.help': 'Open shortcut help',
      'shortcuts.focus': 'Focus input / search',
      'shortcuts.page': 'Switch page (Chat / Library / Settings)',
      'shortcuts.settings': 'Open settings',
      'shortcuts.theme': 'Cycle theme',
      'shortcuts.lang': 'Switch Chinese / English',
      'shortcuts.stop': 'Stop generation / cancel indexing',
      'shortcuts.escape': 'Close dropdown, drawer, or notice',
      'shortcuts.newChat': 'New chat',
      'shortcuts.sidebar': 'Toggle history',
      'shortcuts.sources': 'Toggle sources',
      'shortcuts.model': 'Open model menu (↑↓ to choose)',
      'shortcuts.sourcePrev': 'Previous source',
      'shortcuts.sourceNext': 'Next source',
      'shortcuts.sourceOpen': 'Open current source with system app',
      'shortcuts.chatPrev': 'Previous chat',
      'shortcuts.chatNext': 'Next chat',
      'shortcuts.examples': 'Focus example questions',
      'shortcuts.send': 'Send',
      'shortcuts.newline': 'New line',
      'shortcuts.search': 'Search files',
      'shortcuts.importText': 'Paste text',
      'shortcuts.importFiles': 'Import files',
      'shortcuts.importDir': 'Import folder',
      'shortcuts.watch': 'Link a local folder (↑↓ to choose)',
      'shortcuts.index': 'Update knowledge base',
      'shortcuts.rebuild': 'Rebuild knowledge base',
      'shortcuts.log': 'Toggle index log',
      'shortcuts.openExternal': 'Open current preview with system app',
      'shortcuts.rename': 'Rename',
      'shortcuts.delete': 'Delete',
      'shortcuts.tabPrev': 'Image tab: previous',
      'shortcuts.tabNext': 'Image tab: next',
      'shortcuts.treeNav': 'Move through the file tree',
      'shortcuts.treeExpand': 'Collapse / expand folder',
      'shortcuts.openPreview': 'Open preview',
      'shortcuts.watchRemove': 'Remove linked folder',
      'corpus.readonlyAction': 'Files in linked folders are read-only; edit them in the source folder',
      'settings.title': 'Milora Settings',
      'settings.subtitle': 'Tune services, retrieval, and OCR',
      'settings.loading': 'Loading settings…',
      'settings.save': 'Save',
      'settings.saving': 'Saving…',
      'settings.saved': 'Saved',
      'settings.savedPending': 'Saved; {n} changes take effect after a restart',
      'settings.saveFailed': 'Save failed: {v}',
      'settings.loadFailed': 'Failed to load settings: {v}',
      'settings.resetAll': 'Restore all defaults',
      'settings.resetAllConfirm': 'Restore all defaults? Every setting saved from this page is deleted, falling back to kb.toml or built-in defaults.',
      'settings.resetDone': 'Defaults restored',
      'settings.resetField': 'Restore this field',
      'settings.resetFieldUnsaved': 'Restoring this field discards your other unsaved changes. Continue?',
      'settings.restartNow': 'Restart now',
      'settings.restarting': 'Restarting…',
      'settings.restartFailed': 'Restart failed: {v}',
      'settings.pending': '{n} changes need a restart: {keys}',
      'settings.pendingBadge': 'Pending restart',
      'settings.restartBadge': 'After restart',
      'settings.restartNote': 'Paths and ports need a restart',
      'settings.dirty': '{n} unsaved',
      'settings.dirtyOne': 'Unsaved',
      'settings.unsaved': 'You have unsaved changes. Leave anyway?',
      'settings.source.custom': 'Customized',
      'settings.source.toml': 'kb.toml',
      'settings.source.default': 'Built-in default',
      'settings.pick': 'Browse…',
      'settings.optionalEmpty': 'Leave empty for automatic',
      'settings.fallback': 'Default: {v}',
      'settings.on': 'On',
      'settings.off': 'Off',
      'settings.info': 'About',
      'settings.rootPath': 'App folder',
      'settings.dbPath': 'Database',
      'settings.dbDegraded': 'The database is unavailable, so settings cannot be persisted; a restart falls back to kb.toml values.',
      'settings.group.paths': 'Paths',
      'settings.group.files': 'Executables and models',
      'settings.group.ports': 'Ports',
      'settings.group.index': 'Indexing and retrieval',
      'settings.group.pdf': 'PDF and OCR',
      'settings.group.ui': 'Interface',
      'settings.ui.theme': 'Theme',
      'settings.ui.lang': 'Language',
      'settings.ui.note': 'Applies immediately and is stored on this device.',
      'settings.ui.langNote': 'The whole interface updates immediately.',
      'settings.kb_dir': 'Knowledge base folder',
      'settings.kb_dir.hint': 'Original documents; imported files are copied here.',
      'settings.index_dir': 'Derived Markdown folder',
      'settings.index_dir.hint': 'Intermediate files for preview and indexing; defaults to markdown under the data folder.',
      'settings.data_dir': 'Data folder',
      'settings.data_dir.hint': 'xerj index and state. Existing indexes are not migrated.',
      'settings.models_dir': 'Models folder',
      'settings.models_dir.hint': 'Where GGUF models are stored.',
      'settings.log_dir': 'Log folder',
      'settings.log_dir.hint': 'Runtime logs, rotated at 2 MB.',
      'settings.models_json': 'Model registry',
      'settings.models_json.hint': 'Path to models.json, which defines selectable models.',
      'settings.xerj_exe': 'xerj executable',
      'settings.xerj_exe.hint': 'Retrieval service binary.',
      'settings.llama_server_exe': 'llama-server executable',
      'settings.llama_server_exe.hint': 'Local generation service binary.',
      'settings.facts_model_dir': 'facts model folder',
      'settings.facts_model_dir.hint': 'Optional; leave empty to omit --facts-model-dir.',
      'settings.pdfium_lib': 'PDFium library',
      'settings.pdfium_lib.hint': 'Leave empty to auto-detect under models/pdfium for this platform.',
      'settings.web_port': 'Web port',
      'settings.web_port.hint': 'Open http://127.0.0.1:this-port in a browser.',
      'settings.xerj_port': 'xerj port',
      'settings.xerj_port.hint': 'Retrieval service port; also uses the next two ports.',
      'settings.llm_port': 'llama port',
      'settings.llm_port.hint': 'Port that llama-server listens on.',
      'settings.index_prefix': 'Index prefix',
      'settings.index_prefix.hint': 'Names the xerj index; the next rebuild uses the new prefix.',
      'settings.threads': 'Generation threads',
      'settings.threads.hint': 'The --threads value passed to llama-server.',
      'settings.top_k': 'Retrieved snippets',
      'settings.top_k.hint': 'Snippets added to each prompt; applies immediately.',
      'settings.snippet_chars': 'Snippet characters',
      'settings.snippet_chars.hint': 'Maximum characters per snippet; applies immediately.',
      'settings.history_limit': 'History messages',
      'settings.history_limit.hint': 'Recent turns kept in the prompt; applies immediately.',
      'settings.pdf_ocr': 'Scanned PDF OCR',
      'settings.pdf_ocr.hint': 'When enabled, PDFs without a text layer are OCRed; saving triggers an incremental index.',
      'settings.pdf_ocr_dpi': 'OCR resolution',
      'settings.pdf_ocr_dpi.hint': '96–300 DPI; higher is clearer but slower.',
      'settings.pdf_ocr_max_pages': 'OCR page limit',
      'settings.pdf_ocr_max_pages.hint': '0 means no limit.',
      'action.cancel': 'Cancel',
      'action.confirm': 'Confirm',
    },
  };

  const THEMES = ['milora', 'light', 'nord', 'dracula', 'sunset', 'forest'];

  const state = {
    lang: 'zh',
    theme: 'milora',
  };

  let refresh = () => {};
  let localNotice = null;
  // 服务端保存的界面偏好；`collapsed: null` 表示用户还没保存过折叠状态。
  const prefs = { collapsed: null };

  function pushPrefs(patch) {
    fetch('/api/prefs', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(patch ?? {}),
    }).catch(() => {});
  }

  function getCollapsed() {
    return prefs.collapsed;
  }

  function setCollapsed(list) {
    prefs.collapsed = Array.isArray(list) ? list.slice(0, 1000) : null;
    try {
      localStorage.setItem('milora.collapsed', JSON.stringify(prefs.collapsed ?? []));
    } catch {
      /* 隐私模式忽略 */
    }
    pushPrefs({ collapsed: prefs.collapsed ?? [] });
  }

  const t = (key, vars) => {
    const text = STR[state.lang]?.[key] ?? STR.zh[key] ?? key;
    if (!vars) return text;
    return text.replace(/\{(\w+)\}/g, (_, name) => String(vars[name] ?? ''));
  };

  const ESCAPES = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const esc = (text) => String(text ?? '').replace(/[&<>"']/g, (ch) => ESCAPES[ch]);

  function clip(text, limit) {
    const chars = Array.from(String(text ?? ''));
    if (chars.length <= limit) return chars.join('');
    return `${chars.slice(0, limit).join('')}…`;
  }

  function oneLine(text, limit) {
    return clip(
      String(text ?? '')
        .split(/\s+/)
        .filter(Boolean)
        .join(' '),
      limit,
    );
  }

  function fmtSize(bytes) {
    const n = Number(bytes) || 0;
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
    return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
  }

  function fmtTime(ms) {
    if (!ms) return '—';
    const date = new Date(Number(ms));
    if (Number.isNaN(date.getTime())) return '—';
    return date.toLocaleString(state.lang === 'en' ? 'en-US' : 'zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    });
  }

  function setTheme(theme, persist = true) {
    state.theme = THEMES.includes(theme) ? theme : 'milora';
    document.documentElement.dataset.theme = state.theme;
    if (persist) {
      try {
        localStorage.setItem('milora.theme', state.theme);
      } catch {
        /* 隐私模式忽略 */
      }
      pushPrefs({ theme: state.theme });
    }
    for (const button of document.querySelectorAll('.theme-option[data-theme-value]')) {
      button.dataset.active = String(button.dataset.themeValue === state.theme);
    }
    const label = $('theme-label');
    if (label) label.textContent = t(`theme.${state.theme}`);
    const menu = $('theme-menu');
    if (menu) menu.open = false;
  }

  function applyStatic() {
    const titleKey = document.body.dataset.title || 'app.title';
    document.title = t(titleKey);
    document.documentElement.lang = state.lang === 'en' ? 'en' : 'zh-CN';
    for (const el of document.querySelectorAll('[data-i18n]')) {
      el.textContent = t(el.dataset.i18n);
    }
    for (const el of document.querySelectorAll('[data-i18n-placeholder]')) {
      el.placeholder = t(el.dataset.i18nPlaceholder);
    }
    for (const el of document.querySelectorAll('[data-i18n-title]')) {
      el.title = t(el.dataset.i18nTitle);
    }
    const langToggle = $('lang-toggle');
    if (langToggle) {
      langToggle.textContent = state.lang === 'en' ? '中文' : 'EN';
      langToggle.title = t('lang.title');
    }
    const themeLabel = $('theme-label');
    if (themeLabel) themeLabel.textContent = t(`theme.${state.theme}`);
    applyShortcutHints();
  }

  /// 给带 aria-keyshortcuts 的按钮补上“标题（快捷键）”，鼠标悬停即可发现。
  function applyShortcutHints() {
    for (const el of document.querySelectorAll('[aria-keyshortcuts]')) {
      const keys = el.getAttribute('aria-keyshortcuts');
      if (!keys) continue;
      const suffix = ` (${keys})`;
      let base =
        el.getAttribute('title') ||
        el.getAttribute('aria-label') ||
        String(el.textContent || '').replace(/\s+/g, ' ').trim();
      if (base.endsWith(suffix)) base = base.slice(0, -suffix.length);
      // 原本没有标题的按钮，第一次补全后不要在下一次把快捷键再当成标题拼一遍。
      if (el.dataset.shortcutEmpty === '1') base = '';
      if (base) delete el.dataset.shortcutEmpty;
      else el.dataset.shortcutEmpty = '1';
      el.title = base ? `${base}${suffix}` : keys;
    }
  }

  function setLang(lang, persist = true) {
    state.lang = lang === 'en' ? 'en' : 'zh';
    if (persist) {
      try {
        localStorage.setItem('milora.lang', state.lang);
      } catch {
        /* 隐私模式忽略 */
      }
    }
    applyStatic();
    refresh();
    fetch('/api/lang', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ lang: state.lang }),
    }).catch(() => {});
  }

  function setRefresh(fn) {
    refresh = typeof fn === 'function' ? fn : () => {};
  }

  function renderNotice(notice) {
    const el = $('notice');
    if (!el) return;
    if (!notice) {
      el.classList.add('hidden');
      el.classList.remove('flex');
      return;
    }
    el.classList.remove('hidden');
    el.classList.add('flex');
    el.style.borderColor = notice.error ? 'var(--color-bad)' : 'var(--color-ok)';
    const icon = $('notice-icon');
    if (icon) {
      icon.textContent = notice.error ? '!' : '✓';
      icon.style.color = notice.error ? 'var(--color-bad)' : 'var(--color-ok)';
    }
    const text = $('notice-text');
    if (text) {
      text.textContent = notice.text;
      text.style.color = notice.error ? 'var(--color-bad)' : 'var(--color-ink)';
    }
  }

  function showNotice(text, error) {
    localNotice = { text, error, at: Date.now() };
    renderNotice(localNotice);
  }

  function flashNotice(text) {
    showNotice(text, true);
  }

  /** 本地提示优先；过期后回落到服务端快照里的提示。 */
  function activeNotice(snapshotNotice) {
    if (localNotice && Date.now() - localNotice.at < 8000) return localNotice;
    localNotice = null;
    return snapshotNotice;
  }

  function getLocalNotice() {
    return localNotice;
  }

  async function apiGet(path) {
    const response = await fetch(path);
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    return data;
  }

  async function apiPost(path, body) {
    const response = await fetch(path, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body ?? {}),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    return data;
  }

  function wireHeader() {
    const langToggle = $('lang-toggle');
    if (langToggle) {
      langToggle.addEventListener('click', () => setLang(state.lang === 'zh' ? 'en' : 'zh'));
    }
    for (const button of document.querySelectorAll('.theme-option[data-theme-value]')) {
      button.addEventListener('click', () => setTheme(button.dataset.themeValue));
    }
    const noticeClose = $('notice-close');
    if (noticeClose) {
      noticeClose.addEventListener('click', () => {
        localNotice = null;
        fetch('/api/notice/dismiss', { method: 'POST' }).catch(() => {});
        renderNotice(null);
      });
    }
    const shortcutsOpen = $('shortcuts-open');
    if (shortcutsOpen) shortcutsOpen.addEventListener('click', openShortcuts);
    const quitApp = $('quit-app');
    if (quitApp) {
      quitApp.addEventListener('click', () => {
        if (!window.confirm(t('app.quitBody'))) return;
        fetch('/api/shutdown', { method: 'POST', keepalive: true }).catch(() => {});
        showNotice(t('app.quitDone'), false);
      });
    }
  }

  /**
   * 启动后拉取服务端偏好：主题、语言、折叠目录以服务端为准，
   * 本地 localStorage 只用于首屏无闪烁的预渲染。
   */
  async function syncPrefs() {
    let server = null;
    try {
      server = await apiGet('/api/prefs');
    } catch {
      /* 首次启动或接口不可用，沿用本地偏好 */
    }
    if (server) {
      if (server.theme && THEMES.includes(server.theme)) {
        setTheme(server.theme, false);
        try {
          localStorage.setItem('milora.theme', server.theme);
        } catch {
          /* 隐私模式忽略 */
        }
      }
      if (server.lang) {
        const lang = String(server.lang).toLowerCase().startsWith('en') ? 'en' : 'zh';
        if (lang !== state.lang) {
          state.lang = lang;
          try {
            localStorage.setItem('milora.lang', lang);
          } catch {
            /* 隐私模式忽略 */
          }
          applyStatic();
        }
      }
      if (Array.isArray(server.collapsed)) prefs.collapsed = server.collapsed;
    }
    // 让后端文案和后端状态跟当前语言一致。
    fetch('/api/lang', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ lang: state.lang }),
    }).catch(() => {});
    refresh();
  }

  function init() {
    try {
      const saved = localStorage.getItem('milora.lang');
      state.lang = saved === 'en' ? 'en' : saved === 'zh' ? 'zh' : (navigator.language || '').toLowerCase().startsWith('en') ? 'en' : 'zh';
      state.theme = localStorage.getItem('milora.theme') || 'milora';
    } catch {
      state.lang = (navigator.language || '').toLowerCase().startsWith('en') ? 'en' : 'zh';
      state.theme = 'milora';
    }
    if (!THEMES.includes(state.theme)) state.theme = 'milora';
    setTheme(state.theme, false);
    applyStatic();
    wireHeader();
    initShortcuts();
    syncPrefs();
    // 点击空白处收起所有 `<details>` 下拉菜单（主题 / 导入 / 关联目录）。
    document.addEventListener('click', (event) => {
      for (const dropdown of document.querySelectorAll('details.dropdown[open]')) {
        if (!dropdown.contains(event.target)) {
          dropdown.open = false;
        }
      }
    });
  }

  registerShortcuts('global', [
    { combo: '?', labelKey: 'shortcuts.help', run: openShortcuts },
    { combo: '/', labelKey: 'shortcuts.focus', run: focusPrimary },
    { combo: 'alt+p', labelKey: 'shortcuts.page', run: togglePage },
    { combo: 'alt+,', labelKey: 'shortcuts.settings', run: openSettings },
    { combo: 'alt+t', labelKey: 'shortcuts.theme', run: cycleTheme },
    { combo: 'alt+l', labelKey: 'shortcuts.lang', run: () => setLang(state.lang === 'zh' ? 'en' : 'zh') },
    {
      combo: 'alt+x',
      labelKey: 'shortcuts.stop',
      when: () => Boolean(taskHandlers && taskHandlers.isRunning()),
      run: () => taskHandlers && taskHandlers.stop(),
    },
    { combo: 'escape', labelKey: 'shortcuts.escape', docOnly: true },
  ]);

  return {
    $,
    t,
    esc,
    clip,
    oneLine,
    fmtSize,
    fmtTime,
    state,
    THEMES,
    setTheme,
    setLang,
    applyStatic,
    setRefresh,
    getCollapsed,
    setCollapsed,
    renderNotice,
    showNotice,
    flashNotice,
    activeNotice,
    getLocalNotice,
    apiGet,
    apiPost,
    registerShortcuts,
    setTask,
    onEscape,
    openShortcuts,
    init,
  };
})();
