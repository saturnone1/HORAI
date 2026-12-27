"use strict";

// The browser UI. Everything it knows about packets, filters, frames, schemas and scenarios comes
// from /api/v1; this file only shows it and turns clicks into requests.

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
const ENDED_SESSIONS_SHOWN = 5;
const encoder = new TextEncoder();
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

/// The session on screen, or null. It stays there after it ended.
let view = null;
/// The session on screen is running.
let live = false;
/// This tab opened it, so disconnecting ends it. Otherwise it only stops watching.
let own = false;
let busy = false;
/// We asked for the end that is about to be reported.
let stopping = false;
let stream = null;
/// Everything up to this record was cleared from the screen.
let clearedAt = 0;
let lastSeq = 0;
let warnedSeq = 0;
let filterText = "";
let inFlight = 0;
let unseen = 0;
let paused = false;
let held = [];
let queue = [];
let frame = 0;
let connectedAt = 0;
let localAddress = null;
let selectedRow = null;
let selectedSeq = 0;
const sparkBuckets = new Array(16).fill(0);
let repeatTimer = 0;

// ---- API ----------------------------------------------------------------

/// Resolves to the answer, or throws an Error with the code, field and details of the server.
async function api(method, path, body) {
    let res;
    try {
        res = await fetch("/api/v1" + path, { method, body: typeof body === "object" ? JSON.stringify(body) : body });
    } catch { throw Object.assign(new Error(labels.lost), { code: "network" }); }
    if (res.status === 204) return null;
    const value = await res.json();
    if (!res.ok) throw Object.assign(new Error(value.message), value);
    return value;
}
const sessionPath = (rest = "", id = view) => "/sessions/" + encodeURIComponent(id) + rest;
const pause = ms => new Promise(done => setTimeout(done, ms));
function debounce(ms, act) {
    let timer = 0;
    return () => { clearTimeout(timer); timer = setTimeout(act, ms); };
}
/// Runs `ask` and hands the answer to `show` unless a newer question was asked meanwhile.
function latest(ask, show) {
    let turn = 0;
    return async (...args) => {
        const mine = ++turn;
        const answer = await ask(...args).catch(error => ({ error }));
        if (mine === turn) show(answer, ...args);
    };
}

// ---- helpers ------------------------------------------------------------

const transportName = () => setup.elements.transport.value;
const framingName = () => document.querySelector("input[name=framing]:checked")?.value || "lf";
const sendMode = () => document.querySelector("input[name=mode]:checked")?.value || "text";
const viewMode = () => document.querySelector("input[name=view]:checked")?.value || "text";
const deckTab = () => document.querySelector("input[name=decktab]:checked")?.value || "gen";
const selectedAdapterIp = () => byId("adapter-select")?.value || "0.0.0.0";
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
const toHex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(" ");
/// Bytes of the "48 65" form the server uses.
const hexBytes = hex => (hex ? hex.split(" ").map(pair => parseInt(pair, 16)) : []);
const printable = b => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".");
function tryParseJson(text) {
    try { return { ok: true, value: JSON.parse(text) }; } catch { return { ok: false, value: null }; }
}
const portOf = address => Number(address.slice(address.lastIndexOf(":") + 1)) || 0;
const idleOrActive = () => render(live ? "active" : "idle", live ? localAddress : null);

// ---- Network adapters ---------------------------------------------------

async function loadInterfaces() {
    try {
        const list = await api("GET", "/interfaces");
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
        bindInput.value = `${ip}:${portOf(bindInput.value)}`;
    }
};

// ---- HEX <-> ASCII and packet builder -----------------------------------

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

/// The HEX or builder input as the server sees it: `{size, hex, spans, checksum}` or `{error}`.
let preview = { size: 0, hex: "", spans: [], checksum: "" };

function binaryRequest(withChecksum = byId("ck-auto").checked) {
    const request = sendMode() === "hex" ? { hex: byId("hex-in").value } : { blocks: builderBlocks };
    if (withChecksum) request.checksum = byId("ck-algo").value;
    return request;
}
const isBinary = () => ["hex", "builder"].includes(sendMode());

const refreshPreview = latest(async () => {
    if (!isBinary() || (sendMode() === "hex" && !byId("hex-in").value.trim())) {
        return { size: 0, hex: "", spans: [], checksum: "" };
    }
    const request = binaryRequest(false);
    const [packet, sums] = await Promise.all([
        api("POST", "/packets/build", request),
        api("POST", "/packets/checksum", { ...request, algorithm: byId("ck-algo").value }),
    ]);
    return { ...packet, checksum: sums.checksums[0].hex };
}, answer => {
    const failed = answer.error;
    preview = failed ? { size: 0, hex: "", spans: [], checksum: "", failed } : answer;
    const bytes = hexBytes(preview.hex);
    byId("ck-val").textContent = preview.checksum.toUpperCase() || "–";
    if (sendMode() === "hex") {
        // The field being typed in is left alone.
        if (!failed && document.activeElement !== byId("ascii-in")) byId("ascii-in").value = bytes.map(printable).join("");
        renderCtrlPreview(bytes);
    } else if (sendMode() === "builder") {
        const cells = byId("builder-blocks").querySelectorAll(".b-hex");
        cells.forEach((cell, i) => {
            const span = preview.spans[i];
            cell.textContent = span ? toHex(bytes.slice(span.offset, span.offset + span.len)) : "";
        });
        const box = byId("builder-preview");
        if (failed) box.textContent = `블록 ${(failed.details?.block ?? 0) + 1}: ${failed.message}`;
        else {
            const full = byId("ck-auto").checked ? [preview.hex, preview.checksum].filter(Boolean).join(" ") : preview.hex;
            const hex = document.createElement("b"); hex.textContent = full || "(비어 있음)";
            box.replaceChildren(`조립 프레임 (${hexBytes(full).length} B): `, hex);
        }
    }
    updateByteAndMtu();
});
const previewSoon = debounce(60, refreshPreview);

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
            inp.oninput = () => { b.val = inp.value; previewSoon(); };
            li.append(sel, inp);
        } else if (b.kind === "hex") {
            const inp = document.createElement("input");
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "HEX (예: ff 00)";
            inp.oninput = () => { b.val = inp.value; previewSoon(); };
            li.append(inp);
        } else {
            const inp = document.createElement("input");
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "ASCII/UTF-8 문자열";
            inp.oninput = () => { b.val = inp.value; previewSoon(); };
            li.append(inp);
        }
        const hexSpan = document.createElement("span");
        hexSpan.className = "b-hex";
        const del = document.createElement("button");
        del.type = "button"; del.className = "btn-del"; del.textContent = "×"; del.title = "삭제";
        del.onclick = () => { builderBlocks.splice(idx, 1); renderBuilderBlocks(); };
        li.append(hexSpan, del);
        wireDragRow(li, idx, builderDrag, moveBuilderBlock);
        list.append(li);
    });
    refreshPreview();
}

