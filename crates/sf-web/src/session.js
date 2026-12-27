"use strict";

const byId = id => document.getElementById(id);
const labels = JSON.parse(document.body.dataset.labels);
const setup = byId("setup");
const connect = byId("connect");
const send = byId("send");
const input = byId("message");
const rows = byId("rows");
const scroller = byId("scroll");
const MAX_ENTRIES = 2000;
const MAX_HELD = 20000;
const MAX_IN_FLIGHT = 32;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: false });
const store = {
    get(key, fallback) {
        try {
            const legacy = key.startsWith("horai-") ? "sf-" + key.slice(6) : null;
            const raw = localStorage.getItem(key) ?? (legacy ? localStorage.getItem(legacy) : null);
            return raw !== null ? JSON.parse(raw) : fallback;
        } catch { return fallback; }
    },
    set: (key, value) => localStorage.setItem(key, JSON.stringify(value)),
};
function readPref(key) {
    const legacy = key.startsWith("horai-") ? "sf-" + key.slice(6) : null;
    return localStorage.getItem(key) ?? (legacy ? localStorage.getItem(legacy) : null);
}

let socket;
let peerLabel = "";
let localEndpoint = "";
let pending = [];
let unseen = 0;
let paused = false;
let held = [];
let queue = [];
let frame = 0;
let connectedAt = 0;
let seq = 0;
let selectedRow = null;
const totals = { tx: 0, txb: 0, rx: 0, rxb: 0 };
const arrivals = [];
const sparkBuckets = new Array(16).fill(0);
let repeatTimer = 0;
let repeatLeft = 0;

// ---- helpers ------------------------------------------------------------

const transportName = () => setup.elements.transport.value;
const framingName = () => document.querySelector("input[name=framing]:checked")?.value || "lf";
const sendMode = () => document.querySelector("input[name=mode]:checked")?.value || "text";
const viewMode = () => document.querySelector("input[name=view]:checked")?.value || "text";
const deckTab = () => document.querySelector("input[name=decktab]:checked")?.value || "gen";
const selectedAdapterIp = () => byId("adapter-select")?.value || "0.0.0.0";
const selectedAdapterLabel = () => {
    const sel = byId("adapter-select");
    return sel?.options[sel.selectedIndex]?.text || "0.0.0.0";
};
const kib = n => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KiB" : (n / 1048576).toFixed(1) + " MiB");
const group = n => n.toLocaleString("ko-KR");

const FRAMING_NOTES = {
    lf: "줄바꿈(0x0A)으로 프레임을 구분합니다.",
    crlf: "CRLF(0x0D 0x0A)로 프레임을 구분합니다.",
    raw: "프레이밍 없이 수신된 바이트 청크를 그대로 표시합니다.",
    len2be: "2바이트 Big-Endian 길이 헤더를 붙여 프레임을 구분합니다.",
    len4be: "4바이트 Big-Endian 길이 헤더를 붙여 프레임을 구분합니다.",
};

const CTRL_NAMES = {
    0x00: "NUL", 0x01: "SOH", 0x02: "STX", 0x03: "ETX", 0x04: "EOT",
    0x05: "ENQ", 0x06: "ACK", 0x07: "BEL", 0x08: "BS", 0x09: "TAB",
    0x0a: "LF", 0x0b: "VT", 0x0c: "FF", 0x0d: "CR", 0x15: "NAK",
    0x16: "SYN", 0x17: "ETB", 0x18: "CAN", 0x1b: "ESC", 0x7f: "DEL",
};

function clock(millis) {
    const date = new Date(millis);
    return date.toTimeString().slice(0, 8) + "." + String(date.getMilliseconds()).padStart(3, "0");
}
function toHex(bytes) {
    return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(" ");
}
function parseHex(text) {
    const digits = text.replace(/0x/gi, " ").replace(/[\s,:-]/g, "");
    if (!digits || digits.length % 2 || !/^[0-9a-f]+$/i.test(digits)) return null;
    return Uint8Array.from(digits.match(/../g), pair => parseInt(pair, 16));
}
function tryParseJson(text) {
    try { return { ok: true, value: JSON.parse(text) }; } catch { return { ok: false, value: null }; }
}
function prettyText(text) {
    const p = tryParseJson(text);
    return p.ok ? JSON.stringify(p.value, null, 2) : text;
}
function splitHostPort(addr) {
    if (!addr) return { ip: "127.0.0.1", port: 0 };
    const idx = addr.lastIndexOf(":");
    if (idx < 0) return { ip: addr, port: 0 };
    return { ip: addr.slice(0, idx).replace(/^\[|\]$/g, ""), port: Number(addr.slice(idx + 1)) || 0 };
}
function ipv4Bytes(ip) {
    const parts = (ip || "127.0.0.1").split(".").map(Number);
    return parts.length === 4 && parts.every(n => Number.isInteger(n) && n >= 0 && n <= 255) ? parts : [127, 0, 0, 1];
}

// ---- Checksum Engine (matches sf_app::packet) ---------------------------

function computeChecksum(bytes, algo) {
    if (algo === "sum8") {
        let s = 0; for (const b of bytes) s = (s + b) & 0xff;
        return [s];
    }
    if (algo === "sum16") {
        let s = 0; for (const b of bytes) s = (s + b) & 0xffff;
        return [(s >> 8) & 0xff, s & 0xff];
    }
    if (algo === "xor") {
        let x = 0; for (const b of bytes) x ^= b;
        return [x];
    }
    if (algo === "crc16m") {
        let crc = 0xffff;
        for (const b of bytes) {
            crc ^= b;
            for (let i = 0; i < 8; i++) crc = (crc & 1) ? ((crc >>> 1) ^ 0xa001) : (crc >>> 1);
        }
        return [crc & 0xff, (crc >> 8) & 0xff]; // Modbus LE wire order
    }
    // crc16c (CCITT-FALSE BE)
    let crc = 0xffff;
    for (const b of bytes) {
        crc ^= (b << 8);
        for (let i = 0; i < 8; i++) crc = (crc & 0x8000) ? (((crc << 1) ^ 0x1021) & 0xffff) : ((crc << 1) & 0xffff);
    }
    return [(crc >> 8) & 0xff, crc & 0xff];
}

// ---- Network Adapters (GET /api/interfaces) -----------------------------

async function loadInterfaces() {
    try {
        const res = await fetch("/api/interfaces");
        if (!res.ok) return;
        const list = await res.json();
        const sel = byId("adapter-select");
        sel.replaceChildren();
        for (const iface of list) {
            if (iface.is_ipv6) continue;
            const tag = iface.ip === "0.0.0.0" ? "0.0.0.0 (전체)"
                : iface.is_loopback ? `${iface.ip} (Loopback)`
                : `${iface.ip} (${iface.name})`;
            sel.append(new Option(tag, iface.ip));
        }
    } catch {}
}

byId("adapter-select").onchange = () => {
    const ip = selectedAdapterIp();
    const bindInput = setup.elements.bind;
    if (bindInput) {
        const curPort = splitHostPort(bindInput.value).port;
        bindInput.value = `${ip === "0.0.0.0" ? "0.0.0.0" : ip}:${curPort}`;
    }
};

// ---- ComAnalyzer HEX <-> ASCII Dual Sync & Packet Builder ---------------

const builderBlocks = [
    { kind: "ctrl", ctrl: "02", label: "STX" },
    { kind: "int", intType: "u16be", val: "1", label: "MsgId" },
    { kind: "str", val: "SIG_TEST", label: "Payload" },
    { kind: "ctrl", ctrl: "03", label: "ETX" },
];

const CTRL_OPTS = [
    ["02", "STX (0x02)"], ["03", "ETX (0x03)"], ["01", "SOH (0x01)"],
    ["04", "EOT (0x04)"], ["06", "ACK (0x06)"], ["15", "NAK (0x15)"],
    ["0d", "CR (0x0D)"], ["0a", "LF (0x0A)"], ["0d 0a", "CRLF (0D 0A)"],
];

function blockToBytes(b) {
    if (b.kind === "ctrl") return Array.from(parseHex(b.ctrl) || []);
    if (b.kind === "hex") return Array.from(parseHex(b.val || "") || []);
    if (b.kind === "str") return Array.from(encoder.encode(b.val || ""));
    if (b.kind === "int") {
        const n = Number(b.val) || 0;
        const buf = new ArrayBuffer(4);
        const dv = new DataView(buf);
        if (b.intType === "u8") return [n & 0xff];
        if (b.intType === "u16be") { dv.setUint16(0, n & 0xffff, false); return [dv.getUint8(0), dv.getUint8(1)]; }
        if (b.intType === "u16le") { dv.setUint16(0, n & 0xffff, true); return [dv.getUint8(0), dv.getUint8(1)]; }
        if (b.intType === "u32be") { dv.setUint32(0, n >>> 0, false); return [dv.getUint8(0), dv.getUint8(1), dv.getUint8(2), dv.getUint8(3)]; }
        dv.setUint32(0, n >>> 0, true); return [dv.getUint8(0), dv.getUint8(1), dv.getUint8(2), dv.getUint8(3)];
    }
    return [];
}

function assembleBuilder() {
    const out = [];
    const spans = [];
    for (const b of builderBlocks) {
        const bytes = blockToBytes(b);
        spans.push({ name: b.label || b.kind.toUpperCase(), offset: out.length, len: bytes.length, hex: toHex(bytes) });
        out.push(...bytes);
    }
    return { bytes: new Uint8Array(out), spans };
}

function renderCtrlPreview(bytes) {
    const box = byId("ctrl-preview");
    box.replaceChildren();
    if (!bytes || !bytes.length) {
        box.textContent = "제어문자/ASCII 미리보기";
        return;
    }
    for (const b of bytes) {
        if (CTRL_NAMES[b]) {
            const tok = document.createElement("span");
            tok.className = "ctrl-tok";
            tok.textContent = `<${CTRL_NAMES[b]}>`;
            box.append(tok);
        } else if (b >= 32 && b < 127) {
            box.append(String.fromCharCode(b));
        } else {
            const tok = document.createElement("span");
            tok.className = "ctrl-tok";
            tok.textContent = `0x${b.toString(16).padStart(2, "0").toUpperCase()}`;
            box.append(tok);
        }
    }
}

function activeBinaryBytes() {
    const m = sendMode();
    if (m === "hex") return parseHex(byId("hex-in").value) || new Uint8Array();
    if (m === "builder") return assembleBuilder().bytes;
    return encoder.encode(input.value);
}

function updateChecksumBar() {
    const m = sendMode();
    if (m !== "hex" && m !== "builder") return;
    const bytes = activeBinaryBytes();
    const algo = byId("ck-algo").value;
    const ck = computeChecksum(bytes, algo);
    byId("ck-val").textContent = toHex(ck).toUpperCase();
    if (m === "builder") {
        const auto = byId("ck-auto").checked;
        const full = auto ? new Uint8Array([...bytes, ...ck]) : bytes;
        byId("builder-preview").innerHTML = `조립 프레임 (${full.length} B): <b>${toHex(full) || "(비어 있음)"}</b>`;
    }
}

