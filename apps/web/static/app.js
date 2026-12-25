// LanDrop Web — no external assets, no build step. Only file: enables preview.
(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const preview = location.protocol === 'file:';
  const GIB = 1024 ** 3;
  const PAGE = 50;
  const previewLimits = {file:256 * GIB, total:1024 * GIB, files:10000};
  const finished = (job) => ['failed', 'cancelled', 'completed', 'rejected'].includes(job.phase);
  const phases = {
    preparing: '正在准备', waiting: '等待对方确认', pending: '待接收',
    transferring: '传输中', completed: '已完成', failed: '失败', rejected: '已拒绝',
    cancelled: '已取消', uploading: '上传至电脑',
  };
  const empty = () => ({ devices: [], transfers: [], downloads: [] });
  // An ephemeral document identifier, not a credential. randomUUID() is
  // unavailable on plain LAN HTTP; getRandomValues also works there.
  const pageId = () => Array.from(crypto.getRandomValues(new Uint8Array(16)),
    n => n.toString(16).padStart(2,'0')).join('');
  const s = {
    page:pageId(),
    view: empty(), selected: null, files: [], offer:null, upload: null, uploadJob: null, connected: false,
    stream: null, reconnect: null, retry: 0, epoch: 0, incoming: null,
    dismissed: new Set(), lastFiles: '', lastDevices: '', scanned: false,
    submitted: new Map(), selectionRevision: 0, reading: false, checking: false, filePage:0,
    batch: {files:0, total:0, largest:0},
  };
  const busySelecting = () => !!s.offer || !!s.upload || s.reading || s.checking;
  const limits = () => s.view.limits || (preview ? previewLimits : null);
  const formatLimit = (n) => (n >= 1024*GIB && n%(1024*GIB) === 0 ? n/(1024*GIB) + ' TiB' : n/GIB + ' GiB');
  const countText = (n) => n.toLocaleString('zh-CN');
  const batchLimit = (cfg) => `每批 ${formatLimit(cfg.total)} · ${countText(cfg.files)} 个文件`;
  function selectionIssue(cfg = limits()) {
    if (!s.files.length || !cfg) return '';
    if (s.batch.largest > cfg.file) return `有文件超过单文件上限 ${formatLimit(cfg.file)}`;
    if (s.batch.total > cfg.total) return `所选文件超过每批上限 ${formatLimit(cfg.total)}`;
    if (s.files.length > cfg.files) return `所选文件超过每批 ${countText(cfg.files)} 个文件的上限`;
    return '';
  }
  const total = (files) => files.reduce((sum, it) => sum + it.file.size, 0);
  const bytes = (n) => {
    if (!Number.isFinite(n) || n <= 0) return '0 B';
    const i = Math.min(5, Math.floor(Math.log(n) / Math.log(1024)));
    return `${(n / 1024 ** i).toFixed(i ? 1 : 0)} ${['B','KiB','MiB','GiB','TiB','PiB'][i]}`;
  };
  const eta = (secs) => {
    if (secs == null) return '估算中';
    if (secs < 1) return '正在完成';
    const m = Math.floor(secs / 60);
    if (m >= 60) return `剩余 ${Math.floor(m / 60)} 时 ${m % 60} 分`;
    return `剩余 ${m ? m + ' 分 ' : ''}${secs % 60} 秒`;
  };
  const summary = (job) => `${job.files} 个文件${job.directories ? '、' + job.directories + ' 个文件夹' : ''} · ${bytes(job.total)}`;
  const hhmm = (ms) => new Date(ms).toLocaleTimeString('zh-CN', { hour:'2-digit', minute:'2-digit', hour12:false });
  function el(tag, klass, text) {
    const item = document.createElement(tag);
    if (klass) item.className = klass;
    if (text !== undefined) item.textContent = text;
    return item;
  }
  function icon(name) {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    const use = document.createElementNS(ns, 'use');
    use.setAttribute('href', '#' + name);
    svg.setAttribute('aria-hidden', 'true');
    svg.append(use);
    return svg;
  }
  function glyph(name, style = '') {
    const g = el('span', 'glyph ' + style);
    g.append(icon(name));
    return g;
  }
  function action(label, klass, handler) {
    const b = el('button', klass, label);
    b.type = 'button';
    b.addEventListener('click', handler);
    return b;
  }
  function message(id, text) {
    $(id).textContent = text || '';
    $(id).hidden = !text;
  }
  function toast(text) {
    const node = $('toast');
    node.textContent = text;
    node.classList.add('visible');
    clearTimeout(toast.timer);
    toast.timer = setTimeout(() => node.classList.remove('visible'), 3100);
  }
  function status(text, style = '') {
    $('connectionStatus').className = 'pill ' + style;
    $('connectionStatus').lastElementChild.textContent = text;
    s.connected = style === 'online';
    controls();
  }
  function targets() {
    const view = s.view;
    const host = view.device_id ? [{id:view.device_id, name:view.name, local:true, paired:true}] : [];
    return [...host, ...view.devices];
  }
  function target() { return targets().find((d) => d.id === s.selected); }
  function controls() {
    const device = target();
    const busy = busySelecting();
    const pending = [...s.submitted.values()].includes(s.selectionRevision);
    const text = s.offer?.cancelled ? '正在取消' : s.offer ? '等待对方确认，尚未上传' : s.upload ? '正在上传' : s.checking ? '正在发送文件清单' : s.reading ? '读取目录中' :
      pending ? '已提交，请查看传输动态' :
      !s.connected ? '等待连接' : !device ? '选择设备后发送' :
      !s.files.length ? '请选择文件' : `发送到 ${device.name}`;
    $('sendButton').querySelector('span').textContent = text;
    const issue = s.upload || pending ? '' : selectionIssue();
    $('sendButton').disabled = !s.connected || !device || !s.files.length || busy || pending || !!issue;
    if ($('selectionError').textContent !== issue) message('selectionError', issue);
    if (issue && $('pairingDialog').open) $('pairingDialog').close();
    for (const id of ['chooseFilesButton','chooseFolderButton','clearFilesButton']) $(id).disabled = busy;
    message('pairHint', !device ? '' : device.local ? '仅发送文件清单，对方同意后再上传。请保持页面打开。' :
      device.paired ? '已配对，仍需对方同意后才传输文件。' : '首次连接需输入对方的六位配对码');
  }
  function renderFiles() {
    const count = s.files.length;
    const list = $('selectedFiles');
    // Recompute only when rendering a selection, never on every SSE tick.
    s.batch = {files:count, total:total(s.files), largest:s.files.reduce((n,it)=>Math.max(n,it.file.size),0)};
    $('selectionSummary').textContent = count ? `${count} 个文件 · ${bytes(s.batch.total)}` : '还没有选择文件';
    list.hidden = $('clearFilesButton').hidden = !count;
    $('dropZone').classList.toggle('filled', !!count);
    const pages = Math.max(1, Math.ceil(count / PAGE));
    s.filePage = Math.max(0, Math.min(s.filePage, pages - 1));
    $('filePages').hidden = pages === 1;
    $('filePageNumber').textContent = `${s.filePage+1} / ${pages}`;
    $('previousFiles').disabled = !s.filePage;
    $('nextFiles').disabled = s.filePage + 1 >= pages;
    const start = s.filePage * PAGE;
    list.replaceChildren(...s.files.slice(start, start+PAGE).map(({file, path}, index) => {
      const item = el('div','file-item');
      const name = el('b','',path);
      name.title = path;
      const remove = action('', 'icon-only', () => {
        if (busySelecting()) return;
        s.files.splice(start + index, 1);
        s.selectionRevision++;
        renderFiles();
      });
      remove.setAttribute('aria-label', '移除 ' + path);
      remove.append(icon('close'));
      remove.disabled = busySelecting();
      item.append(icon('file'), name, el('small','',bytes(file.size)), remove);
      return item;
    }));
    controls();
  }
  for (const [id, delta] of [['previousFiles',-1],['nextFiles',1]]) {
    $(id).onclick = () => { s.filePage += delta; renderFiles(); $('selectedFiles').scrollTop = 0; };
  }
  const pathBytes = new TextEncoder();
  function validPath(path) {
    const parts = path.split('/');
    return parts.length <= 64 && pathBytes.encode(path).length <= 1024 &&
      parts.every((part) => part && pathBytes.encode(part).length <= 255 &&
        !/[. ]$|[<>:"\\|?*\u0000-\u001f\u007f-\u009f]/.test(part) &&
        !/^(con|aux|prn|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³])$/i.test(part.split('.')[0].trimEnd()));
  }
  function addFiles(items) {
    const cfg = limits();
    if (s.offer || s.upload || s.checking || !cfg) return;
    if (!items.length) { toast('未找到可读取的文件，浏览器不支持空目录'); return; }
    const paths = new Set(s.files.map((it) => it.path.toLowerCase()));
    const staged = [];
    let duplicates = 0;
    for (const item of items) {
      if (item.file.size > cfg.file) { toast('单文件不能超过 ' + formatLimit(cfg.file)); return; }
      if (!validPath(item.path)) { toast('不兼容的名称或路径过长：' + item.path.slice(-50)); return; }
      const key = item.path.toLowerCase();
      if (paths.has(key)) { duplicates++; continue; }
      paths.add(key);
      staged.push(item);
    }
    if (paths.size > cfg.files || total(s.files) + total(staged) > cfg.total) {
      toast(batchLimit(cfg) + '，请分批发送'); return;
    }
    s.files.push(...staged);
    s.selectionRevision++;
    renderFiles();
    if (duplicates) toast(`已跳过 ${duplicates} 个同名文件，请检查选中列表`);
  }
  function selected(files) {
    return Array.from(files, (file) => ({file, path:file.webkitRelativePath || file.name}));
  }
  async function traverse(entry, prefix, out) {
    if (entry.isFile) {
      if (!limits()) throw new Error('请先连接电脑');
      if (out.length >= limits().files) throw new Error(batchLimit(limits()) + '，请分批发送');
      const file = await new Promise((ok, fail) => entry.file(ok, fail));
      out.push({file, path:prefix + file.name});
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      for (;;) {
        const chunk = await new Promise((ok, fail) => reader.readEntries(ok, fail));
        if (!chunk.length) break;
        for (const child of chunk) await traverse(child, prefix + entry.name + '/', out);
      }
    }
  }
  for (const id of ['fileInput','folderInput']) {
    $(id).onchange = (ev) => {
      addFiles(selected(ev.target.files));
      ev.target.value = '';
    };
  }
  $('chooseFilesButton').onclick = () => $('fileInput').click();
  $('chooseFolderButton').hidden = !('webkitdirectory' in $('folderInput'));
  $('chooseFolderButton').onclick = () => $('folderInput').click();
  $('clearFilesButton').onclick = () => {s.files = []; s.selectionRevision++; renderFiles();};
  const drop = $('dropZone');
  drop.onclick = (ev) => {
    if (!busySelecting() && !ev.target.closest('button,#selectedFiles,#filePages')) $('fileInput').click();
  };
  window.addEventListener('dragover', (ev) => ev.preventDefault());
  window.addEventListener('drop', (ev) => ev.preventDefault());
  drop.ondragover = (ev) => {ev.preventDefault(); if (!s.upload) drop.classList.add('dragging');};
  drop.ondragleave = (ev) => {if (!drop.contains(ev.relatedTarget)) drop.classList.remove('dragging');};
  drop.ondrop = async (ev) => {
    ev.preventDefault();
    drop.classList.remove('dragging');
    if (busySelecting()) return;
    s.reading = true;
    controls();
    try {
      const items = [...(ev.dataTransfer.items || [])].filter((it) => it.kind === 'file');
      const entries = items.map((it) => it.webkitGetAsEntry?.());
      if (entries.length && entries.every(Boolean)) {
        const list = [];
        for (const entry of entries) await traverse(entry, '', list);
        addFiles(list);
      } else addFiles(selected(ev.dataTransfer.files));
    } catch (e) {
      toast(e.message || '无法读取文件夹，请使用文件选择器');
    } finally {
      s.reading = false;
      controls();
    }
  };
  function renderDevices() {
    const list = targets();
    if (s.selected && !target()) {
      s.selected = null;
      $('pairingDialog').close();
      toast('所选设备已离线');
    }
    const key = JSON.stringify([s.selected, list]);
    if (key === s.lastDevices) return;
    s.lastDevices = key;
    $('deviceList').hidden = !list.length;
    $('deviceEmpty').hidden = !!list.length;
    $('deviceSummary').textContent = list.length ? `${list.length} 台可用设备${preview ? ' · 预览' : ''}` : '正在发现局域网设备';
    $('deviceList').replaceChildren(...list.map((d) => {
      const chosen = d.id === s.selected;
      const button = action('', 'device' + (chosen ? ' selected' : ''), () => {
        if (busySelecting()) return;
        s.selected = d.id;
        renderDevices();
        controls();
        $('deviceList').querySelector('.selected')?.focus({preventScroll:true});
      });
      button.dataset.deviceId = d.id;
      button.setAttribute('aria-pressed', String(chosen));
      const copy = el('span','text');
      const title = el('b','device-name',d.name);
      title.title = d.name;
      const hint = d.local ? '当前电脑 · 已连接' : (d.paired ? '已配对' : '未配对') + ' · ' + d.address.split(':')[0];
      copy.append(title, el('span','meta ellipsis',hint));
      const check = el('span','device-check');
      check.append(icon('check'));
      const mobile = /iphone|android|手机|平板|ipad/i.test(d.name);
      button.append(glyph(mobile ? 'mobile' : 'screen', mobile ? 'green' : ''), copy, check);
      return button;
    }));
    controls();
  }

  // Only replace the information part of active rows: buttons retain focus
  // and pointer capture while progress snapshots are arriving.
  function renderJobs(container, jobs) {
    const children = new Map([...container.children].map((row) => [row.dataset.id, row]));
    for (const [i, job] of jobs.entries()) {
      const id = job.transfer_id;
      let row = children.get(id);
      children.delete(id);
      if (!row) {
        row = el('div','row');
        row.dataset.id = id;
        row.append(glyph('transfer'), el('div','info'));
      }
      if (row !== container.children[i]) container.insertBefore(row, container.children[i] || null);
      const signature = JSON.stringify(job);
      if (row.signature === signature) continue;
      row.signature = signature;
      const terminal = finished(job);
      const receive = job.direction === 'receive';
      const phase = job.phase;
      const pending = phase === 'pending';
      const detail = row.children[1];
      const prepared = !job.download && receive && job.browser_receive;
      const label = job.download ? '浏览器下载 · ' + job.peer :
        job.phase === 'uploading' ? '上传至电脑' : (receive ? '来自 ' : '发送到 ') + job.peer;
      const title = el('div','row-title');
      const b = el('b', '', label);
      b.title = label;
      const tag = el('span','tag ' + phase, phases[phase] || phase);
      if (phase === 'completed' && prepared) tag.textContent = '已备好';
      if (phase === 'completed' && job.download) tag.textContent = '已输出';
      title.append(b,tag);
      detail.replaceChildren(title);
      if (row.dataset.phase !== phase) {
        row.dataset.phase = phase;
        const done = phase === 'completed';
        const symbol = done ? 'check' : terminal ? 'close' : pending ? 'download' : receive ? 'download' : 'plane';
        row.firstElementChild.replaceWith(glyph(symbol, done ? 'green' : phase === 'failed' ? 'red' : terminal ? 'gray' : ''));
        row.querySelector('button')?.remove();
        if (!terminal) {
          const button = action(pending ? '查看请求' : '取消', 'secondary', () => {
            if (pending) openIncoming(id);
            else if (phase === 'uploading') s.upload?.abort();
            else cancelJob(id,button);
          });
          row.append(button);
        }
      }
      if (phase === 'transferring' || phase === 'uploading') {
        const estimate = job.download === 'zip';
        const percent = job.total ? Math.min(estimate ? 99 : 100, 100 * job.completed / job.total) : 0;
        const progress = el('progress');
        progress.max = 100;
        progress.value = percent;
        progress.setAttribute('aria-label', label);
        const meta = el('div','progress-meta');
        const fileName = el('span','file',job.current_file || '正在准备文件');
        fileName.title = fileName.textContent;
        meta.append(fileName, el('span','',`${bytes(job.completed)} / ${estimate ? '约 ' : ''}${bytes(job.total)}`),
          el('strong','', job.bytes_per_second ? bytes(job.bytes_per_second) + '/s' : '—'),
          el('span','',eta(job.eta_seconds)));
        const step = job.download ? '下载中' : (prepared && job.local ? '准备下载' : phases[phase]);
        tag.textContent = `${step} · ${estimate ? '约 ' : ''}${Math.floor(percent)}%`;
        detail.append(progress,meta);
      } else {
        const summaryText = job.files || job.directories ? summary(job) : '';
        const dest = phase !== 'completed' ? '' : job.download ? '响应已输出，保存结果以浏览器为准' :
          prepared ? '已生成下载链接' : (receive || job.local ? '电脑已保存' : '');
        const text = [job.current_file, summaryText, dest, terminal ? hhmm(job.updated_ms) : ''].filter(Boolean).join(' · ');
        const meta = el('span','meta ellipsis',text);
        meta.title = text;
        detail.append(meta);
        if (job.message) detail.append(el('p', phase === 'failed' ? 'error' : '', job.message));
      }
    }
    for (const row of children.values()) row.remove();
  }
  function renderDownloads() {
    const downloads = s.view.downloads;
    const key = JSON.stringify(downloads);
    if (key === s.lastFiles) return;
    s.lastFiles = key;
    const list = $('downloads');
    list.replaceChildren();
    if (!downloads.length) return;
    const hasZip = downloads.some((item) => item.archive);
    list.append(el('b','', '可下载的文件'), el('p','', hasZip ?
      '整批 ZIP 保留文件夹。每批仅可选择打包或逐个下载，点击后链接即失效。' :
      '链接仅可使用一次，请在到期前保存。'));
    for (const item of downloads) {
      if (!/^\/api\/download\/[0-9a-f]{32}$/.test(item.url)) continue;
      const row = el('div','download-row');
      if (item.archive) row.classList.add('bundle');
      const link = el('a');
      link.href = item.url;
      link.title = item.name;
      link.download = item.name.split('/').pop();
      link.append(icon('download'),item.archive ? `打包下载 · ${countText(item.items)} 项（ZIP）` : item.name);
      link.onclick = (event) => {
        if (link.dataset.started) {event.preventDefault();return;}
        link.dataset.started = '1';
        toast('已请求下载 ' + item.name);
        setTimeout(() => { delete link.dataset.started; refresh(); }, 1000);
      };
      row.append(link, el('small','',`${bytes(item.size)} · ${hhmm(item.expires_ms)} 到期`));
      list.append(row);
    }
  }
  function activity() {
    const jobs = s.view.transfers;
    const active = jobs.filter((job) => !finished(job) && job.transfer_id !== s.uploadJob?.transfer_id);
    renderJobs($('active'), active);
    renderJobs($('recent'), jobs.filter(finished).slice(0,24));
    renderDownloads();
    $('activityEmpty').hidden = !!(jobs.length || s.upload || s.view.downloads.length);
    $('activityCaption').textContent = active.length ? `${active.length} 项进行中` : '本次运行';
    const pending = active.filter((job) => job.phase === 'pending');
    if (s.incoming && !pending.some((job) => job.transfer_id === s.incoming)) {
      s.incoming = null;
      $('incomingDialog').close();
    }
    for (const key of s.dismissed) {
      if (!pending.some((job) => job.transfer_id === key)) s.dismissed.delete(key);
    }
    if (!document.querySelector('dialog[open]') && s.connected) {
      const next = pending.find((job) => !s.dismissed.has(job.transfer_id));
      if (next) openIncoming(next.transfer_id);
    }
  }
  function openIncoming(id) {
    const job = s.view.transfers.find((t) => t.transfer_id === id && t.phase === 'pending');
    if (!job || !s.connected) return;
    s.incoming = id;
    $('incomingDialog').dataset.id = id;
    s.dismissed.add(id);
    $('incomingSender').textContent = job.peer;
    $('incomingSummary').textContent = summary(job);
    const names = job.preview.map((name) => el('div','',name));
    const missing = job.files + (job.directories || 0) - names.length;
    if (missing > 0) names.push(el('div','',`另有 ${missing} 项`));
    $('incomingNames').replaceChildren(...names);
    const unsupported = tooLarge(job);
    $('receiveHint').textContent = '接收后请在 10 分钟内开始下载。' +
      (job.files > 128 || !job.files ? '此批次将打包为 ZIP。' : '多文件可打包下载。') +
      (job.local ? '' : '要保存到电脑，请在电脑端接收。');
    message('incomingError',unsupported ? '此批次超过浏览器限制，请分批发送。' : '');
    $('acceptIncomingButton').disabled = unsupported;
    $('rejectIncomingButton').disabled = false;
    $('incomingDialog').showModal();
  }
  function tooLarge(job) {
    const cfg = limits();
    return !cfg || job.files > cfg.files || job.total > cfg.total || job.largest_file > cfg.file;
  }
  async function decide(accept) {
    const id = s.incoming;
    if (!id || !$('incomingDialog').open || $('incomingDialog').dataset.id !== id) return;
    $('acceptIncomingButton').disabled = $('rejectIncomingButton').disabled = true;
    try {
      if (preview) previewDecision(id,accept);
      else await post(`/api/incoming/${id}/${accept ? 'accept' : 'reject'}`);
      if (s.incoming === id) $('incomingDialog').close();
      toast(accept ? '已确认接收' : '已拒绝接收');
      if (accept) document.querySelector('.activity').scrollIntoView({block:'nearest'});
      await refresh();
    } catch (e) {
      if (s.incoming === id) {
        message('incomingError',e.message);
        $('acceptIncomingButton').disabled = $('rejectIncomingButton').disabled = false;
      }
      await refresh();
    }
  }
  async function cancelJob(id,button) {
    if (preview) {previewFinish(id,'cancelled');return;}
    button.disabled = true;
    if (s.offer?.id===id) s.offer.cancelled=true;
    try {
      await post(`/api/transfers/${id}/cancel`);
      toast('已请求取消');
    } catch (e) {toast(e.message);}
    finally {button.disabled = false; await refresh();}
  }
  $('acceptIncomingButton').onclick = () => decide(true);
  $('rejectIncomingButton').onclick = () => decide(false);
  for (const close of document.querySelectorAll('.close')) close.onclick = () => close.closest('dialog').close();
  for (const dialog of document.querySelectorAll('dialog')) {
    dialog.addEventListener('close', () => {
      // A second offer may already have reused this modal before the queued close event.
      if (dialog.open) return;
      if (dialog.id === 'incomingDialog') s.incoming = null;
      if (dialog.id === 'pairingDialog') $('pairingCode').value = '';
      activity();
    });
  }

  function snapshot(next) {
    const previous = s.view;
    s.view = {...next, downloads:next.downloads ?? previous.downloads};
    const cfg = limits();
    if (s.offer) {
      const pending = s.offer;
      const job = next.transfers.find(j => j.transfer_id === pending.id);
      if (job && finished(job)) {
        s.offer = null;
        renderFiles();
      } else if (job?.phase === 'transferring' && s.connected) {
        s.offer = null;
        if (pending.revision === s.selectionRevision && !pending.cancelled) {
          sendBody(pending);
        } else {
          post('/api/transfers/'+pending.id+'/cancel').catch(()=>{});
        }
      }
    }
    if (s.uploadJob) {
      const progress = (next.uploads || []).find((u) => u.id === s.uploadJob.transfer_id);
      if (progress?.current_file) {
        s.uploadJob.current_file = s.files.length > 1 ?
          `${progress.index}/${s.files.length} · ${progress.current_file}` : progress.current_file;
        renderJobs($('upload'),[s.uploadJob]);
      }
    }
    if (s.incoming && JSON.stringify(previous.limits) !== JSON.stringify(cfg)) {
      const job = next.transfers.find((j) => j.transfer_id === s.incoming && j.phase === 'pending');
      if (job && !$('rejectIncomingButton').disabled) {
        $('acceptIncomingButton').disabled = tooLarge(job);
        message('incomingError',tooLarge(job) ? '此批次超过浏览器限制，请分批发送。' : '');
      }
    }
    $('limits').textContent = cfg ? `单文件 ${formatLimit(cfg.file)} · ${batchLimit(cfg)}` : '正在读取容量限制';
    for (const job of next.transfers) {
      const id = job.transfer_id;
      if (!finished(job)) continue;
      if (s.submitted.has(id)) {
        if (job.phase === 'completed' && s.submitted.get(id) === s.selectionRevision) {
          s.files = [];
          s.selectionRevision++;
          renderFiles();
        }
        s.submitted.delete(id);
      }
      const earlier = previous.transfers.find((j) => j.transfer_id === id);
      if (earlier && !finished(earlier)) {
        const done = job.phase === 'completed';
        toast(job.message || (done && job.download ? '响应已输出，请在浏览器中确认保存结果' :
          done && job.browser_receive ? '文件已备好' : phases[job.phase]));
      }
    }
    $('hostName').textContent = next.name;
    $('hostCode').textContent = next.pairing_code;
    $('browserName').textContent = next.browser?.name || '预览浏览器';
    const address = ['127.0.0.1','localhost'].includes(location.hostname) ? next.web_url : location.origin;
    $('hostUrl').textContent = $('webAddress').textContent = preview ? '静态预览' : address;
    if (next.browser) $('introCopy').textContent = '本浏览器：' + next.browser.name + '　·　在电脑端选择此名称即可发来文件。';
    message('warning', next.warning);
    renderDevices();
    activity();
    controls();
  }

  // Keep File objects in the sender tab until the recipient approves this ID.
  async function upload(code) {
    const device = target();
    if (!s.files.length || !device || busySelecting() || !s.connected || selectionIssue()) return;
    if (preview) { previewSend(device); return; }
    const revision = s.selectionRevision;
    // A temporary SSE reconnect changes the feed epoch, not ownership of
    // the File objects or an in-flight offer POST.
    const page = s.page;
    s.checking = true;
    controls();
    try {
      const {transfer_id:id} = await call('/api/transfers/offer',{method:'POST',
        headers:{'Content-Type':'application/json'},
        body:JSON.stringify({device_id:device.id,page_id:page,pairing_code:code,
          files:s.files.map(({file,path})=>({path,name:file.name,size:file.size}))})});
      if (page !== s.page || revision !== s.selectionRevision) {
        post('/api/transfers/'+id+'/cancel').catch(()=>{});
        return;
      }
      s.offer = {id,device,revision,page};
      s.submitted.set(id,revision);
      document.querySelector('.activity').scrollIntoView({block:'nearest'});
      await refresh();
    } catch (e) {
      if (page !== s.page) return;
      if (e.status === 401) requireLogin('会话已失效，请重新连接');
      else {
        toast(e.message);
        // The server may have created an offer whose reply never arrived.
        // Detach that feed so even this unknown ID is eventually reclaimed.
        if (!e.status && !s.offer) { s.page=pageId(); reconnect(e.message); }
      }
    } finally {s.checking=false; renderFiles();}
  }

  function sendBody({id,device,page}) {
    const form = new FormData();
    for (const {file,path} of s.files) {
      form.append('relative_path', path);
      form.append('files', file, file.name);
    }
    const xhr = new XMLHttpRequest();
    const job = {
      transfer_id:id, phase:'uploading', peer:device.name,
      total:s.batch.total, completed:0, bytes_per_second:0, eta_seconds:null,
      current_file:s.files.length === 1 ? s.files[0].path : s.files.length + ' 个文件',
    };
    xhr.open('POST','/api/transfers/upload');
    xhr.setRequestHeader('X-LanDrop-Upload',id);
    xhr.setRequestHeader('X-LanDrop-Page',page);
    xhr.responseType = 'json';
    s.upload = xhr;
    s.uploadJob = job;
    renderJobs($('upload'),[job]);
    renderFiles();
    activity();
    document.querySelector('.activity').scrollIntoView({block:'nearest'});
    let last = performance.now(), lastBytes = 0;
    xhr.upload.onprogress = (event) => {
      if (!event.lengthComputable || !event.total || s.upload !== xhr) return;
      const now = performance.now();
      job.completed = Math.round(job.total * event.loaded / event.total);
      const dt = (now - last) / 1000;
      if (dt >= .15) {
        const rate = (job.completed - lastBytes) / dt;
        const weight = job.bytes_per_second ? 1 - Math.exp(-dt/.65) : 1;
        job.bytes_per_second += (rate - job.bytes_per_second) * weight;
        job.eta_seconds = job.bytes_per_second > 0 ? Math.ceil((job.total - job.completed) / job.bytes_per_second) : null;
        lastBytes = job.completed;
        last = now;
      }
      renderJobs($('upload'),[job]);
    };
    const reset = () => {
      if (s.upload !== xhr) return false;
      s.upload = null;
      s.uploadJob = null;
      renderJobs($('upload'),[]);
      renderFiles();
      activity();
      return true;
    };
    xhr.onerror = () => { if (reset()) {
      post('/api/transfers/'+id+'/cancel').catch(()=>{});
      toast('上传中断，请检查网络并重试'); refresh();
    } };
    xhr.onabort = () => { if (reset()) { post('/api/transfers/'+id+'/cancel').catch(()=>{}); toast('已取消上传'); } };
    xhr.onload = () => {
      if (!reset()) return;
      if (xhr.status === 401) { requireLogin('会话已失效，请重新连接'); return; }
      if (xhr.status !== 200 || xhr.response?.transfer_id !== id) {
        post('/api/transfers/'+id+'/cancel').catch(()=>{});
        toast(xhr.response?.error || `上传失败（${xhr.status}）`);
        refresh();
        return;
      }
      controls();
      if (!s.view.transfers.some(t=>t.transfer_id===id && finished(t))) toast('文件已发送，正在等待保存结果');
      // Small transfers may finish before the HTTP response arrives.
      refresh();
    };
    xhr.send(form);
  }
  $('sendButton').onclick = () => {
    const d = target();
    if (!d || s.upload || !s.connected) return;
    if (d.paired || preview) {upload('');return;}
    $('pairingDeviceName').textContent = d.name;
    $('pairingCode').value = '';
    message('pairingError','');
    $('pairingDialog').showModal();
    $('pairingCode').focus();
  };
  $('pairingForm').onsubmit = (ev) => {
    ev.preventDefault();
    const pin = $('pairingCode').value.trim();
    if (!/^[0-9]{6}$/.test(pin)) {message('pairingError','请输入六位数字');return;}
    $('pairingDialog').close();
    upload(pin);
  };

  async function call(path,options) {
    const timeout = new AbortController();
    const timer = setTimeout(() => timeout.abort(), 10000);
    try {
      const res = await fetch(path,{...options,signal:timeout.signal,credentials:'same-origin',cache:'no-store'});
      const data = await res.json().catch(() => null);
      if (!res.ok || !data) {
        const err = new Error(data?.error || `请求未能完成（${res.status}）`);
        err.status = res.status;
        throw err;
      }
      return data;
    } catch (e) {
      if (e.status) throw e;
      throw new Error('无法连接电脑，请确认 Web 服务已开启');
    } finally { clearTimeout(timer); }
  }
  const post = (url) => call(url, {method:'POST'});
  function stopFeed() {
    ++s.epoch;
    clearTimeout(s.reconnect);
    s.stream?.close();
    s.stream = null;
  }
  function requireLogin(error = '') {
    stopFeed();
    s.page=pageId();
    status('需要连接');
    s.offer=null;
    s.upload?.abort();
    s.view = empty();
    s.selected = null;
    $('introCopy').textContent = '选择文件和接收设备，在同一局域网内传输。';
    $('webAddress').textContent = '未连接';
    $('limits').textContent = '连接电脑后显示每批上限';
    s.files = [];
    s.submitted.clear();
    for (const id of ['hostName','hostCode','browserName','incomingNames','incomingSummary','incomingSender','pairingDeviceName']) $(id).textContent = '';
    for (const dlg of document.querySelectorAll('dialog[open]:not(#connectionDialog)')) dlg.close();
    message('warning','');
    renderFiles();
    renderDevices();
    activity();
    message('connectionError',error);
    $('accessToken').value = '';
    if (!$('connectionDialog').open) $('connectionDialog').showModal();
  }
  function reconnect(error) {
    stopFeed();
    status('正在重连','offline');
    message('warning',error || '与电脑的连接已中断，正在尝试恢复…');
    const delay = Math.min(10000, 700 * 2 ** Math.min(s.retry++, 4));
    s.reconnect = setTimeout(connect, delay);
  }
  function subscribe() {
    const feed = new EventSource('/api/events?page_id='+s.page);
    s.stream = feed;
    feed.onmessage = (event) => {
      if (feed !== s.stream) return;
      try {
        const view = JSON.parse(event.data);
        if (!view.authenticated) throw new Error('Invalid state');
        s.retry = 0;
        status('Web 已连接','online');
        snapshot(view);
      } catch (e) {
        console.error('无法处理状态更新',e);
        reconnect('未能读取传输状态，正在重新连接');
      }
    };
    feed.onerror = () => { if (feed === s.stream) reconnect(); };
  }
  async function connect() {
    if (preview) return;
    stopFeed();
    const epoch = s.epoch;
    try {
      const data = await call('/api/state');
      if (epoch !== s.epoch) return;
      $('connectionDialog').close();
      snapshot(data);
      subscribe();
    } catch (e) {
      if (epoch !== s.epoch) return;
      if (e.status === 401) requireLogin(s.retry ? '会话已失效，请使用新的访问令牌' : '');
      else reconnect(e.message);
    }
  }
  async function refresh() {
    if (preview) {activity(); return;}
    if (!s.stream) {await connect();return;}
    const feed = s.stream;
    const before = s.view;
    try {
      const data = await call('/api/state');
      // Never replace a newer SSE update with an older GET response.
      if (feed === s.stream && before === s.view) snapshot(data);
    } catch (e) {
      if (feed !== s.stream) return;
      if (e.status === 401) requireLogin('会话已失效，请重新连接');
      else reconnect(e.message);
    }
  }
  async function login(token) {
    if (!token) {message('connectionError','请粘贴访问令牌');return;}
    stopFeed();
    $('connectionSubmit').disabled = true;
    message('connectionError','');
    try {
      await call('/api/session',{method:'POST',headers:{Authorization:'Bearer ' + token}});
      $('accessToken').value = '';
      await connect();
    } catch (e) {requireLogin(e.message);}
    finally {$('connectionSubmit').disabled = false;}
  }
  $('connectionDialog').oncancel = (ev) => ev.preventDefault();
  $('connectionForm').onsubmit = (ev) => {ev.preventDefault(); login($('accessToken').value.trim());};
  $('settingsButton').onclick = () => {
    if (preview || s.connected) $('settingsDialog').showModal();
    else connect();
  };
  $('refreshButton').onclick = async () => {
    if (preview) {
      s.scanned = !s.scanned;
      s.view.devices = s.scanned ? [] : previewDevices;
      renderDevices();
    } else {
      await refresh();
      if (s.connected) toast('设备列表已刷新');
    }
  };
  $('logout').onclick = async () => {
    if (preview) {$('settingsDialog').close();return;}
    stopFeed();
    try {await post('/api/logout');requireLogin();}
    catch (e) {$('settingsDialog').close();toast(e.message);connect();}
  };
  $('copyAddressButton').onclick = async () => {
    if (preview) {toast('请运行 Windows 版获取地址');return;}
    try {
      await navigator.clipboard.writeText($('webAddress').textContent);
      toast('已复制 Web 地址');
    } catch {
      const range = document.createRange();
      range.selectNodeContents($('webAddress'));
      window.getSelection().removeAllRanges();
      window.getSelection().addRange(range);
      toast('地址已选中，请手动复制');
    }
  };
  window.addEventListener('online', () => {if (!s.connected && !preview) connect();});
  window.addEventListener('pageshow', (event) => { if (event.persisted && !preview) connect(); });
  window.addEventListener('pagehide', () => {
    stopFeed();
    s.page=pageId();
    // Reloading loses File objects; never leave an unfulfillable request behind.
    if (s.offer) {
      const {id}=s.offer;
      s.offer=null;
      s.submitted.delete(id);
      fetch('/api/transfers/'+id+'/cancel',{method:'POST',keepalive:true}).catch(()=>{});
    }
  });
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && !preview && !$('connectionDialog').open) refresh();
  });

  // Static design preview is opt-in by opening index.html directly. Live
  // services never simulate peers, success, or traffic on API failure.
  const previewDevices = [
    {id:'demo-1',name:'书房电脑',address:'192.168.1.8',paired:true},
    {id:'demo-2',name:'Android 手机',address:'192.168.1.26',paired:false},
  ];
  let sequence = 0;
  function previewJob(name,receive) {
    const files = receive ? ['旅途照片.jpg','行程.pdf'] : s.files.map((f) => f.path);
    const j = {
      transfer_id:'demo-' + (++sequence),peer:name,files:files.length,preview:files,
      phase:receive ? 'pending' : 'transferring',completed:0,total:receive ? 18970000 : total(s.files),
      direction:receive ? 'receive' : 'send',current_file:files[0],updated_ms:Date.now(),
    };
    s.view.transfers.unshift(j);
    activity();
    return j;
  }
  function previewAnimate(j) {
    const start = performance.now();
    const timer = setInterval(() => {
      if (finished(j)) { clearInterval(timer);return; }
      const fraction = Math.min((performance.now() - start) / 6200,1);
      j.completed = Math.round(j.total * fraction);
      j.bytes_per_second = j.total / 6.2;
      j.eta_seconds = Math.ceil((1 - fraction) * 6.2);
      j.current_file = j.preview[Math.min(j.files-1,Math.floor(fraction * j.files))];
      if (fraction === 1) previewFinish(j.transfer_id,'completed');
      else activity();
    },125);
  }
  function previewFinish(id,phase) {
    const j = s.view.transfers.find((j) => j.transfer_id === id);
    j.phase = phase;
    activity();
  }
  function previewDecision(id,accept) {
    if (!accept) {previewFinish(id,'rejected');return;}
    const j = s.view.transfers.find((j) => j.transfer_id === id);
    j.phase = 'transferring';
    j.browser_receive = true;
    previewAnimate(j);
  }
  function previewSend(device) {previewAnimate(previewJob(device.name,false));}
  renderFiles();
  if (preview) {
    $('preview').hidden = false;
    $('previewIncoming').onclick = () => previewJob('Android 手机',true);
    status('界面预览','online');
    snapshot({...empty(),name:'预览电脑',pairing_code:'000000',devices:previewDevices});
  } else {
    const secret = new URLSearchParams(location.hash.slice(1)).get('join');
    if (location.hash) history.replaceState(null,'',location.pathname);
    if (secret) login(secret);
    else connect();
  }
})();