byId("hex-in").oninput = previewSoon;
byId("ascii-in").oninput = () => { byId("hex-in").value = toHex(encoder.encode(byId("ascii-in").value)); previewSoon(); };
byId("ck-algo").onchange = refreshPreview;
byId("ck-auto").onchange = refreshPreview;
byId("ck-insert").onclick = async () => {
    await refreshPreview();
    if (!preview.checksum) return;
    if (sendMode() === "hex") {
        byId("hex-in").value = preview.hex + " " + preview.checksum;
        refreshPreview();
    } else {
        builderBlocks.push({ kind: "hex", val: preview.checksum, label: byId("ck-algo").value.toUpperCase() });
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

// ---- Display filter -----------------------------------------------------

const checkFilter = latest(text => api("GET", "/filters/check?filter=" + encodeURIComponent(text)), (answer, text) => {
    const error = answer?.error;
    const wrap = byId("filter-wrap"), errEl = byId("filter-err");
    wrap.classList.toggle("valid", !!text && !error);
    wrap.classList.toggle("invalid", !!error);
    errEl.hidden = !error;
    errEl.textContent = error ? error.message : "";
    errEl.title = error?.details ? `${error.details.position + 1}번째 글자` : "";
    // While the expression is incomplete the last valid one stays in effect.
    if (error || text === filterText) return;
    filterText = text;
    if (view) openStream();
});
function updateDisplayFilter() {
    const text = byId("query").value.trim();
    byId("filter-clear").hidden = !text;
    checkFilter(text);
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

// ---- Dissector and byte highlight ---------------------------------------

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

function clearInspector() {
    selectedSeq = 0;
    for (const id of ["insp-copy-text", "insp-copy-hex", "insp-load"]) byId(id).disabled = true;
    byId("insp-meta").textContent = "";
    showInspectorText(labels.inspectorEmpty);
    byId("sb-field").textContent = "트리 필드 클릭 시 HEX 바이트 범위 하이라이트";
}
function showInspectorText(text) {
    const p = document.createElement("p");
    p.className = "insp-empty";
    p.textContent = text;
    byId("insp-body").replaceChildren(p);
}

function treeNode(node, open) {
    const title = node.value === null ? node.name : `${node.name}: ${node.value}`;
    const mark = el => { if (node.range) highlightRange(node.name, node.range.offset, node.range.len, el); };
    if (!node.children) {
        const leaf = document.createElement("div");
        leaf.className = "dt-leaf";
        const s = document.createElement("span"); s.textContent = node.name;
        const b = document.createElement("b"); b.textContent = node.value ?? "";
        leaf.append(s, b);
        leaf.onclick = () => mark(leaf);
        return leaf;
    }
    const det = document.createElement("details");
    det.open = open;
    const sum = document.createElement("summary");
    sum.textContent = title;
    if (node.synthetic && node.name !== "Frame") {
        const tag = document.createElement("i"); tag.className = "synthetic-tag"; tag.textContent = "합성 헤더";
        sum.append(tag);
    }
    sum.onclick = () => mark(sum);
    const kids = document.createElement("div");
    kids.className = "dt-children";
    kids.append(...node.children.map(child => treeNode(child, false)));
    det.append(sum, kids);
    return det;
}

const renderInspector = latest(entry => api("GET", sessionPath(`/frames/${entry.seq}/dissection`)), (packet, entry) => {
    if (entry.dir === "err") {
        byId("insp-meta").textContent = `#${entry.seq} · 송신 거절`;
        return showInspectorText(entry.reason || "미전송");
    }
    byId("insp-meta").textContent = `#${entry.seq} · ${entry.size} B ${entry.transport === "dds" ? "JSON" : "payload"}${packet.synthetic ? " · 헤더 합성" : ""}`;
    if (packet.error) return showInspectorText(packet.error.message);
    const body = byId("insp-body");
    const tree = document.createElement("div");
    tree.className = "dissect-tree";
    tree.append(...packet.layers.map((layer, i) => treeNode(layer, i >= 2 || i === packet.layers.length - 1)));
    const notes = packet.notes.map(text => {
        const p = document.createElement("p"); p.className = "insp-note"; p.textContent = text;
        return p;
    });

    // 8-byte HEX + ASCII grid with per-byte offset data attributes
    const full = hexBytes(packet.hex);
    const grid = document.createElement("div");
    grid.className = "hex-grid";
    for (let i = 0; i < full.length; i += 8) {
        const chunk = full.slice(i, i + 8);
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
            aEl.textContent = printable(b);
            aEl.dataset.bidx = String(bIdx);
            ascSpan.append(aEl);
        });
        line.append(off, hexSpan, ascSpan);
        grid.append(line);
    }
    body.replaceChildren(tree, ...notes, grid);
    highlightRange("Payload", packet.payload.offset, packet.payload.len, null);
});

// ---- DDS schema and field form ------------------------------------------

const SAMPLE_DDS_XML = `<?xml version="1.0" encoding="UTF-8"?>
<dds><types>
  <enum name="ForceIdentifier"><enumerator name="Friend" value="1"/><enumerator name="Hostile" value="2"/><enumerator name="Neutral" value="3"/></enum>
  <enum name="SimulationStatus"><enumerator name="On" value="1"/><enumerator name="Off" value="2"/><enumerator name="Start" value="4"/></enum>
  <struct name="SetScenario"><member name="ScenarioName" type="string"/><member name="ScenarioVersion" type="string"/><member name="DurationSec" type="uint32"/><member name="AutoStart" type="boolean"/></struct>
  <struct name="AirThreatSample"><member name="TrackId" type="uint16"/><member name="Force" type="nonBasic" nonBasicTypeName="ForceIdentifier"/><member name="AltitudeM" type="float64"/><member name="Active" type="boolean"/></struct>
</types><qos_library name="HoraiQos"><qos_profile name="ReliableTelemetry"/><qos_profile name="BestEffortSensor"/></qos_library></dds>`;

let ddsSchema = { types: [], enums: [] };
const NUMERIC = /int|byte|octet|short|long|float|double/i;
const isNumber = f => f.kind === "basic" && NUMERIC.test(f.type) && !f.sequence && f.array_len === null;
const isPlain = f => !f.sequence && f.array_len === null;

let schemaVersion = 0;
async function loadServerSchema({ xml, participant, writer }) {
    const version = ++schemaVersion;
    const schema = await api("GET", "/dds/schema?" + new URLSearchParams({ file: xml, participant, writer }));
    if (version !== schemaVersion) throw new Error("DDS 설정이 변경되었습니다. 다시 연결하세요.");
    if (JSON.stringify(schema) !== JSON.stringify(ddsSchema)) applyDdsSchema(schema);
    else showBinding(schema.resolved_writer);
}

function applyDdsSchema(schema) {
    ddsSchema = schema;
    const fmt = (schema.format || "xml").toUpperCase();
    const warnCount = schema.warnings?.length || 0;
    const warnSuffix = warnCount ? ` · 주의 ${warnCount}건` : "";
    byId("dds-schema-badge").textContent = `${schema.source} [${fmt}] (${schema.types.length}개 타입${warnSuffix})`;
    const option = item => new Option(item.name, item.name);
    byId("dds-type-select").replaceChildren(...schema.types.map(option));
    const binding = schema.resolved_writer;
    const select = byId("dds-type-select");
    select.disabled = !!binding;
    if (binding) select.value = binding.type;
    showBinding(binding, schema.warnings);
    renderDdsFields();
}

function showBinding(binding, warnings = ddsSchema.warnings) {
    const warnText = warnings?.length ? ` · 참고: ${warnings[0]}` : "";
    byId("dds-binding").textContent = binding
        ? `서버 스키마 · ${binding.name} → ${binding.topic} (${binding.type}) · QoS ${binding.qos.reliability} / ${binding.qos.durability}${warnText}`
        : `미리보기 전용 · 연결할 때 서버 스키마(.xml/.idl/.msg)와 Writer 설정을 적용합니다.${warnText}`;
}

/// Shows the selected type with the sample values of the server.
function renderDdsFields() {
    const wrap = byId("dds-fields");
    wrap.replaceChildren();
    const type = ddsSchema.types.find(t => t.name === byId("dds-type-select").value);
    if (!type) {
        if (transportName() === "dds" && sendMode() === "form") {
            input.value = "";
            updateByteAndMtu();
        }
        return;
    }
    for (const f of type.fields) {
        const val = type.sample[f.name] ?? null;
        const field = document.createElement("div");
        field.className = "dds-field";
        const lbl = document.createElement("label");
        lbl.textContent = f.name;
        const small = document.createElement("small");
        small.textContent = f.type;
        lbl.append(small);
        const values = isPlain(f) && f.kind === "enum" && ddsSchema.enums.find(e => e.name === f.type)?.values;
        let ctrl;
        if (values) {
            ctrl = document.createElement("select");
            for (const opt of values) ctrl.append(new Option(`${opt.name} (${opt.value})`, opt.name));
            ctrl.value = val;
        } else if (isPlain(f) && f.type === "boolean") {
            ctrl = document.createElement("select");
            ctrl.append(new Option("true", "true"), new Option("false", "false"));
            ctrl.value = String(val);
        } else {
            ctrl = document.createElement("input");
            ctrl.type = isNumber(f) ? "number" : "text";
            if (isNumber(f)) ctrl.step = "any";
            ctrl.value = typeof val === "object" ? JSON.stringify(val) : String(val);
        }
        ctrl.oninput = ctrl.onchange = syncDdsFormToJson;
        ctrl.disabled = sendMode() !== "form";
        ctrl.field = f;
        ctrl.setAttribute("aria-label", f.name);
        field.append(lbl, ctrl);
        wrap.append(field);
    }
    if (transportName() === "dds" && sendMode() === "form") syncDdsFormToJson();
}

function syncDdsFormToJson() {
    const obj = Object.create(null);
    let valid = true;
    for (const ctrl of byId("dds-fields").querySelectorAll("input, select")) {
        const f = ctrl.field, text = ctrl.value;
        if (isNumber(f)) {
            const n = ctrl.valueAsNumber;
            const ok = Number.isFinite(n) && (!Number.isInteger(n) || Number.isSafeInteger(n));
            ctrl.setCustomValidity(ok ? "" : "정확하게 표현할 수 있는 숫자를 입력하세요.");
            valid &&= ok;
            obj[f.name] = n;
        }
        else if (isPlain(f) && f.type === "boolean") obj[f.name] = text === "true";
        else if (isPlain(f) && f.kind !== "struct" && f.kind !== "unresolved") obj[f.name] = text;
        else { const p = tryParseJson(text); obj[f.name] = p.ok ? p.value : text; }
    }
    input.value = valid && byId("dds-type-select").value ? JSON.stringify(obj) : "";
    if (sendMode() === "form") {
        send.disabled = !live || !input.value;
        byId("send-hint").hidden = !send.disabled;
        byId("send-hint").textContent = !live ? "먼저 연결하세요" : valid ? "타입 없음 · JSON 모드를 사용하세요" : "숫자 필드를 확인하세요";
    }
    updateByteAndMtu();
}

const parseDdsXml = (xml, source) => api("POST", "/dds/schema?source=" + encodeURIComponent(source), xml);
async function previewSchema(xml, name) {
    const version = ++schemaVersion;
    const schema = await parseDdsXml(xml, name);
    if (version === schemaVersion) applyDdsSchema(schema);
}
const loadSampleSchema = () => previewSchema(SAMPLE_DDS_XML, "샘플 스키마").catch(e => showError(e.message));
for (const field of [setup.elements.xml, setup.elements.participant, setup.elements.writer]) field.oninput = () => {
    schemaVersion++;
    byId("dds-binding").textContent = "설정 변경됨 · XML 읽기로 Writer 설정을 확인하세요.";
};
byId("dds-type-select").onchange = renderDdsFields;
byId("dds-reset-fields").onclick = renderDdsFields;
byId("dds-sample-xml").onclick = loadSampleSchema;
byId("dds-load-xml").onclick = async () => {
    const { xml, participant, writer } = setup.elements;
    try { await loadServerSchema({ xml: xml.value.trim(), participant: participant.value, writer: writer.value }); showError(""); }
    catch (e) { showError(`스키마 불러오기 실패 (${e.message})`, "서버 폴더에 .xml/.idl/.msg 파일이 없으면 [로컬 미리보기] 또는 [샘플]을 사용하세요."); }
};
byId("dds-xml-file").onchange = async e => {
    const file = e.target.files?.[0]; if (!file) return;
    try { await previewSchema(await file.text(), "로컬 미리보기 · " + file.name); showError(""); }
    catch (error) { showError(`스키마 파싱 오류 (${error.message})`, "올바른 DDS XML, OMG IDL(.idl) 또는 ROS .msg 파일인지 확인하세요."); }
    e.target.value = "";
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
    let len = encoder.encode(input.value).length;
    if (isBinary()) len = preview.size + (byId("ck-auto").checked ? hexBytes(preview.checksum).length : 0);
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

const initialBlocks = structuredClone(builderBlocks);
const drafts = new Map();
let composerProtocol;
function switchDraft(protocol) {
    if (composerProtocol === protocol) return;
    if (composerProtocol) drafts.set(composerProtocol, {
        mode: sendMode(), text: input.value, hex: byId("hex-in").value,
        blocks: structuredClone(builderBlocks), checksum: byId("ck-auto").checked, algo: byId("ck-algo").value,
    });
    composerProtocol = protocol;
    const draft = drafts.get(protocol);
    const mode = draft?.mode ?? (protocol === "dds" ? "form" : "text");
    document.querySelector(`input[name=mode][value=${mode}]`).checked = true;
    input.value = draft?.text ?? "";
    byId("hex-in").value = draft?.hex ?? "";
    byId("ck-auto").checked = draft?.checksum ?? false;
    byId("ck-algo").selectedIndex = 0;
    if (draft) byId("ck-algo").value = draft.algo;
    builderBlocks.splice(0, builderBlocks.length, ...structuredClone(draft?.blocks ?? initialBlocks));
    renderBuilderBlocks();
    composeError("");
}

function render(state, local) {
    const mode = transportName();
    const tcp = mode === "tcp", udp = mode === "udp", dds = mode === "dds";
    const locked = live || busy;
    switchDraft(mode);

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
    byId("opts-summary").textContent = "옵션 · " + (dds ? "DDS" : udp ? "UDP" : framingName().toUpperCase());
    if (dds && byId("opts-drawer").hidden) setOptsOpen(true);

    byId("mode-form-wrap").hidden = !dds;
    byId("mode-text-wrap").hidden = dds;
    byId("mode-hex-wrap").hidden = dds;
    byId("mode-builder-wrap").hidden = dds;
    if (dds && ["text", "hex", "builder"].includes(sendMode())) document.querySelector("input[name=mode][value=form]").checked = true;
    else if (!dds && sendMode() === "form") document.querySelector("input[name=mode][value=text]").checked = true;

    const activeMode = sendMode();
    for (const ctrl of byId("dds-fields").querySelectorAll("input, select")) ctrl.disabled = activeMode !== "form";
    if (activeMode === "form") syncDdsFormToJson();
    const isScenario = deckTab() === "scenario";
    byId("modes").hidden = isScenario;
    byId("gen-meta").hidden = isScenario;
    byId("compose").hidden = isScenario;
    byId("scenario-pane").hidden = !isScenario;
    if (isScenario && !running && !recording) renderScenarioSteps();

    byId("udp-override-bar").hidden = !udp;
    byId("dds-form-wrap").hidden = !(dds && activeMode === "form");
    byId("hex-dual-wrap").hidden = !(!dds && activeMode === "hex");
    byId("builder-wrap").hidden = !(!dds && activeMode === "builder");
    byId("checksum-bar").hidden = !(!dds && (activeMode === "hex" || activeMode === "builder"));
    byId("json-tools").hidden = activeMode !== "json";
    input.hidden = (dds && activeMode === "form") || activeMode === "hex" || activeMode === "builder";

    byId("codec").textContent = dds ? "DDS·JSON" : activeMode === "hex" ? "HEX" : activeMode === "builder" ? "PKT" : activeMode === "json" ? "JSON" : udp ? "UDP" : framingName().toUpperCase();
    input.placeholder = activeMode === "json" ? labels.jsonPlaceholder : labels.message;

    connect.disabled = busy;
    connect.classList.toggle("stop", locked);
    byId("connect-label").textContent = locked && !own && !busy ? labels.leave : udp ? (locked ? labels.stop : labels.start) : (locked ? labels.disconnect : labels.connect);
    if (activeMode !== "form") {
        send.disabled = state !== "active";
        byId("send-hint").hidden = live;
        byId("send-hint").textContent = "먼저 연결하세요";
    }
    byId("run-hint").hidden = live;
    byId("sc-run").disabled = !live || running || recording;
    byId("repeat-go").disabled = state !== "active" && !repeatTimer;
    byId("status").dataset.state = state;
    byId("status-text").textContent = local ? labels.listening + " " + local : labels[state];
    for (const chip of document.querySelectorAll("#saved .chip")) chip.disabled = locked;
    updateByteAndMtu();
    refreshPreview();
    renderEmpty();
}

function renderEmpty() {
    const total = rows.children.length;
    const visible = [...rows.children].some(row => !row.hidden);
    byId("empty").hidden = visible;
    if (total > 0) { byId("empty-title").textContent = labels.noMatch; byId("empty-body").textContent = labels.noMatchBody; }
    else if (live) { byId("empty-title").textContent = labels.emptyWaitTitle; byId("empty-body").textContent = labels.emptyWaitBody; }
    else { byId("empty-title").textContent = labels.emptyIdleTitle; byId("empty-body").textContent = labels.emptyIdleBody; }
    byId("clear").disabled = byId("export").disabled = total === 0;
}

let lastStats = null;
function renderStats(stats) {
    const now = performance.now();
    const rate = lastStats ? Math.max(0, Math.round(((stats.rx - lastStats.rx) * 1000) / (now - lastStats.at))) : 0;
    lastStats = { rx: stats.rx, at: now };
    byId("st-tx").textContent = group(stats.tx); byId("st-txb").textContent = kib(stats.tx_bytes);
    byId("st-rx").textContent = group(stats.rx); byId("st-rxb").textContent = kib(stats.rx_bytes);
    byId("st-rate").textContent = group(rate);
    sparkBuckets.shift(); sparkBuckets.push(rate);
    const max = Math.max(4, ...sparkBuckets);
    byId("spark-line").setAttribute("points", sparkBuckets.map((v, i) => `${((i / (sparkBuckets.length - 1)) * 64).toFixed(1)},${(16 - (v / max) * 14).toFixed(1)}`).join(" "));
}
function renderUptime() {
    if (!connectedAt) { byId("st-up").textContent = "–"; return; }
    const s = Math.max(0, Math.floor((Date.now() - connectedAt) / 1000));
    byId("st-up").textContent = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(n => String(n).padStart(2, "0")).join(":");
}

/// What the event stream does not carry. Failures are left to the stream, which notices them too.
async function poll() {
    for (let n = 0; ; n++) {
        const id = view;
        try {
            if (live) { const stats = await api("GET", sessionPath("/stats", id)); if (id === view) renderStats(stats); }
            if (recording) await takeRecording("GET", "/record");
            if (n % 3 === 0) await renderSessions();
        } catch {}
        renderUptime();
        await pause(1000);
    }
}

// ---- Log & Selection ----------------------------------------------------

function selectRow(row) {
    if (selectedRow) selectedRow.classList.remove("selected");
    selectedRow = row;
    row.classList.add("selected");
    selectedSeq = row.entry.seq;
    for (const id of ["insp-copy-text", "insp-copy-hex", "insp-load"]) byId(id).disabled = row.entry.dir === "err";
    renderInspector(row.entry);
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
    if (useHex) { byId("hex-in").value = entry.hex; }
    else input.value = entry.text;
    idleOrActive();
};

const filterValue = () => document.querySelector("input[name=filter]:checked").value;
function matches(row) {
    const dir = filterValue();
    if (dir === "rx" && row.dataset.dir !== "rx") return false;
    if (dir === "tx" && row.dataset.dir === "rx") return false;
    return true;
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
const previewOf = entry => entry.reason ?? (viewMode() === "hex" ? entry.hex : entry.text.replace(/\s+/g, " "));

function buildRow(entry) {
    const row = document.createElement("li");
    row.className = "entry";
    row.dataset.dir = entry.dir;
    row.entry = entry;
    const head = document.createElement("button");
    head.type = "button"; head.className = "entry-head"; head.title = labels.detailHint;
    const rail = document.createElement("span"); rail.className = "rail"; head.append(rail);
    const dirName = entry.dir === "rx" ? labels.dirRx : entry.dir === "tx" ? labels.dirTx : labels.dirErr;
    for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["peer", entry.peer], ["size", entry.dir === "err" ? "미전송" : entry.size + " B"], ["preview", previewOf(entry)]]) {
        const cell = document.createElement("span");
        cell.className = name + (name === "peer" && entry.transport === "udp" && entry.dir === "rx" ? " udp-src" : "");
        cell.textContent = value;
        head.append(cell);
    }
    head.onclick = () => selectRow(row);
    row.append(head);
    return row;
}

function enqueue(entry) {
    (paused ? held : queue).push(entry);
    // A background tab does not draw, so what waits is limited there too.
    if (paused ? held.length > MAX_HELD : queue.length > MAX_HELD) (paused ? held : queue).shift();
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
        if (entry.seq === selectedSeq) { selectedRow = row; row.classList.add("selected"); }
    }
    rows.append(fragment);
    while (rows.children.length > MAX_ENTRIES) { if (rows.firstElementChild === selectedRow) selectedRow = null; rows.firstElementChild.remove(); }
    if (!selectedSeq && lastRow) selectRow(lastRow);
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
function emptyLog() {
    rows.replaceChildren(); queue = []; held = []; unseen = 0; selectedRow = null;
    byId("jump").hidden = true;
    updateCounts(); updatePause(); renderEmpty();
}
byId("clear").onclick = async () => {
    if (!view) return;
    try { clearedAt = (await api("GET", sessionPath("/stats"))).last_seq; } catch { clearedAt = lastSeq; }
    clearInspector();
    openStream();
};
byId("query").oninput = debounce(150, updateDisplayFilter);
for (const radio of document.querySelectorAll("input[name=filter]")) radio.onchange = applyFilter;
for (const radio of document.querySelectorAll("input[name=view]")) radio.onchange = () => { for (const row of rows.children) row.querySelector(".preview").textContent = previewOf(row.entry); };

byId("export").onclick = () => {
    const a = document.createElement("a");
    a.href = "/api/v1" + sessionPath(`/export?format=csv&bom=true&after=${clearedAt}&filter=` + encodeURIComponent(filterText));
    a.download = ""; a.click();
};

// ---- Saved Connections & Recent Sends -----------------------------------

const profileKey = p => JSON.stringify(p);
function renderSaved() {
    const list = store.get("horai-profiles", []);
    byId("saved-box").hidden = list.length === 0;
    byId("saved").replaceChildren(...list.map(p => {
        const chip = document.createElement("button"); chip.type = "button"; chip.className = "chip"; chip.disabled = live || busy;
        const kind = document.createElement("b"); kind.textContent = p.transport.toUpperCase() + (p.framing ? "/" + p.framing.toUpperCase() : "");
        const where = document.createElement("span"); where.textContent = p.transport === "dds" ? p.xml : p.target;
        chip.append(kind, where);
        chip.onclick = () => {
            fillProfile(p); showError(""); render("idle");
        };
        return chip;
    }));
}
function fillProfile(p) {
    document.querySelector(`input[name=transport][value=${p.transport}]`).checked = true;
    if (p.framing) { const fr = document.querySelector(`input[name=framing][value=${p.framing}]`); if (fr) fr.checked = true; }
    for (const [k, v] of Object.entries(p)) if (v !== null && setup.elements[k] && k !== "transport" && k !== "framing") setup.elements[k].value = v;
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
            if (m === "hex") byId("hex-in").value = item.text; else input.value = item.text;
            idleOrActive();
        };
        const again = document.createElement("button"); again.type = "button"; again.className = "chip resend"; again.textContent = "↻"; again.disabled = !live;
        again.onclick = () => transmit(textRequest(item.mode, item.text));
        li.append(load, again); return li;
    }));
}
function rememberSent(mode, text) {
    store.set("horai-sent", [{ mode, text }, ...store.get("horai-sent", []).filter(x => !(x.mode === mode && x.text === text))].slice(0, 8));
    renderRecent();
}
byId("recent-clear").onclick = () => { store.set("horai-sent", []); renderRecent(); };