const GRIP_SVG = '<svg viewBox="0 0 10 14" aria-hidden="true"><circle cx="3" cy="2.5" r="1.2"/><circle cx="7" cy="2.5" r="1.2"/><circle cx="3" cy="7" r="1.2"/><circle cx="7" cy="7" r="1.2"/><circle cx="3" cy="11.5" r="1.2"/><circle cx="7" cy="11.5" r="1.2"/></svg>';

function makeDragGrip(idx, list, onReorder) {
    const grip = document.createElement("button");
    grip.type = "button";
    grip.className = "drag-grip";
    grip.innerHTML = GRIP_SVG;
    grip.title = "드래그하여 순서 변경 (Alt+↑/↓)";
    grip.setAttribute("aria-label", "드래그하여 순서 변경 (Alt+↑/↓)");
    grip.onkeydown = e => {
        if (!e.altKey) return;
        if (e.key === "ArrowUp" && idx > 0) {
            e.preventDefault();
            onReorder(idx, idx - 1);
        } else if (e.key === "ArrowDown" && idx < list.length - 1) {
            e.preventDefault();
            onReorder(idx, idx + 1);
        }
    };
    return grip;
}

function wireDragRow(li, idx, dragRef, onMove) {
    li.draggable = true;
    li.ondragstart = e => {
        dragRef.from = idx;
        li.classList.add("dragging");
        e.dataTransfer.effectAllowed = "move";
        e.dataTransfer.setData("text/plain", String(idx));
    };
    li.ondragover = e => {
        if (dragRef.from === null || dragRef.from === idx) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
        const mid = li.getBoundingClientRect().top + li.getBoundingClientRect().height / 2;
        const after = e.clientY >= mid;
        li.classList.toggle("drop-before", !after);
        li.classList.toggle("drop-after", after);
    };
    li.ondragleave = () => li.classList.remove("drop-before", "drop-after");
    li.ondrop = e => {
        e.preventDefault();
        const from = dragRef.from;
        const after = li.classList.contains("drop-after");
        li.classList.remove("drop-before", "drop-after");
        if (from === null || from === idx) return;
        let target = after ? idx + 1 : idx;
        if (from < target) target--;
        if (target !== from) onMove(from, target);
    };
    li.ondragend = () => {
        dragRef.from = null;
        li.classList.remove("dragging", "drop-before", "drop-after");
        for (const el of li.parentElement?.querySelectorAll(".drop-before, .drop-after") || []) {
            el.classList.remove("drop-before", "drop-after");
        }
    };
}

const builderDrag = { from: null };
function moveBuilderBlock(from, to) {
    const [moved] = builderBlocks.splice(from, 1);
    builderBlocks.splice(to, 0, moved);
    renderBuilderBlocks();
}

function renderBuilderBlocks() {
    const list = byId("builder-blocks");
    list.replaceChildren();
    builderBlocks.forEach((b, idx) => {
        const li = document.createElement("li");
        li.className = "b-row";
        li.append(makeDragGrip(idx, builderBlocks, moveBuilderBlock));
        if (b.kind === "ctrl") {
            const sel = document.createElement("select");
            for (const [hex, lbl] of CTRL_OPTS) sel.append(new Option(lbl, hex));
            sel.value = b.ctrl;
            sel.onchange = () => { b.ctrl = sel.value; b.label = sel.options[sel.selectedIndex].text.split(" ")[0]; renderBuilderBlocks(); };
            li.append(sel);
        } else if (b.kind === "int") {
            const sel = document.createElement("select");
            for (const [k, l] of [["u8","u8"],["u16be","u16 BE"],["u16le","u16 LE"],["u32be","u32 BE"],["u32le","u32 LE"]]) sel.append(new Option(l, k));
            sel.value = b.intType;
            sel.onchange = () => { b.intType = sel.value; renderBuilderBlocks(); };
            const inp = document.createElement("input");
            inp.type = "number"; inp.className = "grow"; inp.value = b.val;
            inp.oninput = () => { b.val = inp.value; updateBuilderHexCell(li, b); };
            li.append(sel, inp);
        } else if (b.kind === "hex") {
            const inp = document.createElement("input");
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "HEX (예: ff 00)";
            inp.oninput = () => { b.val = inp.value; updateBuilderHexCell(li, b); };
            li.append(inp);
        } else {
            const inp = document.createElement("input");
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "ASCII/UTF-8 문자열";
            inp.oninput = () => { b.val = inp.value; updateBuilderHexCell(li, b); };
            li.append(inp);
        }
        const hexSpan = document.createElement("span");
        hexSpan.className = "b-hex";
        hexSpan.textContent = toHex(blockToBytes(b));
        const del = document.createElement("button");
        del.type = "button"; del.className = "btn-del"; del.textContent = "×"; del.title = "삭제";
        del.onclick = () => { builderBlocks.splice(idx, 1); renderBuilderBlocks(); };
        li.append(hexSpan, del);
        wireDragRow(li, idx, builderDrag, moveBuilderBlock);
        list.append(li);
    });
    updateByteAndMtu();
    updateChecksumBar();
}

function updateBuilderHexCell(li, b) {
    li.querySelector(".b-hex").textContent = toHex(blockToBytes(b));
    updateByteAndMtu();
    updateChecksumBar();
}

byId("hex-in").oninput = () => {
    const bytes = parseHex(byId("hex-in").value);
    if (bytes) {
        byId("ascii-in").value = Array.from(bytes, b => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".")).join("");
        renderCtrlPreview(bytes);
    } else {
        renderCtrlPreview(null);
    }
    updateByteAndMtu();
    updateChecksumBar();
};
byId("ascii-in").oninput = () => {
    const bytes = encoder.encode(byId("ascii-in").value);
    byId("hex-in").value = toHex(bytes);
    renderCtrlPreview(bytes);
    updateByteAndMtu();
    updateChecksumBar();
};
byId("ck-algo").onchange = updateChecksumBar;
byId("ck-auto").onchange = updateChecksumBar;
byId("ck-insert").onclick = () => {
    const bytes = activeBinaryBytes();
    const ck = computeChecksum(bytes, byId("ck-algo").value);
    const ckHex = toHex(ck);
    if (sendMode() === "hex") {
        byId("hex-in").value = (byId("hex-in").value.trim() ? byId("hex-in").value.trim() + " " : "") + ckHex;
        byId("hex-in").oninput();
    } else if (sendMode() === "builder") {
        builderBlocks.push({ kind: "hex", val: ckHex, label: byId("ck-algo").value.toUpperCase() });
        renderBuilderBlocks();
    }
};
for (const btn of document.querySelectorAll(".builder-add [data-badd]")) {
    btn.onclick = () => {
        const k = btn.dataset.badd;
        const item = k === "ctrl" ? { kind: "ctrl", ctrl: "02", label: "STX" }
            : k === "int" ? { kind: "int", intType: "u16be", val: "1", label: "Int" }
            : k === "hex" ? { kind: "hex", val: "ff 00", label: "HEX" }
            : { kind: "str", val: "DATA", label: "Text" };
        builderBlocks.push(item);
        renderBuilderBlocks();
    };
}

// ---- Wireshark Display Filter Parser & Evaluator ------------------------

function tokenizeFilter(str) {
    const tokens = [];
    let i = 0;
    while (i < str.length) {
        if (/\s/.test(str[i])) { i++; continue; }
        if (str.startsWith("&&", i)) { tokens.push({ t: "AND" }); i += 2; continue; }
        if (str.startsWith("||", i)) { tokens.push({ t: "OR" }); i += 2; continue; }
        if (str.startsWith("==", i)) { tokens.push({ t: "OP", v: "==" }); i += 2; continue; }
        if (str.startsWith("!=", i)) { tokens.push({ t: "OP", v: "!=" }); i += 2; continue; }
        if (str.startsWith(">=", i)) { tokens.push({ t: "OP", v: ">=" }); i += 2; continue; }
        if (str.startsWith("<=", i)) { tokens.push({ t: "OP", v: "<=" }); i += 2; continue; }
        if (str[i] === ">" || str[i] === "<") { tokens.push({ t: "OP", v: str[i] }); i++; continue; }
        if (str[i] === "!") { tokens.push({ t: "NOT" }); i++; continue; }
        if (str[i] === "(") { tokens.push({ t: "LP" }); i++; continue; }
        if (str[i] === ")") { tokens.push({ t: "RP" }); i++; continue; }
        if (str[i] === '"' || str[i] === "'") {
            const q = str[i++]; let v = "";
            while (i < str.length && str[i] !== q) {
                if (str[i] === "\\" && i + 1 < str.length) i++;
                v += str[i++];
            }
            if (i >= str.length) throw new Error("닫히지 않은 문자열 따옴표");
            i++;
            tokens.push({ t: "STR", v });
            continue;
        }
        let w = "";
        while (i < str.length && !/[\s()!&|=<>]/.test(str[i])) w += str[i++];
        if (!w) throw new Error(`'${str[i]}' 하나만으로는 연산자가 아닙니다`);
        const low = w.toLowerCase();
        if (low === "and") tokens.push({ t: "AND" });
        else if (low === "or") tokens.push({ t: "OR" });
        else if (low === "not") tokens.push({ t: "NOT" });
        else if (low === "contains") tokens.push({ t: "OP", v: "contains" });
        else tokens.push({ t: "WORD", v: w });
    }
    return tokens;
}

const KNOWN_FIELDS = new Set([
    "tcp", "udp", "dds", "tx", "rx", "err",
    "ip.addr", "ip.src", "ip.dst", "tcp.port", "udp.port", "port",
    "frame.len", "frame.number", "payload", "hex", "info", "adapter",
]);

function compileDisplayFilter(expr) {
    const raw = expr.trim();
    if (!raw) return { ok: true, fn: () => true };
    // Plain keyword fallback when no filter operators/known fields exist
    const looksLikeExpr = /[()!&|=<>]|(\b(and|or|not|contains|tcp|udp|dds|tx|rx|err|ip\.|tcp\.|udp\.|port|frame\.|payload|hex|info|adapter)\b)/i.test(raw);
    if (!looksLikeExpr) {
        const needle = raw.toLowerCase();
        return { ok: true, fn: e => (e.peer + " " + e.text + " " + e.hex).toLowerCase().includes(needle) };
    }
    try {
        const toks = tokenizeFilter(raw);
        let pos = 0;
        const peek = () => toks[pos];
        const parseOr = () => {
            let left = parseAnd();
            while (peek()?.t === "OR") { pos++; const right = parseAnd(); const l = left; left = e => l(e) || right(e); }
            return left;
        };
        const parseAnd = () => {
            let left = parseNot();
            while (peek()?.t === "AND") { pos++; const right = parseNot(); const l = left; left = e => l(e) && right(e); }
            return left;
        };
        const parseNot = () => {
            if (peek()?.t === "NOT") { pos++; const inner = parseNot(); return e => !inner(e); }
            return parseAtom();
        };
        const parseAtom = () => {
            const tk = peek();
            if (!tk) throw new Error("표현식이 불완전합니다");
            if (tk.t === "LP") {
                pos++;
                const inner = parseOr();
                if (peek()?.t !== "RP") throw new Error("닫는 괄호 ) 누락");
                pos++;
                return inner;
            }
            if (tk.t !== "WORD") throw new Error("예상치 못한 토큰");
            pos++;
            const field = tk.v.toLowerCase();
            if (!KNOWN_FIELDS.has(field)) throw new Error("알 수 없는 필드: " + tk.v);
            if (peek()?.t === "OP") {
                const op = toks[pos++].v;
                const valTk = toks[pos++];
                if (!valTk || (valTk.t !== "WORD" && valTk.t !== "STR")) throw new Error("비교 값 누락");
                return makeComparator(field, op, valTk.v);
            }
            return makeBareCheck(field);
        };
        const fn = parseOr();
        if (pos < toks.length) throw new Error("불필요한 토큰: " + (toks[pos].v || toks[pos].t));
        return { ok: true, fn };
    } catch (err) {
        return { ok: false, error: err.message, fn: () => true };
    }
}

