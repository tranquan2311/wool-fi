'use strict';
const $ = id => document.getElementById(id);
const stage = $('stage'), canvas = $('screen'), g = canvas.getContext('2d', { alpha: false }), kbd = $('kbd');
const isMac = /Mac/.test(navigator.platform);
const R = { x: 0.5, y: 0.5, zoom: 1, live: false, movedAt: 0, mon: 0, mons: 1, touch: matchMedia('(pointer: coarse)').matches };

// ---------- Kết nối ----------
let ws, tries = 0, over = false;
function send(o) {
  if (!ws || ws.readyState !== 1 || !R.live) return;
  ws.send(JSON.stringify(o));
  const need = 'mbw'.includes(o.t) ? 'mouse' : ['k', 's', 'paste'].includes(o.t) ? 'keys' : '';
  if (R.busy && R.perm?.[need]) $('busy').hidden = false;
}
// Người ở máy đó vừa bật hoặc tắt quyền.
const PERMS = { mouse: 'dùng chuột', keys: 'gõ phím', clip: 'chép và dán', files: 'gửi file', sound: 'nghe âm thanh', draw: 'vẽ' };
function onPerm(m) {
  const off = Object.keys(PERMS).filter(k => !m[k]), was = R.perm;
  R.perm = m;
  $('sound').hidden = !m.sound;
  $('draw').hidden = $('menu-draw').hidden = !m.draw;
  if (!m.draw) setDraw(false);
  $('send-file').hidden = !m.files;
  $('send-dir').hidden = !m.files || !canPickFolder;
  $('show-kbd').hidden = $('menu-kbd').hidden = $('show-keys').hidden = !m.keys;
  if (!m.keys) { $('keys').hidden = true; $('show-keys').setAttribute('aria-expanded', 'false'); kbd.blur(); if (R.osk) showOsk(false); }
  if (off.length) tip(off.length === Object.keys(PERMS).length ? 'Bạn chỉ được xem máy này.' : 'Máy đó không cho ' + off.map(k => PERMS[k]).join(', ') + '.', 6000);
  else if (was && Object.keys(PERMS).some(k => !was[k])) tip('Máy đó đã bật lại đủ quyền.');
}
// Lâu không dùng: máy kia báo trước khi tự ngắt, chạm vào trang là tiếp tục.
let idleTimer = 0;
function onIdle(left) {
  clearInterval(idleTimer);
  idleTimer = 0;
  $('idle').hidden = left == null;
  if (left == null) return;
  const end = performance.now() + left * 1000;
  const show = () => { $('idle').textContent = `Sắp ngắt vì không dùng, còn ${Math.max(0, Math.round((end - performance.now()) / 1000))} giây. Chạm hoặc di chuột để tiếp tục.`; };
  show();
  idleTimer = setInterval(show, 1000);
}
for (const ev of ['pointerdown', 'pointermove', 'touchstart', 'keydown', 'wheel'])
  addEventListener(ev, () => { if (idleTimer) { onIdle(null); send({ t: 'here' }); } }, { capture: true, passive: true });
function onBusy(on) { R.busy = on; if (!on) $('busy').hidden = true; }
function cover(msg, again) {
  $('cover').hidden = msg === null;
  if (msg !== null) $('cover-text').textContent = msg;
  $('again').hidden = !again;
  $('gate').hidden = true;
}
function finish(msg) { onIdle(null); endCall(); over = true; R.live = false; cover(msg, true); }
function connect() {
  over = false;
  R.locked = false;
  onBusy(false);
  onIdle(null);
  const s = ws = new WebSocket(wsUrl('/api/remote'));
  s.binaryType = 'arraybuffer';
  let chain = Promise.resolve();
  s.onmessage = e => {
    if (typeof e.data !== 'string' && !new DataView(e.data).getUint16(0, true)) return playSound(e.data);
    if (typeof e.data !== 'string') { chain = chain.then(() => draw(e.data, s)); return; }
    const m = JSON.parse(e.data);
    if (m.t === 'wait') cover('Đang chờ người ở máy đó bấm cho phép…');
    else if (m.t === 'deny' || m.t === 'end') finish(m.msg);
    else if (m.t === 'start') {
      tries = 0;
      const first = !R.live;
      R.live = true;
      R.mon = m.mon;
      R.mons = m.monitors.length;
      // Nối lại sau khi rớt mạng: quay về đúng màn hình đang xem.
      if (first && R.want < R.mons && R.want !== m.mon) send({ t: 'mon', i: R.want });
      $('monitor').hidden = R.mons < 2;
      $('monitor').lastElementChild.textContent = `Màn hình ${m.mon + 1}/${R.mons}`;
      if (first && $('mode').getAttribute('aria-pressed') === 'true') send({ t: 'mode', fast: true });
      if (first) { heard = false; syncSound(); }
      if (first && R.touch) tip('Vuốt để di chuột, chạm để bấm, giữ để kéo. Hai ngón: chạm là chuột phải, vuốt để cuộn, chụm để phóng to.', 6000);
      stage.focus();
    }
    else if (m.t === 'lock') { R.locked = m.on; cover(m.on ? 'Máy đó đang khoá hoặc đang hiện hộp thoại quản trị (UAC). Màn hình sẽ tự hiện lại sau khi xong.' : null); }
    else if (m.t === 'cur') {
      if (R.busy || performance.now() - R.movedAt > 400) { R.x = m.x; R.y = m.y; layout(); }
    }
    else if (m.t === 'clip') onClip(m.s);
    else if (m.t === 'perm') onPerm(m);
    else if (m.t === 'busy') onBusy(m.on);
    else if (m.t === 'idle') onIdle(m.left);
    else if (m.t === 'call') onCall();
    else if (m.t === 'pinged') tip(m.heard ? 'Máy kia đã đổ chuông' : 'Máy kia đang tắt tiếng hoặc không có loa, chỉ hiện thông báo trên màn hình', 4000);
    else if (m.t === 'nosound') tip('Máy đó chưa có loa hoặc tai nghe nên không có tiếng.', 5000);
  };
  s.onclose = async () => {
    if (ws !== s || over) return;
    R.live = false;
    const me = await fetch('/api/me').then(r => r.json()).catch(() => null);
    if (me && !me.paired) { location.href = '/'; return; }
    // Hết hạn nối lại: hỏi mật khẩu, đừng bật hộp hỏi ở máy không có ai ngồi.
    if (me && !me.can_control && me.has_password) return begin();
    if (++tries > 15) return finish('Mất kết nối với máy đó');
    cover('Mất kết nối, đang nối lại…');
    setTimeout(connect, Math.min(400 * tries, 3000));
  };
}