// ---- Sessions -----------------------------------------------------------

/// Follows the log of the session on screen from where it was cleared, through the filter.
function openStream() {
    stream?.close();
    emptyLog();
    lastSeq = clearedAt;
    byId("total").title = labels.totalHint;
    const mine = stream = new EventSource("/api/v1" + sessionPath(`/events?after=${clearedAt}&filter=` + encodeURIComponent(filterText)));
    const on = (type, act) => mine.addEventListener(type, e => { if (mine === stream) act(JSON.parse(e.data)); });
    on("frame", entry => { if (entry.seq > lastSeq) { lastSeq = entry.seq; enqueue(entry); } });
    on("missed", ({ missed }) => { byId("total").title = `${labels.totalHint} (${group(missed)}${labels.missedHint})`; });
    on("status", ({ seq, status }) => {
        if (status.state !== "warning" || seq <= warnedSeq) return;
        warnedSeq = seq;
        showError(`${labels.adapterWarning} (${status.detail})`, explain(status.detail));
    });
    on("closed", ({ reason }) => {
        mine.close();
        if (live) ended(reason ? { message: `${labels.failed} (${reason})`, cause: explain(reason) } : stopping ? null : { message: labels.closedElsewhere });
    });
    // The browser reconnects and resumes by itself while the session exists.
    mine.onerror = async () => {
        const id = view;
        try { await api("GET", sessionPath("", id)); }
        catch { if (mine === stream && live) { mine.close(); ended({ message: labels.lost }); } }
    };
}