function makeBareCheck(f) {
    if (f === "tcp" || f === "udp" || f === "dds") return e => e.transport === f;
    if (f === "rx" || f === "tx" || f === "err") return e => e.dir === f;
    return e => Boolean(fieldValues(e, f).length);
}

function fieldValues(e, f) {
    if (f === "ip.src") return [e.srcIp];
    if (f === "ip.dst") return [e.dstIp];
    if (f === "ip.addr") return [e.srcIp, e.dstIp];
    if (f === "tcp.port") return e.transport === "tcp" ? [e.srcPort, e.dstPort] : [];
    if (f === "udp.port") return e.transport === "udp" ? [e.srcPort, e.dstPort] : [];
    if (f === "port") return [e.srcPort, e.dstPort];
    if (f === "frame.len") return [e.size];
    if (f === "frame.number") return [e.seq];
    if (f === "payload" || f === "info") return [e.text];
    if (f === "hex") return [e.hex];
    if (f === "adapter") return [e.adapter || ""];
    return [];
}

function makeComparator(field, op, rhs) {
    const rhsLow = rhs.toLowerCase();
    const rhsNum = Number(rhs);
    return e => {
        const vals = fieldValues(e, field);
        return vals.some(v => {
            if (op === "contains") return String(v).toLowerCase().includes(rhsLow);
            if (op === "==") return String(v).toLowerCase() === rhsLow || (!Number.isNaN(rhsNum) && Number(v) === rhsNum);
            if (op === "!=") return String(v).toLowerCase() !== rhsLow;
            const n = Number(v);
            if (Number.isNaN(n) || Number.isNaN(rhsNum)) return false;
            if (op === ">") return n > rhsNum;
            if (op === ">=") return n >= rhsNum;
            if (op === "<") return n < rhsNum;
            if (op === "<=") return n <= rhsNum;
            return false;
        });
    };
}

let compiledFilter = { ok: true, fn: () => true };

function updateDisplayFilter() {
    const raw = byId("query").value;
    const wrap = byId("filter-wrap");
    const errEl = byId("filter-err");
    compiledFilter = compileDisplayFilter(raw);
    wrap.classList.remove("valid", "invalid");
    if (raw.trim()) {
        wrap.classList.add(compiledFilter.ok ? "valid" : "invalid");
        errEl.hidden = compiledFilter.ok;
        errEl.textContent = compiledFilter.ok ? "" : compiledFilter.error;
        byId("filter-clear").hidden = false;
    } else {
        errEl.hidden = true;
        byId("filter-clear").hidden = true;
    }
    applyFilter();
}

byId("filter-apply").onclick = updateDisplayFilter;
byId("filter-clear").onclick = () => { byId("query").value = ""; updateDisplayFilter(); };
byId("expr-btn").onclick = () => { byId("expr-pop").hidden = !byId("expr-pop").hidden; };
byId("expr-pop").onclick = e => {
    const btn = e.target.closest("button");
    if (!btn) return;
    const q = byId("query");
    if (btn.dataset.expr) { q.value = btn.dataset.expr; byId("expr-pop").hidden = true; }
    else if (btn.dataset.ins) { q.value += btn.dataset.ins; }
    updateDisplayFilter();
    q.focus();
};

// ---- Wireshark 3-Pane Dissector + Byte Range Highlight ------------------

function buildWirePacket(entry) {
    const payloadBytes = entry.hex ? entry.hex.split(" ").filter(Boolean).map(h => parseInt(h, 16)) : [];
    const srcIpB = ipv4Bytes(entry.srcIp);
    const dstIpB = ipv4Bytes(entry.dstIp);
    const isTcp = entry.transport === "tcp";
    const isUdp = entry.transport === "udp";
    const ipHeaderLen = 20;
    const l4Len = isTcp ? 20 : isUdp ? 8 : 0;
    const totalLen = ipHeaderLen + l4Len + payloadBytes.length;

    const ipHdr = new Uint8Array(20);
    ipHdr[0] = 0x45; // IPv4, IHL=5
    ipHdr[2] = (totalLen >> 8) & 0xff; ipHdr[3] = totalLen & 0xff;
    ipHdr[8] = 64; // TTL
    ipHdr[9] = isTcp ? 6 : isUdp ? 17 : 0;
    ipHdr.set(srcIpB, 12);
    ipHdr.set(dstIpB, 16);

    const l4Hdr = new Uint8Array(l4Len);
    if (l4Len >= 8) {
        l4Hdr[0] = (entry.srcPort >> 8) & 0xff; l4Hdr[1] = entry.srcPort & 0xff;
        l4Hdr[2] = (entry.dstPort >> 8) & 0xff; l4Hdr[3] = entry.dstPort & 0xff;
        if (isUdp) {
            const ulen = 8 + payloadBytes.length;
            l4Hdr[4] = (ulen >> 8) & 0xff; l4Hdr[5] = ulen & 0xff;
        } else {
            l4Hdr[12] = 0x50; // Data offset 20B
            l4Hdr[13] = 0x18; // PSH, ACK
        }
    }

    const full = new Uint8Array(totalLen);
    full.set(ipHdr, 0);
    full.set(l4Hdr, ipHeaderLen);
    full.set(payloadBytes, ipHeaderLen + l4Len);
    return { full, ipOff: 0, ipLen: ipHeaderLen, l4Off: ipHeaderLen, l4Len, payOff: ipHeaderLen + l4Len, payLen: payloadBytes.length };
}

function highlightRange(name, start, len, nodeEl) {
    for (const el of byId("insp-body").querySelectorAll(".hl, .hl-node")) el.classList.remove("hl", "hl-node");
    if (nodeEl) nodeEl.classList.add("hl-node");
    const end = start + len;
    for (const el of byId("insp-body").querySelectorAll("[data-bidx]")) {
        const idx = Number(el.dataset.bidx);
        if (idx >= start && idx < end) el.classList.add("hl");
    }
    byId("sb-field").textContent = `선택 필드: ${name} (offset 0x${start.toString(16).padStart(4, "0")}, ${len} B)`;
}

function renderInspector(entry) {
    const body = byId("insp-body");
    const has = !!entry;
    byId("insp-copy-text").disabled = !has;
    byId("insp-copy-hex").disabled = !has;
    byId("insp-load").disabled = !has;
    byId("insp-meta").textContent = has ? `#${entry.seq} (${entry.size} B payload)` : "";
    body.replaceChildren();
    if (!has) {
        const p = document.createElement("p");
        p.className = "insp-empty";
        p.textContent = labels.inspectorEmpty;
        body.append(p);
        byId("sb-field").textContent = "트리 필드 클릭 시 HEX 바이트 범위 하이라이트";
        return;
    }

    const pkt = buildWirePacket(entry);
    const tree = document.createElement("div");
    tree.className = "dissect-tree";

    const addSection = (title, start, len, open, leaves) => {
        const det = document.createElement("details");
        det.open = open;
        const sum = document.createElement("summary");
        sum.textContent = title;
        sum.onclick = () => highlightRange(title, start, len, sum);
        det.append(sum);
        const kids = document.createElement("div");
        kids.className = "dt-children";
        for (const [lbl, val, off, l] of leaves) {
            const leaf = document.createElement("div");
            leaf.className = "dt-leaf";
            const s = document.createElement("span"); s.textContent = lbl;
            const b = document.createElement("b"); b.textContent = val;
            leaf.append(s, b);
            leaf.onclick = () => highlightRange(lbl, off, l, leaf);
            kids.append(leaf);
        }
        det.append(kids);
        tree.append(det);
    };

    const dirName = entry.dir === "rx" ? "수신 (RX)" : entry.dir === "tx" ? "송신 (TX)" : "오류";
    addSection(`Frame #${entry.seq}: ${pkt.full.length} bytes on wire (${entry.size} B payload)`, 0, pkt.full.length, false, [
        ["Direction", dirName, 0, pkt.full.length],
        ["Arrival Time", clock(entry.millis), 0, pkt.full.length],
        ["Adapter (NIC)", entry.adapter || "0.0.0.0", 0, pkt.full.length],
    ]);
    addSection(`Internet Protocol v4: ${entry.srcIp} → ${entry.dstIp}`, pkt.ipOff, pkt.ipLen, false, [
        ["Source IP", entry.srcIp, 12, 4],
        ["Destination IP", entry.dstIp, 16, 4],
        ["Protocol", entry.transport.toUpperCase(), 9, 1],
    ]);
    if (pkt.l4Len > 0) {
        const l4Name = entry.transport === "tcp" ? "Transmission Control Protocol (TCP)" : "User Datagram Protocol (UDP)";
        const extra = entry.transport === "tcp"
            ? ["Framing", (entry.framing || "LF").toUpperCase(), pkt.l4Off + 12, 2]
            : ["Datagram Length / MTU", `${8 + entry.size} B (${entry.size <= 1472 ? "MTU 안전" : "단편화 주의"})`, pkt.l4Off + 4, 2];
        addSection(`${l4Name}: ${entry.srcPort} → ${entry.dstPort}`, pkt.l4Off, pkt.l4Len, true, [
            ["Source Port", String(entry.srcPort), pkt.l4Off, 2],
            ["Destination Port", String(entry.dstPort), pkt.l4Off + 2, 2],
            extra,
        ]);
    }

    // Payload leaves (Packet Builder blocks or JSON/DDS fields or raw text)
    const payLeaves = [];
    if (entry.spans?.length) {
        for (const sp of entry.spans) {
            payLeaves.push([`Block: ${sp.name}`, sp.hex || "(empty)", pkt.payOff + sp.offset, sp.len]);
        }
    } else {
        const parsed = tryParseJson(entry.text);
        if (parsed.ok && parsed.value && typeof parsed.value === "object" && !Array.isArray(parsed.value)) {
            for (const [k, v] of Object.entries(parsed.value)) {
                const needle = `"${k}"`;
                const pos = Math.max(0, entry.text.indexOf(needle));
                const segLen = Math.min(pkt.payLen - pos, encoder.encode(`${needle}:${JSON.stringify(v)}`).length);
                payLeaves.push([`Field: ${k}`, typeof v === "object" ? JSON.stringify(v) : String(v), pkt.payOff + pos, Math.max(1, segLen)]);
            }
        } else {
            payLeaves.push(["Data", entry.text.slice(0, 80), pkt.payOff, pkt.payLen]);
        }
    }
    addSection(`Application Payload (${pkt.payLen} bytes)`, pkt.payOff, pkt.payLen, true, payLeaves);
    body.append(tree);

    // 8-byte HEX + ASCII grid with per-byte offset data attributes
    const grid = document.createElement("div");
    grid.className = "hex-grid";
    for (let i = 0; i < pkt.full.length; i += 8) {
        const chunk = pkt.full.slice(i, i + 8);
        const line = document.createElement("div");
        line.className = "hex-line";
        const off = document.createElement("span");
        off.className = "hex-off";
        off.textContent = i.toString(16).padStart(4, "0");
        const hexSpan = document.createElement("span");
        hexSpan.className = "hex-bytes";
        const ascSpan = document.createElement("span");
        ascSpan.className = "hex-ascii";
        chunk.forEach((b, idx) => {
            const bIdx = i + idx;
            if (idx > 0) hexSpan.append(" ");
            const hEl = document.createElement("i");
            hEl.textContent = b.toString(16).padStart(2, "0");
            hEl.dataset.bidx = String(bIdx);
            hexSpan.append(hEl);
            const aEl = document.createElement("span");
            aEl.textContent = b >= 32 && b < 127 ? String.fromCharCode(b) : ".";
            aEl.dataset.bidx = String(bIdx);
            ascSpan.append(aEl);
        });
        line.append(off, hexSpan, ascSpan);
        grid.append(line);
    }
    body.append(grid);
    highlightRange(`Application Payload (${pkt.payLen} bytes)`, pkt.payOff, pkt.payLen, null);
}

