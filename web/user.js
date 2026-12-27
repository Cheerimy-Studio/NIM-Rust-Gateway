const $ = s => document.querySelector(s);
const esc = s => String(s ?? '').replace(/[&<>"']/g, c =>
  ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[c]));

let sessionGeneration = 0;
let activePane = '';
let userCsrfToken = '';
let userCsrfRefresh = null;
async function getUserCsrfToken() {
  if (userCsrfToken) return userCsrfToken;
  if (!userCsrfRefresh) {
    const generation = sessionGeneration;
    userCsrfRefresh = fetch('api/user/session', {credentials: 'same-origin'})
      .then(async res => {
        const data = await res.json();
        if (generation !== sessionGeneration) throw new Error('登录状态已变化');
        if (!res.ok || !data.csrf) {
          if (res.status === 401) showLogin();
          throw new Error('会话已过期，请重新登录');
        }
        userCsrfToken = data.csrf;
        return userCsrfToken;
      }).finally(() => { if (generation === sessionGeneration) userCsrfRefresh = null; });
  }
  return userCsrfRefresh;
}

async function api(path, opts = {}) {
  const generation = sessionGeneration;
  const init = {method: opts.method || 'GET', headers: {}, cache:'no-store'};
  if (!['GET', 'HEAD', 'OPTIONS'].includes(init.method.toUpperCase())) {
    init.headers['X-CSRF'] = await getUserCsrfToken();
  }
  if (opts.json !== undefined) { init.headers['Content-Type'] = 'application/json'; init.body = JSON.stringify(opts.json); }
  const res = await fetch('api/user/' + path, init);
  let data = null;
  try { data = await res.json(); } catch (e) { }
  if (generation !== sessionGeneration) throw new DOMException('会话已切换', 'AbortError');
  if (!res.ok) {
    if (res.status === 401 && ME && (init.method === 'GET' || path === 'logout')) {
      showLogin();
      lgErr('登录已过期，请重新登录');
    }
    const error = new Error((data && data.error && data.error.message) || ('HTTP ' + res.status));
    error.status = res.status;
    throw error;
  }
  if (data === null) throw new Error('服务返回无效数据，请重试');
  if (path === 'logout') userCsrfToken = '';
  return data;
}

const run = async fn => { try { return await fn(); } catch (e) { if (e.name !== 'AbortError') toast(e.message, 'danger'); } };

function toast(msg, kind) {
  const d = document.createElement('div');
  d.className = 'toast show align-items-center border-0' + (kind === 'danger' ? ' bg-danger' : ' bg-dark');
  d.style.cssText = 'position:fixed;top:18px;right:18px;z-index:9999;color:#fff';
  d.setAttribute('role', kind === 'danger' ? 'alert' : 'status');
  d.setAttribute('aria-live', kind === 'danger' ? 'assertive' : 'polite');
  const inner = document.createElement('div');
  inner.className = 'd-flex';
  const body = document.createElement('div');
  body.className = 'toast-body';
  body.textContent = msg;
  inner.appendChild(body);
  d.appendChild(inner);
  document.body.appendChild(d);
  setTimeout(() => d.remove(), 3200);
}