// ---------- Vẽ hình ----------
let frames = 0, bytes = 0;
async function draw(buf, s) {
  const v = new DataView(buf), w = v.getUint16(0, true), h = v.getUint16(2, true), jobs = [];
  for (let p = 4; p + 12 <= buf.byteLength; ) {
    const x = v.getUint16(p, true), y = v.getUint16(p + 2, true), n = v.getUint32(p + 8, true);
    jobs.push(createImageBitmap(new Blob([new Uint8Array(buf, p + 12, n)], { type: 'image/jpeg' })).then(b => [b, x, y]).catch(() => null));
    p += 12 + n;
  }
  const parts = await Promise.all(jobs);
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; layout(); }
  for (const t of parts) if (t) { g.drawImage(t[0], t[1], t[2]); t[0].close(); }
  if (s.readyState === 1) s.send('{"t":"a"}');
  if (!$('cover').hidden && R.live && !R.locked) cover(null);
  frames++;
  bytes += buf.byteLength;
}
setInterval(() => {
  $('stats').textContent = R.live ? `${frames} hình/giây, ${(bytes * 8 / 1e6).toFixed(1)} Mbit/s` : '';
  R.fps = frames;
  frames = bytes = 0;
}, 1000);

function layout() {
  const sw = stage.clientWidth, sh = stage.clientHeight;
  if (!canvas.width) return;
  // Bàn phím đang mở thì chiếm hết chiều ngang và chạy dọc theo con trỏ, để chữ không bị bé lại.
  const k = (R.osk ? sw / canvas.width : Math.min(sw / canvas.width, sh / canvas.height)) * R.zoom;
  const w = canvas.width * k, h = canvas.height * k;
  // Khi phóng to, khung nhìn chạy theo con trỏ.
  const off = (size, full, c) => full <= size ? (size - full) / 2 : Math.min(0, Math.max(size - full, size / 2 - c * full));
  R.w = w; R.h = h;
  R.ox = off(sw, w, R.x); R.oy = off(sh, h, R.y);
  canvas.style.transform = `translate(${R.ox}px,${R.oy}px) scale(${k})`;
  paintPad();
  $('cursor').toggleAttribute('hidden', !R.touch || drawing); // SVG không có thuộc tính .hidden
  $('cursor').style.transform = `translate(${R.ox + R.x * w}px,${R.oy + R.y * h}px)`;
}
new ResizeObserver(layout).observe(stage);
if (window.visualViewport) visualViewport.addEventListener('resize', () => {
  // iPhone không thu trang lại khi bàn phím bật lên.
  document.body.style.setProperty('--vh', visualViewport.height + 'px');
  scrollTo(0, 0);
});