/// Puts a session on screen: a new one, or one that another client opened.
function show(info, mine) {
    if (live) leave();
    view = info.id; live = info.state === "active"; own = mine; stopping = false;
    clearedAt = 0; warnedSeq = info.last_seq; connectedAt = live ? info.created_millis : 0; lastStats = null; localAddress = info.local;
    sessionStorage.setItem("horai-session", JSON.stringify({ id: view, own }));
    fillProfile(info.profile);
    if (info.profile.transport === "dds" && !mine) {
        // Without a file name another client gave the XML itself, which only the session knows.
        applyDdsSchema({ source: info.profile.xml ? "서버 스키마" : "인라인 스키마", types: [], enums: [] });
        if (info.profile.xml) loadServerSchema(info.profile).then(idleOrActive, e => showError(e.message));
    }
    clearInspector(); openStream(); renderStats(info.stats); renderUptime();
    showError(info.error ? `${labels.failed} (${info.error})` : "", explain(info.error ?? ""));
    idleOrActive(); renderSaved(); renderRecent();
    renderSessions().catch(() => {});
}

/// The session on screen is over, or no longer ours to drive. Its log stays.
function ended(problem) {
    live = false; connectedAt = 0;
    stopRepeat();
    if (!problem && !stopping) stopScenario();
    if (recording) byId("sc-summary").textContent = "녹화 종료";
    if (recording) { setRecording(false); takeRecording("POST", "/record/stop").catch(() => {}); }
    render("idle"); renderSaved(); renderRecent(); renderUptime();
    if (problem) showError(problem.message, problem.cause); else showError("");
    renderSessions().catch(() => {});
}
function leave() {
    stream?.close(); stream = null;
    ended(null);
}

