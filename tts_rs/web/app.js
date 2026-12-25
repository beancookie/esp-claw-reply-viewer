'use strict';

const API_HEADER = { 'X-Requested-With': 'esp-claw-tts' };
const DEVICE_ADMIN_URL = 'http://172.16.1.54/#status';
const TAB_NAMES = ['overview', 'settings', 'preview', 'requests', 'device'];

const $ = (id) => document.getElementById(id);

let activeTab = 'overview';

let currentSettings = null;
let voices = [];
let previewUrl = null;
let previewing = false;
let lastStartedMs = null;
let lastAutostartSupported = false;
let shuttingDown = false;
let liveBusy = false;
let liveTimer = null;
const requestNodeCaches = { row: new Map(), card: new Map() };

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function formatBytes(bytes) {
  const value = Number(bytes) || 0;
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KiB`;
  return `${(value / (1024 * 1024)).toFixed(2)} MiB`;
}

function formatUptime(seconds) {
  const total = Math.max(0, Math.floor(Number(seconds) || 0));
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (days > 0) return `${days} 天 ${hours} 小时 ${minutes} 分`;
  if (hours > 0) return `${hours} 小时 ${minutes} 分 ${secs} 秒`;
  if (minutes > 0) return `${minutes} 分 ${secs} 秒`;
  return `${secs} 秒`;
}

function formatClock(ms) {
  if (!ms) return '-';
  const date = new Date(Number(ms));
  const pad = (value) => String(value).padStart(2, '0');
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function shortenPath(path, maxChars = 24) {
  const full = String(path || '').trim();
  if (!full) return '';
  if (full.length <= maxChars) return full;

  const isWindows = /^[A-Za-z]:[\\/]/.test(full);
  const sep = full.includes('\\') ? '\\' : '/';
  const prefix = isWindows ? full.slice(0, 3) : full.startsWith('/') ? '/' : '';
  const rest = isWindows ? full.slice(3) : full.replace(/^\/+/, '');
  const parts = rest.split(/[\\/]+/).filter(Boolean);
  if (parts.length <= 1) {
    const available = Math.max(6, maxChars - prefix.length - 1);
    const name = parts[0] || rest;
    return `${prefix}${name.slice(0, available)}…`;
  }

  const head = prefix + parts[0];
  let tailParts = [];
  for (let index = parts.length - 1; index >= 1; index -= 1) {
    const next = [parts[index], ...tailParts];
    const candidate = `${head}${sep}…${sep}${next.join(sep)}`;
    if (candidate.length > maxChars && tailParts.length > 0) break;
    tailParts = next;
  }
  const candidate = `${head}${sep}…${sep}${tailParts.join(sep)}`;
  if (candidate.length <= maxChars) return candidate;

  const last = parts[parts.length - 1];
  const available = Math.max(4, maxChars - head.length - sep.length - 1 - sep.length - 1);
  return `${head}${sep}…${sep}${last.slice(0, available)}…`;
}

function setPathValue(id, fullPath, emptyText = '-') {
  const node = $(id);
  if (!node) return;
  const full = fullPath ? String(fullPath) : '';
  const display = full ? shortenPath(full) : emptyText;
  node.textContent = display;
  node.dataset.full = full;
  node.title = full || emptyText;
  const button = document.querySelector(`[data-copy="${id}"]`);
  if (button) {
    button.classList.toggle('hidden', !full);
    button.disabled = !full;
  }
}

async function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Fall through to the legacy copy path.
    }
  }
  const helper = document.createElement('textarea');
  helper.value = text;
  helper.setAttribute('readonly', '');
  helper.style.position = 'fixed';
  helper.style.top = '0';
  helper.style.left = '-9999px';
  document.body.appendChild(helper);
  helper.select();
  try {
    if (!document.execCommand('copy')) throw new Error('copy failed');
  } finally {
    helper.remove();
  }
}

async function copyFromButton(button) {
  const target = $(button.dataset.copy || '');
  const full = target?.dataset.full || '';
  if (!full) return;
  try {
    await copyText(full);
    toast(`${button.dataset.copyLabel || '路径'}已复制`, 'success');
  } catch {
    toast('复制失败，请手动复制路径', 'error');
  }
}

function toast(message, kind = 'info') {
  const wrap = $('toast-wrap');
  if (!wrap) return;
  const item = document.createElement('div');
  const kindClass =
    kind === 'error'
      ? 'alert-error'
      : kind === 'success'
        ? 'alert-success'
        : 'alert-info';
  item.className = `pointer-events-auto alert ${kindClass} text-[12px] leading-relaxed shadow-lg`;
  item.textContent = message;
  wrap.appendChild(item);
  window.setTimeout(
    () => {
      item.classList.add('opacity-0');
      item.style.transition = 'opacity 180ms ease';
      window.setTimeout(() => item.remove(), 220);
    },
    kind === 'error' ? 5200 : 3200,
  );
}

async function fetchJson(url, options = {}) {
  const method = (options.method || 'GET').toUpperCase();
  const headers = { ...(options.headers || {}) };
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (method !== 'GET' && method !== 'HEAD') Object.assign(headers, API_HEADER);

  let response;
  try {
    response = await fetch(url, {
      method,
      headers,
      body: options.body,
      cache: 'no-store',
    });
  } catch {
    throw new Error('无法连接服务，请确认 ESP-Claw TTS 正在运行。');
  }

  const text = await response.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!response.ok) {
    let detail = text.trim() || `请求失败（HTTP ${response.status}）`;
    if (data && data.detail !== undefined) {
      detail = typeof data.detail === 'string' ? data.detail : JSON.stringify(data.detail);
    }
    throw new Error(detail);
  }
  return { response, data };
}

function setPill(state, text) {
  const pill = $('status-pill');
  const base =
    'badge badge-soft flex-1 justify-center gap-1.5 py-2.5 sm:flex-none ';
  if (state === 'ok') pill.className = base + 'badge-success';
  else if (state === 'error') pill.className = base + 'badge-error';
  else pill.className = base + 'badge-ghost';
  $('status-text').textContent = text;

  const dot = $('status-dot');
  if (state === 'ok') dot.className = 'inline-block h-2 w-2 rounded-full bg-success';
  else if (state === 'error') dot.className = 'inline-block h-2 w-2 rounded-full bg-error';
  else dot.className = 'inline-block h-2 w-2 rounded-full bg-base-content/30';
}

function applyCache(cache) {
  $('cache-bytes').textContent = formatBytes(cache.bytes || 0);
  $('cache-limit').textContent = `上限 ${formatBytes(cache.max_bytes || 0)} · TTL ${cache.ttl_s ?? '-'} 秒`;
  $('cache-entries').textContent = `${cache.entries ?? 0} / ${cache.segments ?? 0}`;
  $('cache-inflight').textContent = `预取中 ${cache.inflight ?? 0} 个任务`;
}

function applyAutostart(autostart) {
  const toggle = $('autostart-toggle');
  lastAutostartSupported = Boolean(autostart.supported);
  toggle.disabled = !lastAutostartSupported;
  toggle.checked = Boolean(autostart.enabled);
  $('autostart-hint').textContent = lastAutostartSupported
    ? '登录 Windows 后自动在托盘运行，不打开浏览器。'
    : '当前平台不支持开机自启（仅 Windows）。';
  $('autostart-command').textContent = autostart.command
    ? `注册表命令：${autostart.command}`
    : '';
}

function applyStatus(data) {
  lastStartedMs = data.started_ms;
  $('status-version').textContent = `v${data.version || '?'}`;
  setPill('ok', '运行中 · Edge');
  $('stat-uptime').textContent = formatUptime(data.uptime_s);
  $('stat-listen').textContent = data.listen || `0.0.0.0:${data.port}`;
  setPathValue('stat-data-dir', data.data_dir || '');
  const dbDegraded = Boolean(data.db_degraded);
  setPathValue('stat-db', data.db_path || '', dbDegraded ? '不可用' : '正常');
  const dbState = $('stat-db-state');
  if (dbState) {
    dbState.className = `badge badge-xs shrink-0 ${dbDegraded ? 'badge-warning' : 'badge-success'}`;
    dbState.textContent = dbDegraded ? '降级' : '正常';
  }
  setPathValue('stat-log', data.log_path || '', '控制台模式');
  $('degraded-banner').classList.toggle('hidden', !dbDegraded);
  $('degraded-text').textContent = dbDegraded
    ? `数据库文件 ${shortenPath(data.db_path) || '路径'} 不可用，当前设置与最近请求仅保存在内存中。`
    : '';
  $('degraded-text').title = dbDegraded ? data.db_path || '' : '';
  applyCache(data.cache || {});
  applyAutostart(data.autostart || {});
}

async function loadStatus({ quiet = false } = {}) {
  const spinner = $('status-spinner');
  if (!quiet) spinner.classList.remove('hidden');
  try {
    const { data } = await fetchJson('/api/status');
    applyStatus(data);
    return data;
  } catch (error) {
    if (!shuttingDown) {
      setPill('error', '未连接');
      if (!quiet) toast(error.message, 'error');
    }
    return null;
  } finally {
    spinner.classList.add('hidden');
  }
}

function applySettings(settings) {
  currentSettings = settings;
  $('set-default-voice').value = settings.default_voice || '';
  $('set-default-max-chars').value = settings.default_max_chars ?? 300;
  $('set-first-segment-chars').value = settings.first_segment_chars ?? 30;
  $('set-segment-chars').value = settings.segment_chars ?? 55;
  $('set-edge-concurrency').value = settings.edge_concurrency ?? 3;
  $('set-cache-ttl-s').value = settings.cache_ttl_s ?? 120;
  $('set-cache-max-mib').value = Math.max(
    1,
    Math.round((Number(settings.cache_max_bytes) || 0) / 1048576),
  );
}

async function loadSettings(showError = true) {
  try {
    const { data } = await fetchJson('/api/settings');
    applySettings(data);
    return data;
  } catch (error) {
    if (showError) toast(error.message, 'error');
    return null;
  }
}

function readInteger(id, label, min, max) {
  const raw = $(id).value.trim();
  const value = Number(raw);
  if (!Number.isInteger(value) || value < min || value > max) {
    throw new Error(`${label} 必须是 ${min}–${max} 的整数`);
  }
  return value;
}

async function saveSettings(event) {
  if (event) event.preventDefault();
  let payload;
  try {
    payload = {
      default_voice: $('set-default-voice').value.trim(),
      default_max_chars: readInteger('set-default-max-chars', '默认最大字符数', 20, 2000),
      first_segment_chars: readInteger('set-first-segment-chars', '首段字符数', 10, 300),
      segment_chars: readInteger('set-segment-chars', '普通分段字符数', 20, 300),
      edge_concurrency: readInteger('set-edge-concurrency', 'Edge 并发上限', 1, 8),
      cache_ttl_s: readInteger('set-cache-ttl-s', '分段缓存 TTL', 5, 3600),
      cache_max_mib: Number($('set-cache-max-mib').value),
    };
    if (!Number.isFinite(payload.cache_max_mib) || payload.cache_max_mib < 1 || payload.cache_max_mib > 512) {
      throw new Error('分段缓存上限必须是 1–512 MiB');
    }
    payload.cache_max_bytes = Math.round(payload.cache_max_mib * 1048576);
    delete payload.cache_max_mib;
    if (payload.first_segment_chars > payload.segment_chars) {
      throw new Error('首段字符数不能大于普通分段字符数');
    }
    if (!payload.default_voice) {
      throw new Error('默认音色不能为空');
    }
  } catch (error) {
    toast(error.message, 'error');
    return;
  }

  const button = $('save-settings-btn');
  const original = button.textContent;
  button.disabled = true;
  button.textContent = '保存中…';
  try {
    const { data } = await fetchJson('/api/settings', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
    applySettings(data);
    const select = $('preview-voice');
    if (Array.from(select.options).some((option) => option.value === data.default_voice)) {
      select.value = data.default_voice;
    }
    toast('运行参数已保存并立即生效', 'success');
    loadStatus({ quiet: true });
  } catch (error) {
    toast(error.message, 'error');
  } finally {
    button.disabled = false;
    button.textContent = original;
  }
}

function renderVoices(fallbackVoice, failed = false) {
  const datalist = $('voice-list');
  const select = $('preview-voice');
  const previous = select.value;
  datalist.replaceChildren();
  select.replaceChildren();

  let list = voices;
  if (list.length === 0) {
    list = [
      {
        ShortName: fallbackVoice || 'zh-CN-XiaoxiaoNeural',
        Locale: '',
        Gender: '',
        FriendlyName: '',
      },
    ];
  }
  for (const voice of list) {
    const shortName = voice.ShortName || voice.short_name || '';
    if (!shortName) continue;
    const locale = voice.Locale || voice.locale || '';
    const gender = voice.Gender || voice.gender || '';
    const friendly = voice.FriendlyName || voice.friendly_name || '';

    const optionData = document.createElement('option');
    optionData.value = shortName;
    optionData.label = [locale, friendly].filter(Boolean).join(' · ');
    datalist.appendChild(optionData);

    const option = document.createElement('option');
    option.value = shortName;
    option.textContent = `${shortName} · ${locale}${gender ? ' · ' + gender : ''}${friendly ? ' · ' + friendly : ''}`;
    select.appendChild(option);
  }

  const preferred =
    previous ||
    (currentSettings && currentSettings.default_voice) ||
    fallbackVoice;
  const options = Array.from(select.options);
  if (preferred && options.some((option) => option.value === preferred)) {
    select.value = preferred;
  } else if (fallbackVoice && options.some((option) => option.value === fallbackVoice)) {
    select.value = fallbackVoice;
  }
  $('voice-count').textContent = failed
    ? '音色列表加载失败，暂用默认音色'
    : `共 ${voices.length} 个音色`;
}

async function loadVoices(showError = false) {
  try {
    const { data } = await fetchJson('/api/voices', { method: 'GET' });
    voices = Array.isArray(data.voices) ? data.voices : [];
    renderVoices(
      data.default_voice || (currentSettings && currentSettings.default_voice) || '',
      false,
    );
    return true;
  } catch (error) {
    voices = [];
    renderVoices(
      (currentSettings && currentSettings.default_voice) || 'zh-CN-XiaoxiaoNeural',
      true,
    );
    if (showError) toast(error.message, 'error');
    return false;
  }
}

function addCell(row, text, className = '') {
  const cell = document.createElement('td');
  cell.className = className;
  cell.textContent = text;
  row.appendChild(cell);
  return cell;
}

function addTextCell(row, text, maxWidthClass = 'max-w-[220px]') {
  const value = typeof text === 'string' ? text : '';
  const cell = document.createElement('td');
  const wrap = document.createElement('div');
  wrap.className = `${maxWidthClass} truncate text-[11px] ${value ? '' : 'text-base-content/30'}`;
  wrap.textContent = value || '—';
  wrap.title = value;
  cell.appendChild(wrap);
  row.appendChild(cell);
  return wrap;
}

function requestFormat(item) {
  return (
    String(item.format || 'bin')
      .toLowerCase()
      .replace(/[^a-z0-9]/g, '') || 'bin'
  );
}

function requestStatusBadge(item, size = 'badge-xs') {
  const badge = document.createElement('span');
  badge.className = `badge ${size} ${item.status === 200 ? 'badge-success' : 'badge-error'}`;
  badge.textContent = String(item.status ?? '-');
  return badge;
}

function buildRequestAudio(item, { mobile = false } = {}) {
  const audioId = Number(item.id);
  const src = `/api/requests/${audioId}/audio`;
  const wrap = document.createElement('div');
  wrap.className = mobile
    ? 'flex flex-col gap-2 sm:flex-row sm:items-center'
    : 'flex min-w-[220px] items-center gap-1.5';

  const audio = document.createElement('audio');
  audio.controls = true;
  audio.preload = 'none';
  audio.className = mobile ? 'w-full min-w-0 sm:flex-1' : 'w-44';
  audio.src = src;
  audio.title = `请求 #${audioId} 的 TTS 音频`;

  const download = document.createElement('a');
  download.href = src;
  download.download = `tts-${audioId}.${requestFormat(item)}`;
  download.className = mobile ? 'btn btn-sm w-full sm:w-auto' : 'btn btn-ghost btn-xs';
  download.textContent = '下载';
  download.title = '下载 TTS 音频文件';

  wrap.append(audio, download);
  return wrap;
}