// ---------- Vẽ lên màn hình máy kia ----------
// Nét vẽ nằm ở máy kia và quay về theo hình. Ở đây chỉ vẽ tạm nét vừa kéo để không thấy trễ.
let drawing = false, stroke = null, recent = [], batch = [], pen = 'ff3b30', tool = 'pen';
const bold = () => $('bold').getAttribute('aria-pressed') === 'true';
function paintPad() {
  const c = $('pad'), k = devicePixelRatio || 1, w = stage.clientWidth, h = stage.clientHeight;
  if (c.hidden) return;
  if (c.width !== Math.round(w * k) || c.height !== Math.round(h * k)) { c.width = Math.round(w * k); c.height = Math.round(h * k); }
  const x = c.getContext('2d');
  x.setTransform(k, 0, 0, k, 0, 0);
  x.clearRect(0, 0, w, h);
  x.lineCap = x.lineJoin = 'round';
  for (const s of recent) {
    x.strokeStyle = '#' + s.c;
    x.lineWidth = s.w * R.h / 1080;
    x.beginPath();
    s.p.forEach((v, i) => { if (i % 2 === 0) x[i ? 'lineTo' : 'moveTo'](R.ox + v * R.w, R.oy + s.p[i + 1] * R.h); });
    if (s.p.length === 2) x.lineTo(R.ox + s.p[0] * R.w, R.oy + s.p[1] * R.h);
    x.stroke();
  }
}
function flushInk() {
  if (!batch.length || !stroke) return;
  if (stroke.rub) send({ t: 'erase', n: !stroke.sent, p: stroke.last ? [...stroke.last, ...batch] : batch });
  else send({ t: 'd', n: !stroke.sent, c: parseInt(stroke.c, 16), w: stroke.w, p: batch });
  // Nối với điểm trước để tẩy nhanh tay không bị sót.
  stroke.last = batch.slice(-2);
  stroke.sent = true;
  batch = [];
  paintPad();
}
function inkTo(e) {
  for (const q of e.getCoalescedEvents?.().length ? e.getCoalescedEvents() : [e]) {
    const { clientX, clientY } = spot(q);
    const p = [(clientX - stage.offsetLeft - R.ox) / R.w, (clientY - stage.offsetTop - R.oy) / R.h]
      .map(v => Math.round(Math.min(1, Math.max(0, v)) * 1e5) / 1e5);
    stroke.p.push(...p);
    batch.push(...p);
  }
}
function endInk() {
  if (!stroke) return;
  flushInk();
  const s = stroke;
  stroke = null;
  // Chờ nét thật quay về theo hình rồi mới bỏ nét tạm.
  setTimeout(() => { recent = recent.filter(r => r !== s); paintPad(); }, 1500);
}
// ---------- Viết chữ ----------
let noteAt = null;
function endNote(keep = true) {
  if (!noteAt) return;
  const at = noteAt, s = $('note').value.trim();
  noteAt = null;
  $('note').hidden = true;
  $('note').value = '';
  if (keep && s) send({ t: 'text', x: at[0], y: at[1], c: parseInt(pen, 16), w: bold() ? 64 : 36, s });
  if (!R.touch) stage.focus();
}
// Dùng click chứ không phải pointerdown: iPhone chỉ mở bàn phím từ click.
$('pad').addEventListener('click', e => {
  e.stopPropagation();
  if (tool !== 'text' || !R.live || !R.w) return;
  endNote();
  const { clientX, clientY } = spot(e), x = clientX - stage.offsetLeft, y = clientY - stage.offsetTop;
  noteAt = [(x - R.ox) / R.w, (y - R.oy) / R.h].map(v => Math.min(1, Math.max(0, v)));
  const n = $('note'), left = Math.max(0, Math.min(x, stage.clientWidth - 170));
  Object.assign(n.style, {
    left: left + 'px', top: Math.max(0, Math.min(y, stage.clientHeight - 40)) + 'px', color: '#' + pen,
    width: Math.min(420, stage.clientWidth - left - 8) + 'px',
    fontSize: Math.max(16, (bold() ? 64 : 36) * R.h / 1080) + 'px',
  });
  n.hidden = false;
  n.focus();
});
// Phím gõ vào ô chữ không được gửi sang máy kia.
for (const ev of ['keydown', 'keyup', 'paste', 'pointerdown', 'pointermove', 'mousedown', 'mouseup', 'touchstart', 'touchmove', 'touchend'])
  $('note').addEventListener(ev, e => e.stopPropagation());
$('note').addEventListener('keydown', e => {
  if (e.isComposing) return;
  if (e.key === 'Enter') { e.preventDefault(); endNote(); }
  else if (e.key === 'Escape') { e.preventDefault(); endNote(false); }
});
$('note').addEventListener('blur', () => endNote());

$('pad').addEventListener('pointerdown', e => {
  if (tool === 'text') return;
  e.preventDefault();
  if (tool === 'text' || stroke || e.button || !R.live || !R.w) return;
  $('pad').setPointerCapture(e.pointerId);
  stroke = { id: e.pointerId, c: pen, w: bold() ? 12 : 5, p: [], sent: false, rub: tool === 'erase' };
  if (stroke.rub) recent = []; else recent.push(stroke);
  inkTo(e);
  flushInk();
});
$('pad').addEventListener('pointermove', e => {
  if (stroke?.id !== e.pointerId) return;
  if (!batch.length) requestAnimationFrame(flushInk);
  inkTo(e);
});
for (const ev of ['pointerup', 'pointercancel']) $('pad').addEventListener(ev, e => { if (stroke?.id === e.pointerId) endInk(); });
// Đang vẽ thì không gửi chuột sang máy kia; lăn chuột vẫn cuộn được.
for (const ev of ['pointerdown', 'pointermove', 'mousedown', 'mouseup', 'touchstart', 'touchmove', 'touchend', 'touchcancel'])
  $('pad').addEventListener(ev, e => { if (e.cancelable && ev.startsWith('touch') && tool !== 'text') e.preventDefault(); e.stopPropagation(); }, { passive: false });