async function disconnect() {
    if (!own) return leave();
    const id = view;
    if (recording) await toggleRecording();
    stopping = true;
    try { await api("DELETE", sessionPath("?keep_log=true", id)); }
    catch (e) { stopping = false; return showError(e.message); }
    // The stream delivers the last messages and then the end; this is in case it cannot.
    setTimeout(() => { if (live && view === id) leave(); }, 1500);
}

setup.onchange = e => { if (e.target.name === "transport" || e.target.name === "framing") { showError(""); render("idle"); } };
setup.onsubmit = async e => {
    e.preventDefault();
    if (busy) return;
    if (live) return disconnect();
    showError("");
    const profile = Object.fromEntries(new FormData(setup));
    for (const key of ["framing", "bind", "target", "xml", "participant", "writer", "reader"]) {
        const relevant = key === "framing" ? profile.transport === "tcp" : key === "bind" ? profile.transport === "udp" : key === "target" ? profile.transport !== "dds" : profile.transport === "dds";
        if (!relevant) delete profile[key];
    }
    if (profile.transport === "tcp" && selectedAdapterIp() !== "0.0.0.0") profile.bind = `${selectedAdapterIp()}:0`;
    busy = true; render("busy");
    try {
        if (profile.transport === "dds") await loadServerSchema(profile);
        const info = await api("POST", "/sessions", profile);
        busy = false; show(info, true); remember(profile);
    } catch (error) {
        busy = false; render("idle"); showError(`${labels.failed} (${error.message})`, explain(error.message));
    }
};