// ---- DDS XML schema introspection & field form --------------------------

const SAMPLE_DDS_XML = `<?xml version="1.0" encoding="UTF-8"?>
<dds><types>
  <enum name="ForceIdentifier"><enumerator name="Friend" value="1"/><enumerator name="Hostile" value="2"/><enumerator name="Neutral" value="3"/></enum>
  <enum name="SimulationStatus"><enumerator name="On" value="1"/><enumerator name="Off" value="2"/><enumerator name="Start" value="4"/></enum>
  <struct name="SetScenario"><member name="ScenarioName" type="string"/><member name="ScenarioVersion" type="string"/><member name="DurationSec" type="uint32"/><member name="AutoStart" type="boolean"/></struct>
  <struct name="AirThreatSample"><member name="TrackId" type="uint16"/><member name="Force" type="nonBasic" nonBasicTypeName="ForceIdentifier"/><member name="AltitudeM" type="float64"/><member name="Active" type="boolean"/></struct>
</types><qos_library name="HoraiQos"><qos_profile name="ReliableTelemetry"/><qos_profile name="BestEffortSensor"/></qos_library></dds>`;

let ddsSchema = { source: "샘플 스키마", enums: {}, structs: {}, qos: [] };

function parseDdsXml(xmlText, sourceName) {
    const doc = new DOMParser().parseFromString(xmlText, "application/xml");
    if (doc.querySelector("parsererror")) return null;
    const enums = {};
    for (const en of doc.querySelectorAll("enum")) {
        const name = (en.getAttribute("name") || "").trim();
        if (name) enums[name] = [...en.querySelectorAll("enumerator")].map(e => ({ name: (e.getAttribute("name") || "").trim(), value: Number(e.getAttribute("value") || 0) }));
    }
    const structs = {};
    for (const st of doc.querySelectorAll("struct")) {
        const name = (st.getAttribute("name") || "").trim();
        if (!name) continue;
        const members = [...st.querySelectorAll(":scope > member")].map(m => ({
            name: (m.getAttribute("name") || "").trim(),
            type: (m.getAttribute("type") || "string").trim(),
            nonBasic: (m.getAttribute("nonBasicTypeName") || "").trim(),
            isSeq: m.hasAttribute("sequenceMaxLength") || m.hasAttribute("arrayDimensions"),
        }));
        if (members.length) structs[name] = members;
    }
    const qos = [...doc.querySelectorAll("qos_profile")].map(q => (q.getAttribute("name") || "").trim()).filter(Boolean);
    return { source: sourceName, enums, structs, qos: qos.length ? qos : ["DefaultQos"] };
}

function defaultForMember(m) {
    if (m.isSeq) return [];
    if (m.type === "boolean") return true;
    if (/int|uint|byte|short|long|float|double/i.test(m.type)) return 0;
    if (m.type === "nonBasic") {
        const shortName = m.nonBasic.split("::").pop();
        if (ddsSchema.enums[shortName]?.length) return ddsSchema.enums[shortName][0].name;
        return {};
    }
    return "";
}

function applyDdsSchema(schema) {
    ddsSchema = schema;
    byId("dds-schema-badge").textContent = schema.source + " (" + Object.keys(schema.structs).length + "개 타입)";
    const typeSel = byId("dds-type-select");
    const names = Object.keys(schema.structs);
    typeSel.replaceChildren(...names.map(n => new Option(n, n)));
    byId("dds-qos-select").replaceChildren(...schema.qos.map(q => new Option(q, q)));
    if (names.length) renderDdsFields(names[0], true);
}

function renderDdsFields(structName, resetJson) {
    const members = ddsSchema.structs[structName] || [];
    const wrap = byId("dds-fields");
    const current = resetJson ? {} : (tryParseJson(input.value).value || {});
    const obj = {};
    wrap.replaceChildren();
    for (const m of members) {
        const val = Object.hasOwn(current, m.name) ? current[m.name] : defaultForMember(m);
        obj[m.name] = val;
        const field = document.createElement("div");
        field.className = "dds-field";
        const lbl = document.createElement("label");
        lbl.textContent = m.name;
        const small = document.createElement("small");
        small.textContent = m.type === "nonBasic" ? m.nonBasic : m.type;
        lbl.append(small);
        const shortNonBasic = m.nonBasic.split("::").pop();
        let ctrl;
        if (m.type === "nonBasic" && ddsSchema.enums[shortNonBasic]) {
            ctrl = document.createElement("select");
            for (const opt of ddsSchema.enums[shortNonBasic]) ctrl.append(new Option(`${opt.name} (${opt.value})`, opt.name));
            ctrl.value = String(val);
        } else if (m.type === "boolean") {
            ctrl = document.createElement("select");
            ctrl.append(new Option("true", "true"), new Option("false", "false"));
            ctrl.value = String(Boolean(val));
        } else {
            ctrl = document.createElement("input");
            ctrl.type = /int|uint|byte|short|long|float|double/i.test(m.type) && !m.isSeq ? "number" : "text";
            ctrl.value = typeof val === "object" ? JSON.stringify(val) : String(val);
        }
        ctrl.oninput = ctrl.onchange = () => syncDdsFormToJson();
        ctrl.dataset.field = m.name; ctrl.dataset.type = m.type; ctrl.dataset.seq = String(m.isSeq);
        field.append(lbl, ctrl);
        wrap.append(field);
    }
    if (transportName() === "dds") { input.value = JSON.stringify(obj, null, 2); updateByteAndMtu(); }
}

function syncDdsFormToJson() {
    const obj = {};
    for (const ctrl of byId("dds-fields").querySelectorAll("[data-field]")) {
        const { field, type, seq: isSeq } = ctrl.dataset;
        if (type === "boolean") obj[field] = ctrl.value === "true";
        else if (isSeq === "true" || (type === "nonBasic" && ctrl.tagName === "INPUT")) {
            const p = tryParseJson(ctrl.value); obj[field] = p.ok ? p.value : ctrl.value;
        } else if (/int|uint|byte|short|long|float|double/i.test(type)) obj[field] = Number(ctrl.value || 0);
        else obj[field] = ctrl.value;
    }
    input.value = JSON.stringify(obj, null, 2);
    updateByteAndMtu();
}

byId("dds-type-select").onchange = e => renderDdsFields(e.target.value, true);
byId("dds-reset-fields").onclick = () => renderDdsFields(byId("dds-type-select").value, true);
byId("dds-sample-xml").onclick = () => applyDdsSchema(parseDdsXml(SAMPLE_DDS_XML, "샘플 스키마"));
byId("dds-load-xml").onclick = async () => {
    const file = setup.elements.xml.value.trim();
    try {
        const res = await fetch("/api/dds-xml?file=" + encodeURIComponent(file));
        if (!res.ok) throw new Error("not found");
        const parsed = parseDdsXml(await res.text(), file);
        if (!parsed) throw new Error("parse error");
        applyDdsSchema(parsed); showError("");
    } catch { showError("XML 불러오기 실패 (" + file + ")", "서버 폴더에 파일이 없으면 [파일 열기] 또는 [샘플 스키마]를 사용하세요."); }
};
byId("dds-xml-file").onchange = async e => {
    const file = e.target.files?.[0]; if (!file) return;
    const parsed = parseDdsXml(await file.text(), file.name);
    if (parsed) { setup.elements.xml.value = file.name; applyDdsSchema(parsed); showError(""); }
    else showError("XML 파싱 오류", "올바른 RTI Connext DDS XML 파일인지 확인하세요.");
};

// ---- state rendering & error helpers ------------------------------------

function showError(message, cause) {
    byId("error").hidden = !message;
    const box = byId("error-text"); box.replaceChildren();
    if (!message) return;
    box.append(message);
    if (cause) {
        const hint = document.createElement("div");
        const strong = document.createElement("strong"); strong.textContent = labels.check;
        hint.append(strong, cause); box.append(hint);
    }
}

function explain(reason) {
    const text = String(reason);
    const pairs = [
        [/refused|10061|ECONNREFUSED/i, "hintRefused"], [/timed out|timeout|10060/i, "hintTimeout"],
        [/in use|10048|EADDRINUSE/i, "hintInUse"], [/invalid.*(addr|socket)|parse|AddrParse/i, "hintAddress"],
        [/connext|unsupported|disabled/i, "hintSdk"], [/xml/i, "hintXml"],
    ];
    const hit = pairs.find(([pattern]) => pattern.test(text));
    return hit ? labels[hit[1]] : "";
}

function updateByteAndMtu() {
    const mode = sendMode();
    let len = activeBinaryBytes().length;
    if ((mode === "hex" || mode === "builder") && byId("ck-auto").checked) {
        len += computeChecksum(activeBinaryBytes(), byId("ck-algo").value).length;
    }
    byId("bytes").textContent = group(len) + " B";
    if (mode === "json" || (transportName() === "dds" && mode === "form")) {
        const check = tryParseJson(input.value);
        const badge = byId("json-valid");
        badge.textContent = check.ok ? "JSON 유효" : "JSON 구문 오류";
        badge.classList.toggle("bad", !check.ok);
    }
    const mtu = byId("mtu-pill");
    if (mtu) {
        mtu.classList.remove("warn", "err");
        if (len > 65507) { mtu.textContent = `UDP 한도 초과 (${group(len)} / 65,507 B)`; mtu.classList.add("err"); }
        else if (len > 1472) { mtu.textContent = `MTU 단편화 주의 (${group(len)} / 1,472 B)`; mtu.classList.add("warn"); }
        else { mtu.textContent = `MTU 안전 (${group(len)} / 1,472 B)`; }
    }
}

