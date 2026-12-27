'use strict';
// Dùng chung cho trang chính và trang điều khiển: gọi máy chủ, gửi file, gói thư mục.
const CHUNK = 8 * 1024 * 1024;
const sleep = ms => new Promise(r => setTimeout(r, ms));
// crypto.randomUUID không có trên trang http, nên tự tạo.
const uid = () => Array.from(crypto.getRandomValues(new Uint8Array(12)), b => b.toString(16).padStart(2, '0')).join('');

// http thì ws, https (tailscale serve) thì wss.
const wsUrl = path => location.origin.replace(/^http/, 'ws') + path;
// Đang mở trang qua Tailscale?
const viaTail = /^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.|\.ts\.net$/.test(location.hostname);

function fmtSize(n) {
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1024 && i < 4) { n /= 1024; i++; }
  return n.toLocaleString('vi', { maximumFractionDigits: i && n < 100 ? 1 : 0 }) + ' ' + u[i];
}
class ApiError extends Error {
  constructor(status, msg) { super(msg); this.status = status; }
}
async function api(method, path, body) {
  let r;
  try {
    r = await fetch(path, { method, headers: body ? { 'Content-Type': 'application/json' } : {}, body: body && JSON.stringify(body) });
  } catch { throw new ApiError(0, 'Mất kết nối với máy chủ'); }
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new ApiError(r.status, j.error || 'Có lỗi xảy ra (' + r.status + ')');
  return j;
}

// ---------- Gửi file chia khối, tự gửi tiếp khi rớt mạng ----------
// u: { cid, file, state, onprogress(đã gửi), onstall() }. Đặt u.state = 'cancel' để dừng.
function putChunk(u, offset) {
  return new Promise((res, rej) => {
    const x = u.xhr = new XMLHttpRequest();
    x.open('PUT', `/api/upload/${u.id}?offset=${offset}`);
    let idle;
    const alive = () => { clearTimeout(idle); idle = setTimeout(() => x.abort(), 30000); };
    alive();
    x.upload.onprogress = e => { alive(); u.onprogress(Math.min(offset + e.loaded, u.file.size)); };
    x.onloadend = () => {
      clearTimeout(idle);
      let j = {};
      try { j = JSON.parse(x.responseText); } catch { /* không có nội dung */ }
      x.status === 200 ? res(j) : rej(new ApiError(x.status, j.error || 'Kết nối bị gián đoạn'));
    };
    x.send(u.file.slice(offset, offset + CHUNK));
  });
}
async function uploadFile(u, to) {
  const req = { cid: u.cid, to, name: u.file.name, size: u.file.size, mime: u.file.type };
  let st = null, fails = 0;
  const live = () => { if (u.state === 'cancel') throw new Error('Đã huỷ'); };
  while (!st?.done) {
    live();
    try {
      if (!u.id) { st = await api('POST', '/api/upload', req); u.id = st.id; }
      else if (!st) st = await api('GET', '/api/upload/' + u.id);
      else { st = await putChunk(u, st.offset); fails = 0; }
      if (u.state === 'cancel' && u.id) api('DELETE', '/api/upload/' + u.id).catch(() => {});
    } catch (e) {
      live();
      // File bị sửa/xoá trên máy trong lúc gửi thì đọc sẽ lỗi: báo ngay, đừng thử mãi.
      if (!e.status) await u.file.slice(0, 1).arrayBuffer().catch(() => { throw new Error('Không đọc được file trên máy này'); });
      // Mất mạng, quá giờ, lệch vị trí: hỏi lại máy chủ đã nhận tới đâu rồi gửi tiếp.
      if (e.status && ![408, 409].includes(e.status)) throw e;
      if (++fails > 120) throw e;
      u.onstall();
      st = null;
      await sleep(Math.min(400 * fails, 3000));
    }
  }
}