/// Sessions of other tabs and agents, and earlier ones whose log is still there.
let shownSessions = "";
async function renderSessions() {
    const all = (await api("GET", "/sessions")).sessions.filter(s => s.id !== view);
    const list = [...all.filter(s => s.state === "active"), ...all.filter(s => s.state !== "active").slice(-ENDED_SESSIONS_SHOWN)];
    const key = JSON.stringify(list.map(s => [s.id, s.state, s.last_seq]));
    if (key === shownSessions) return;
    shownSessions = key;
    byId("sessions-box").hidden = list.length === 0;
    byId("sessions").replaceChildren(...list.map(s => {
        const item = document.createElement("span"); item.className = "session-item"; item.dataset.state = s.state;
        const chip = document.createElement("button"); chip.type = "button"; chip.className = "chip"; chip.title = s.id;
        const kind = document.createElement("b"); kind.textContent = s.profile.transport.toUpperCase();
        const text = document.createElement("span");
        text.textContent = `${s.profile.target ?? s.profile.writer ?? s.local} · ${s.state === "active" ? "실행 중" : "종료됨"} · ${group(s.stats.tx + s.stats.rx)}건`;
        chip.append(kind, text);
        chip.onclick = async () => {
            try { show(await api("GET", sessionPath("", s.id)), false); } catch (e) { showError(e.message); }
        };
        const close = document.createElement("button"); close.type = "button"; close.className = "btn-del"; close.textContent = "×";
        close.title = s.state === "active" ? "세션 종료" : "기록 삭제";
        close.onclick = async () => {
            try { await api("DELETE", sessionPath("", s.id)); await renderSessions(); } catch (e) { showError(e.message); }
        };
        item.append(chip, close);
        return item;
    }));
}

/// After a reload the tab continues with the session it had.
async function resumeSession() {
    const last = tryParseJson(sessionStorage.getItem("horai-session")).value;
    if (!last) return;
    try { show(await api("GET", sessionPath("", last.id)), last.own); }
    catch { sessionStorage.removeItem("horai-session"); }
}

// ---- Compose & Send -----------------------------------------------------

function composeError(msg) {
    const box = byId("compose-error"); box.hidden = !msg; box.textContent = msg || "";
}
const TEXT_KEYS = { text: "text", json: "json", form: "json", hex: "hex" };
/// The command for typed text; the server checks and converts it.
function textRequest(mode, text) {
    const request = { [TEXT_KEYS[mode]]: text };
    if (mode === "hex" && byId("ck-auto").checked) request.checksum = byId("ck-algo").value;
    return withTarget(request);
}
function withTarget(request) {
    const to = transportName() === "udp" ? byId("udp-to").value.trim() : "";
    return to ? { ...request, to } : request;
}
/// The command for what is in the composer, or null when that is empty.
function composed() {
    const mode = sendMode();
    if (mode === "form") syncDdsFormToJson();
    if (mode === "builder") return builderBlocks.length ? withTarget(structuredClone(binaryRequest())) : null;
    const text = mode === "hex" ? byId("hex-in").value.trim() : input.value;
    return text ? textRequest(mode, text) : null;
}
/// Resolves to whether the server confirmed the message. The log shows it through the stream.
async function transmit(request) {
    if (!live) return false;
    composeError("");
    if (request.json !== undefined && !tryParseJson(request.json).ok) { stopRepeat(); composeError(labels.jsonInvalid); return false; }
    inFlight++;
    const id = view;
    try {
        const ack = await api("POST", sessionPath("/send"), request);
        if (!ack?.seq) throw new Error("송신 확인 응답이 없습니다.");
        if (view === id && live && !running) showError("");
        return true;
    }
    catch (e) {
        stopRepeat();
        if (view === id) showError(`${labels.sendError} (${e.message})`, explain(e.message));
        return false;
    } finally { inFlight--; }
}
async function rememberComposed(request) {
    if (request.blocks) { await refreshPreview(); if (preview.hex) rememberSent("hex", preview.hex); }
    else if (request.hex) rememberSent("hex", request.hex);
    else rememberSent(request.json ? "json" : "text", request.json ?? request.text);
}