function render(state, local) {
    const mode = transportName();
    const tcp = mode === "tcp", udp = mode === "udp", dds = mode === "dds";
    const locked = !!socket;

    byId("network").hidden = dds; byId("network").disabled = dds || locked;
    byId("adapter-wrap").hidden = dds;
    byId("endpoint-group").hidden = dds;
    byId("tcp-drawer").hidden = !tcp; byId("tcp-drawer").disabled = !tcp || locked;
    byId("udp").hidden = !udp; byId("udp").disabled = !udp || locked;
    byId("dds").hidden = !dds; byId("dds").disabled = !dds || locked;
    byId("profile").disabled = locked;
    byId("locked").hidden = !locked;
    byId("tcp-framing-note").textContent = FRAMING_NOTES[framingName()] || "";
    byId("sb-proto").textContent = dds ? labels.ddsHelp : udp ? labels.udpHelp : "TCP " + framingName().toUpperCase();
    byId("opts-summary").textContent = dds ? (setup.elements.xml?.value || "DDS") : udp ? "UDP" : framingName().toUpperCase();
    if (dds && byId("opts-drawer").hidden) setOptsOpen(true);

    byId("mode-form-wrap").hidden = !dds;
    byId("mode-text-wrap").hidden = dds;
    byId("mode-hex-wrap").hidden = dds;
    byId("mode-builder-wrap").hidden = dds;
    if (dds && ["text", "hex", "builder"].includes(sendMode())) document.querySelector("input[name=mode][value=form]").checked = true;
    else if (!dds && sendMode() === "form") document.querySelector("input[name=mode][value=text]").checked = true;

    const activeMode = sendMode();
    const isScenario = deckTab() === "scenario";
    byId("modes").hidden = isScenario;
    byId("gen-meta").hidden = isScenario;
    byId("compose").hidden = isScenario;
    byId("scenario-pane").hidden = !isScenario;

    byId("udp-override-bar").hidden = !udp;
    byId("dds-form-wrap").hidden = !(dds && activeMode === "form");
    byId("hex-dual-wrap").hidden = !(!dds && activeMode === "hex");
    byId("builder-wrap").hidden = !(!dds && activeMode === "builder");
    byId("checksum-bar").hidden = !(!dds && (activeMode === "hex" || activeMode === "builder"));
    byId("json-tools").hidden = activeMode !== "json";
    input.hidden = (dds && activeMode === "form") || activeMode === "hex" || activeMode === "builder";

    byId("codec").textContent = dds ? "DDS·JSON" : activeMode === "hex" ? "HEX" : activeMode === "builder" ? "PKT" : activeMode === "json" ? "JSON" : udp ? "UDP" : framingName().toUpperCase();
    input.placeholder = activeMode === "json" ? labels.jsonPlaceholder : labels.message;

    connect.disabled = false;
    connect.classList.toggle("stop", locked);
    byId("connect-label").textContent = udp ? (locked ? labels.stop : labels.start) : (locked ? labels.disconnect : labels.connect);
    send.disabled = state !== "active";
    byId("repeat-go").disabled = state !== "active" && !repeatTimer;
    byId("status").dataset.state = state;
    byId("status-text").textContent = local ? labels.listening + " " + local : labels[state];
    for (const chip of document.querySelectorAll("#saved .chip")) chip.disabled = locked;
    updateByteAndMtu();
    updateChecksumBar();
    renderEmpty();
}

function renderEmpty() {
    const total = rows.children.length;
    const visible = [...rows.children].some(row => !row.hidden);
    byId("empty").hidden = visible;
    if (total > 0) { byId("empty-title").textContent = labels.noMatch; byId("empty-body").textContent = labels.noMatchBody; }
    else if (socket) { byId("empty-title").textContent = labels.emptyWaitTitle; byId("empty-body").textContent = labels.emptyWaitBody; }
    else { byId("empty-title").textContent = labels.emptyIdleTitle; byId("empty-body").textContent = labels.emptyIdleBody; }
    byId("clear").disabled = byId("export").disabled = total === 0;
}

function renderStats() {
    byId("st-tx").textContent = group(totals.tx); byId("st-txb").textContent = kib(totals.txb);
    byId("st-rx").textContent = group(totals.rx); byId("st-rxb").textContent = kib(totals.rxb);
    const now = performance.now();
    while (arrivals.length && now - arrivals[0] > 1000) arrivals.shift();
    byId("st-rate").textContent = group(arrivals.length);
    sparkBuckets.shift(); sparkBuckets.push(arrivals.length);
    const line = byId("spark-line");
    if (line) {
        const max = Math.max(4, ...sparkBuckets);
        line.setAttribute("points", sparkBuckets.map((v, i) => `${((i / (sparkBuckets.length - 1)) * 64).toFixed(1)},${(16 - (v / max) * 14).toFixed(1)}`).join(" "));
    }
    if (connectedAt) {
        const s = Math.floor((Date.now() - connectedAt) / 1000);
        byId("st-up").textContent = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(n => String(n).padStart(2, "0")).join(":");
    } else byId("st-up").textContent = "–";
}
setInterval(renderStats, 500);

// ---- Log & Selection ----------------------------------------------------

function selectRow(row) {
    if (selectedRow) selectedRow.classList.remove("selected");
    selectedRow = row;
    if (selectedRow) { selectedRow.classList.add("selected"); renderInspector(selectedRow.entry); }
    else renderInspector(null);
}
async function copyFeedback(button, text) {
    const orig = button.textContent;
    try { await navigator.clipboard.writeText(text); button.textContent = labels.copied; } catch {}
    setTimeout(() => (button.textContent = orig), 1400);
}
byId("insp-copy-text").onclick = e => { if (selectedRow) copyFeedback(e.currentTarget, selectedRow.entry.text); };
byId("insp-copy-hex").onclick = e => { if (selectedRow) copyFeedback(e.currentTarget, selectedRow.entry.hex); };
byId("insp-load").onclick = () => {
    if (!selectedRow) return;
    const entry = selectedRow.entry;
    document.querySelector("input[name=decktab][value=gen]").checked = true;
    const useHex = viewMode() === "hex" && transportName() !== "dds";
    const targetMode = transportName() === "dds" ? "json" : useHex ? "hex" : "text";
    document.querySelector(`input[name=mode][value=${targetMode}]`).checked = true;
    if (useHex) { byId("hex-in").value = entry.hex; byId("hex-in").oninput(); }
    else input.value = entry.text;
    render(socket ? "active" : "idle");
};

const filterValue = () => document.querySelector("input[name=filter]:checked").value;
function matches(row) {
    const dir = filterValue();
    if (dir === "rx" && row.dataset.dir !== "rx") return false;
    if (dir === "tx" && row.dataset.dir === "rx") return false;
    return compiledFilter.fn(row.entry);
}
function applyFilter() {
    for (const row of rows.children) row.hidden = !matches(row);
    renderEmpty();
}
function updateCounts() {
    let rx = 0;
    for (const row of rows.children) if (row.dataset.dir === "rx") rx++;
    byId("count-all").textContent = rows.children.length;
    byId("count-rx").textContent = rx;
    byId("count-tx").textContent = rows.children.length - rx;
    byId("total").textContent = rows.children.length;
}
const atBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
const previewOf = entry => (viewMode() === "hex" ? entry.hex : entry.text.replace(/\s+/g, " "));

function buildRow(entry) {
    entry.seq = ++seq;
    const row = document.createElement("li");
    row.className = "entry";
    row.dataset.dir = entry.dir;
    row.entry = entry;
    const head = document.createElement("button");
    head.type = "button"; head.className = "entry-head"; head.title = labels.detailHint;
    const rail = document.createElement("span"); rail.className = "rail"; head.append(rail);
    const dirName = entry.dir === "rx" ? labels.dirRx : entry.dir === "tx" ? labels.dirTx : labels.dirErr;
    for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["peer", entry.peer], ["size", entry.size + " B"], ["preview", previewOf(entry)]]) {
        const cell = document.createElement("span");
        cell.className = name + (name === "peer" && entry.transport === "udp" && entry.dir === "rx" ? " udp-src" : "");
        cell.textContent = value;
        head.append(cell);
    }
    head.onclick = () => selectRow(row);
    row.append(head);
    return row;
}

let expectWaiter = null;
function enqueue(entry) {
    if (entry.dir === "rx") {
        totals.rx++; totals.rxb += entry.size; arrivals.push(performance.now());
        if (expectWaiter) expectWaiter(entry);
        if (recording && !scRunning) recordRx(entry);
    }
    (paused ? held : queue).push(entry);
    if (paused && held.length > MAX_HELD) held.shift();
    if (paused) return updatePause();
    if (!frame) frame = requestAnimationFrame(flush);
}
function flush() {
    frame = 0; if (!queue.length) return;
    const follow = atBottom();
    const batch = queue.splice(0);
    const fragment = document.createDocumentFragment();
    let lastRow = null;
    const animateFresh = batch.length <= 8;
    for (const entry of batch.slice(-MAX_ENTRIES)) {
        const row = buildRow(entry);
        if (animateFresh) row.classList.add("fresh");
        row.hidden = !matches(row);
        fragment.append(row);
        lastRow = row;
    }
    rows.append(fragment);
    while (rows.children.length > MAX_ENTRIES) { if (rows.firstElementChild === selectedRow) selectedRow = null; rows.firstElementChild.remove(); }
    if (!selectedRow && lastRow) selectRow(lastRow);
    updateCounts(); renderEmpty();
    if (follow) scroller.scrollTop = scroller.scrollHeight;
    else { unseen += batch.length; byId("jump").hidden = false; byId("jump-text").textContent = labels.newMessages + " " + group(unseen); }
}

function updatePause() {
    byId("pause").setAttribute("aria-pressed", String(paused));
    byId("pause-text").textContent = paused ? labels.resume + (held.length ? ` (${group(held.length)})` : "") : labels.pause;
}
byId("pause").onclick = () => { paused = !paused; if (!paused) { queue.push(...held); held = []; if (!frame) frame = requestAnimationFrame(flush); } updatePause(); };
scroller.onscroll = () => { if (atBottom()) { unseen = 0; byId("jump").hidden = true; } };
byId("jump").onclick = () => scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" });
byId("clear").onclick = () => { rows.replaceChildren(); queue = []; held = []; unseen = 0; seq = 0; selectRow(null); byId("jump").hidden = true; updateCounts(); updatePause(); renderEmpty(); };
byId("query").oninput = updateDisplayFilter;
for (const radio of document.querySelectorAll("input[name=filter]")) radio.onchange = applyFilter;
for (const radio of document.querySelectorAll("input[name=view]")) radio.onchange = () => { for (const row of rows.children) row.querySelector(".preview").textContent = previewOf(row.entry); };