function addAudioCell(row, item) {
  const cell = document.createElement('td');
  if (!item.has_audio) {
    const empty = document.createElement('span');
    empty.className = 'text-[11px] text-base-content/30';
    empty.textContent = '—';
    cell.appendChild(empty);
    row.appendChild(cell);
    return cell;
  }
  cell.appendChild(buildRequestAudio(item));
  row.appendChild(cell);
  return cell;
}

function requestMetaItem(label, value) {
  const wrap = document.createElement('div');
  wrap.className = 'min-w-0';
  const dt = document.createElement('dt');
  dt.className = 'text-[10.5px] text-base-content/45';
  dt.textContent = label;
  const dd = document.createElement('dd');
  dd.className = 'mt-0.5 break-words font-mono text-[11px] text-base-content/80';
  dd.textContent = value;
  wrap.append(dt, dd);
  return wrap;
}

function buildRequestRow(item) {
  const row = document.createElement('tr');
  row.className = 'hover:bg-base-200/40';
  addCell(row, formatClock(item.created_at), 'whitespace-nowrap font-mono text-[11px]');
  const voice = addCell(
    row,
    item.voice || '-',
    'max-w-[190px] truncate font-mono text-[11px]',
  );
  voice.title = item.voice || '';
  addCell(
    row,
    (item.format || '-').toUpperCase(),
    'whitespace-nowrap font-mono text-[11px]',
  );
  const inputCell = addTextCell(row, item.input_text);
  if (item.input_label || item.spoken_text) {
    const details = [];
    if (item.input_label) details.push(`label: ${item.input_label}`);
    if (item.spoken_text) details.push(`播报文本: ${item.spoken_text}`);
    if (details.length) {
      inputCell.title = item.input_text
        ? `${item.input_text}\n\n${details.join('\n')}`
        : details.join('\n');
    }
  }
  addAudioCell(row, item);
  addCell(
    row,
    `${Number(item.speed || 0).toFixed(2)}x`,
    'whitespace-nowrap text-right font-mono text-[11px]',
  );
  addCell(row, String(item.input_chars ?? 0), 'text-right font-mono text-[11px]');
  addCell(row, String(item.spoken_chars ?? 0), 'text-right font-mono text-[11px]');
  addCell(row, String(item.bytes ?? 0), 'text-right font-mono text-[11px]');
  addCell(
    row,
    item.segment_count ? `${(item.segment_index ?? 0) + 1}/${item.segment_count}` : '整段',
    'whitespace-nowrap text-[11px] text-base-content/65',
  );

  const statusCell = document.createElement('td');
  statusCell.appendChild(requestStatusBadge(item));
  row.appendChild(statusCell);

  addCell(row, `${item.elapsed_ms ?? 0} ms`, 'whitespace-nowrap text-right font-mono text-[11px]');
  const errorCell = addCell(
    row,
    item.error ? item.error : '—',
    `max-w-[180px] truncate text-[11px] ${item.error ? 'text-error' : 'text-base-content/30'}`,
  );
  errorCell.title = item.error || '';
  return row;
}