function setTool(t) {
  endInk();
  endNote();
  tool = t;
  $('type').setAttribute('aria-pressed', String(t === 'text'));
  $('rub').setAttribute('aria-pressed', String(t === 'erase'));
  $('pad').style.cursor = t === 'text' ? 'text' : t === 'erase' ? 'cell' : 'crosshair';
}
$('type').onclick = () => setTool(tool === 'text' ? 'pen' : 'text');
$('rub').onclick = () => setTool(tool === 'erase' ? 'pen' : 'erase');
function setDraw(on) {
  if (drawing === on) return;
  setTool('pen');
  drawing = on;
  $('pad').hidden = $('pens').hidden = !on;
  for (const id of ['draw', 'menu-draw']) $(id).setAttribute('aria-pressed', String(on));
  if (on) { send({ t: 'release' }); $('keys').hidden = true; $('show-keys').setAttribute('aria-expanded', 'false'); }
  layout();
}
$('ping').onclick = () => {
  if (!R.live) return;
  send({ t: 'ping' });
  // Chuông kêu gần 2 giây; chặn bấm dồn.
  $('ping').disabled = true;
  setTimeout(() => { $('ping').disabled = false; }, 2000);
};
$('draw').onclick = $('menu-draw').onclick = () => setDraw(!drawing);
for (const b of document.querySelectorAll('[data-ink]')) {
  b.style.setProperty('--ink-color', '#' + b.dataset.ink);
  b.onclick = () => {
    if (tool === 'erase') setTool('pen');
    pen = b.dataset.ink;
    $('note').style.color = '#' + pen;
    for (const o of document.querySelectorAll('[data-ink]')) o.setAttribute('aria-pressed', String(o === b));
  };
}
$('bold').onclick = () => $('bold').setAttribute('aria-pressed', String($('bold').getAttribute('aria-pressed') !== 'true'));
$('undo').onclick = () => { endNote(false); endInk(); recent.pop(); paintPad(); send({ t: 'undo' }); };
$('wipe').onclick = () => { endNote(false); endInk(); recent = []; paintPad(); send({ t: 'wipe' }); };

// ---------- Âm thanh ----------
// Mặc định bật. Trình duyệt chỉ cho phát tiếng sau khi người dùng chạm hoặc gõ phím trong trang,
// nên tiếng bắt đầu từ lần chạm đầu tiên.
let AC = null, playAt = 0, late = false, lead = 0.08, heard = false;
R.sound = localStorage.getItem('sound') !== 'off';
$('sound').setAttribute('aria-pressed', String(R.sound));
function syncSound() {
  const on = R.sound && AC?.state === 'running';
  if (on !== heard && R.live) { heard = on; send({ t: 'audio', on }); }
}
function startSound() {
  if (AC?.state === 'running') return;
  // iPhone: để có tiếng cả khi đang gạt nút im lặng.
  if (R.sound && navigator.audioSession) navigator.audioSession.type = 'playback';
  if (!AC) {
    AC = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: 48000 });
    AC.onstatechange = syncSound;
  }
  AC.resume().then(syncSound, () => {});
}
function playSound(buf) {
  if (!R.sound || AC?.state !== 'running') return;
  const pcm = new Int16Array(buf, 4), n = pcm.length >> 1, now = AC.currentTime;
  // Dồn quá nhiều thì bỏ bớt, để tiếng không trễ dần so với hình.
  if (playAt > now + lead + 0.27) late = true;
  if (late) { if (playAt > now + lead + 0.02) return; late = false; }
  if (playAt < now + 0.01) {
    // Vừa hụt tiếng vì mạng lúc nhanh lúc chậm: để dành nhiều hơn. Im lặng lâu thì không tính.
    if (playAt > now - 0.4) lead = Math.min(0.4, lead + 0.05);
    playAt = now + lead;
  }
  const b = AC.createBuffer(2, n, 48000), l = b.getChannelData(0), r = b.getChannelData(1);
  for (let i = 0; i < n; i++) { l[i] = pcm[2 * i] / 32768; r[i] = pcm[2 * i + 1] / 32768; }
  const s = AC.createBufferSource();
  s.buffer = b;
  s.connect(AC.destination);
  s.start(playAt);
  playAt += b.duration;
}
// ---------- Máy kia gọi (Ping) ----------
let callTimer = 0;
const title = () => document.title.replace(/^\(!\) /, '');
async function onCall() {
  $('call').textContent = `${title()} đang gọi bạn!`;
  $('call').hidden = false;
  document.title = '(!) ' + title();
  clearTimeout(callTimer);
  callTimer = setTimeout(endCall, 8000);
  navigator.vibrate?.([200, 100, 200]);
  startSound();
  // Chưa chạm vào trang lần nào thì trình duyệt không cho phát tiếng.
  for (let i = 0; i < 5 && AC?.state !== 'running'; i++) await new Promise(r => setTimeout(r, 100));
  const heard = AC?.state === 'running';
  if (heard) for (const [at, hz] of [[0, 1318.5], [0.22, 1046.5], [0.8, 1318.5], [1.02, 1046.5]]) {
    const o = AC.createOscillator(), g = AC.createGain(), t = AC.currentTime + 0.05 + at;
    o.frequency.value = hz;
    g.gain.setValueAtTime(0, t);
    g.gain.linearRampToValueAtTime(0.5, t + 0.005);
    g.gain.exponentialRampToValueAtTime(0.001, t + 0.9);
    o.connect(g).connect(AC.destination);
    o.start(t);
    o.stop(t + 0.95);
  }
  send({ t: 'called', heard });
}
function endCall() {
  clearTimeout(callTimer);
  $('call').hidden = true;
  document.title = title();
}
$('call').onclick = endCall;
$('sound').onclick = () => {
  R.sound = !R.sound;
  $('sound').setAttribute('aria-pressed', String(R.sound));
  localStorage.setItem('sound', R.sound ? 'on' : 'off');
  startSound();
  syncSound();
};
// Cuộc gọi hay ứng dụng khác có thể làm iPhone tạm ngưng tiếng; chạm lại là tiếp tục.
for (const ev of ['pointerdown', 'pointerup', 'touchend', 'keydown']) addEventListener(ev, startSound, true);

