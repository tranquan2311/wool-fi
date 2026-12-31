'use strict';
const $ = id => document.getElementById(id);
const ALL = 'all';

const S = { me: null, host: false, devices: [], items: [], hub: null, peers: [], asleep: [], conv: ALL, unread: {}, uploads: [] };

// ---------- Tiện ích ----------
function el(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'class') e.className = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k in e) e[k] = v;
    else e.setAttribute(k, v);
  }
  e.append(...kids.filter(k => k != null));
  return e;
}
function fmtTime(ts) {
  const d = new Date(ts), t = d.toLocaleTimeString('vi', { hour: '2-digit', minute: '2-digit' });
  return d.toDateString() === new Date().toDateString() ? t : t + ', ' + d.toLocaleDateString('vi');
}
function fmtLeft(s) {
  if (s < 60) return `còn ${Math.max(1, Math.round(s))} giây`;
  if (s < 3600) return `còn ${Math.round(s / 60)} phút`;
  return `còn ${(s / 3600).toFixed(1)} giờ`;
}
let toastTimer;
function toast(msg) {
  $('toast').textContent = msg;
  $('toast').hidden = false;
  // Mở lại để nằm trên cả hộp đang mở.
  $('toast').hidePopover?.();
  $('toast').showPopover?.();
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $('toast').hidden = true; }, 3500);
}
for (const b of document.querySelectorAll('[data-close]')) b.onclick = () => b.closest('dialog').close();
// Bấm ra ngoài là đóng.
for (const d of document.querySelectorAll('dialog:not(#dialog)')) d.addEventListener('mousedown', e => {
  const r = d.getBoundingClientRect();
  if (e.target === d && (d.id === 'viewer' || e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) d.close();
});
const icon = name => {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg'), u = document.createElementNS(s.namespaceURI, 'use');
  u.setAttribute('href', '/icons.svg#' + name);
  s.append(u);
  return s;
};
const face = (name, on) => el('span', { class: 'face' + (on ? ' on' : '') }, icon(name));
const act = p => p.catch(e => toast(e.message));

// Hộp thoại: trả về null nếu huỷ, chuỗi nếu có ô nhập, true nếu xác nhận.
function ask(text, okLabel, input) {
  const d = $('dialog'), box = $('dlg-input');
  $('dlg-text').textContent = text;
  $('dlg-ok').textContent = okLabel;
  box.hidden = input === undefined;
  box.value = input || '';
  d.returnValue = '';
  d.showModal();
  if (input !== undefined) box.select();
  return new Promise(res => d.addEventListener('close', () => {
    res(d.returnValue !== 'ok' ? null : input === undefined ? true : box.value);
  }, { once: true }));
}
$('dlg-cancel').onclick = () => $('dialog').close('');

async function copyText(text) {
  try {
    if (navigator.clipboard) await navigator.clipboard.writeText(text);
    else {
      // Trang http trên điện thoại không có Clipboard API.
      const t = el('textarea', { value: text, readOnly: true });
      t.style.cssText = 'position:fixed;top:0;opacity:0';
      document.body.append(t);
      t.select();
      t.setSelectionRange(0, text.length);
      const ok = document.execCommand('copy');
      t.remove();
      if (!ok) throw 0;
    }
    toast('Đã sao chép');
  } catch { toast('Không sao chép được, hãy giữ vào chữ để chọn'); }
}

// ---------- Ghép nối ----------
function guessDevice() {
  const u = navigator.userAgent;
  if (/iPhone/.test(u)) return ['iPhone', 'phone'];
  if (/iPad/.test(u) || (/Macintosh/.test(u) && navigator.maxTouchPoints > 1)) return ['iPad', 'tablet'];
  if (/Android/.test(u)) return /Mobile/.test(u) ? ['Điện thoại Android', 'phone'] : ['Máy tính bảng', 'tablet'];
  if (/Windows/.test(u)) return ['Máy tính Windows', 'computer'];
  if (/Mac/.test(u)) return ['Máy Mac', 'computer'];
  return ['Máy tính Linux', 'computer'];
}

async function start() {
  const m = location.hash.match(/^#([ap])=(\w+)$/);
  if (m) history.replaceState(null, '', '/');
  let me;
  for (let wait = 500; ; wait = Math.min(wait * 2, 5000)) {
    try { me = await api('GET', '/api/me'); break; } catch { await sleep(wait); }
  }
  if (m && m[1] === 'a' && !me.host) {
    try { await api('POST', '/api/pair', { admin: m[2] }); return enter(); } catch (e) { toast(e.message); }
  }
  if (me.paired) return enter();
  $('app').hidden = true;
  $('pair').hidden = false;
  $('pair-hub').textContent = me.hub_name;
  if (!$('pair-name').value) $('pair-name').value = guessDevice()[0];
  if (m && m[1] === 'p') { $('pin').value = m[2]; pair(); }
  else usePassword(me.has_password);
  $('pair-switch').hidden = !me.has_password;
}
let byPassword = false;
function usePassword(on) {
  byPassword = on;
  $('by-pw').hidden = !on;
  $('by-pin').hidden = on;
  $('pair-help').textContent = on ? 'Nhập mật khẩu đã đặt trên máy tính đó.' : 'Nhập mã 6 số đang hiện trên máy tính đó.';
  $('pair-switch').textContent = on ? 'Dùng mã 6 số' : 'Dùng mật khẩu';
  $('pair-error').textContent = '';
  $(on ? 'pw' : 'pin').focus();
}
$('pair-switch').onclick = () => usePassword(!byPassword);
async function pair() {
  $('pair-error').textContent = '';
  $('pair-btn').disabled = true;
  try {
    await api('POST', '/api/pair', {
      ...(byPassword ? { password: $('pw').value.normalize('NFC') || ' ', remember: $('remember').checked } : { pin: $('pin').value }),
      name: $('pair-name').value, kind: guessDevice()[1],
    });
    $('pw').value = '';
    enter();
  } catch (e) {
    $('pair-error').textContent = e.message;
    $(byPassword ? 'pw' : 'pin').select();
  }
  $('pair-btn').disabled = false;
}
$('pair-form').onsubmit = e => { e.preventDefault(); pair(); };

function enter() {
  $('pair').hidden = true;
  $('app').hidden = false;
  connect();
}

// ---------- Kết nối trực tiếp, tự nối lại ----------
let ws, heard = 0, retry = 0, timer;
function connect() {
  clearTimeout(timer);
  if (ws && ws.readyState < 2) return;
  const sock = ws = new WebSocket(wsUrl('/api/ws'));
  heard = Date.now();
  sock.onmessage = e => {
    heard = Date.now();
    const m = JSON.parse(e.data);
    if (m.type === 'ping') return sock.send('pong');
    onMessage(m);
  };
  sock.onclose = async () => {
    if (ws !== sock) return;
    ws = null;
    setStatus(false);
    try {
      // Phân biệt "mất mạng" với "đã bị gỡ khỏi máy chủ".
      const me = await api('GET', '/api/me');
      if (!me.paired) { resetSession(); return start(); }
    } catch { /* chưa có mạng, thử tiếp */ }
    if (!ws) timer = setTimeout(connect, Math.min(500 * 2 ** retry++, 5000));
  };
}
function resetSession() {
  for (const u of S.uploads) cancelUpload(u, true);
  Object.assign(S, { items: [], devices: [], conv: ALL, unread: {}, me: null });
}
function setStatus(on) {
  $('status').textContent = on ? 'Đã kết nối' : 'Mất kết nối, đang nối lại…';
}
function wake() {
  if ($('app').hidden || document.hidden) return;
  retry = 0;
  if (!ws) connect();
  else if (Date.now() - heard > 30000) ws.close();
}
document.addEventListener('visibilitychange', () => { wake(); if (!document.hidden) markRead(); });
addEventListener('online', wake);
setInterval(() => {
  if (ws && ws.readyState === 1 && Date.now() - heard > 40000) {
    const dead = ws;
    dead.close();
    // close() có thể treo khi mạng đã đứt, nên xử lý luôn.
    if (ws === dead) dead.onclose();
  }
}, 5000);

function onMessage(m) {
  switch (m.type) {
    case 'init': {
      retry = 0;
      // Máy chủ vừa lên bản mới: tải lại để dùng giao diện mới.
      if (S.version && S.version !== m.version && !S.uploads.length) return location.reload();
      S.version = m.version;
      const known = new Set(S.items.map(i => i.id)), first = S.me === null;
      Object.assign(S, { me: m.me, host: m.host, devices: m.devices, items: m.items, hub: m.hub, peers: m.peers, asleep: m.asleep });
      // File đã tới nơi trong lúc mất kết nối: bỏ dòng tiến độ, kẻo hiện hai lần.
      const got = new Set(m.items.map(i => i.cid));
      S.uploads = S.uploads.filter(u => !got.has(u.cid));
      $('hub-name').textContent = m.hub_name;
      $('control').hidden = m.host || !m.remote;
      $('away').hidden = m.host || !m.ts || viaTail;
      if (m.ts) $('away').href = m.ts;
      if (!first) for (const it of m.items) if (!known.has(it.id)) noteUnread(it);
      setStatus(true);
      checkConv();
      renderHub(); renderPeers(); renderConvs(); renderList();
      break;
    }
    case 'devices':
      Object.assign(S, { devices: m.devices, peers: m.peers, asleep: m.asleep });
      renderPeers();
      if (checkConv()) renderList();
      renderConvs();
      break;
    case 'hub':
      S.hub = m.hub;
      renderHub();
      break;
    case 'item': {
      if (S.items.some(i => i.id === m.item.id)) return;
      S.items.push(m.item);
      S.uploads = S.uploads.filter(u => u.cid !== m.item.cid);
      noteUnread(m.item);
      if (convOf(m.item) === S.conv) appendItem(m.item);
      renderConvs();
      break;
    }
    case 'removed':
      S.items = S.items.filter(i => i.id !== m.id);
      document.querySelector(`[data-id="${CSS.escape(m.id)}"]`)?.remove();
      if (!$('list').children.length) renderList();
      break;
  }
}

// ---------- Danh sách hội thoại ----------
const convOf = it => it.to === null ? ALL : it.from === S.me ? it.to : it.from;
const others = () => S.devices.filter(d => d.id !== S.me);
function noteUnread(it) {
  const c = convOf(it);
  if (it.from !== S.me && (c !== S.conv || document.hidden)) S.unread[c] = (S.unread[c] || 0) + 1;
}
function markRead() {
  if (S.unread[S.conv]) { delete S.unread[S.conv]; renderConvs(); }
}
function checkConv() {
  if (S.conv === ALL || S.devices.some(d => d.id === S.conv)) return false;
  S.conv = ALL;
  return true;
}
function openConv(id) {
  S.conv = id;
  delete S.unread[id];
  renderConvs(); renderList();
}
const permBoxes = document.querySelectorAll('[data-perm]');
function renderConvs() {
  const online = others().filter(d => d.online).length;
  const row = (id, name, sub, pic) => el('button', { class: 'conv', 'aria-current': String(S.conv === id), onclick: () => openConv(id) },
    pic, el('span', { class: 'label' }, el('span', {}, name), el('small', {}, sub)),
    S.unread[id] ? el('span', { class: 'badge' }, String(S.unread[id])) : null);
  const kinds = { phone: 'Điện thoại', tablet: 'Máy tính bảng', computer: 'Máy tính' };
  const box = $('convs'), scroll = box.scrollLeft;
  box.replaceChildren(
    row(ALL, 'Mọi thiết bị', online ? `${online} thiết bị đang kết nối` : others().length ? 'Chưa có ai đang kết nối' : 'Chưa có thiết bị khác', face('all')),
    ...others().map(d => row(d.id, d.name, (d.host ? 'Máy chủ' : kinds[d.kind]) + (d.online ? ', đang kết nối' : ', ngoại tuyến'), face(kinds[d.kind] ? d.kind : 'computer', d.online))));
  box.scrollLeft = scroll;
  const n = Object.values(S.unread).reduce((a, b) => a + b, 0);
  document.title = (n ? `(${n}) ` : '') + (S.host ? 'Wool-Fi' : $('hub-name').textContent + ' - Wool-Fi');

  const d = S.devices.find(x => x.id === S.conv);
  $('conv-name').textContent = d ? d.name : 'Mọi thiết bị';
  $('conv-sub').textContent = !d ? 'Ai đã ghép nối cũng xem được'
    : d.online ? 'Chỉ gửi riêng cho thiết bị này' : 'Đang ngoại tuyến, sẽ nhận được khi kết nối lại';
  $('open-device').hidden = !(S.host && d);
  if (!(S.host && d)) $('device').close();
  $('device-title').textContent = d ? d.name : '';
  $('my-name').textContent = S.devices.find(x => x.id === S.me)?.name || '';
  $('auto-box').checked = !!d?.control;
  $('perms').hidden = !S.hub?.settings;
  for (const b of permBoxes) b.checked = !!d?.perms?.[b.dataset.perm];
}
function renderHub() {
  for (const id of ['open-connect', 'folder', 'pw-line', 'about']) $(id).hidden = !S.hub;
  if (!S.hub) return;
  $('blocked').hidden = !S.hub.blocked;
  $('controlled').hidden = !S.hub.controller;
  $('update').hidden = !S.hub.newer;
  $('update').firstElementChild.textContent = S.hub.updating ? `Đang tải bản ${S.hub.newer}, Wool-Fi sẽ tự mở lại…` : `Có bản mới ${S.hub.newer}`;
  $('do-update').hidden = S.hub.updating;
  $('version').textContent = 'Phiên bản ' + S.hub.version;
  $('controlled').firstElementChild.textContent = S.hub.controller + ' đang điều khiển máy này';
  const { urls, pin } = S.hub, sel = $('url'), prev = sel.value || localStorage.getItem('url');
  sel.replaceChildren(...urls.map(u => el('option', { value: u.ip }, u.url.replace('http://', '') + (u.ts ? ' (Tailscale)' : ''))));
  if (urls.some(u => u.ip === prev)) sel.value = prev;
  sel.hidden = $('qr').hidden = !urls.length;
  $('no-net').hidden = !!urls.length;
  showHow();
  $('pin-show').textContent = pin.slice(0, 3) + ' ' + pin.slice(3);
  $('pw-state').textContent = S.hub.password ? 'Đã đặt. Ai có mật khẩu thì vào thẳng, không cần hỏi.' : 'Chưa đặt';
  $('pw-set').textContent = S.hub.password ? 'Đổi' : 'Đặt mật khẩu';
  $('pw-clear').hidden = !S.hub.password;
  renderQr();
  $('host-settings').hidden = !S.hub.settings;
  $('set-auto').checked = S.hub.autostart;
  $('set-awake').checked = S.hub.awake;
  if (document.activeElement !== $('set-idle')) $('set-idle').value = S.hub.idle;
  $('mac-line').textContent = S.hub.mac ? 'Địa chỉ MAC, dùng để bật máy này từ xa: ' + S.hub.mac : '';
}
// Máy khác trong mạng: đang mở thì cho vào, từng thấy mà nay vắng thì cho bật lên.
const waking = new Set();
function renderPeers() {
  $('peers-box').hidden = !S.peers.length && !S.asleep.length;
  for (const p of S.peers) if (waking.delete(p.id)) toast(p.name + ' đã bật');
  $('peers').replaceChildren(
    ...S.peers.map(p => {
      const url = viaTail && p.ts || p.url, to = { target: '_blank', rel: 'noreferrer' };
      return el('div', { class: 'peer' }, face('computer', true),
        el('a', { class: 'label', href: url, title: 'Mở để nhắn tin, gửi file', ...to }, el('span', {}, p.name), el('small', {}, 'Đang mở Wool-Fi')),
        el('a', { class: 'button primary', href: url + 'remote', 'aria-label': 'Điều khiển ' + p.name, ...to }, 'Điều khiển'));
    }),
    ...S.asleep.map(p => el('div', { class: 'peer off' }, face('computer'),
      el('span', { class: 'label' }, el('span', {}, p.name), el('small', {}, 'Tắt hoặc ngủ')),
      el('button', { class: 'small', disabled: waking.has(p.id), onclick: () => wakePeer(p) }, waking.has(p.id) ? 'Đang bật…' : 'Bật máy'))));
}
async function wakePeer(p) {
  waking.add(p.id);
  renderPeers();
  try {
    await api('POST', '/api/wake/' + p.id);
    toast('Đã gửi tín hiệu tới ' + p.name + ', chờ khoảng một phút');
    await sleep(90000);
    if (waking.has(p.id)) toast(p.name + ' chưa phản hồi. Máy đó cần bật Wake-on-LAN và nên cắm dây mạng.');
  } catch (e) { toast(e.message); }
  waking.delete(p.id);
  renderPeers();
}
for (const [id, key] of [['set-auto', 'autostart'], ['set-awake', 'awake']])
  $(id).onchange = async e => { await act(api('POST', '/api/settings', { [key]: e.target.checked })); renderHub(); };
$('set-idle').onchange = async () => {
  const idle = Math.min(1440, Math.max(0, Math.round(Number($('set-idle').value))));
  if ($('set-idle').value !== '' && Number.isFinite(idle)) {
    await act(api('POST', '/api/settings', { idle }).then(() => toast(idle ? `Sẽ tự ngắt sau ${idle} phút không dùng` : 'Đã tắt tự ngắt')));
    $('set-idle').value = idle;
  } else $('set-idle').value = S.hub.idle;
};
function renderQr() {
  // Tham số v chỉ để trình duyệt tải lại ảnh khi mã đổi.
  if ($('url').value) $('qr').src = `/api/qr?ip=${$('url').value}&v=${++renderQr.v}`;
}
renderQr.v = 0;
$('url').onchange = () => { localStorage.setItem('url', $('url').value); showHow(); renderQr(); };
function showHow() {
  const ts = S.hub.urls.some(u => u.ts && u.ip === $('url').value);
  $('how').textContent = ts ? 'Dùng được ở mọi nơi, kể cả 4G. Trên điện thoại, cài app Tailscale, đăng nhập cùng tài khoản và bật lên, rồi quét mã hoặc mở địa chỉ:'
    : 'Quét bằng camera điện thoại cùng Wi‑Fi, hoặc mở địa chỉ:';
  $('tail-line').textContent = ts || !S.hub.tail ? '' : S.hub.tail === 'on' ? 'Để dùng khi ra ngoài, chọn địa chỉ có chữ Tailscale.'
    : 'Tailscale trên máy này đang tắt. Bật lên nếu muốn dùng khi ra ngoài.';
}
for (const id of ['connect', 'settings', 'device']) $('open-' + id).onclick = () => $(id).showModal();
if (!matchMedia('(pointer: coarse)').matches) $('control').target = '_blank';
$('ping-remote').onclick = () => {
  $('ping-remote').disabled = true;
  setTimeout(() => { $('ping-remote').disabled = false; }, 2000);
  act(api('POST', '/api/remote/ping').then(() => toast('Đã gọi ' + S.hub.controller)));
};
$('stop-remote').onclick = () => act(api('DELETE', '/api/remote'));
$('auto-box').onchange = async e => {
  const d = S.devices.find(x => x.id === S.conv), allow = e.target.checked;
  e.target.checked = !allow;
  if (!d) return;
  if (allow && !await ask('Cho ' + d.name + ' điều khiển máy này bất cứ lúc nào, kể cả khi không có ai ngồi trước máy?', 'Cho phép')) return;
  act(api('POST', '/api/device/' + d.id + '/control', { allow }));
};
for (const b of permBoxes) b.onchange = async () => {
  if (S.conv !== ALL) await act(api('POST', '/api/device/' + S.conv + '/perms', { [b.dataset.perm]: b.checked }));
  renderConvs();
};
$('show-perms').onclick = () => { if (!S.hub.controller_id) return; openConv(S.hub.controller_id); $('device').showModal(); };
$('do-update').onclick = async () => {
  const warn = S.hub.controller ? S.hub.controller + ' đang điều khiển máy này và sẽ bị ngắt vài giây. ' : 'Các thiết bị đang kết nối sẽ bị ngắt vài giây. ';
  if (await ask(`Cập nhật lên bản ${S.hub.newer}? ${warn}Thiết bị, mật khẩu và cài đặt được giữ nguyên.`, 'Cập nhật')) act(api('POST', '/api/update'));
};
$('check-update').onclick = async () => {
  $('check-update').disabled = true;
  await act(api('POST', '/api/update/check').then(r => { if (!r.newer) toast('Đang dùng bản mới nhất'); }));
  $('check-update').disabled = false;
};
$('new-pin').onclick = () => act(api('POST', '/api/pin'));
$('pw-set').onclick = async () => {
  // Chuẩn hoá để chữ có dấu gõ trên iPhone và Windows giống hệt nhau.
  const typed = await ask('Đặt mật khẩu cho máy này (ít nhất 8 ký tự). Ai có mật khẩu sẽ điều khiển được máy mà không cần bấm Yes, nên đừng dùng lại mật khẩu của tài khoản khác. Thiết bị đã ghi nhớ mật khẩu cũ phải nhập lại.', 'Lưu mật khẩu', '');
  if (typed === null) return;
  const password = typed.normalize('NFC');
  if ([...password].length < 8) return toast('Mật khẩu cần ít nhất 8 ký tự');
  act(api('POST', '/api/password', { password }).then(() => toast('Đã lưu mật khẩu')));
};
$('pw-clear').onclick = async () => {
  if (await ask('Xoá mật khẩu? Thiết bị đã vào bằng mật khẩu sẽ phải hỏi lại khi điều khiển.', 'Xoá mật khẩu')) act(api('POST', '/api/password', { password: '' }));
};
$('folder').onclick = () => act(api('POST', '/api/open-folder'));
$('rename').onclick = async () => {
  const name = await ask('Tên mới của thiết bị này', 'Lưu', S.devices.find(d => d.id === S.me)?.name || '');
  if (name !== null) act(api('POST', '/api/me', { name }));
};
$('kick').onclick = async () => {
  const d = S.devices.find(x => x.id === S.conv);
  if (d && await ask(`Gỡ ${d.name}? Thiết bị này sẽ phải nhập mã lại, và hội thoại riêng với nó bị xoá. File đã nhận vẫn còn trong thư mục.`, 'Gỡ thiết bị'))
    act(api('DELETE', '/api/device/' + d.id));
};

// ---------- Nội dung ----------
function linkify(text) {
  const out = [];
  let last = 0;
  for (const m of text.matchAll(/https?:\/\/[^\s<>"]+/g)) {
    const url = m[0].replace(/[.,;:!?)\]]+$/, '');
    out.push(text.slice(last, m.index), el('a', { href: url, target: '_blank', rel: 'noreferrer noopener' }, url));
    last = m.index + url.length;
  }
  out.push(text.slice(last));
  return out;
}
function itemNode(it) {
  const mine = it.from === S.me, src = '/api/file/' + it.id;
  const bubble = el('div', { class: 'bubble' }), acts = el('div', { class: 'acts' });
  if (it.file) {
    const { name, size, mime } = it.file;
    if (/^image\/(png|jpeg|gif|webp|avif|bmp)$/.test(mime))
      bubble.append(el('button', { class: 'view', 'aria-label': 'Xem ảnh ' + name, onclick: () => { $('viewer-img').src = src; $('viewer-img').alt = name; $('viewer').showModal(); } }, el('img', { class: 'pic', loading: 'lazy', src, alt: name, onload: stick, onerror: e => e.target.parentNode.remove() })));
    else if (mime.startsWith('video/')) bubble.append(el('video', { controls: true, preload: 'metadata', playsInline: true, src, onloadedmetadata: stick }));
    else if (mime.startsWith('audio/')) bubble.append(el('audio', { controls: true, preload: 'none', src }));
    bubble.append(el('div', { class: 'fname' }, name), el('div', { class: 'fsize' }, fmtSize(size)));
    acts.append(el('a', { href: src + '?dl=1', download: name }, 'Tải về'));
  } else {
    bubble.append(el('div', { class: 'body' }, ...linkify(it.text)));
    acts.append(el('button', { onclick: () => copyText(it.text) }, 'Sao chép'));
  }
  if (mine || S.host) acts.append(el('button', { class: 'danger', onclick: async () => {
    const q = it.file ? `Xoá ${it.file.name}? File cũng bị xoá khỏi thư mục nhận trên máy chủ.` : 'Xoá tin nhắn này trên mọi thiết bị?';
    if (await ask(q, 'Xoá')) act(api('DELETE', '/api/item/' + it.id));
  } }, 'Xoá'));
  return el('article', { class: 'msg' + (mine ? ' mine' : ''), 'data-id': it.id },
    el('div', { class: 'meta' }, (mine ? '' : it.from_name + ', ') + fmtTime(it.ts)), bubble, acts);
}
let atBottom = true;
const list = $('list');
list.addEventListener('scroll', () => { atBottom = list.scrollHeight - list.scrollTop - list.clientHeight < 80; }, { passive: true });
function stick() { if (atBottom) list.scrollTop = list.scrollHeight; }
new ResizeObserver(stick).observe(list);

function renderList() {
  const nodes = S.items.filter(i => convOf(i) === S.conv).map(itemNode);
  const ups = S.uploads.filter(u => u.conv === S.conv).map(u => u.node);
  list.replaceChildren(...nodes, ...ups);
  const alone = S.host && !others().length;
  if (!list.children.length) list.append(el('div', { class: 'empty' }, el('img', { src: '/icon.svg', alt: '', width: 72, height: 72 }),
    el('p', {}, alone ? 'Thêm điện thoại hoặc máy tính khác để gửi file, ảnh, liên kết qua lại.' : 'Chưa có gì. Gửi file, ảnh hoặc tin nhắn đầu tiên.'),
    alone ? el('button', { class: 'primary', onclick: () => $('connect').showModal() }, 'Thêm thiết bị') : null));
  atBottom = true;
  stick();
}
function appendItem(it) {
  list.querySelector('.empty')?.remove();
  const node = itemNode(it), up = list.querySelector(`[data-cid="${CSS.escape(it.cid)}"]`);
  if (up) up.replaceWith(node);
  else list.insertBefore(node, list.querySelector('[data-cid]'));
  if (it.from === S.me) atBottom = true;
  stick();
}

// ---------- Gửi tin nhắn ----------
const text = $('text');
const coarse = matchMedia('(pointer: coarse)').matches;
function grow() { text.style.height = 'auto'; text.style.height = text.scrollHeight + 2 + 'px'; }
text.addEventListener('input', grow);
text.addEventListener('keydown', e => {
  if (e.key === 'Enter' && !e.shiftKey && !coarse && !e.isComposing) { e.preventDefault(); $('composer').requestSubmit(); }
});
let sending = false;
$('composer').onsubmit = async e => {
  e.preventDefault();
  const value = text.value;
  if (!value.trim() || sending) return;
  sending = true;
  const msg = { cid: uid(), to: S.conv === ALL ? null : S.conv, text: value };
  text.value = '';
  grow();
  try {
    for (let n = 0; ; n++) {
      try { await api('POST', '/api/text', msg); break; }
      catch (err) { if (err.status || n >= 3) throw err; await sleep(600 * (n + 1)); }
    }
  } catch (err) {
    // Trả lại nội dung để không bị mất chữ.
    text.value = value + (text.value ? '\n' + text.value : '');
    grow();
    toast(err.message);
  }
  sending = false;
};

// ---------- Gửi file ----------
$('attach').onclick = () => $('file').click();
$('file').onchange = e => { addFiles([...e.target.files]); e.target.value = ''; };
text.addEventListener('paste', e => {
  const files = [...(e.clipboardData?.files || [])];
  if (files.length) { e.preventDefault(); addFiles(files); }
});
let drag = 0;
const hasFiles = e => !$('app').hidden && e.dataTransfer?.types.includes('Files');
addEventListener('dragenter', e => { if (hasFiles(e)) { drag++; $('drop').hidden = false; } });
addEventListener('dragleave', e => { if (hasFiles(e) && --drag <= 0) { drag = 0; $('drop').hidden = true; } });
addEventListener('dragover', e => { if (hasFiles(e)) e.preventDefault(); });
addEventListener('drop', e => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  drag = 0;
  $('drop').hidden = true;
  const { files, dirs } = dropped(e.dataTransfer);
  addFiles(files);
  for (const d of dirs) addFolder(d.name, () => zipEntry(d));
});
$('attach-dir').hidden = !canPickFolder;
$('attach-dir').onclick = () => $('dir').click();
$('dir').onchange = e => {
  const files = [...e.target.files];
  e.target.value = '';
  if (files.length) addFolder(files[0].webkitRelativePath.split('/')[0], () => zipPicked(files));
};
async function addFolder(name, zip) {
  const conv = S.conv;
  toast('Đang gói thư mục ' + name + '…');
  try { addFiles([await zip()], conv); } catch (e) { toast(e.message || 'Không đọc được thư mục ' + name); }
}

function addFiles(files, conv = S.conv) {
  for (const file of files) {
    const u = { cid: uid(), file, conv, state: 'wait' };
    u.fill = el('i');
    u.info = el('div', { class: 'fsize' }, 'Đang chờ, ' + fmtSize(file.size));
    u.btn = el('button', { class: 'danger', onclick: () => u.state === 'error' ? retryUpload(u) : cancelUpload(u) }, 'Huỷ');
    u.node = el('article', { class: 'msg mine', 'data-cid': u.cid },
      el('div', { class: 'bubble' }, el('div', { class: 'fname' }, file.name), el('div', { class: 'bar' }, u.fill), u.info),
      el('div', { class: 'acts' }, u.btn));
    S.uploads.push(u);
    if (u.conv === S.conv) { list.querySelector('.empty')?.remove(); list.append(u.node); }
  }
  atBottom = true;
  stick();
  pump();
}
let pumping = false;
async function pump() {
  if (pumping) return;
  pumping = true;
  for (let u; (u = S.uploads.find(x => x.state === 'wait')); ) {
    u.state = 'run';
    try { await sendFile(u); }
    catch (e) {
      if (u.state !== 'cancel') {
        u.state = 'error';
        u.info.textContent = e.message;
        u.btn.textContent = 'Gửi lại';
        u.btn.className = '';
      }
    }
  }
  pumping = false;
}
function retryUpload(u) {
  Object.assign(u, { state: 'wait', cid: uid(), id: null });
  u.node.dataset.cid = u.cid;
  u.btn.textContent = 'Huỷ';
  u.btn.className = 'danger';
  pump();
}
function cancelUpload(u, quiet) {
  u.state = 'cancel';
  u.xhr?.abort();
  if (u.id && !quiet) api('DELETE', '/api/upload/' + u.id).catch(() => {});
  S.uploads = S.uploads.filter(x => x !== u);
  u.node.remove();
  if (!list.children.length) renderList();
}
function showProgress(u, sent) {
  const now = performance.now(), size = u.file.size;
  sent = Math.min(sent, size);
  u.fill.style.transform = `scaleX(${size ? sent / size : 1})`;
  if (!u.t || now - u.t > 700) {
    if (u.t && sent >= u.sent) {
      const v = (sent - u.sent) / (now - u.t) * 1000;
      u.speed = u.speed ? u.speed * 0.7 + v * 0.3 : v;
    }
    u.t = now;
    u.sent = sent;
    u.info.textContent = `${fmtSize(sent)} / ${fmtSize(size)}` +
      (u.speed > 0 ? `, ${fmtSize(u.speed)}/giây, ${fmtLeft((size - sent) / u.speed)}` : '');
  }
}
async function sendFile(u) {
  u.onprogress = sent => showProgress(u, sent);
  u.onstall = () => { u.t = u.speed = 0; u.info.textContent = 'Mạng gián đoạn, đang gửi tiếp…'; };
  await uploadFile(u, u.conv === ALL ? null : u.conv);
  u.state = 'done';
  u.fill.style.transform = 'none';
  u.info.textContent = 'Đã gửi, ' + fmtSize(u.file.size);
  u.btn.remove();
}
addEventListener('beforeunload', e => { if (S.uploads.some(u => u.state === 'run' || u.state === 'wait')) e.preventDefault(); });

start();