function buildRequestCard(item) {
  const card = document.createElement('article');
  card.className = 'min-w-0 rounded-box border border-base-300 bg-base-100 p-3 shadow-xs';

  const head = document.createElement('div');
  head.className = 'flex items-start justify-between gap-2';
  const headInfo = document.createElement('div');
  headInfo.className = 'min-w-0';
  const time = document.createElement('div');
  time.className = 'font-mono text-[11.5px] text-base-content/70';
  time.textContent = `#${item.id} · ${formatClock(item.created_at)}`;
  const badges = document.createElement('div');
  badges.className = 'mt-1 flex flex-wrap items-center gap-1';
  const formatBadge = document.createElement('span');
  formatBadge.className = 'badge badge-ghost badge-xs font-mono';
  formatBadge.textContent = (item.format || '-').toUpperCase();
  const segmentBadge = document.createElement('span');
  segmentBadge.className = 'badge badge-ghost badge-xs';
  segmentBadge.textContent = item.segment_count
    ? `分段 ${(item.segment_index ?? 0) + 1}/${item.segment_count}`
    : '整段';
  badges.append(formatBadge, segmentBadge);
  headInfo.append(time, badges);
  head.append(headInfo, requestStatusBadge(item, 'badge-sm'));

  const textBlock = document.createElement('div');
  textBlock.className = 'mt-2.5 rounded-field bg-base-200/40 p-2.5';
  const textHead = document.createElement('div');
  textHead.className = 'flex flex-wrap items-center gap-1.5';
  const textLabel = document.createElement('span');
  textLabel.className = 'text-[10.5px] font-medium text-base-content/50';
  textLabel.textContent = '文本原文';
  textHead.appendChild(textLabel);
  if (item.input_label) {
    const labelBadge = document.createElement('span');
    labelBadge.className = 'badge badge-ghost badge-xs max-w-full truncate';
    labelBadge.textContent = `label: ${item.input_label}`;
    labelBadge.title = item.input_label;
    textHead.appendChild(labelBadge);
  }
  const text = document.createElement('div');
  text.className = `mt-1 max-h-36 overflow-y-auto whitespace-pre-wrap break-words text-[12.5px] leading-relaxed ${
    item.input_text ? 'text-base-content/85' : 'text-base-content/30'
  }`;
  text.textContent = item.input_text || '—';
  textBlock.append(textHead, text);

  const audioBlock = document.createElement('div');
  audioBlock.className = 'mt-2.5';
  if (item.has_audio) {
    audioBlock.appendChild(buildRequestAudio(item, { mobile: true }));
  } else {
    const empty = document.createElement('div');
    empty.className =
      'rounded-field border border-dashed border-base-300 px-2.5 py-2 text-[11px] text-base-content/35';
    empty.textContent = '无音频文件';
    audioBlock.appendChild(empty);
  }

  const meta = document.createElement('dl');
  meta.className =
    'mt-2.5 grid grid-cols-2 gap-x-3 gap-y-2 border-t border-base-300/70 pt-2.5';
  const voice = requestMetaItem('音色', item.voice || '-');
  voice.className = 'col-span-2 min-w-0';
  meta.append(
    voice,
    requestMetaItem('语速', `${Number(item.speed || 0).toFixed(2)}x`),
    requestMetaItem(
      '分段',
      item.segment_count ? `${(item.segment_index ?? 0) + 1}/${item.segment_count}` : '整段',
    ),
    requestMetaItem('原始字数', String(item.input_chars ?? 0)),
    requestMetaItem('播报字数', String(item.spoken_chars ?? 0)),
    requestMetaItem('音频大小', `${formatBytes(item.bytes ?? 0)} (${item.bytes ?? 0} B)`),
    requestMetaItem('耗时', `${item.elapsed_ms ?? 0} ms`),
  );

  card.append(head, textBlock, audioBlock, meta);
  if (item.error) {
    const error = document.createElement('div');
    error.className =
      'mt-2.5 break-words rounded-field border border-error/30 bg-error/10 px-2.5 py-2 text-[11px] leading-relaxed text-error';
    error.textContent = `错误：${item.error}`;
    card.appendChild(error);
  }
  return card;
}