// ---------- Gửi file sang máy đang điều khiển ----------
const jobs = [];
let job = null, xferTimer;
function xfer(msg, btn, fn) {
  clearTimeout(xferTimer);
  $('xfer').hidden = false;
  $('xfer-text').textContent = msg;
  $('xfer-btn').hidden = !btn;
  if (btn) { $('xfer-btn').textContent = btn; $('xfer-btn').onclick = fn; }
}
function stopJobs() {
  jobs.length = 0;
  if (!job) return;
  job.state = 'cancel';
  job.xhr?.abort();
  if (job.id) api('DELETE', '/api/upload/' + job.id).catch(() => {});
}
// Mỗi mục là một file, hoặc một hàm trả về file (thư mục cần gói lại).
async function sendAll(list) {
  jobs.push(...list);
  if (job || !jobs.length) return;
  let done = 0, error = '';
  while (jobs.length) {
    const next = jobs.shift(), u = job = { cid: uid(), state: 'run' };
    try {
      if (typeof next === 'function') xfer('Đang gói thư mục…', 'Huỷ', stopJobs);
      u.file = typeof next === 'function' ? await next() : next;
      const show = s => xfer(`Đang gửi ${u.file.name}: ${u.file.size ? Math.floor(s / u.file.size * 100) : 100}%` + (jobs.length ? `, còn ${jobs.length} mục nữa` : ''), 'Huỷ', stopJobs);
      show(0);
      u.onprogress = show;
      u.onstall = () => xfer('Mạng gián đoạn, đang gửi tiếp…', 'Huỷ', stopJobs);
      await uploadFile(u, R.host);
      done++;
    } catch (e) { error = u.state === 'cancel' ? 'Đã huỷ' : e.message || 'Không gửi được'; }
  }
  job = null;
  if (error) xfer(error + (done ? `. Đã gửi ${done} mục.` : ''));
  else xfer(`Đã gửi ${done > 1 ? done + ' mục' : 'xong'} vào thư mục nhận file`, 'Mở thư mục', () => {
    api('POST', '/api/open-folder').catch(e => tip(e.message));
    $('xfer').hidden = true;
  });
  xferTimer = setTimeout(() => { $('xfer').hidden = true; }, 8000);
}
$('send-file').onclick = () => $('file').click();
$('send-dir').hidden = !canPickFolder;
$('send-dir').onclick = () => $('dir').click();
$('file').onchange = e => { const f = [...e.target.files]; e.target.value = ''; sendAll(f); };
$('dir').onchange = e => { const f = [...e.target.files]; e.target.value = ''; if (f.length) sendAll([() => zipPicked(f)]); };
addEventListener('dragover', e => { if (e.dataTransfer?.types.includes('Files')) e.preventDefault(); });
addEventListener('drop', e => {
  if (!e.dataTransfer?.types.includes('Files')) return;
  e.preventDefault();
  if (!R.live) return;
  const { files, dirs } = dropped(e.dataTransfer);
  sendAll([...files, ...dirs.map(d => () => zipEntry(d))]);
});
addEventListener('beforeunload', e => { if (job) e.preventDefault(); });

// ---------- Di chuột: gộp theo khung hình, nhưng luôn gửi trước khi bấm ----------
let pending = false;
function moved() {
  R.movedAt = performance.now();
  if (!pending) { pending = true; requestAnimationFrame(flush); }
}
function flush() { if (pending) { pending = false; send({ t: 'm', x: R.x, y: R.y }); } }
function button(b, d) { flush(); send({ t: 'b', b, d }); }
function click(b) { send({ t: 'm', x: R.x, y: R.y }); button(b, true); button(b, false); }

// ---------- Chuột và bút (máy tính) ----------
function aim(e) {
  const r = stage.getBoundingClientRect();
  R.x = Math.min(1, Math.max(0, (e.clientX - r.left - R.ox) / R.w));
  R.y = Math.min(1, Math.max(0, (e.clientY - r.top - R.oy) / R.h));
  moved();
}
const mouseOnly = f => e => { if (e.pointerType !== 'touch') { setTouch(false); f(e); } };
stage.addEventListener('pointermove', mouseOnly(aim));
stage.addEventListener('pointerdown', mouseOnly(e => {
  // Không gọi preventDefault ở đây: trình duyệt sẽ bỏ luôn mousedown/mouseup.
  stage.focus();
  stage.setPointerCapture(e.pointerId);
  aim(e);
}));
// pointerdown chỉ báo nút đầu tiên; mousedown báo đủ mọi nút.
stage.addEventListener('mousedown', e => { if (!R.touch) { e.preventDefault(); button(e.button, true); } });
addEventListener('mouseup', e => { if (!R.touch) button(e.button, false); });
stage.addEventListener('contextmenu', e => e.preventDefault());
stage.addEventListener('wheel', e => {
  e.preventDefault();
  const u = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1.2;
  send({ t: 'w', x: e.deltaX * u, y: e.deltaY * u });
}, { passive: false });
function setTouch(on) { if (R.touch !== on) { R.touch = on; if (!on) R.zoom = 1; layout(); } }

// ---------- Cảm ứng: dùng như bàn di chuột ----------
let T = null;
// Khi trang tự xoay 90 độ, đổi toạ độ ngón tay sang hướng của trang.
const fingers = e => [...e.touches].filter(t => stage.contains(t.target));
const spot = t => document.body.classList.contains('rot')
  ? { clientX: t.clientY, clientY: document.documentElement.clientWidth - t.clientX }
  : { clientX: t.clientX, clientY: t.clientY };