const csvCell = v => '"' + String(v).replaceAll('"', '""') + '"';
byId("export").onclick = () => {
    const lines = [[labels.colTime, labels.colDir, labels.colPeer, labels.colSize, labels.colBody, "HEX"].map(csvCell).join(",")];
    for (const row of rows.children) {
        const e = row.entry;
        lines.push([new Date(e.millis).toISOString(), e.dir.toUpperCase(), e.peer, e.size, e.text, e.hex].map(csvCell).join(","));
    }
    const blob = new Blob(["\ufeff" + lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
    const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "horai-log-" + new Date().toISOString().replace(/[:.]/g, "-") + ".csv"; a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 4000);
};

// ---- Saved Connections & Recent Sends -----------------------------------

const profileKey = p => JSON.stringify(p);
function renderSaved() {
    const list = store.get("horai-profiles", []);
    byId("saved-box").hidden = list.length === 0;
    byId("saved").replaceChildren(...list.map(p => {
        const chip = document.createElement("button"); chip.type = "button"; chip.className = "chip"; chip.disabled = !!socket;
        const kind = document.createElement("b"); kind.textContent = p.transport.toUpperCase() + (p.framing ? "/" + p.framing.toUpperCase() : "");
        const where = document.createElement("span"); where.textContent = p.transport === "dds" ? p.xml : p.target;
        chip.append(kind, where);
        chip.onclick = () => {
            document.querySelector(`input[name=transport][value=${p.transport}]`).checked = true;
            if (p.framing) { const fr = document.querySelector(`input[name=framing][value=${p.framing}]`); if (fr) fr.checked = true; }
            for (const [k, v] of Object.entries(p)) if (setup.elements[k] && k !== "transport" && k !== "framing") setup.elements[k].value = v;
            showError(""); render("idle");
        };
        return chip;
    }));
}
function remember(p) {
    store.set("horai-profiles", [p, ...store.get("horai-profiles", []).filter(x => profileKey(x) !== profileKey(p))].slice(0, 5));
    renderSaved();
}
function renderRecent() {
    const list = store.get("horai-sent", []);
    byId("recent-empty").hidden = list.length > 0; byId("recent-clear").hidden = list.length === 0;
    byId("recent-list").replaceChildren(...list.map(item => {
        const li = document.createElement("li");
        const load = document.createElement("button"); load.type = "button"; load.className = "chip";
        const kind = document.createElement("b"); kind.textContent = item.mode.toUpperCase();
        const text = document.createElement("span"); text.textContent = item.text.replace(/\s+/g, " ");
        load.append(kind, text);
        load.onclick = () => {
            const m = transportName() === "dds" ? "json" : item.mode;
            const r = document.querySelector(`input[name=mode][value=${m}]`); if (r) r.checked = true;
            if (m === "hex") { byId("hex-in").value = item.text; byId("hex-in").oninput(); } else input.value = item.text;
            render(socket ? "active" : "idle");
        };
        const again = document.createElement("button"); again.type = "button"; again.className = "chip resend"; again.textContent = "↻"; again.disabled = !socket;
        again.onclick = () => transmit(item.mode, item.text);
        li.append(load, again); return li;
    }));
}
function rememberSent(mode, text) {
    store.set("horai-sent", [{ mode, text }, ...store.get("horai-sent", []).filter(x => !(x.mode === mode && x.text === text))].slice(0, 8));
    renderRecent();
}
byId("recent-clear").onclick = () => { store.set("horai-sent", []); renderRecent(); };

// ---- Session ------------------------------------------------------------

function stop(reason) {
    stopRepeat(); stopScenario();
    if (socket) socket.close();
    socket = null; connectedAt = 0; pending = []; localEndpoint = "";
    render("idle"); renderRecent(); renderStats();
    if (reason) showError(reason.message, reason.cause); else showError("");
}
setup.onchange = e => { if (e.target.name === "transport" || e.target.name === "framing") { showError(""); render("idle"); } };
setup.onsubmit = e => {
    e.preventDefault();
    if (socket) return stop(null);
    showError("");
    const profile = Object.fromEntries(new FormData(setup));
    for (const key of ["framing", "bind", "target", "xml", "participant", "writer", "reader"]) {
        const relevant = key === "framing" ? profile.transport === "tcp" : key === "bind" ? profile.transport === "udp" : key === "target" ? profile.transport !== "dds" : profile.transport === "dds";
        if (!relevant) delete profile[key];
    }
    if (profile.transport === "tcp" && selectedAdapterIp() !== "0.0.0.0") {
        profile.bind = `${selectedAdapterIp()}:0`;
    }
    const current = new WebSocket("ws://" + location.host + "/session");
    socket = current;
    peerLabel = transportName() === "dds" ? profile.writer : profile.target;
    render("busy");
    current.onopen = () => current.send(JSON.stringify(profile));
    current.onclose = () => { if (current === socket) stop({ message: labels.lost, cause: "" }); };
    current.onmessage = ev => {
        if (current !== socket) return;
        const data = JSON.parse(ev.data);
        if (data.ready) {
            connectedAt = Date.now();
            localEndpoint = data.local || `${selectedAdapterIp()}:0`;
            Object.assign(totals, { tx: 0, txb: 0, rx: 0, rxb: 0 });
            remember(profile); render("active", data.local); renderRecent();
        } else if (data.sample) {
            const s = data.sample;
            const src = splitHostPort(s.source);
            const dst = splitHostPort(localEndpoint);
            enqueue({
                dir: "rx", transport: transportName(), framing: framingName(), adapter: selectedAdapterLabel(),
                srcIp: src.ip, srcPort: src.port, dstIp: dst.ip, dstPort: dst.port,
                millis: s.millis, peer: s.source, text: s.text, hex: s.hex, size: s.size,
            });
        } else if (data.status) {
            // Notices only: the session is still running and no send is being answered.
            if (data.status.state === "warning") showError(`${labels.adapterWarning} (${data.status.detail})`, explain(data.status.detail));
        } else if (data.error) {
            const raw = Object.hasOwn(labels, data.error) ? labels[data.error] : data.error;
            stop({ message: `${labels.failed} (${raw})`, cause: explain(data.error) });
        } else {
            const item = pending.shift();
            if (data.sent && item) {
                totals.tx++; totals.txb += data.size;
                const src = splitHostPort(localEndpoint);
                const dst = splitHostPort(item.to || peerLabel);
                enqueue({
                    dir: "tx", transport: transportName(), framing: framingName(), adapter: selectedAdapterLabel(),
                    srcIp: src.ip, srcPort: src.port, dstIp: dst.ip, dstPort: dst.port,
                    millis: item.at, peer: item.to || peerLabel, text: item.text, hex: toHex(item.bytes), size: data.size, spans: item.spans,
                });
            }
            if (data.rejected) {
                if (item) enqueue({ dir: "err", transport: transportName(), srcIp: "127.0.0.1", srcPort: 0, dstIp: "127.0.0.1", dstPort: 0, millis: item.at, peer: item.to || peerLabel, text: item.text, hex: toHex(item.bytes), size: item.bytes.length });
                stopRepeat(); showError(`${labels.sendError} (${data.rejected})`, explain(data.rejected));
            }
        }
    };
};

// ---- Compose & Send -----------------------------------------------------

function composeError(msg) {
    const box = byId("compose-error"); box.hidden = !msg; box.textContent = msg || "";
}
function transmit(mode, text, toOverride, spans) {
    if (!socket || pending.length >= MAX_IN_FLIGHT) return false;
    const effMode = mode === "form" ? "json" : mode;
    let bytes, command, displayText = text;
    if (effMode === "hex" || effMode === "builder") {
        let base = effMode === "builder" ? assembleBuilder().bytes : parseHex(text);
        if (!base || !base.length) return composeError(labels.hexInvalid), false;
        if (byId("ck-auto").checked) {
            const ck = computeChecksum(base, byId("ck-algo").value);
            base = new Uint8Array([...base, ...ck]);
        }
        bytes = base;
        command = { hex: toHex(bytes) };
        displayText = decoder.decode(bytes);
    } else {
        if (effMode === "json" || transportName() === "dds") {
            const parsed = tryParseJson(text);
            if (!parsed.ok) return composeError(labels.jsonInvalid), false;
            text = JSON.stringify(parsed.value);
            displayText = text;
        }
        bytes = encoder.encode(text);
        command = { text };
    }
    if (transportName() === "tcp" && framingName() === "lf" && bytes.includes(10)) return composeError(labels.newline), false;
    if (bytes.length > 65507) return composeError(labels.tooLarge), false;
    const to = toOverride ?? (transportName() === "udp" ? byId("udp-to").value.trim() : "");
    if (to) command.to = to;
    composeError("");
    pending.push({ mode: effMode, text: displayText, bytes, to, spans, at: Date.now() });
    socket.send(JSON.stringify(command));
    if (recording && !scRunning) recordTx(effMode === "builder" ? "hex" : effMode, effMode === "builder" ? toHex(bytes) : text, to);
    return true;
}

function submit() {
    if (send.disabled) return;
    const m = sendMode();
    if (m === "hex") {
        if (!byId("hex-in").value.trim()) return;
        if (transmit("hex", byId("hex-in").value)) rememberSent("hex", byId("hex-in").value.trim());
    } else if (m === "builder") {
        const built = assembleBuilder();
        if (!built.bytes.length) return;
        if (transmit("builder", toHex(built.bytes), undefined, built.spans)) rememberSent("hex", toHex(built.bytes));
    } else {
        if (!input.value) return;
        if (transmit(m, input.value)) rememberSent(m === "form" ? "json" : m, input.value);
    }
}

byId("compose").onsubmit = e => { e.preventDefault(); submit(); };
input.onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
byId("hex-in").onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
input.oninput = () => { updateByteAndMtu(); if (!byId("compose-error").hidden) composeError(""); };
for (const radio of document.querySelectorAll("input[name=mode], input[name=decktab]")) {
    radio.onchange = () => { composeError(""); render(socket ? "active" : "idle"); };
}
byId("json-format").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value, null, 2); updateByteAndMtu(); } };
byId("json-minify").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value); updateByteAndMtu(); } };

// ---- Repeat -------------------------------------------------------------

function stopRepeat() {
    clearInterval(repeatTimer); repeatTimer = 0;
    const go = byId("repeat-go"); go.textContent = labels.repeatStart; go.classList.remove("on"); go.disabled = !socket;
    byId("repeat-state").textContent = "";
}
byId("repeat-go").onclick = () => {
    if (repeatTimer) return stopRepeat();
    const interval = Math.max(20, Number(byId("interval").value) || 1000);
    repeatLeft = Math.max(0, Number(byId("times").value) || 0);
    const mode = sendMode();
    const payload = mode === "hex" ? byId("hex-in").value : mode === "builder" ? toHex(assembleBuilder().bytes) : input.value;
    if (!payload) return composeError(labels.message);
    if (!transmit(mode, payload)) return;
    rememberSent(mode === "form" ? "json" : mode === "builder" ? "hex" : mode, payload);
    if (repeatLeft === 1) return;
    let sentCount = 1;
    const go = byId("repeat-go"); go.textContent = labels.repeatStop; go.classList.add("on");
    repeatTimer = setInterval(() => {
        if (transmit(mode, payload)) sentCount++;
        byId("repeat-state").textContent = group(sentCount) + (repeatLeft ? "/" + group(repeatLeft) : "");
        if (repeatLeft && sentCount >= repeatLeft) stopRepeat();
    }, interval);
};