function buildEmptyRequestRow() {
  const row = document.createElement('tr');
  row.dataset.emptyPlaceholder = '1';
  const cell = addCell(
    row,
    '暂无合成请求记录',
    'py-8 text-center text-[12px] text-base-content/45',
  );
  cell.colSpan = 13;
  return row;
}

function buildEmptyRequestCard() {
  const empty = document.createElement('div');
  empty.dataset.emptyPlaceholder = '1';
  empty.className =
    'rounded-box border border-base-300 px-3 py-8 text-center text-[12px] text-base-content/45';
  empty.textContent = '暂无合成请求记录';
  return empty;
}

// Keep existing rows/cards (and their <audio> elements) connected across polls,
// otherwise rebuilding the list interrupts playback every refresh cycle.
function reconcileRequestContainer(container, cache, requests, buildNode, buildEmpty) {
  if (requests.length === 0) {
    for (const entry of cache.values()) entry.node.remove();
    cache.clear();
    if (!container.firstElementChild) container.appendChild(buildEmpty());
    return;
  }

  for (const child of [...container.children]) {
    if (child.dataset.emptyPlaceholder) child.remove();
  }

  const liveIds = new Set(requests.map((item) => String(item.id)));
  for (const [id, entry] of cache) {
    if (!liveIds.has(id)) {
      entry.node.remove();
      cache.delete(id);
    }
  }

  requests.forEach((item, index) => {
    const id = String(item.id);
    const fingerprint = JSON.stringify(item);
    let entry = cache.get(id);
    if (!entry || entry.fingerprint !== fingerprint) {
      const node = buildNode(item);
      node.dataset.requestNode = '1';
      if (entry) entry.node.replaceWith(node);
      entry = { node, fingerprint };
      cache.set(id, entry);
    }
    const current = container.children[index] || null;
    if (current !== entry.node) container.insertBefore(entry.node, current);
  });
}