stage.addEventListener('touchstart', e => {
  e.preventDefault();
  setTouch(true);
  const t = fingers(e).map(spot);
  // Hai ngón có thể chạm xuống cùng một lúc.
  if (t.length === 2 && !T) T = { at: performance.now() };
  if (t.length === 1) {
    T = { x: t[0].clientX, y: t[0].clientY, at: performance.now(), dist: 0, n: 1 };
    T.hold = setTimeout(() => { if (T && T.n === 1 && T.dist < 8) { T.drag = true; button(0, true); navigator.vibrate?.(25); } }, 420);
  } else if (t.length === 2 && T && !T.drag) {
    clearTimeout(T.hold);
    Object.assign(T, { n: 2, ...pair(t), gap0: pair(t).gap, zoom0: R.zoom, dist: 0, kind: null });
  }
}, { passive: false });
const pair = t => ({
  x: (t[0].clientX + t[1].clientX) / 2, y: (t[0].clientY + t[1].clientY) / 2,
  gap: Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY),
});
stage.addEventListener('touchmove', e => {
  e.preventDefault();
  if (!T) return;
  const t = fingers(e).map(spot);
  if (!t.length) return;
  if (T.n === 1) {
    const dx = t[0].clientX - T.x, dy = t[0].clientY - T.y, d = Math.hypot(dx, dy);
    T.x += dx; T.y += dy; T.dist += d;
    if (T.dist < 5 && !T.drag) return;
    // Vuốt nhanh thì con trỏ đi xa hơn, vuốt chậm để ngắm chính xác.
    const k = Math.min(2.6, 0.9 + d / 12);
    R.x = Math.min(1, Math.max(0, R.x + dx * k / R.w));
    R.y = Math.min(1, Math.max(0, R.y + dy * k / R.h));
    moved(); layout();
  } else if (t.length === 2) {
    const p = pair(t), dx = p.x - T.x, dy = p.y - T.y;
    T.dist += Math.hypot(dx, dy);
    if (!T.kind) {
      if (Math.abs(p.gap - T.gap0) > 24) T.kind = 'zoom';
      else if (T.dist > 10) T.kind = 'scroll';
    }
    if (T.kind === 'zoom') { R.zoom = Math.min(6, Math.max(1, T.zoom0 * p.gap / T.gap0)); layout(); }
    if (T.kind === 'scroll') send({ t: 'w', x: -dx * 3, y: -dy * 3 });
    T.x = p.x; T.y = p.y;
  }
}, { passive: false });
function touchEnd(e) {
  e.preventDefault();
  if (!T || fingers(e).length) return;
  clearTimeout(T.hold);
  const quick = performance.now() - T.at < 350 && e.type === 'touchend';
  if (T.drag) button(0, false);
  else if (T.n === 2 && quick && !T.kind) click(2);
  else if (T.n === 1 && quick && T.dist < 8) click(0);
  T = null;
}
stage.addEventListener('touchend', touchEnd, { passive: false });
stage.addEventListener('touchcancel', touchEnd, { passive: false });

// ---------- Bàn phím máy tính ----------
const code = c => isMac && c.startsWith('Meta') ? 'ControlLeft' : c;
addEventListener('keydown', e => {
  if (!R.live || document.activeElement === kbd || document.activeElement?.tagName === 'BUTTON') return;
  // Ctrl+V: để trình duyệt phát sự kiện paste, lấy được clipboard của máy này.
  if (e.code === 'KeyV' && (isMac ? e.metaKey : e.ctrlKey) && !e.altKey && !e.shiftKey) return;
  e.preventDefault();
  if (e.code) send({ t: 'k', c: code(e.code), d: true });
  // Bộ gõ tiếng Việt (Unikey...) bơm ký tự không kèm mã phím.
  else if ([...e.key].length === 1) send({ t: 's', s: e.key });
  else if (e.key === 'Backspace') press(['Backspace']);
  // Trên Mac, thả phím không được báo khi đang giữ Cmd.
  if (isMac && e.metaKey && !e.code.startsWith('Meta')) send({ t: 'k', c: code(e.code), d: false });
});
addEventListener('keyup', e => {
  if (!R.live || document.activeElement === kbd || document.activeElement?.tagName === 'BUTTON') return;
  e.preventDefault();
  if (e.code) send({ t: 'k', c: code(e.code), d: false });
});
document.addEventListener('paste', e => {
  if (!R.live || document.activeElement === kbd) return;
  e.preventDefault();
  if (e.clipboardData.files.length) return sendAll([...e.clipboardData.files]);
  send({ t: 'paste', s: e.clipboardData.getData('text/plain').slice(0, 150000) });
});
addEventListener('blur', () => send({ t: 'release' }));
document.addEventListener('visibilitychange', () => { if (document.hidden) { stopRep(); send({ t: 'release' }); } });

function press(list) {
  for (const c of list) send({ t: 'k', c, d: true });
  for (const c of [...list].reverse()) send({ t: 'k', c, d: false });
}