// ---- Visual Scenario Builder · Runner · Recorder ------------------------

const DEFAULT_SCENARIO = {
    name: "루프백 기본 검증",
    steps: [
        { kind: "send", mode: "text", payload: "PING_01", to: "" },
        { kind: "expect", match: "text", pattern: "PING_01", timeout: 1500 },
        { kind: "delay", ms: 150 },
        { kind: "send", mode: "json", payload: '{"id":7,"name":"신호","active":true}', to: "" },
        { kind: "expect", match: "text", pattern: '"active":true', timeout: 1500 },
    ],
};
let scenarios = store.get("horai-scenarios", [DEFAULT_SCENARIO]);
if (!Array.isArray(scenarios) || !scenarios.length) scenarios = [structuredClone(DEFAULT_SCENARIO)];
let activeScenarioIdx = 0, scSteps = structuredClone(scenarios[0].steps), scStatuses = [];
let scRunning = false, scPaused = false, scAbort = false, recording = false, lastRecAt = 0;

function renderScenarioSelect() {
    const sel = byId("sc-select");
    sel.replaceChildren(...scenarios.map((s, i) => new Option(s.name, String(i))));
    sel.value = String(activeScenarioIdx);
    byId("sc-name").value = scenarios[activeScenarioIdx]?.name || "새 시나리오";
}
const scDrag = { from: null };
function moveScenarioStep(from, to) {
    const [moved] = scSteps.splice(from, 1);
    scSteps.splice(to, 0, moved);
    if (scStatuses.length) {
        const [ms] = scStatuses.splice(from, 1);
        scStatuses.splice(to, 0, ms);
    }
    renderScenarioSteps();
}

function renderScenarioSteps() {
    byId("sc-count").textContent = String(scSteps.length);
    const list = byId("sc-steps"); list.replaceChildren();
    scSteps.forEach((step, idx) => {
        const st = scStatuses[idx] || { state: "idle", label: "대기" };
        const li = document.createElement("li"); li.className = "sc-step"; li.dataset.kind = step.kind; li.dataset.st = st.state;
        const grip = makeDragGrip(idx, scSteps, moveScenarioStep);
        const main = document.createElement("div"); main.className = "sc-step-main";

        const head = document.createElement("div"); head.className = "sc-step-head";
        const kindLabel = step.kind === "send" ? "송신" : step.kind === "delay" ? "대기" : step.kind === "expect" ? "수신 기대" : "반복";
        head.innerHTML = `<span class="sc-idx">#${idx + 1}</span><span class="sc-kind">${kindLabel}</span>`;
        const badge = document.createElement("span"); badge.className = "sc-badge " + st.state; badge.textContent = st.label;
        const del = document.createElement("button"); del.type = "button"; del.className = "btn-del"; del.textContent = "×"; del.title = "삭제";
        del.onclick = () => { scSteps.splice(idx, 1); scStatuses.splice(idx, 1); renderScenarioSteps(); };
        head.append(badge, del);

        const row = document.createElement("div"); row.className = "sc-step-row";
        if (step.kind === "send") {
            const msel = document.createElement("select");
            for (const m of ["text", "json", "hex"]) msel.append(new Option(m.toUpperCase(), m));
            msel.value = step.mode || "text"; msel.onchange = () => { step.mode = msel.value; };
            const pin = document.createElement("input"); pin.className = "grow"; pin.value = step.payload || "";
            pin.oninput = () => { step.payload = pin.value; };
            row.append(msel, pin);
        } else if (step.kind === "delay") {
            const din = document.createElement("input"); din.type = "number"; din.className = "num"; din.value = String(step.ms || 200);
            din.oninput = () => { step.ms = Math.max(10, Number(din.value) || 100); };
            const u = document.createElement("span"); u.textContent = "ms 대기";
            row.append(din, u);
        } else if (step.kind === "expect") {
            const esel = document.createElement("select"); esel.append(new Option("포함 문자열", "text"), new Option("HEX 포함", "hex"));
            esel.value = step.match || "text"; esel.onchange = () => { step.match = esel.value; };
            const pat = document.createElement("input"); pat.className = "grow"; pat.value = step.pattern || "";
            pat.oninput = () => { step.pattern = pat.value; };
            const tout = document.createElement("input"); tout.type = "number"; tout.className = "num"; tout.value = String(step.timeout || 1500);
            tout.oninput = () => { step.timeout = Math.max(100, Number(tout.value) || 1500); };
            const u = document.createElement("span"); u.textContent = "ms";
            row.append(esel, pat, tout, u);
        } else {
            const cin = document.createElement("input"); cin.type = "number"; cin.className = "num"; cin.value = String(step.count || 2);
            cin.oninput = () => { step.count = Math.max(1, Number(cin.value) || 1); };
            const u = document.createElement("span"); u.textContent = "회 반복";
            row.append(cin, u);
        }
        main.append(head, row);
        li.append(grip, main);
        wireDragRow(li, idx, scDrag, moveScenarioStep);
        list.append(li);
    });
}

byId("sc-menu-btn").onclick = e => {
    e.stopPropagation();
    const open = byId("sc-menu").hidden;
    byId("sc-menu").hidden = !open;
    byId("sc-menu-btn").setAttribute("aria-expanded", String(open));
};
document.addEventListener("click", e => {
    if (!byId("sc-menu").hidden && !e.target.closest(".sc-menu-anchor")) {
        byId("sc-menu").hidden = true;
        byId("sc-menu-btn").setAttribute("aria-expanded", "false");
    }
});
function setRecording(on) {
    recording = on; lastRecAt = Date.now();
    for (const id of ["sc-rec", "rec-quick"]) { const b = byId(id); b.setAttribute("aria-pressed", String(on)); b.textContent = on ? "● 녹화 중" : "● 녹화"; }
}
function recordTx(mode, payload, to) {
    const now = Date.now();
    if (scSteps.length && now - lastRecAt > 400) scSteps.push({ kind: "delay", ms: Math.min(5000, now - lastRecAt) });
    lastRecAt = now; scSteps.push({ kind: "send", mode, payload, to: to || "" }); renderScenarioSteps();
}
function recordRx(entry) {
    lastRecAt = Date.now(); scSteps.push({ kind: "expect", match: "text", pattern: entry.text.slice(0, 64), timeout: 1500 }); renderScenarioSteps();
}
for (const id of ["sc-rec", "rec-quick"]) byId(id).onclick = () => setRecording(!recording);
for (const btn of document.querySelectorAll(".sc-addbar [data-add]")) {
    btn.onclick = () => {
        const k = btn.dataset.add;
        scSteps.push(k === "send" ? { kind: k, mode: "text", payload: "PING", to: "" } : k === "delay" ? { kind: k, ms: 200 } : k === "expect" ? { kind: k, match: "text", pattern: "echo", timeout: 1500 } : { kind: "loop", count: 2 });
        renderScenarioSteps();
    };
}
byId("sc-select").onchange = e => { activeScenarioIdx = Number(e.target.value) || 0; scSteps = structuredClone(scenarios[activeScenarioIdx].steps); scStatuses = []; byId("sc-name").value = scenarios[activeScenarioIdx].name; renderScenarioSteps(); };
byId("sc-save").onclick = () => {
    const name = byId("sc-name").value.trim() || "시나리오";
    const idx = scenarios.findIndex(s => s.name === name);
    const payload = { name, steps: structuredClone(scSteps) };
    if (idx >= 0) { scenarios[idx] = payload; activeScenarioIdx = idx; } else { scenarios.push(payload); activeScenarioIdx = scenarios.length - 1; }
    store.set("horai-scenarios", scenarios); renderScenarioSelect(); byId("sc-summary").textContent = "저장됨 (" + name + ")";
    byId("sc-menu").hidden = true;
};
byId("sc-export").onclick = () => {
    const blob = new Blob([JSON.stringify({ name: byId("sc-name").value.trim() || "scenario", steps: scSteps }, null, 2)], { type: "application/json" });
    const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "horai-scenario-" + new Date().toISOString().replace(/[:.]/g, "-") + ".json"; a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 3000);
    byId("sc-menu").hidden = true;
};
byId("sc-import").onchange = async e => {
    const f = e.target.files?.[0]; if (!f) return;
    const p = tryParseJson(await f.text());
    if (p.ok && Array.isArray(p.value?.steps)) {
        scenarios.push({ name: p.value.name || f.name, steps: p.value.steps });
        activeScenarioIdx = scenarios.length - 1; scSteps = structuredClone(p.value.steps); scStatuses = [];
        store.set("horai-scenarios", scenarios); renderScenarioSelect(); renderScenarioSteps();
    }
    byId("sc-menu").hidden = true;
};
function stopScenario() {
    scAbort = true; scPaused = false; scRunning = false; expectWaiter = null;
    byId("sc-run").disabled = false;
    byId("sc-pause").hidden = true; byId("sc-pause").disabled = true; byId("sc-pause").textContent = "일시정지";
    byId("sc-stop").hidden = true; byId("sc-stop").disabled = true;
}
byId("sc-stop").onclick = () => { stopScenario(); byId("sc-summary").textContent = "중지됨"; };
byId("sc-pause").onclick = () => { scPaused = !scPaused; byId("sc-pause").textContent = scPaused ? "재개" : "일시정지"; };
const waitMs = ms => new Promise(r => { const s = performance.now(); const tick = () => { if (scAbort || (!scPaused && performance.now() - s >= ms)) return r(); setTimeout(tick, 25); }; tick(); });
const waitForExpect = step => new Promise(resolve => {
    const t0 = performance.now(), pat = (step.pattern || "").toLowerCase();
    const timer = setTimeout(() => { expectWaiter = null; resolve({ ok: false, ms: Math.round(performance.now() - t0), reason: "타임아웃" }); }, step.timeout || 1500);
    expectWaiter = entry => {
        const hay = (step.match === "hex" ? entry.hex : entry.text).toLowerCase();
        if (!pat || hay.includes(pat)) { clearTimeout(timer); expectWaiter = null; resolve({ ok: true, ms: Math.round(performance.now() - t0) }); }
    };
});
byId("sc-run").onclick = async () => {
    if (scRunning || !socket) return;
    scRunning = true; scPaused = false; scAbort = false;
    scStatuses = scSteps.map(() => ({ state: "idle", label: "대기" }));
    byId("sc-run").disabled = true;
    byId("sc-pause").hidden = false; byId("sc-pause").disabled = false;
    byId("sc-stop").hidden = false; byId("sc-stop").disabled = false;
    const sum = byId("sc-summary"); sum.className = "sc-summary"; sum.textContent = "실행 중…"; renderScenarioSteps();
    const tStart = performance.now(); let passed = 0, failed = 0; const loopLeft = new Map();
    for (let i = 0; i < scSteps.length && !scAbort; i++) {
        while (scPaused && !scAbort) await waitMs(40);
        if (scAbort) break;
        const step = scSteps[i], s0 = performance.now();
        scStatuses[i] = { state: "running", label: "실행 중" }; renderScenarioSteps();
        if (step.kind === "send") {
            const ok = transmit(step.mode || "text", step.payload || "", step.to || "");
            scStatuses[i] = ok ? { state: "pass", label: `통과 ${Math.round(performance.now() - s0)}ms` } : { state: "fail", label: "송신 실패" };
            ok ? passed++ : failed++; if (!ok) break;
        } else if (step.kind === "delay") {
            await waitMs(step.ms || 200);
            scStatuses[i] = { state: "pass", label: `${Math.round(performance.now() - s0)}ms` }; passed++;
        } else if (step.kind === "expect") {
            const res = await waitForExpect(step);
            scStatuses[i] = res.ok ? { state: "pass", label: `통과 ${res.ms}ms` } : { state: "fail", label: res.reason };
            res.ok ? passed++ : failed++; if (!res.ok) break;
        } else {
            const left = loopLeft.has(i) ? loopLeft.get(i) : Math.max(1, step.count || 2) - 1;
            if (left > 0) { loopLeft.set(i, left - 1); i = -1; continue; }
            scStatuses[i] = { state: "pass", label: `${step.count || 2}회 완료` }; passed++;
        }
        renderScenarioSteps();
    }
    if (!scAbort) {
        sum.className = "sc-summary " + (failed ? "fail" : "pass");
        sum.textContent = `${failed ? "실패" : "완료"} · ${passed} 통과 / ${failed} 실패 (${Math.round(performance.now() - tStart)} ms)`;
    }
    stopScenario();
};