function renderRequests(requests) {
  $('requests-summary').textContent = `共 ${requests.length} 条 · 最多保留最近 100 条记录（含文本原文与 TTS 音频文件） · 刷新于 ${formatClock(Date.now())}`;
  reconcileRequestContainer(
    $('requests-body'),
    requestNodeCaches.row,
    requests,
    buildRequestRow,
    buildEmptyRequestRow,
  );
  reconcileRequestContainer(
    $('requests-cards'),
    requestNodeCaches.card,
    requests,
    buildRequestCard,
    buildEmptyRequestCard,
  );
}

async function loadRequests(showError = false) {
  try {
    const { data } = await fetchJson('/api/requests', { method: 'GET' });
    renderRequests(Array.isArray(data.requests) ? data.requests : []);
    return true;
  } catch (error) {
    if (showError) toast(error.message, 'error');
    return false;
  }
}

function setPreviewLoading(loading) {
  previewing = loading;
  const button = $('preview-btn');
  button.disabled = loading;
  $('preview-spinner').classList.toggle('hidden', !loading);
  $('preview-btn-text').textContent = loading ? '合成中…' : '试听合成';
}

async function previewSpeech() {
  if (previewing || shuttingDown) return;
  const text = $('preview-text').value;
  if (!text.trim()) {
    toast('请输入测试文本', 'error');
    return;
  }
  const speed = Number($('preview-speed').value);
  if (!Number.isFinite(speed) || speed < 0.5 || speed > 2) {
    toast('语速必须在 0.5–2.0 之间', 'error');
    return;
  }
  const format = $('preview-format').value;
  const label = $('preview-label').value.trim();
  const voice = $('preview-voice').value;
  const payload = { text, format, speed };
  if (voice) payload.voice = voice;
  if (label) payload.label = label;

  setPreviewLoading(true);
  const started = performance.now();
  try {
    const response = await fetch('/api/test', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...API_HEADER },
      body: JSON.stringify(payload),
      cache: 'no-store',
    });
    if (!response.ok) {
      const raw = await response.text();
      let detail = `合成失败（HTTP ${response.status}）`;
      try {
        const parsed = JSON.parse(raw);
        if (parsed && parsed.detail !== undefined) {
          detail =
            typeof parsed.detail === 'string' ? parsed.detail : JSON.stringify(parsed.detail);
        }
      } catch {
        if (raw.trim()) detail = raw.trim();
      }
      throw new Error(detail);
    }
    const blob = await response.blob();
    if (!blob.size) throw new Error('合成结果为空');
    const actualFormat = response.headers.get('x-audio-format') || format;
    const actualVoice = response.headers.get('x-tts-voice') || voice || '';
    const spoken = response.headers.get('x-spoken-chars') || '?';

    if (previewUrl) URL.revokeObjectURL(previewUrl);
    previewUrl = URL.createObjectURL(blob);
    const audio = $('preview-audio');
    audio.src = previewUrl;
    audio.classList.remove('hidden');
    audio.play().catch(() => {});

    const download = $('preview-download');
    download.href = previewUrl;
    download.download = `preview.${actualFormat}`;
    download.classList.remove('hidden');

    $('preview-empty').classList.add('hidden');
    $('preview-info').textContent =
      `${actualVoice} · ${actualFormat.toUpperCase()} · 播报 ${spoken} 字 · ` +
      `${formatBytes(blob.size)} · ${Math.round(performance.now() - started)} ms`;
    toast('试听音频已生成', 'success');
    loadRequests(false);
    loadStatus({ quiet: true });
  } catch (error) {
    toast(error.message, 'error');
  } finally {
    setPreviewLoading(false);
  }
}