// ---------- Bàn phím điện thoại: so sánh trước/sau để đúng cả khi gõ dấu ----------
const PAD = ' '.repeat(24);
let was = PAD;
function resetKbd() { kbd.value = was = PAD; kbd.setSelectionRange(PAD.length, PAD.length); }
kbd.addEventListener('input', e => {
  const a = [...was], b = [...kbd.value];
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  for (let n = a.length - i; n > 0; n--) press(['Backspace']);
  if (b.length > i) send({ t: 's', s: b.slice(i).join('') });
  was = kbd.value;
  if (!e.isComposing && (was.length < 8 || was.length > 400 || was.endsWith('\n'))) resetKbd();
});

// Bàn phím của điện thoại chỉ xoay theo máy. Khi trang tự xoay, dùng bàn phím vẽ trong trang.
const ROWS = [
  ['Escape:Esc', 'Digit1:1!', 'Digit2:2@', 'Digit3:3#', 'Digit4:4$', 'Digit5:5%', 'Digit6:6^', 'Digit7:7&', 'Digit8:8*', 'Digit9:9(', 'Digit0:0)', 'Minus:-_', 'Equal:=+', 'Backspace:Xoá'],
  ['Tab:Tab', ...'QWERTYUIOP', 'BracketLeft:[{', 'BracketRight:]}', 'Backslash:\\|'],
  ['ControlLeft:Ctrl', ...'ASDFGHJKL', 'Semicolon:;:', "Quote:'\"", 'Enter:Enter'],
  ['ShiftLeft:Shift', ...'ZXCVBNM', 'Comma:,<', 'Period:.>', 'Slash:/?', 'ArrowUp:↑', 'Delete:Del'],
  ['AltLeft:Alt', 'MetaLeft:Win', 'Backquote:`~', 'Space:Dấu cách', 'ArrowLeft:←', 'ArrowDown:↓', 'ArrowRight:→', 'Hide:Đóng'],
];
const MODS = ['ControlLeft', 'ShiftLeft', 'AltLeft'];
const held = {}; // 1: cho một phím kế tiếp, 2: giữ tới khi bấm lại
function paintKeys() {
  for (const b of document.querySelectorAll('.osk button')) {
    const { c, face } = b.dataset;
    if (face.length === 2) b.textContent = face[held.ShiftLeft ? 1 : 0];
    if (MODS.includes(c)) { b.setAttribute('aria-pressed', String(!!held[c])); b.textContent = face + (held[c] === 2 ? ' ●' : ''); }
  }
}
function oskKey(c) {
  press([...MODS.filter(m => held[m]), c]);
  let changed = false;
  for (const m of MODS) if (held[m] === 1) { held[m] = 0; changed = true; }
  if (changed) paintKeys();
}
// Chỉ một phím được lặp mỗi lúc, và luôn dừng khi bàn phím đóng.
let rep;
const stopRep = () => { clearTimeout(rep); clearInterval(rep); };
for (const row of ROWS) {
  const line = document.createElement('div');
  for (const k of row) {
    const i = k.indexOf(':'), letter = i < 0, b = document.createElement('button');
    const c = letter ? 'Key' + k : k.slice(0, i), face = letter ? k.toLowerCase() + k : k.slice(i + 1);
    Object.assign(b.dataset, { c, face });
    b.tabIndex = -1;
    b.textContent = face.length === 2 ? face[0] : face;
    if (c === 'Space') b.className = 'space';
    else if (face.length > 2) b.className = 'wide';
    b.addEventListener('pointerdown', e => {
      e.preventDefault();
      stopRep();
      if (c === 'Hide') return showOsk(false);
      if (MODS.includes(c)) { held[c] = ((held[c] || 0) + 1) % 3; return paintKeys(); }
      oskKey(c);
      if (/^(Arrow|Backspace|Delete|Space)/.test(c)) rep = setTimeout(() => { rep = setInterval(() => oskKey(c), 60); }, 400);
    });
    for (const ev of ['pointerup', 'pointercancel', 'pointerleave']) b.addEventListener(ev, stopRep);
    b.addEventListener('contextmenu', e => e.preventDefault());
    line.append(b);
  }
  $('osk').append(line);
}
function showOsk(on) {
  stopRep();
  R.osk = on;
  $('osk').hidden = !on;
  document.body.classList.toggle('osk-on', on);
  for (const m of MODS) held[m] = 0;
  paintKeys();
  layout();
}
function toggleKbd() {
  if (document.body.classList.contains('rot')) { kbd.blur(); showOsk(!R.osk); }
  else { resetKbd(); kbd.focus(); }
}
$('show-kbd').onclick = $('menu-kbd').onclick = toggleKbd;

// ---------- Clipboard từ máy kia ----------
let clipText = '', clipTimer;
function copyHere() {
  const t = document.createElement('textarea');
  t.value = clipText;
  t.style.cssText = 'position:fixed;top:0;opacity:0';
  document.body.append(t);
  t.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch { /* trình duyệt chặn */ }
  t.remove();
  stage.focus();
  return ok;
}
function onClip(s) {
  clipText = s;
  clearTimeout(clipTimer);
  if (!R.touch && document.hasFocus() && copyHere()) return;
  $('clip').hidden = false;
  clipTimer = setTimeout(() => { $('clip').hidden = true; }, 8000);
}
$('clip').onclick = () => { tip(copyHere() ? 'Đã sao chép' : 'Trình duyệt không cho sao chép'); $('clip').hidden = true; };