byId("error-close").onclick = () => showError("");

// ---- Keyboard, Theme, Splitters -----------------------------------------

document.addEventListener("keydown", e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName);
    if ((e.key === "/" && (e.ctrlKey || e.metaKey)) || (e.key === "/" && !typing)) {
        e.preventDefault(); byId("query").focus(); byId("query").select();
    }
    if (e.key === "Escape") {
        if (!byId("tour-layer").hidden) { closeTour(); return; }
        byId("expr-pop").hidden = true;
        if (document.activeElement === byId("query")) { byId("query").value = ""; updateDisplayFilter(); byId("query").blur(); }
    }
});
byId("theme").onclick = () => {
    const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next; localStorage.setItem("horai-theme", next);
};

const bench = byId("bench"), side = byId("side"), split = byId("split");
const clampSide = v => Math.min(Math.max(v, 340), Math.min(760, bench.clientWidth - 360));
const setSide = (w, save) => { const c = clampSide(w); bench.style.setProperty("--side", c + "px"); if (save) localStorage.setItem("horai-side", String(c)); };
if (Number(readPref("horai-side"))) setSide(Number(readPref("horai-side")), false);
split.onpointerdown = e => { split.setPointerCapture(e.pointerId); split.classList.add("drag"); document.body.style.userSelect = "none"; };
split.onpointermove = e => { if (split.classList.contains("drag")) setSide(bench.getBoundingClientRect().right - e.clientX, false); };
split.onpointerup = e => { split.classList.remove("drag"); document.body.style.userSelect = ""; setSide(bench.getBoundingClientRect().right - e.clientX, true); };
split.ondblclick = () => { localStorage.removeItem("horai-side"); localStorage.removeItem("sf-side"); bench.style.removeProperty("--side"); };

const splitH = byId("split-h"), composer = byId("composer");
const clampGen = v => Math.min(Math.max(v, 220), Math.max(250, side.clientHeight - 190));
const setGenHeight = (h, save) => { const c = clampGen(h); side.style.setProperty("--gen-h", c + "px"); if (save) localStorage.setItem("horai-gen-h", String(c)); };
if (Number(readPref("horai-gen-h"))) setGenHeight(Number(readPref("horai-gen-h")), false);
splitH.onpointerdown = e => { splitH.setPointerCapture(e.pointerId); splitH.classList.add("drag"); document.body.style.userSelect = "none"; };
splitH.onpointermove = e => { if (splitH.classList.contains("drag")) setGenHeight(e.clientY - side.getBoundingClientRect().top, false); };
splitH.onpointerup = e => { splitH.classList.remove("drag"); document.body.style.userSelect = ""; setGenHeight(e.clientY - side.getBoundingClientRect().top, true); };
splitH.ondblclick = () => { localStorage.removeItem("horai-gen-h"); localStorage.removeItem("sf-gen-h"); side.style.removeProperty("--gen-h"); };

// ---- Sliding Segmented Thumbs & Options Drawer --------------------------

function setOptsOpen(open) {
    byId("opts-drawer").hidden = !open;
    byId("opts-toggle").setAttribute("aria-expanded", String(open));
    requestAnimationFrame(updateAllSegThumbs);
}
byId("opts-toggle").onclick = () => setOptsOpen(byId("opts-drawer").hidden);

function updateSegThumb(seg) {
    const checked = seg.querySelector("input:checked");
    if (!checked || seg.offsetParent === null) return;
    let thumb = seg.querySelector(".seg-thumb");
    if (!thumb) {
        thumb = document.createElement("span");
        thumb.className = "seg-thumb";
        seg.prepend(thumb);
        seg.classList.add("has-thumb");
    }
    const lbl = checked.closest("label");
    if (!lbl || lbl.hidden) return;
    thumb.style.width = lbl.offsetWidth + "px";
    thumb.style.transform = `translateX(${lbl.offsetLeft}px)`;
}
function updateAllSegThumbs() {
    for (const seg of document.querySelectorAll(".seg")) updateSegThumb(seg);
}
window.addEventListener("resize", () => { updateAllSegThumbs(); if (!byId("tour-layer").hidden) positionTour(); });
document.addEventListener("change", e => {
    const seg = e.target.closest?.(".seg");
    if (seg) requestAnimationFrame(updateAllSegThumbs);
});

// ---- Interactive Step-by-Step Spotlight Tutorial Tour -------------------

const TOUR_KEY = "horai-tour-dismissed";
const TOUR_STEPS = [
    {
        sel: "#profile",
        title: "HORAI 커맨드 바 · 프로토콜 & 어댑터",
        desc: "TCP / UDP / DDS 프로토콜을 전환하고 호스트 NIC 어댑터와 대상 주소를 지정해 바로 연결합니다. 우측 설정 버튼으로 프레이밍·DDS XML·최근 연결을 펼칠 수 있습니다.",
    },
    {
        sel: "#filter-wrap",
        title: "실시간 스트림 & Wireshark 디스플레이 필터",
        desc: "수신(녹색)·송신(앰버) 프레임을 실시간 추적합니다. Ctrl+/ 단축키와 Expression 도우미로 tcp && frame.len > 20 같은 Wireshark 필터를 즉시 적용할 수 있습니다.",
    },
    {
        sel: "#composer",
        title: "신호 송신기 & ComAnalyzer 패킷 빌더",
        desc: "텍스트·JSON은 물론 HEX↔ASCII 양방향 동기화, 제어문자/정수 블록 패킷 빌더, Sum8·XOR·CRC16 체크섬 자동 계산 및 삽입을 지원합니다.",
    },
    {
        sel: "#deck-tabs",
        title: "시나리오 빌더 · 자동 실행 · 실시간 녹화",
        desc: "시나리오 탭에서 송신·대기·수신 기대·반복 스텝을 시각적으로 구성해 자동 실행하고, 상단 ● 녹화 버튼으로 수동 송수신 흐름을 바로 기록·저장할 수 있습니다.",
    },
    {
        sel: "#inspector",
        title: "Wireshark 패킷 디섹터 & 바이트 하이라이트",
        desc: "스트림에서 프레임을 클릭하면 Frame / IPv4 / TCP·UDP / Payload 트리가 펼쳐집니다. 트리 필드를 클릭하면 하단 HEX+ASCII의 정확한 바이트 범위가 연동 하이라이트됩니다.",
    },
];

let tourIdx = 0;

function positionTour() {
    const step = TOUR_STEPS[tourIdx];
    const target = document.querySelector(step.sel);
    if (!target) return;
    const rect = target.getBoundingClientRect();
    const pad = 6;
    const spot = byId("tour-spot");
    const sx = Math.max(4, rect.left - pad);
    const sy = Math.max(4, rect.top - pad);
    const sw = Math.min(window.innerWidth - 8, rect.width + pad * 2);
    const sh = Math.min(window.innerHeight - 8, rect.height + pad * 2);
    spot.style.width = sw + "px";
    spot.style.height = sh + "px";
    spot.style.transform = `translate3d(${sx}px, ${sy}px, 0)`;

    const card = byId("tour-card");
    const cw = card.offsetWidth || 340;
    const ch = card.offsetHeight || 160;
    let cx = Math.min(Math.max(12, sx), window.innerWidth - cw - 12);
    let cy = sy + sh + 12;
    if (cy + ch > window.innerHeight - 12) cy = Math.max(12, sy - ch - 12);
    card.style.transform = `translate3d(${cx}px, ${cy}px, 0)`;
}

function renderTourStep() {
    const step = TOUR_STEPS[tourIdx];
    byId("tour-step-badge").textContent = `${tourIdx + 1} / ${TOUR_STEPS.length}`;
    byId("tour-title").textContent = step.title;
    byId("tour-desc").textContent = step.desc;
    byId("tour-prev").disabled = tourIdx === 0;
    byId("tour-next").textContent = tourIdx === TOUR_STEPS.length - 1 ? "완료" : "다음";
    requestAnimationFrame(positionTour);
}

function openTour(startAt = 0) {
    tourIdx = startAt;
    byId("tour-dont-show").checked = readPref(TOUR_KEY) === "1";
    byId("tour-layer").hidden = false;
    renderTourStep();
}

function closeTour() {
    if (byId("tour-dont-show").checked) localStorage.setItem(TOUR_KEY, "1");
    else { localStorage.removeItem(TOUR_KEY); localStorage.removeItem("sf-tour-dismissed"); }
    byId("tour-layer").hidden = true;
}

byId("help-tour").onclick = () => openTour(0);
byId("tour-close").onclick = closeTour;
byId("tour-prev").onclick = () => { if (tourIdx > 0) { tourIdx--; renderTourStep(); } };
byId("tour-next").onclick = () => { if (tourIdx < TOUR_STEPS.length - 1) { tourIdx++; renderTourStep(); } else closeTour(); };
byId("tour-dont-show").onchange = e => {
    if (e.target.checked) localStorage.setItem(TOUR_KEY, "1");
    else { localStorage.removeItem(TOUR_KEY); localStorage.removeItem("sf-tour-dismissed"); }
};

// Boot
loadInterfaces();
applyDdsSchema(parseDdsXml(SAMPLE_DDS_XML, "샘플 스키마"));
renderBuilderBlocks();
renderScenarioSelect();
renderScenarioSteps();
render("idle");
renderSaved();
renderRecent();
renderStats();
updatePause();
renderInspector(null);
requestAnimationFrame(updateAllSegThumbs);
if (readPref(TOUR_KEY) !== "1") setTimeout(() => openTour(0), 220);