async function onAutostartChange() {
  const toggle = $('autostart-toggle');
  const wanted = toggle.checked;
  toggle.disabled = true;
  try {
    const { data } = await fetchJson('/api/autostart', {
      method: 'POST',
      body: JSON.stringify({ enabled: wanted }),
    });
    applyAutostart(data);
    toast(data.enabled ? '已开启开机自启' : '已关闭开机自启', 'success');
  } catch (error) {
    toggle.checked = !wanted;
    toast(error.message, 'error');
    toggle.disabled = !lastAutostartSupported;
  }
}

async function resetCache() {
  try {
    const { data } = await fetchJson('/api/cache/reset', {
      method: 'POST',
      body: JSON.stringify({}),
    });
    if (data && data.cache) applyCache(data.cache);
    toast('分段缓存已清空', 'success');
    loadStatus({ quiet: true });
  } catch (error) {
    toast(error.message, 'error');
  }
}

async function openDataDir() {
  try {
    await fetchJson('/api/open-data', { method: 'POST', body: JSON.stringify({}) });
    toast('已打开数据目录', 'success');
  } catch (error) {
    toast(error.message, 'error');
  }
}

async function waitForRestart(oldStartedMs) {
  for (let attempt = 0; attempt < 30; attempt += 1) {
    await sleep(1000);
    try {
      const { data } = await fetchJson('/api/status', { method: 'GET' });
      if (data && data.started_ms !== oldStartedMs) {
        toast('服务已重启，正在刷新页面…', 'success');
        window.setTimeout(() => window.location.reload(), 500);
        return;
      }
    } catch {
      // The old process may still be shutting down; keep polling.
    }
  }
  $('restart-btn').disabled = false;
  setPill('error', '未连接');
  toast('等待服务重启超时，请手动刷新页面', 'error');
}