// ---------- Thanh công cụ ----------
let tipTimer;
function tip(msg, ms = 2500) {
  $('tip').textContent = msg;
  $('tip').hidden = false;
  clearTimeout(tipTimer);
  tipTimer = setTimeout(() => { $('tip').hidden = true; }, ms);
}
// Bấm nút trên thanh không được làm tắt bàn phím điện thoại.
for (const b of document.querySelectorAll('.bar button, .keys button, .menu button')) b.addEventListener('pointerdown', e => e.preventDefault());
// Trên máy tính, bấm nút xong thì trả bàn phím về màn hình từ xa.
for (const b of document.querySelectorAll('.bar button, .keys button')) b.addEventListener('click', () => { if (!R.touch) stage.focus(); });
for (const b of document.querySelectorAll('[data-keys]')) b.onclick = () => press(b.dataset.keys.split(' '));
$('show-keys').onclick = () => {
  setDraw(false);
  $('keys').hidden = !$('keys').hidden;
  $('show-keys').setAttribute('aria-expanded', String(!$('keys').hidden));
};
$('monitor').onclick = () => { endNote(false); endInk(); recent = []; paintPad(); R.want = (R.mon + 1) % R.mons; send({ t: 'mon', i: R.want }); };
$('mode').onclick = () => {
  const fast = $('mode').getAttribute('aria-pressed') !== 'true';
  $('mode').setAttribute('aria-pressed', String(fast));
  send({ t: 'mode', fast });
};
// Xoay ngang: chỉ xoay khi điện thoại đang dựng dọc; cầm ngang rồi thì để nguyên.
let wantRot = false;
const upright = () => screen.orientation ? screen.orientation.type.startsWith('portrait') : !((window.orientation || 0) % 180);
function applyRot() {
  const on = wantRot && upright();
  document.body.classList.toggle('rot', on);
  // Mỗi hướng dùng bàn phím của nó.
  if (on) kbd.blur(); else if (R.osk) showOsk(false);
  $('rotate').setAttribute('aria-pressed', String(wantRot));
  layout();
}
$('rotate').hidden = !R.touch;
$('rotate').onclick = () => { wantRot = !wantRot; applyRot(); };
addEventListener('orientationchange', () => setTimeout(applyRot, 100));
screen.orientation?.addEventListener?.('change', applyRot);

function bare(on) {
  document.body.classList.toggle('bare', on);
  $('menu').hidden = !on;
}
const canFull = !!document.documentElement.requestFullscreen;
const installed = navigator.standalone === true || matchMedia('(display-mode: standalone)').matches;
$('full').onclick = async () => {
  if (!R.touch) return document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen().catch(() => {});
  if (canFull) await document.documentElement.requestFullscreen().catch(() => {});
  // iPhone không có toàn màn hình cho trang web: ẩn thanh nút và tự xoay ngang.
  bare(true);
  wantRot = true;
  applyRot();
  if (!canFull && !installed) tip('Để ẩn luôn thanh Safari: bấm Chia sẻ, chọn Thêm vào MH chính, rồi mở Wool-Fi từ màn hình chính.', 7000);
};
$('menu-open').onclick = () => {
  bare(false);
  if (document.fullscreenElement) document.exitFullscreen();
};
document.addEventListener('fullscreenchange', () => {
  if (!document.fullscreenElement) bare(false);
  else if (!R.touch) tip('Đưa chuột lên mép trên để hiện thanh nút', 4000);
});
// Toàn màn hình trên máy tính: thanh nút chỉ hiện khi chuột chạm mép trên.
addEventListener('pointermove', e => {
  if (!document.fullscreenElement || e.pointerType === 'touch') return;
  const page = document.body.classList, low = $('keys').hidden ? 80 : 140;
  if (e.clientY < 3 && !e.buttons) page.add('peek');
  else if (e.clientY > low) page.remove('peek');
}, { capture: true, passive: true });
function leave() {
  over = true;
  send({ t: 'bye' });
  ws?.close();
  if (history.length > 1 || !window.opener) location.href = '/';
  else window.close();
}
$('exit').onclick = $('back').onclick = leave;
$('again').onclick = begin;

// Đã được phép thì vào thẳng; chưa thì nhập mật khẩu, hoặc nhờ người ở máy đó bấm Yes.
async function begin() {
  tries = 0;
  over = true;
  cover('Đang kết nối…');
  let me;
  try { me = await (await fetch('/api/me')).json(); } catch { return finish('Không kết nối được với máy đó'); }
  if (!me.paired || me.host) { location.href = '/'; return; }
  document.title = me.hub_name;
  $('who').textContent = me.hub_name;
  R.host = me.host_id;
  if (me.can_control || !me.has_password) return connect();
  cover('Nhập mật khẩu của ' + me.hub_name);
  $('gate').hidden = false;
  $('gate-error').textContent = '';
  $('gate-pw').focus();
}
$('gate-ask').onclick = () => { cover('Đang kết nối…'); connect(); };
$('gate').onsubmit = async e => {
  e.preventDefault();
  $('gate-go').disabled = true;
  try {
    const r = await fetch('/api/unlock', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ password: $('gate-pw').value.normalize('NFC'), remember: $('gate-keep').checked }),
    });
    if (r.ok) { $('gate-pw').value = ''; $('gate-pw').blur(); cover('Đang kết nối…'); connect(); }
    else { $('gate-error').textContent = (await r.json()).error; $('gate-pw').select(); }
  } catch { $('gate-error').textContent = 'Mất kết nối, hãy thử lại'; }
  $('gate-go').disabled = false;
};
begin();