async function submit() {
    const request = send.disabled ? null : composed();
    if (request && await transmit(request)) rememberComposed(request);
}

byId("compose").onsubmit = e => { e.preventDefault(); submit(); };
input.onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
byId("hex-in").onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
input.oninput = () => { updateByteAndMtu(); if (!byId("compose-error").hidden) composeError(""); };
for (const radio of document.querySelectorAll("input[name=mode], input[name=decktab]")) {
    radio.onchange = () => { composeError(""); idleOrActive(); };
}
byId("json-format").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value, null, 2); updateByteAndMtu(); } };
byId("json-minify").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value); updateByteAndMtu(); } };

// ---- Repeat -------------------------------------------------------------

function stopRepeat() {
    clearInterval(repeatTimer); repeatTimer = 0;
    const go = byId("repeat-go"); go.textContent = labels.repeatStart; go.classList.remove("on"); go.disabled = !live;
    byId("repeat-state").textContent = "";
}
byId("repeat-go").onclick = async () => {
    if (repeatTimer) return stopRepeat();
    const interval = Math.max(20, Number(byId("interval").value) || 1000);
    const times = Math.max(0, Number(byId("times").value) || 0);
    const request = composed();
    if (!request) return composeError(labels.message);
    let count = 1;
    if (times !== 1) {
        const go = byId("repeat-go"); go.textContent = labels.repeatStop; go.classList.add("on");
        repeatTimer = setInterval(() => {
            if (inFlight < MAX_IN_FLIGHT) { count++; transmit(request); }
            byId("repeat-state").textContent = group(count) + (times ? "/" + group(times) : "");
            if (times && count >= times) stopRepeat();
        }, interval);
    }
    if (await transmit(request)) rememberComposed(request);
};

// ---- Scenario builder, runner and recorder ------------------------------

let scenarios = [];
let activeScenarioIdx = 0, scSteps = [], scStatuses = [];
let runId = null, running = false, recording = false, recorded = 0;

async function loadScenarios(select) {
    scenarios = (await api("GET", "/scenarios")).scenarios;
    activeScenarioIdx = Math.max(0, scenarios.findIndex(s => s.name === select));
    renderScenarioSelect();
}
/// Earlier versions kept scenarios in the browser. They move to the server once.
async function moveLocalScenarios() {
    const local = store.get("horai-scenarios", []);
    if (!Array.isArray(local) || !local.length) return;
    const known = new Set((await api("GET", "/scenarios")).scenarios.map(s => s.name));
    const failed = [];
    for (const s of local) if (!known.has(s.name)) await api("POST", "/scenarios", s).catch(() => failed.push(s));
    if (failed.length) return store.set("horai-scenarios", failed);
    localStorage.removeItem("horai-scenarios"); localStorage.removeItem("sf-scenarios");
}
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
    if (!running && !recording && !scStatuses.length) {
        byId("sc-summary").className = "sc-summary";
        byId("sc-summary").textContent = "준비됨";
    }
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
        const badge = document.createElement("span"); badge.className = "sc-badge " + st.state; badge.textContent = st.label; badge.title = st.title || "";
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
            if (step.to || transportName() === "udp") {
                const to = document.createElement("input");
                to.className = "grow"; to.value = step.to || ""; to.placeholder = "UDP 기본 목적지";
                to.setAttribute("aria-label", "UDP 목적지");
                to.oninput = () => { step.to = to.value.trim(); };
                row.append(to);
            }
        } else if (step.kind === "delay") {
            const din = document.createElement("input"); din.type = "number"; din.className = "num"; din.value = String(step.ms || 200);
            din.oninput = () => { step.ms = Math.max(10, Math.round(Number(din.value)) || 100); };
            const u = document.createElement("span"); u.textContent = "ms 대기";
            row.append(din, u);
        } else if (step.kind === "expect") {
            const esel = document.createElement("select"); esel.append(new Option("포함 문자열", "text"), new Option("HEX 포함", "hex"));
            esel.value = step.match || "text"; esel.onchange = () => { step.match = esel.value; };
            const pat = document.createElement("input"); pat.className = "grow"; pat.value = step.pattern || "";
            pat.oninput = () => { step.pattern = pat.value; };
            const tout = document.createElement("input"); tout.type = "number"; tout.className = "num"; tout.value = String(step.timeout || 1500);
            tout.oninput = () => { step.timeout = Math.max(100, Math.round(Number(tout.value)) || 1500); };
            const u = document.createElement("span"); u.textContent = "ms";
            row.append(esel, pat, tout, u);
        } else {
            const cin = document.createElement("input"); cin.type = "number"; cin.className = "num"; cin.value = String(step.count || 2);
            cin.oninput = () => { step.count = Math.max(1, Math.round(Number(cin.value)) || 1); };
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
    recording = on;
    for (const id of ["sc-rec", "rec-quick"]) { const b = byId(id); b.setAttribute("aria-pressed", String(on)); b.textContent = on ? "■ 녹화 종료" : id === "sc-rec" ? "● 새 녹화" : "● 이어 녹화"; }
    byId("sc-append").hidden = on;
    byId("sc-run").disabled = !live || running || on;
}
/// Appends the steps the server recorded since the last time.
async function takeRecording(method, path) {
    const id = view;
    const { steps, missed } = await api(method, sessionPath(path));
    if (id !== view) return;
    if (missed) return showError(`녹화 로그 ${missed}건이 만료되었습니다. 새 녹화를 시작하세요.`);
    if (steps.length <= recorded) return;
    scSteps.push(...steps.slice(recorded));
    recorded = steps.length;
    renderScenarioSteps();
}
async function toggleRecording(fresh = false) {
    if (!live) return showError(labels.needSession);
    const on = !recording;
    if (fresh && on && scSteps.length && !confirm("기존 단계를 지우고 새 녹화를 시작할까요?")) return;
    try {
        if (on) {
            await api("POST", sessionPath("/record/start"));
            recorded = 0;
            if (fresh) { scSteps = []; byId("sc-name").value = "새 녹화"; }
            scStatuses = []; renderScenarioSteps();
            byId("sc-summary").className = "sc-summary";
            byId("sc-summary").textContent = "녹화 중";
        } else {
            await takeRecording("POST", "/record/stop");
            byId("sc-summary").textContent = "녹화 종료";
        }
        setRecording(on);
    } catch (e) { setRecording(false); showError(e.message); }
}
setRecording(false);
for (const id of ["sc-rec", "sc-append", "rec-quick"]) byId(id).onclick = () => toggleRecording(id === "sc-rec");
for (const btn of document.querySelectorAll(".sc-addbar [data-add]")) {
    btn.onclick = () => {
        const k = btn.dataset.add;
        scSteps.push(k === "send" ? { kind: k, mode: "text", payload: "PING", to: "" } : k === "delay" ? { kind: k, ms: 200 } : k === "expect" ? { kind: k, match: "text", pattern: "echo", timeout: 1500 } : { kind: "loop", count: 2 });
        renderScenarioSteps();
    };
}
byId("sc-select").onchange = e => { activeScenarioIdx = Number(e.target.value) || 0; scSteps = structuredClone(scenarios[activeScenarioIdx].steps); scStatuses = []; byId("sc-name").value = scenarios[activeScenarioIdx].name; renderScenarioSteps(); };
async function saveScenario(scenario) {
    try { await api("POST", "/scenarios", scenario); await loadScenarios(scenario.name); return true; }
    catch (e) { showError(`시나리오 저장 실패 (${e.message})`); return false; }
    finally { byId("sc-menu").hidden = true; }
}
byId("sc-save").onclick = async () => {
    const name = byId("sc-name").value.trim() || "시나리오";
    if (await saveScenario({ name, steps: scSteps })) {
        const button = byId("sc-save");
        button.textContent = "저장됨";
        setTimeout(() => { button.textContent = "저장"; }, 1500);
    }
};
byId("sc-export").onclick = () => {
    const blob = new Blob([JSON.stringify({ name: byId("sc-name").value.trim() || "scenario", steps: scSteps }, null, 2)], { type: "application/json" });
    const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "horai-scenario-" + new Date().toISOString().replace(/[:.]/g, "-") + ".json"; a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 3000);
    byId("sc-menu").hidden = true;
};
byId("sc-import").onchange = async e => {
    const f = e.target.files?.[0]; if (!f) return;
    const value = tryParseJson(await f.text()).value;
    e.target.value = "";
    if (!Array.isArray(value?.steps)) return showError("시나리오 JSON이 아닙니다: " + f.name);
    if (await saveScenario({ name: String(value.name || f.name).trim(), steps: value.steps })) {
        scSteps = structuredClone(scenarios[activeScenarioIdx].steps); scStatuses = [];
        renderScenarioSteps();
    }
};