async function restartService() {
  if (shuttingDown) return;
  if (!window.confirm('确定重启 TTS 服务？页面会短暂断开后自动恢复。')) return;
  const oldStartedMs = lastStartedMs;
  $('restart-btn').disabled = true;
  try {
    await fetchJson('/api/restart', { method: 'POST', body: JSON.stringify({}) });
    setPill('loading', '正在重启…');
    toast('已发送重启请求，等待新实例启动…', 'info');
    await waitForRestart(oldStartedMs);
  } catch (error) {
    $('restart-btn').disabled = false;
    toast(error.message, 'error');
  }
}

function markShutdown() {
  shuttingDown = true;
  if (liveTimer) window.clearInterval(liveTimer);
  liveTimer = null;
  setPill('error', '已退出');
  $('stat-uptime').textContent = '服务已退出';
  $('preview-btn').disabled = true;
  $('save-settings-btn').disabled = true;
  $('cache-reset-btn').disabled = true;
  $('restart-btn').disabled = true;
  $('shutdown-btn').disabled = true;
  $('autostart-toggle').disabled = true;
  $('open-data-btn').disabled = true;
}

async function shutdownService() {
  if (shuttingDown) return;
  if (!window.confirm('确定退出 TTS 服务？退出后局域网设备将无法合成语音，需要重新启动程序。')) {
    return;
  }
  try {
    await fetchJson('/api/shutdown', { method: 'POST', body: JSON.stringify({}) });
    markShutdown();
    toast('服务已退出，可关闭此页面。', 'info');
  } catch (error) {
    toast(error.message, 'error');
  }
}

async function refreshLive() {
  if (shuttingDown || document.hidden || liveBusy) return;
  liveBusy = true;
  try {
    const tasks = [loadStatus({ quiet: true })];
    if (activeTab === 'requests') tasks.push(loadRequests(false));
    await Promise.allSettled(tasks);
  } finally {
    liveBusy = false;
  }
}

async function refreshAll(manual = false) {
  const spinner = $('status-spinner');
  if (manual) spinner.classList.remove('hidden');
  try {
    const tasks = [loadStatus({ quiet: !manual })];
    if (activeTab === 'requests') tasks.push(loadRequests(manual));
    else if (activeTab === 'preview') tasks.push(loadVoices(manual));
    else if (activeTab === 'settings') tasks.push(loadSettings(manual));
    if (activeTab === 'device') reloadDeviceAdmin();
    await Promise.all(tasks);
  } finally {
    if (manual) spinner.classList.add('hidden');
  }
}