function fmtTime(t) {
  if (!t) return '-';
  const d = new Date(t * 1000);
  const p = n => String(n).padStart(2, '0');
  return `${d.getMonth() + 1}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

const {copyText} = window.NGW_UI;
const showPane = window.NGW_UI.consoleNav();
// 只绑定带 data-p 的内部页，/webclaw 外链交给浏览器原生打开。
document.querySelectorAll('.sidebar nav a').forEach(a => { if (!a.dataset.p) return; });

function uiConfirm(msg) { return window.NGW_UI.dialog({title: '删除 Key', body: msg, danger: true, okText: '删除'}); }

let ME = null;
bindLogsKind();

function showLogin() {
  sessionGeneration++;
  activePane = '';
  ME = null;
  userCsrfToken = '';
  userCsrfRefresh = null;
  stopQueueTimer();
  MODEL_ROWS = [];
  LOGS_STATE = {kind:'all', page:1};
  logsKindBtns().forEach(([k, b]) => b.classList.toggle('active', k === 'all'));
  for (const id of ['key-rows','ov-recent','log-rows','logs-pages','model-cards','model-groups','model-providers','uq-rows']) {
    $('#' + id).innerHTML = '';
  }
  for (const el of document.querySelectorAll('#panel-view [id^="ov-"]:not(button), #uq-status, #uq-count, #uq-max, #key-count')) {
    el.textContent = '';
  }
  for (const id of ['login-pass','reg-pass','reg-code','reset-pass','key-name']) $('#' + id).value = '';
  $('#key-kind').value = 'all';
  $('#ov-sign').hidden = true;
  resetFilters();
  $('#login-view').style.display = 'flex';
  $('#panel-view').style.display = 'none';
  showLoginTab('main');
}

const LOGIN_HEAD = {
  main: ['登录账户', '使用注册邮箱登录用户中心'],
  register: ['注册账号', '使用邮箱验证码创建账户'],
  forgot: ['找回密码', '填写注册邮箱接收重置邮件'],
  reset: ['重置密码', '为账户设置新密码'],
};
function showLoginTab(tab) {
  for (const t of ['main', 'register', 'forgot', 'reset']) {
    const el = document.getElementById('login-tab-' + t);
    if (el) el.style.display = t === tab ? 'block' : 'none';
  }
  const head = LOGIN_HEAD[tab] || LOGIN_HEAD.main;
  const h = document.querySelector('.login-head h2');
  const p = document.querySelector('.login-head p');
  if (h) h.textContent = head[0];
  if (p) p.textContent = head[1];
  $('#login-err').style.display = 'none';
  for (const id of ['login-pass','reg-pass','reset-pass']) $('#' + id).value = '';
  if (tab !== 'reset') resetToken = '';
}

function lgErr(msg) {
  const e = document.querySelector('#login-err');
  if (!msg) { e.style.display = 'none'; return; }
  e.textContent = msg;
  e.style.display = 'block';
}

let resetToken = '';
function showPanel() {
  $('#login-view').style.display = 'none';
  $('#reg-pass').value = $('#reg-code').value = '';
  $('#panel-view').style.display = 'block';
}

let overviewRequest = 0;
async function enterPanel(name) {
  ME = await api('me');
  renderProfile();
  showPanel();
  activateUser(name || 'overview', true);
}

function renderProfile() {
  const endpoint = $('#api-base');
  if (endpoint) endpoint.value = location.origin + '/v1';
  const username = $('#ov-username'); if (username) username.textContent = ME.username || '-';
  const email = ME.email?.trim();
  $('#ov-email').textContent = email || '-';
  $('#password-edit').disabled = !email;
  $('#password-unavailable').hidden = !!email;
  renderWallet(ME);
}

function renderWallet(wallet) {
  $('#ov-balance').textContent = rewardMoney(wallet.balance);
  for (const name of ['grant','grant_total','recharge','recharge_total']) {
    $('#ov-' + name.replace('_','-')).textContent = '¥' + rewardMoney(wallet[name]);
  }
}

async function loadOverview(loaded = false) {
  const request = ++overviewRequest;
  const button = $('#ov-refresh');
  button.disabled = true;
  try {
    if (!loaded) {
      const profile = await api('me');
      if (request !== overviewRequest) return;
      ME = profile;
      renderProfile();
    }
    await Promise.all([loadStats(request), loadSign(request)]);
  } finally {
    if (request === overviewRequest) button.disabled = false;
  }
}

async function loadStats(request) {
  try {
    const s = await api('stats');
    if (request !== overviewRequest) return;
    $('#ov-calls').textContent = s.total_calls ?? 0;
    $('#ov-calls-sub').textContent = '免费 ' + (s.free_calls ?? 0) + ' / 付费 ' + (s.paid_calls ?? 0);
    $('#ov-cost').textContent = '¥' + rewardMoney(s.total_cost);
    $('#ov-keys').textContent = s.key_count ?? 0;
    const tb = $('#ov-recent');
    tb.innerHTML = '';
    const recent = s.recent || [];
    if (!recent.length) {
      tb.innerHTML = '<tr><td colspan="4" class="hint text-center py-4">还没有调用记录，去「模型广场」挑一个模型试试</td></tr>';
    }
    for (const r of recent) {
      const tr = document.createElement('tr');
      const st = r.st >= 200 && r.st < 400
        ? '<span class="badge bg-success">OK</span>'
        : '<span class="badge bg-danger">' + r.st + '</span>';
      tr.innerHTML = '<td class="small text-muted">' + fmtTime(r.t) + '</td>'
        + '<td class="small text-truncate" style="max-width:160px">' + esc(r.model || '-') + (r.billing ? '<div class="small text-muted">' + esc(r.billing.mode === 'token' ? '按 token · 输入 ' + r.billing.input + ' / 输出 ' + r.billing.output + ' 元/百万' : '按次') + '</div>' : '') + '</td>'
        + '<td>' + st + '</td>'
        + '<td class="text-end small fw-semibold">' + (r.cost > 0 ? '¥' + r.cost.toFixed(6) : '免费') + '</td>';
      tb.appendChild(tr);
    }
  } catch (e) {
    if (request !== overviewRequest || !ME) return;
    for (const id of ['ov-calls','ov-calls-sub','ov-cost','ov-keys']) $('#' + id).textContent = '—';
    $('#ov-recent').innerHTML = '<tr><td colspan="4" class="text-center text-muted py-4">统计加载失败，请刷新重试</td></tr>';
  }
}

function rewardMoney(amount) {
  return Number(amount || 0).toFixed(6).replace(/0+$/, '').replace(/\.$/, '');
}

function showSign(sign) {
  const button = $('#ov-sign');
  button.hidden = !sign.enabled;
  button.disabled = !!sign.signed_today;
  button.textContent = sign.signed_today ? '今日已签到' : '每日签到';
  $('#ov-sign-status').textContent = !sign.enabled ? '' : sign.signed_today
    ? '今日赠金 +¥' + rewardMoney(sign.today_amount)
    : '签到领赠金 ¥' + rewardMoney(sign.min) + (sign.min === sign.max ? '' : ' – ' + rewardMoney(sign.max));
}
async function loadSign(request) {
  try {
    const sign = await api('sign');
    if (request === overviewRequest) showSign(sign);
  } catch {
    if (!ME || request !== overviewRequest) return;
    $('#ov-sign').hidden = true;
    $('#ov-sign-status').textContent = '签到状态暂不可用';
  }
}
$('#ov-refresh').onclick = () => run(loadOverview);
$('#ov-sign').onclick = () => run(async () => {
  const button = $('#ov-sign');
  if (button.disabled || button.hidden) return;
  button.disabled = true;
  try {
    const d = await api('sign', {method:'POST'});
    Object.assign(ME, d.wallet);
    renderWallet(ME);
    showSign({enabled:true, signed_today:true, today_amount:d.amount});
    toast('签到成功，赠金已到账');
  } catch (error) {
    if (ME && error.name !== 'AbortError') await loadOverview();
    throw error;
  }
});

let keyRequest = 0;
async function loadKeys() {
  if (activePane !== 'keys') return;
  const request = ++keyRequest;
  const rows = (await api('keys')).rows || [];
  if (request !== keyRequest || activePane !== 'keys') return;
  const count = $('#key-count');
  if (count) count.textContent = rows.length + ' 个';
  const tb = $('#key-rows');
  tb.innerHTML = '';
  if (!rows.length) { tb.innerHTML = '<tr><td colspan="6" class="text-muted text-center py-4">还没有 Key，先在上方生成一个</td></tr>'; return; }
  const kindBadge = k => k === 'free'
    ? '<span class="badge bg-success-subtle text-success">仅免费</span>'
    : k === 'paid'
      ? '<span class="badge bg-warning-subtle text-warning-emphasis">仅付费</span>'
      : '<span class="badge bg-secondary-subtle text-secondary">全部</span>';
  for (const k of rows) {
    const tr = document.createElement('tr');
    tr.innerHTML = '<td>' + esc(k.name || '未命名') + '</td>'
      + '<td class="key-mono">' + esc(k.key.slice(0, 6)) + '••••' + esc(k.key.slice(-4)) + '</td>'
      + '<td>' + kindBadge(k.kind || 'all') + '</td>'
      + '<td>' + (k.enabled ? '<span class="badge bg-success">启用</span>' : '<span class="badge bg-secondary">停用</span>') + '</td>'
      + '<td class="small text-muted">' + fmtTime(k.last_used_at) + '</td>';
    const op = document.createElement('td');
    op.className = 'text-end';
    const copy = document.createElement('button');
    copy.className = 'btn btn-sm btn-outline-secondary me-1';
    copy.textContent = '复制';
    copy.onclick = () => run(async () => { if (!await copyText(k.key)) throw new Error('复制失败，请检查浏览器权限'); toast('Key 已复制'); });
    const tog = document.createElement('button');
    tog.className = 'btn btn-sm btn-outline-secondary me-1';
    tog.textContent = k.enabled ? '停用' : '启用';
    const del = document.createElement('button');
    del.className = 'btn btn-sm btn-outline-danger';
    del.textContent = '删除';
    const mutate = operation => run(async () => {
      if (tog.disabled || del.disabled) return;
      tog.disabled = del.disabled = true;
      try {
        if (operation === 'delete' && !await uiConfirm('删除「' + (k.name || '未命名') + '」后，使用它的应用将无法继续调用。')) return;
        await api('keys/op', {method:'POST', json:{id:k.id, op:operation}});
        toast(operation === 'delete' ? '已删除' : '已' + tog.textContent);
        await loadKeys();
      } finally { tog.disabled = del.disabled = false; }
    });
    tog.onclick = () => mutate(k.enabled ? 'disable' : 'enable');
    del.onclick = () => mutate('delete');
    op.append(copy, tog, del);
    tr.appendChild(op);
    tb.appendChild(tr);
  }
}

let LOGS_STATE = {kind: 'all', page: 1};
const LOGS_PER = 50;

function logsKindBtns() {
  return [
    ['all', $('#logs-kind-all')],
    ['paid', $('#logs-kind-paid')],
    ['free', $('#logs-kind-free')],
  ];
}

function bindLogsKind() {
  for (const [kind, btn] of logsKindBtns()) {
    btn.onclick = () => {
      LOGS_STATE = {kind, page: 1};
      logsKindBtns().forEach(([k, b]) => b.classList.toggle('active', k === kind));
      run(() => loadLogs());
    };
  }
}

async function loadLogs() {
  const state = LOGS_STATE;
  const d = await api('logs?kind=' + LOGS_STATE.kind + '&page=' + LOGS_STATE.page + '&per=' + LOGS_PER);
  if (state !== LOGS_STATE) return;
  const rows = d.rows || [];
  const total = d.total || 0;
  const per = d.per || LOGS_PER;
  const pages = Math.max(1, Math.ceil(total / per));
  if (state.page > pages) {
    LOGS_STATE = {...state, page:pages};
    return loadLogs();
  }
  const tb = $('#log-rows');
  tb.innerHTML = '';
  if (!rows.length) {
    tb.innerHTML = '<tr><td colspan="7" class="hint text-center py-4">'
      + (LOGS_STATE.kind === 'paid' ? '暂无付费模型调用记录' : LOGS_STATE.kind === 'free' ? '暂无免费模型调用记录' : '暂无调用记录')
      + '</td></tr>';
  }
  for (const r of rows) {
    const tr = document.createElement('tr');
    const st = r.st >= 200 && r.st < 400
      ? '<span class="badge bg-success">' + r.st + '</span>'
      : '<span class="badge bg-danger">' + r.st + '</span>';
    tr.innerHTML = '<td class="small text-muted">' + fmtTime(r.t) + '</td>'
      + '<td>' + esc(r.model || '-') + (r.billing ? '<div class="small text-muted">' + esc(r.billing.mode === 'token' ? '按 token · 输入 ' + r.billing.input + ' / 输出 ' + r.billing.output + ' 元/百万' : '按次') + '</div>' : '') + '</td>'
      + '<td>' + st + '</td>'
      + '<td class="small">' + r.ms + 'ms</td>'
      + '<td class="small">' + (r.in_tok || 0) + '</td>'
      + '<td class="small">' + (r.out_tok || 0) + '</td>'
      + '<td class="small fw-semibold">' + (r.cost > 0 ? '¥' + r.cost.toFixed(6) : '免费') + '</td>';
    tb.appendChild(tr);
  }
  const nav = $('#logs-pages');
  nav.innerHTML = '';
  const mk = (label, page, disabled, active) => {
    const li = document.createElement('li');
    li.className = 'page-item' + (disabled ? ' disabled' : '') + (active ? ' active' : '');
    const a = document.createElement('button');
    a.className = 'page-link';
    a.type = 'button';
    a.disabled = disabled || active;
    a.setAttribute('aria-label', active ? '当前页 ' + label : label === '‹' ? '上一页' : '下一页');
    a.textContent = label;
    a.onclick = () => {
      if (disabled || active) return;
      LOGS_STATE = {...LOGS_STATE, page};
      run(() => loadLogs());
    };
    li.appendChild(a);
    nav.appendChild(li);
  };
  mk('‹', LOGS_STATE.page - 1, LOGS_STATE.page <= 1, false);
  mk(LOGS_STATE.page + ' / ' + pages, LOGS_STATE.page, true, true);
  mk('›', LOGS_STATE.page + 1, LOGS_STATE.page >= pages, false);
}

let MODEL_ROWS = [];
const MODEL_FILTER = {kind:'all', provider:'', group:'', onlyStats:false, unit:'1m', sort:'name', view:'grid'};
const PROVIDER_COLORS = {
  Anthropic:'#B77D1E', OpenAI:'#7A520B', Google:'#C98B22', DeepSeek:'#966317',
  Moonshot:'#3E3931', Qwen:'#A36A12', Zhipu:'#D2A24C', Meta:'#8C5E12', Mistral:'#B45309'
};
function providerOf(name) {
  const m = String(name || '').toLowerCase();
  if (m.includes('claude')) return 'Anthropic';
  if (m.startsWith('gpt') || m.includes('openai') || m.includes('o1') || m.includes('o3')) return 'OpenAI';
  if (m.includes('gemini')) return 'Google';
  if (m.includes('deepseek')) return 'DeepSeek';
  if (m.includes('kimi') || m.includes('moonshot')) return 'Moonshot';
  if (m.includes('qwen') || m.includes('qwq')) return 'Qwen';
  if (m.includes('glm') || m.includes('zhipu')) return 'Zhipu';
  if (m.includes('llama') || m.includes('meta')) return 'Meta';
  if (m.includes('mistral') || m.includes('mixtral')) return 'Mistral';
  const head = String(name || '').split('/')[0].trim();
  return head ? head.charAt(0).toUpperCase() + head.slice(1) : '其他';
}
function providerColor(name) {
  if (PROVIDER_COLORS[name]) return PROVIDER_COLORS[name];
  let h = 0;
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return ['#8C8476','#B77D1E','#C98B22','#B43A2B','#966317'][h % 5];
}
function modelGroup(m) { return m.chain ? 'route' : 'direct'; }
function modelPrice(m) {
  const rules = (m.pricing || []).map(p => p.rule).filter(r => r !== undefined && r !== null);
  const tokens = rules.filter(r => r && typeof r === 'object' && r.mode === 'token');
  const requests = rules.filter(r => typeof r === 'number');
  if (tokens.length) {
    const pick = key => Math.min(...tokens.map(r => Number(r[key] != null ? r[key] : (key === 'cache' ? r.input : 0)) || 0));
    const input = pick('input'), output = pick('output'), cache = pick('cache');
    const tiers = tokens.some(r => (r.tiers || []).length);
    const paidTier = tokens.some(r => (r.tiers || []).some(t =>
      Number(t.input) > 0 || Number(t.output) > 0 || Number(t.cache) > 0));
    const free = !m.paid && input === 0 && output === 0 && cache === 0 && !paidTier;
    return {mode: free ? 'free' : 'token', input, output, cache, tiers};
  }
  if (requests.length) {
    const price = Math.min(...requests);
    return {mode: price > 0 || m.paid ? 'request' : 'free', price};
  }
  return {mode: m.free ? 'free' : 'token', input: 0, output: 0, cache: 0, tiers: false};
}
function fmtMoney(n) {
  if (!Number.isFinite(n)) return '—';
  if (n === 0) return '0';
  if (n >= 1) return String(Math.round(n * 1000) / 1000);
  if (n >= 0.001) return String(Math.round(n * 1000000) / 1000000);
  return n.toFixed(8).replace(/0+$/, '').replace(/\.$/, '');
}
function fmtK(n) {
  n = Number(n) || 0;
  return n >= 1000 ? (Math.round(n / 100) / 10) + 'k' : String(n);
}
function fmtLatency(ms) {
  ms = Number(ms) || 0;
  if (!ms) return '—';
  return ms >= 1000 ? (ms / 1000).toFixed(ms >= 10000 ? 0 : 1) + 's' : Math.round(ms) + 'ms';
}
function fmtTps(n) {
  n = Math.round(Number(n) || 0);
  return n ? n + ' t/s' : '—';
}
function priceHtml(p) {
  if (p.mode === 'free') return '<div class="price-free">免费使用</div>';
  if (p.mode === 'request') {
    return '<div class="price-grid"><div class="price-cell"><span class="k">单次调用</span><span class="v">¥' +
      esc(fmtMoney(p.price)) + ' <small>/ 次</small></span></div><div class="price-cell"><span class="k">计费</span><span class="v">按次</span></div>' +
      '<div class="price-cell"><span class="k">阶梯</span><span class="v">无</span></div></div>';
  }
  const unit = MODEL_FILTER.unit === '1k' ? '1K' : '1M';
  const div = MODEL_FILTER.unit === '1k' ? 1000 : 1;
  const cell = (label, value) => '<div class="price-cell"><span class="k">' + label + '</span><span class="v">¥' +
    esc(fmtMoney(value / div)) + ' <small>/ ' + unit + '</small></span></div>';
  return '<div class="price-grid">' + cell('输入', p.input) + cell('输出', p.output) + cell('缓存', p.cache) + '</div>';
}
function renderModelSide() {
  const groups = [
    {id:'', label:'全部模型', count:MODEL_ROWS.length},
    {id:'route', label:'模型路由', count:MODEL_ROWS.filter(m => m.chain).length},
    {id:'direct', label:'直连模型', count:MODEL_ROWS.filter(m => !m.chain).length},
  ];
  const gbox = $('#model-groups');
  if (gbox) gbox.innerHTML = groups.map(g =>
    '<button type="button" class="group-btn' + (MODEL_FILTER.group === g.id ? ' active' : '') + '" data-group="' + esc(g.id) + '">' +
    '<span>' + esc(g.label) + '</span><span class="cnt">' + g.count + '</span></button>').join('');
  const counts = new Map();
  for (const m of MODEL_ROWS) {
    const p = providerOf(m.model);
    counts.set(p, (counts.get(p) || 0) + 1);
  }
  const providers = [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  const pbox = $('#model-providers');
  if (pbox) pbox.innerHTML = '<button type="button" class="group-btn' + (!MODEL_FILTER.provider ? ' active' : '') +
    '" data-provider=""><span>全部供应商</span><span class="cnt">' + MODEL_ROWS.length + '</span></button>' +
    providers.map(([name, count]) =>
      '<button type="button" class="group-btn' + (MODEL_FILTER.provider === name ? ' active' : '') + '" data-provider="' + esc(name) + '">' +
      '<span><i class="bi bi-circle-fill me-2" style="font-size:8px;color:' + providerColor(name) + '"></i>' + esc(name) + '</span>' +
      '<span class="cnt">' + count + '</span></button>').join('');
}
function modelCard(m) {
  const p = modelPrice(m);
  const provider = providerOf(m.model);
  const color = providerColor(provider);
  const initial = provider.charAt(0).toUpperCase();
  const health = m.health == null ? '—' : m.health + '%';
  const healthCls = m.health == null ? '' : m.health >= 80 ? 'good' : m.health >= 50 ? 'warn' : 'bad';
  const heat = window.NGW_UI.heatSquares(m.recent || [], 20);
  const routes = Number(m.routes) || (m.pricing || []).length;
  const group = m.chain ? '模型路由' : '直连模型';
  const bill = m.free && m.paid ? '<span class="bill-tag">含免费与付费线路</span>'
    : p.mode === 'free' ? '<span class="bill-tag free">免费模型</span>'
    : p.mode === 'request' ? '<span class="bill-tag request">按次计费</span>'
    : '<span class="bill-tag">按量计费' + (p.tiers ? ' · 阶梯' : '') + '</span>';
  const rules = [...new Set((m.pricing || []).map(x => window.NGW_UI.pricingText(x.rule)))];
  const detailRules = rules.length ? rules.map(x => '<div>' + esc(x) + '</div>').join('') : '<div>未设置价格（免费）</div>';
  return '<article class="model-card" data-model="' + esc(m.model) + '">' +
    '<div class="tile-head"><span class="provider-mark" style="background:' + color + '">' + esc(initial) + '</span>' +
    '<div class="tile-title"><div class="name">' + esc(m.model) + '</div><div class="provider">' + esc(provider) + '</div></div>' +
    '<button type="button" class="copy-btn" title="复制模型名称" aria-label="复制模型名称"><i class="bi bi-copy"></i></button></div>' +
    bill + priceHtml(p) +
    '<div class="tile-meta"><span>' + group + ' · ' + routes + ' 条线路</span><span>上下文 ' +
      (m.ctx ? fmtK(m.ctx) : '未标注') + '</span><span>输出 ' + (m.out ? fmtK(m.out) : '未标注') + '</span></div>' +
    '<div class="tile-stats">' +
      '<div class="stat-cell"><span class="k">状态</span><span class="v ' + healthCls + '">' + esc(health) + '</span></div>' +
      '<div class="stat-cell"><span class="k">延迟</span><span class="v">' + fmtLatency(m.latency_ms) + '</span></div>' +
      '<div class="stat-cell"><span class="k">吞吐</span><span class="v">' + fmtTps(m.measured_tps || m.tps) + '</span></div>' +
      '<div class="tile-heat" title="最近 20 次请求，左旧右新">' + heat + '</div>' +
      '<button type="button" class="detail-btn" aria-expanded="false">计费详情 <i class="bi bi-chevron-right"></i></button></div>' +
    '<div class="tile-details" hidden><div class="detail-rules">' + detailRules + '</div></div>' +
    '<div class="model-actions"><a class="btn btn-sm btn-primary" href="/webclaw?model=' + encodeURIComponent(m.model) +
      '" target="_blank" rel="noopener">打开 Agent</a><button type="button" class="btn btn-sm btn-outline-secondary copy-name">复制名称</button></div>' +
    '</article>';
}
async function loadModels() {
  MODEL_ROWS = (await api('models')).rows || [];
  renderModels();
}
function renderModels() {
  const query = ($('#model-search').value || '').trim().toLowerCase();
  let rows = MODEL_ROWS.filter(m => m.model.toLowerCase().includes(query) ||
    providerOf(m.model).toLowerCase().includes(query));
  if (MODEL_FILTER.kind === 'free') rows = rows.filter(m => m.free && !m.paid);
  if (MODEL_FILTER.kind === 'paid') rows = rows.filter(m => m.paid);
  if (MODEL_FILTER.provider) rows = rows.filter(m => providerOf(m.model) === MODEL_FILTER.provider);
  if (MODEL_FILTER.group) rows = rows.filter(m => modelGroup(m) === MODEL_FILTER.group);
  if (MODEL_FILTER.onlyStats) rows = rows.filter(m => m.health != null || (m.recent || []).length);
  rows = rows.slice().sort((a, b) => {
    if (MODEL_FILTER.sort === 'price') return (Number(a.price) || 0) - (Number(b.price) || 0);
    if (MODEL_FILTER.sort === 'health') return (b.health == null ? -1 : b.health) - (a.health == null ? -1 : a.health);
    return a.model.localeCompare(b.model, 'zh-CN');
  });
  const box = $('#model-cards');
  box.classList.toggle('list', MODEL_FILTER.view === 'list');
  box.innerHTML = '';
  $('#model-count').textContent = rows.length;
  $('#model-total').textContent = '/ ' + MODEL_ROWS.length;
  renderModelSide();
  if (!rows.length) {
    const empty = document.createElement('div');
    empty.className = 'empty-state';
    empty.textContent = MODEL_ROWS.length ? '没有匹配的模型，请调整筛选条件。' : '暂无可用模型，请联系管理员接入。';
    box.append(empty);
    return;
  }
  box.innerHTML = rows.map(modelCard).join('');
  box.querySelectorAll('.model-card').forEach(card => {
    const name = card.dataset.model;
    card.querySelectorAll('.copy-btn, .copy-name').forEach(btn => {
      btn.onclick = () => run(async () => {
        if (!await copyText(name)) throw new Error('复制失败，请检查浏览器权限');
        toast('模型名称已复制');
      });
    });
    const detail = card.querySelector('.detail-btn');
    const panel = card.querySelector('.tile-details');
    detail.onclick = () => {
      panel.hidden = !panel.hidden;
      detail.setAttribute('aria-expanded', String(!panel.hidden));
      card.classList.toggle('open', !panel.hidden);
    };
  });
}
$('#model-search').addEventListener('input', renderModels);
$('#model-kind').addEventListener('click', e => {
  const btn = e.target.closest('[data-kind]');
  if (!btn) return;
  MODEL_FILTER.kind = btn.dataset.kind;
  document.querySelectorAll('#model-kind [data-kind]').forEach(b => b.classList.toggle('active', b === btn));
  renderModels();
});
$('#model-groups').addEventListener('click', e => {
  const btn = e.target.closest('[data-group]');
  if (!btn) return;
  MODEL_FILTER.group = btn.dataset.group;
  renderModels();
});
$('#model-providers').addEventListener('click', e => {
  const btn = e.target.closest('[data-provider]');
  if (!btn) return;
  MODEL_FILTER.provider = btn.dataset.provider;
  renderModels();
});
$('#model-only-stats').addEventListener('change', e => {
  MODEL_FILTER.onlyStats = e.target.checked;
  renderModels();
});
$('#model-unit').addEventListener('click', e => {
  const btn = e.target.closest('[data-unit]');
  if (!btn) return;
  MODEL_FILTER.unit = btn.dataset.unit;
  document.querySelectorAll('#model-unit [data-unit]').forEach(b => b.classList.toggle('active', b === btn));
  renderModels();
});
$('#model-view').addEventListener('click', e => {
  const btn = e.target.closest('[data-view]');
  if (!btn) return;
  MODEL_FILTER.view = btn.dataset.view;
  document.querySelectorAll('#model-view [data-view]').forEach(b => b.classList.toggle('active', b === btn));
  renderModels();
});
$('#model-sort').addEventListener('change', e => {
  MODEL_FILTER.sort = e.target.value;
  renderModels();
});
function resetFilters() {
  MODEL_FILTER.kind = 'all'; MODEL_FILTER.provider = ''; MODEL_FILTER.group = '';
  MODEL_FILTER.onlyStats = false; MODEL_FILTER.unit = '1m'; MODEL_FILTER.sort = 'name'; MODEL_FILTER.view = 'grid';
  $('#model-search').value = '';
  $('#model-only-stats').checked = false;
  $('#model-sort').value = 'name';
  document.querySelectorAll('#model-kind [data-kind]').forEach(b => b.classList.toggle('active', b.dataset.kind === 'all'));
  document.querySelectorAll('#model-unit [data-unit]').forEach(b => b.classList.toggle('active', b.dataset.unit === '1m'));
  document.querySelectorAll('#model-view [data-view]').forEach(b => b.classList.toggle('active', b.dataset.view === 'grid'));
}
$('#model-reset').addEventListener('click', () => { resetFilters(); renderModels(); });
$('#filter-toggle').onclick = () => {
  const open = $('#model-filters').classList.toggle('expanded');
  $('#filter-toggle').setAttribute('aria-expanded', String(open));
};
$('#model-refresh').onclick = () => run(() => loadModels());
$('#api-base-copy').onclick = () => run(async () => { if (!await copyText($('#api-base').value)) throw new Error('复制失败'); toast('API 地址已复制'); });
let UQ_TIMER = null;
function stopQueueTimer() {
  if (UQ_TIMER) { clearInterval(UQ_TIMER); UQ_TIMER = null; }
}
function activateUser(name, loaded = false) {
  const loaders = {overview:() => loadOverview(loaded), keys:loadKeys, logs:loadLogs, models:loadModels, queue:loadQueue};
  if (!Object.hasOwn(loaders, name)) name = 'overview';
  if (activePane === 'keys' && name !== 'keys') {
    keyRequest++;
    $('#key-rows').innerHTML = '';
  }
  activePane = name;
  showPane(name);
  run(loaders[name]);
  if (name === 'queue') {
    if (!UQ_TIMER) {
      UQ_TIMER = setInterval(() => {
        const p = document.getElementById('pane-queue');
        if (!document.hidden && p && p.classList.contains('active')) loadQueue();
      }, 3000);
    }
  } else {
    stopQueueTimer();
  }
}

let queueRequest = 0;
async function loadQueue() {
  const request = ++queueRequest;
  const tb = document.getElementById('uq-rows');
  if (!tb) return;
  const status = document.getElementById('uq-status');
  try {
    const r = await fetch('/api/queue/public', {signal: AbortSignal.timeout(10000)});
    if (!r.ok) throw new Error('HTTP ' + r.status);
    const d = await r.json();
    if (request !== queueRequest || activePane !== 'queue') return;
    if (!Array.isArray(d.rows) || typeof d.length !== 'number') throw new Error('数据格式错误');
    const n = d.length || 0;
    const cnt = document.getElementById('uq-count');
    if (cnt) { cnt.textContent = n; cnt.className = 'num ' + (n === 0 ? 'text-success' : n < 5 ? 'text-warning' : 'text-danger'); }
    const mx = document.getElementById('uq-max');
    if (mx) { mx.textContent = d.max_wait || 0; mx.className = 'num ' + (n ? 'text-warning' : 'text-success'); }
    tb.innerHTML = '';
    if (!n) {
      tb.innerHTML = '<tr><td colspan="4" class="text-center text-muted py-4">当前没有排队请求</td></tr>';
    } else {
      for (const [i, q] of d.rows.entries()) {
        const tr = document.createElement('tr');
        const cls = q.wait > d.max_wait / 2 ? 'y' : 'g';
        tr.innerHTML = '<td class="small text-muted">' + (i + 1) + '</td>'
          + '<td><span class="q-dot ' + cls + '"></span>' + esc(q.wait) + 's</td>'
          + '<td>' + esc(q.model || '-') + '</td><td>' + esc(q.hint || '-') + '</td>';
        tb.appendChild(tr);
      }
    }
    if (status) status.textContent = '更新于 ' + new Date().toLocaleTimeString('zh-CN', {hour12: false});
  } catch (e) {
    if (status && request === queueRequest && activePane === 'queue') {
      status.textContent = tb.childElementCount ? '更新失败，显示的是上次数据' : '更新失败，请重试';
    }
  }
}
const uqRetry = document.getElementById('uq-retry');
if (uqRetry) uqRetry.onclick = () => run(loadQueue);
window.addEventListener('hashchange', () => { if (ME) activateUser(location.hash.slice(1)); });

$('#key-add').onclick = () => run(async () => {
  await api('keys', {method: 'POST', json: {name: $('#key-name').value, kind: $('#key-kind').value}});
  $('#key-name').value = '';
  toast('新 Key 已生成');
  await loadKeys();
});

$('#btn-logout').onclick = () => run(async () => { await api('logout', {method: 'POST'}); showLogin(); });


$('#login-go').onclick = async () => {
  lgErr('');
  const emailField = $('#login-email'), passwordField = $('#login-pass');
  const email = emailField.value.trim().toLowerCase();
  const password = passwordField.value;
  if (!/^[^\s@]+@[^\s@]+$/.test(email)) {
    lgErr('请输入正确的注册邮箱');
    emailField.focus();
    return;
  }
  if (!password) {
    lgErr('请输入密码');
    passwordField.focus();
    return;
  }
  try {
    const r = await fetch('api/user/login', {method: 'POST', headers: {'Content-Type': 'application/json'},
      body: JSON.stringify({email, password})});
    if (!r.ok) {
      const d = await r.json().catch(() => null);
      lgErr(d?.error?.message || '登录失败');
      passwordField.focus();
      return;
    }
    const session = await r.json();
    userCsrfToken = session.csrf || '';
    passwordField.value = '';
    await enterPanel(location.hash.slice(1));
  } catch (e) {
    lgErr(e.message || '登录失败');
    passwordField.focus();
  }
};
for (const [button, fields] of Object.entries({
  'login-go':['login-email','login-pass'], 'reg-go':['reg-username','reg-email','reg-pass','reg-code'],
  'forgot-go':['forgot-email'], 'reset-go':['reset-pass'], 'key-add':['key-name'],
})) {
  for (const id of fields) document.getElementById(id).addEventListener('keydown', e => {
    if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); $('#' + button).click(); }
  });
}

function bindLoginTabs() {
  $('#go-register').onclick = () => showLoginTab('register');
  $('#go-forgot').onclick = () => showLoginTab('forgot');
  $('#back-login-1').onclick = () => showLoginTab('main');
  $('#back-login-2').onclick = () => showLoginTab('main');
  let codeUntil = 0;
  let codeSending = false;
  const codeBtn = $('#reg-send');
  function updateCode() {
    const seconds = Math.ceil((codeUntil - Date.now()) / 1000);
    codeBtn.disabled = codeSending || seconds > 0;
    codeBtn.textContent = seconds > 0 ? seconds + ' 秒后重发' : codeSending ? '发送中…' : '发送验证码';
    if (seconds > 0) setTimeout(updateCode, 1000);
  }
  codeBtn.onclick = async () => {
    if (codeSending || Date.now() < codeUntil) return;
    const username = $('#reg-username').value.trim();
    const email = $('#reg-email').value.trim();
    if (username.length < 6 || username.length > 16) { lgErr('用户名必须是 6 到 16 位'); return; }
    if (!/^[A-Za-z0-9_-]+$/.test(username)) { lgErr('用户名仅支持字母、数字、下划线和横线'); return; }
    if (!email) { lgErr('请先输入邮箱'); return; }
    codeSending = true; updateCode();
    try {
      const res = await fetch('api/user/register/send-code', {method: 'POST',
        headers: {'Content-Type': 'application/json'}, body: JSON.stringify({username: username, email: email})});
      const d = await res.json();
      if (!res.ok) { codeBtn.disabled = false; lgErr((d.error && d.error.message) || '发送失败'); return; }
      codeUntil = Date.now() + 60000;
      lgErr('');
      toast(d.message || '验证码已发送');
    } catch (e) { lgErr('发送失败，请稍后重试'); }
    finally { codeSending = false; updateCode(); }
  };
  $('#reg-go').onclick = async () => {
    const username = $('#reg-username').value.trim();
    const email = $('#reg-email').value.trim();
    const pass = $('#reg-pass').value;
    const code = $('#reg-code').value.trim();
    if (username.length < 6 || username.length > 16 || !/^[A-Za-z0-9_-]+$/.test(username)) { lgErr('用户名必须是 6 到 16 位字母、数字、下划线或横线'); return; }
    if (!email || [...pass].length < 6) { lgErr('请输入邮箱和至少 6 位密码'); return; }
    if (!code) { lgErr('请先获取并填写邮箱验证码'); return; }
    const body = {username: username, email: email, password: pass, code: code};
    try {
      const res = await fetch('api/user/register', {method: 'POST',
        headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body)});
      const d = await res.json();
      if (!res.ok) { lgErr((d.error && d.error.message) || '注册失败'); return; }
      userCsrfToken = d.csrf || '';
      toast('注册成功');
      await enterPanel('overview');
    } catch (e) { lgErr('注册失败'); }
  };
  $('#forgot-go').onclick = async () => {
    const email = $('#forgot-email').value.trim().toLowerCase();
    if (!email) { lgErr('请输入注册邮箱'); return; }
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) { lgErr('请输入正确的邮箱地址'); return; }
    try {
      const res = await fetch('api/user/forgot', {method: 'POST',
        headers: {'Content-Type': 'application/json'}, body: JSON.stringify({email: email})});
      const d = await res.json();
      if (!res.ok) { lgErr((d.error && d.error.message) || '发送失败'); return; }
      lgErr('');
      toast(d.message || '重置邮件已发送，请查收邮箱');
    } catch (e) { lgErr('发送失败'); }
  };
  $('#reset-go').onclick = async () => {
    const pass = $('#reset-pass').value;
    if ([...pass].length < 6) { lgErr('密码至少 6 位'); return; }
    try {
      const res = await fetch('api/user/reset', {method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({token: resetToken, password: pass})});
      const d = await res.json();
      if (!res.ok) { lgErr((d.error && d.error.message) || '重置失败'); return; }
      toast('密码已重置，请登录');
      showLoginTab('main');
    } catch (e) { lgErr('重置失败'); }
  };
}

(async () => {
  bindLoginTabs();
  for (const id of ['login-go', 'reg-go', 'forgot-go', 'reset-go', 'key-add']) {
    const button = document.getElementById(id), action = button.onclick;
    button.onclick = async (...args) => {
      if (button.disabled) return;
      const text = button.textContent; button.disabled = true; button.textContent = '处理中…';
      try { await action(...args); } finally { button.disabled = false; button.textContent = text; }
    };
  }
  const rt = new URLSearchParams(location.search).get('reset');
  if (rt) {
    history.replaceState(null, '', location.pathname);
    showLogin();
    resetToken = rt;
    showLoginTab('reset');
    return;
  }
  try {
    await enterPanel(location.hash.slice(1));
  } catch (e) {
    showLogin();
    if (e.status !== 401) lgErr(e.message || '暂时无法连接服务，请稍后重试');
  }
})();

$('#username-edit').onclick = () => run(() => window.NGW_UI.dialog({
  title: '修改用户名',
  body: '用户名须为 6–16 位字母、数字、下划线或横线。',
  okText: '保存',
  fields: [
    {name: 'username', label: '新用户名', value: ME?.username || '', autocomplete: 'username', maxLength: 16},
    {name: 'current_password', label: '当前密码', type: 'password', autocomplete: 'current-password'},
  ],
  validate({username, current_password}) {
    if (!/^[A-Za-z0-9_-]{6,16}$/.test(username)) return {field: 'username', message: '用户名须为 6–16 位字母、数字、下划线或横线'};
    if (!current_password) return {field: 'current_password', message: '请输入当前密码'};
  },
  async onSubmit(json) {
    const d = await api('username', {method: 'POST', json});
    ME.username = d.username || json.username;
    $('#ov-username').textContent = ME.username;
    toast(d.message || '用户名已更新');
  },
}));

$('#password-edit').onclick = () => run(async () => {
  const email = ME?.email?.trim();
  if (!email) return;
  const saved = await window.NGW_UI.dialog({
    title: '修改密码',
    body: `验证码将发送到绑定邮箱：${email}`,
    okText: '保存',
    fields: [
      {name: 'code', label: '邮箱验证码', inputMode: 'numeric', autocomplete: 'one-time-code', maxLength: 6,
        action: {text: '发送验证码', cooldown: 60, async run() {
          const d = await api('password/send-code', {method: 'POST'});
          return d.message || '验证码已发送到绑定邮箱';
        }}},
      {name: 'new_password', label: '新密码', type: 'password', autocomplete: 'new-password', placeholder: '至少 6 位'},
      {name: 'confirm_password', label: '确认新密码', type: 'password', autocomplete: 'new-password'},
    ],
    validate({code, new_password, confirm_password}) {
      if (!/^\d{6}$/.test(code)) return {field: 'code', message: '请输入 6 位数字验证码'};
      if ([...new_password].length < 6) return {field: 'new_password', message: '新密码至少 6 位'};
      if (new_password !== confirm_password) return {field: 'confirm_password', message: '两次输入的新密码不一致'};
    },
    onSubmit: json => api('password', {method: 'POST', json}),
  });
  if (!saved) return;
  showLogin();
  $('#login-email').value = email;
  $('#login-pass').value = '';
  $('#login-pass').focus();
  toast('密码已更新，请使用新密码登录');
});