const STEP_STATES = { pending: "idle", running: "running", passed: "pass", failed: "fail", skipped: "idle" };
function stepLabel(step, result) {
    if (result.status === "running") return "실행 중";
    if (result.status === "skipped") return "건너뜀";
    if (result.status === "failed") return result.error === "timed out" ? "타임아웃" : "실패";
    if (result.status !== "passed") return "대기";
    return step?.kind === "loop" ? `${step.count}회 완료` : step?.kind === "delay" ? `${result.elapsed_ms}ms` : `통과 ${result.elapsed_ms}ms`;
}
function renderRun(run) {
    const statuses = run.steps.map(r => ({ state: STEP_STATES[r.status], label: run.status === "paused" && r.status === "running" ? "일시정지됨" : stepLabel(scSteps[r.index], r), title: r.error }));
    if (JSON.stringify(statuses) !== JSON.stringify(scStatuses)) { scStatuses = statuses; renderScenarioSteps(); }
    const sum = byId("sc-summary");
    sum.className = "sc-summary" + (run.status === "failed" ? " fail" : run.status === "passed" ? " pass" : "");
    const outcome = `${run.passed} 통과 / ${run.failed} 실패 (${run.elapsed_ms} ms)`;
    sum.textContent = { running: "실행 중…", paused: "일시정지됨", stopped: "중지됨", passed: "완료 · " + outcome, failed: "실패 · " + outcome }[run.status];
    if (run.status === "failed") {
        const step = run.steps.find(r => r.status === "failed");
        const reason = step?.error || "실행 실패";
        showError(`${scSteps[step?.index]?.kind === "send" ? labels.sendError : "시나리오 실패"} (${reason})`, explain(reason));
    }
    byId("sc-pause").textContent = run.status === "paused" ? "재개" : "일시정지";
    return run.status !== "running" && run.status !== "paused";
}
function showRunControls(on) {
    running = on;
    byId("sc-run").disabled = on || !live || recording;
    for (const id of ["sc-steps", "sc-select", "sc-name", "sc-menu-btn", "sc-save", "sc-rec", "sc-append", "rec-quick"]) byId(id).inert = on;
    document.querySelector(".sc-addbar").inert = on;
    for (const id of ["sc-pause", "sc-stop"]) { byId(id).hidden = !on; byId(id).disabled = !on; }
}
let controlVersion = 0;
async function controlRun(action) {
    if (!runId) return;
    const id = runId;
    const version = ++controlVersion;
    try {
        const run = await api("POST", `/runs/${id}/${action}`);
        if (id === runId && version === controlVersion) renderRun(run);
    } catch (e) { if (id === runId) showError(e.message); }
}
function stopScenario() { controlRun("stop"); }
byId("sc-stop").onclick = stopScenario;
byId("sc-pause").onclick = () => controlRun(byId("sc-pause").textContent === "재개" ? "resume" : "pause");
byId("sc-run").onclick = async () => {
    if (running) return;
    if (!live) return showError(labels.needSession);
    showError("");
    scStatuses = []; renderScenarioSteps();
    byId("sc-summary").className = "sc-summary";
    byId("sc-summary").textContent = "실행 중…";
    showRunControls(true);
    try {
        let run = await api("POST", sessionPath("/scenarios/run"), { name: byId("sc-name").value.trim(), steps: scSteps });
        runId = run.run_id;
        while (!renderRun(run)) {
            await pause(100);
            let version;
            do {
                version = controlVersion;
                run = await api("GET", "/runs/" + runId);
            } while (version !== controlVersion);
        }
    } catch (e) {
        scStatuses = scStatuses.map(st => st.state === "running" ? { state: "fail", label: "확인 실패" } : st);
        renderScenarioSteps();
        byId("sc-summary").className = "sc-summary fail";
        byId("sc-summary").textContent = "실행 결과 확인 실패";
        showError(e.message);
    }
    runId = null; showRunControls(false);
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
async function bootScenarios() {
    try {
        await moveLocalScenarios(); await loadScenarios();
        scSteps = structuredClone(scenarios[0]?.steps ?? []); renderScenarioSteps();
    } catch (e) { showError(e.message); }
}
loadInterfaces();
loadSampleSchema();
bootScenarios();
renderBuilderBlocks();
render("idle");
renderSaved();
renderRecent();
updatePause();
clearInspector();
resumeSession().finally(poll);
requestAnimationFrame(updateAllSegThumbs);
if (readPref(TOUR_KEY) !== "1") setTimeout(() => openTour(0), 220);