function requestFrameSource(frame) {
  return frame.dataset.src || DEVICE_ADMIN_URL;
}

function ensureDeviceAdminFrame() {
  const frame = $('device-admin-frame');
  if (!frame) return;
  const target = requestFrameSource(frame);
  if (!target) return;
  if (!frame.dataset.loaded) {
    frame.dataset.loaded = 'true';
    frame.src = target;
  }
}

function reloadDeviceAdmin() {
  const frame = $('device-admin-frame');
  if (!frame) return;
  const target = requestFrameSource(frame);
  frame.dataset.loaded = 'true';
  frame.src = 'about:blank';
  window.setTimeout(() => {
    frame.src = target;
  }, 80);
}

function hashTab() {
  const name = window.location.hash.replace(/^#/, '').toLowerCase();
  if (name === 'status') return 'overview';
  return TAB_NAMES.includes(name) ? name : 'overview';
}

function activateTab(name, { focus = false, updateHash = true, refresh = true } = {}) {
  if (!TAB_NAMES.includes(name)) name = 'overview';
  activeTab = name;
  document.querySelectorAll('#main-tabs [role="tab"]').forEach((button) => {
    const selected = button.dataset.tab === name;
    button.setAttribute('aria-selected', selected ? 'true' : 'false');
    button.tabIndex = selected ? 0 : -1;
    if (selected && focus) button.focus();
  });
  for (const panelName of TAB_NAMES) {
    const panel = $(`tab-${panelName}`);
    if (panel) panel.classList.toggle('hidden', panelName !== name);
  }
  if (updateHash && window.location.hash !== `#${name}`) {
    window.history.replaceState(null, '', `#${name}`);
  }
  if (name === 'device') {
    ensureDeviceAdminFrame();
  } else if (refresh && !shuttingDown) {
    if (name === 'requests') loadRequests(false);
    else if (name === 'overview') loadStatus({ quiet: true });
  }
  window.scrollTo({ top: 0 });
}

function onTabKeydown(event) {
  const button = event.target.closest('#main-tabs [role="tab"]');
  if (!button) return;
  const index = TAB_NAMES.indexOf(button.dataset.tab);
  if (index < 0) return;
  let next = null;
  if (event.key === 'ArrowRight') next = (index + 1) % TAB_NAMES.length;
  else if (event.key === 'ArrowLeft') next = (index - 1 + TAB_NAMES.length) % TAB_NAMES.length;
  else if (event.key === 'Home') next = 0;
  else if (event.key === 'End') next = TAB_NAMES.length - 1;
  if (next === null) return;
  event.preventDefault();
  activateTab(TAB_NAMES[next], { focus: true });
}

function bindEvents() {
  document.querySelectorAll('#main-tabs [role="tab"]').forEach((button) => {
    button.addEventListener('click', () => activateTab(button.dataset.tab));
    button.addEventListener('keydown', onTabKeydown);
  });
  window.addEventListener('hashchange', () => {
    const name = hashTab();
    if (name !== activeTab) activateTab(name, { updateHash: false });
  });
  $('refresh-btn').addEventListener('click', () => refreshAll(true));
  $('reload-device-btn').addEventListener('click', reloadDeviceAdmin);
  $('refresh-requests-btn').addEventListener('click', () => loadRequests(true));
  $('reload-settings-btn').addEventListener('click', () => loadSettings(true));
  $('settings-form').addEventListener('submit', saveSettings);
  $('save-settings-btn').addEventListener('click', saveSettings);
  $('refresh-voices-btn').addEventListener('click', () => loadVoices(true));
  $('preview-btn').addEventListener('click', previewSpeech);
  $('preview-text').addEventListener('keydown', (event) => {
    if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') {
      event.preventDefault();
      previewSpeech();
    }
  });
  $('autostart-toggle').addEventListener('change', onAutostartChange);
  $('cache-reset-btn').addEventListener('click', resetCache);
  $('open-data-btn').addEventListener('click', openDataDir);
  $('restart-btn').addEventListener('click', restartService);
  $('shutdown-btn').addEventListener('click', shutdownService);
  document.querySelectorAll('[data-copy]').forEach((button) => {
    button.addEventListener('click', () => copyFromButton(button));
  });
}

async function init() {
  bindEvents();
  activateTab(hashTab(), { updateHash: false, refresh: false });
  setPill('loading', '连接中…');
  await loadSettings(false);
  await Promise.all([loadStatus({ quiet: false }), loadRequests(false), loadVoices(false)]);
  liveTimer = window.setInterval(refreshLive, 5000);
}

init().catch((error) => {
  console.error(error);
  toast('初始化页面失败，请刷新重试', 'error');
});