// ---------- Thư mục: gói thành một file .zip không nén, không cần chép vào bộ nhớ ----------
const CRC = new Uint32Array(256).map((_, n) => {
  for (let k = 0; k < 8; k++) n = n & 1 ? 0xEDB88320 ^ (n >>> 1) : n >>> 1;
  return n;
});
async function crc32(file) {
  let c = -1;
  for (let p = 0; p < file.size; p += CHUNK) {
    const b = new Uint8Array(await file.slice(p, p + CHUNK).arrayBuffer());
    for (let i = 0; i < b.length; i++) c = CRC[(c ^ b[i]) & 255] ^ (c >>> 8);
  }
  return (c ^ -1) >>> 0;
}
// list: [{ path: 'thư mục/con/a.txt', file }]
async function zipFolder(name, list, onprogress = () => {}) {
  const total = list.reduce((n, x) => n + x.file.size, 0);
  if (total > 4e9 || list.length > 65000) throw new Error('Thư mục quá 4 GB hoặc quá 65.000 file, hãy gửi từng phần');
  const parts = [], central = [];
  let at = 0, dirSize = 0, read = 0;
  for (const { path, file } of list) {
    const n = new TextEncoder().encode(path), d = new Date(file.lastModified);
    let crc;
    try { crc = await crc32(file); } catch { throw new Error('Không đọc được ' + path); }
    const h = new DataView(new ArrayBuffer(26));
    h.setUint16(0, 20, true);
    h.setUint16(2, 0x0800, true); // tên file là UTF-8
    h.setUint16(6, d.getHours() << 11 | d.getMinutes() << 5 | d.getSeconds() >> 1, true);
    h.setUint16(8, Math.max(0, d.getFullYear() - 1980) << 9 | d.getMonth() + 1 << 5 | d.getDate(), true);
    h.setUint32(10, crc, true);
    h.setUint32(14, file.size, true);
    h.setUint32(18, file.size, true);
    h.setUint16(22, n.length, true);
    const tail = new DataView(new ArrayBuffer(14));
    tail.setUint32(10, at, true);
    parts.push(new Uint8Array([80, 75, 3, 4]), h.buffer, n, file);
    central.push(new Uint8Array([80, 75, 1, 2, 20, 0]), h.buffer, tail.buffer, n);
    at += 30 + n.length + file.size;
    dirSize += 46 + n.length;
    onprogress(total ? (read += file.size) / total : 1);
  }
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, list.length, true);
  end.setUint16(10, list.length, true);
  end.setUint32(12, dirSize, true);
  end.setUint32(16, at, true);
  return new File([...parts, ...central, end.buffer], name + '.zip', { type: 'application/zip' });
}
// Đọc hết một thư mục được kéo thả vào trang.
async function readEntry(entry, prefix = '') {
  const path = prefix + entry.name;
  if (entry.isFile) return [{ path, file: await new Promise((ok, no) => entry.file(ok, no)) }];
  const reader = entry.createReader(), out = [];
  // Trình duyệt trả mỗi lần tối đa 100 mục.
  for (let got; (got = await new Promise((ok, no) => reader.readEntries(ok, no))).length; )
    for (const e of got) out.push(...await readEntry(e, path + '/'));
  return out;
}
// Phải gọi ngay trong sự kiện drop. Trả về file lẻ và các thư mục.
function dropped(dt) {
  const entries = [...dt.items].filter(i => i.kind === 'file').map(i => i.webkitGetAsEntry?.());
  return {
    files: [...dt.files].filter((_, i) => !entries[i]?.isDirectory),
    dirs: entries.filter(e => e?.isDirectory),
  };
}
async function zipEntry(entry) {
  const list = await readEntry(entry);
  if (!list.length) throw new Error(`Thư mục ${entry.name} không có file nào`);
  return zipFolder(entry.name, list);
}
const zipPicked = files => zipFolder(files[0].webkitRelativePath.split('/')[0] || 'Thư mục',
  files.map(file => ({ path: file.webkitRelativePath || file.name, file })));
const canPickFolder = 'webkitdirectory' in document.createElement('input') && !matchMedia('(pointer: coarse)').matches;