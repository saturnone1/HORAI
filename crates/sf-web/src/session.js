"use strict";

// Core HORAI workbench controller.
// Coordinates top bar, TCP (client/server + framing), UDP (unicast/broadcast/multicast +
// real-network broadcast confirmation + MTU + firewall), byte-level stream/filter/composer/
// dissector/scenario tools, and delegates DDS, Samples, and Tutorials to their modules.

const byId = id => document.getElementById(id);
const t = (k, p) => window.HORAI_I18N.t(k, p);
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

let view = null;
let viewInfo = null;
let live = false;
let own = false;
let busy = false;
let stopping = false;
let stream = null;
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

let interfaces = [];
let firewallInfo = null;
let pendingBroadcastProfile = null;

// ---- API ----------------------------------------------------------------

// A server that other computers can reach asks for its token once. It is exchanged for a cookie
// that scripts cannot read, which also covers EventSource and downloads. On loopback this never
// happens.
let loginPending = null;
function login() {
    return loginPending ??= new Promise(done => {
        const modal = byId("login-modal"), field = byId("login-token"), error = byId("login-error");
        const before = document.activeElement;
        error.hidden = true;
        modal.hidden = false;
        field.focus();
        byId("login-form").onsubmit = async e => {
            e.preventDefault();
            const button = byId("login-submit");
            button.disabled = true;
            let key = "errNetwork";
            try {
                const res = await fetch("/api/v1/login", { method: "POST", headers: { Authorization: "Bearer " + field.value.trim() } });
                key = res.ok ? null : "loginWrong";
            } catch {}
            button.disabled = false;
            if (key) {
                error.textContent = t(key);
                error.hidden = false;
                field.select();
                return;
            }
            field.value = "";
            modal.hidden = true;
            loginPending = null;
            before?.focus?.();
            done();
        };
    });
}

async function api(method, path, body) {
    let res;
    try {
        const ask = () => fetch("/api/v1" + path, {
            method,
            headers: typeof body === "object" && body !== null ? { "Content-Type": "application/json" } : undefined,
            body: typeof body === "object" && body !== null ? JSON.stringify(body) : body,
        });
        res = await ask();
        if (res.status === 401) {
            await login();
            res = await ask();
        }
    } catch { throw Object.assign(new Error(t("errNetwork")), { code: "network" }); }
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
function latest(ask, show) {
    let turn = 0;
    return async (...args) => {
        const mine = ++turn;
        const answer = await ask(...args).catch(error => ({ error }));
        if (mine === turn) show(answer, ...args);
    };
}

// ---- Helpers ------------------------------------------------------------

const transportName = () => setup.elements.transport.value;
const tcpRole = () => document.querySelector("input[name=tcp_role]:checked")?.value || "client";
const udpMode = () => document.querySelector("input[name=udp_mode]:checked")?.value || "unicast";
const framingName = () => document.querySelector("input[name=framing]:checked")?.value || "lf";
const sendMode = () => document.querySelector("input[name=mode]:checked")?.value || "text";
const viewMode = () => document.querySelector("input[name=view]:checked")?.value || "text";
const deckTab = () => document.querySelector("input[name=decktab]:checked")?.value || "gen";
const selectedAdapterIp = () => byId("adapter-select")?.value || "127.0.0.1";
const kib = n => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KiB" : (n / 1048576).toFixed(1) + " MiB");
const group = n => Number(n || 0).toLocaleString(window.HORAI_I18N.locale());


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
const hexBytes = hex => (hex ? hex.split(" ").map(pair => parseInt(pair, 16)) : []);
const printable = b => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".");
function tryParseJson(text) {
    try { return { ok: true, value: JSON.parse(text) }; } catch { return { ok: false, value: null }; }
}
const hostOf = address => {
    const idx = address.lastIndexOf(":");
    return idx > 0 ? address.slice(0, idx).trim() : address.trim();
};
const portOf = address => Number(address.slice(address.lastIndexOf(":") + 1)) || 0;
const isLoopbackIp = ip => /^127\./.test(ip) || ip === "localhost" || ip === "::1";
const idleOrActive = () => render(live ? "active" : "idle", live ? localAddress : null);

// ---- Network adapters, UDP Broadcast auto-calculation & Firewall --------

async function loadInterfaces() {
    try {
        interfaces = (await api("GET", "/interfaces")).filter(i => !i.is_ipv6);
        renderAdapterSelect();
        window.HORAI_ENV?.populateInterfaceList?.(interfaces);
    } catch {}
}

async function loadFirewall() {
    try { firewallInfo = await api("GET", "/firewall"); } catch {}
}

function renderAdapterSelect() {
    const sel = byId("adapter-select");
    const prev = sel.value;
    sel.replaceChildren();
    for (const iface of interfaces) {
        let tag;
        if (iface.ip === "0.0.0.0") tag = t("adapterAny");
        else if (iface.is_loopback) tag = t("adapterLoopback");
        else {
            const extras = [];
            if (iface.broadcast) extras.push(`BC ${iface.broadcast}`);
            if (iface.mtu && iface.mtu <= 9000) extras.push(`MTU ${iface.mtu}`);
            tag = extras.length
                ? `${iface.ip} (${iface.name} · ${extras.join(" · ")})`
                : `${iface.ip} (${iface.name})`;
        }
        sel.append(new Option(tag, iface.ip));
    }
    if ([...sel.options].some(o => o.value === prev)) sel.value = prev;
    else if ([...sel.options].some(o => o.value === "127.0.0.1")) sel.value = "127.0.0.1";
}

function selectedAdapterObj() {
    const ip = selectedAdapterIp();
    return interfaces.find(i => i.ip === ip) || { ip, name: ip, is_loopback: isLoopbackIp(ip), broadcast: ip === "127.0.0.1" ? "127.255.255.255" : null };
}

function syncUdpModeDefaults(changedMode = false) {
    if (transportName() !== "udp") return;
    const mode = udpMode();
    const bindInput = setup.elements.bind;
    const targetInput = byId("target-input");
    const port = portOf(targetInput.value) || 9001;

    if (mode === "broadcast") {
        // Default safely to loopback if "0.0.0.0" is selected so we don't blast a real LAN unexpectedly
        if (changedMode && selectedAdapterIp() === "0.0.0.0") {
            byId("adapter-select").value = "127.0.0.1";
        }
        const adapter = selectedAdapterObj();
        const bcIp = adapter.broadcast || "127.255.255.255";
        targetInput.value = `${bcIp}:${port}`;
        const bindIp = adapter.ip === "0.0.0.0" ? "127.0.0.1" : adapter.ip;
        const bindPort = portOf(bindInput.value);
        bindInput.value = `${bindIp}:${bindPort}`;
    } else if (mode === "multicast") {
        const grp = byId("udp-mcast-group").value.trim() || "239.255.77.1";
        byId("udp-mcast-group").value = grp;
        const inlineMcast = byId("udp-mcast-inline");
        if (inlineMcast) inlineMcast.value = grp;
        targetInput.value = `${grp}:${port}`;
        const adapter = selectedAdapterObj();
        const bindIp = adapter.ip === "0.0.0.0" ? "127.0.0.1" : adapter.ip;
        bindInput.value = `${bindIp}:${portOf(bindInput.value)}`;
    } else if (changedMode) {
        if (/\.255$|^239\./.test(hostOf(targetInput.value))) {
            targetInput.value = `127.0.0.1:${port}`;
        }
        const adapter = selectedAdapterObj();
        const bindIp = adapter.ip === "0.0.0.0" ? "127.0.0.1" : adapter.ip;
        bindInput.value = `${bindIp}:${portOf(bindInput.value)}`;
    }
    updateUdpBroadcastWarning();
}

function updateUdpBroadcastWarning() {
    const warnEl = byId("udp-bc-real-warn");
    const fwEl = byId("firewall-banner");
    if (!warnEl || !fwEl) return;
    const isUdp = transportName() === "udp";
    const isBc = isUdp && udpMode() === "broadcast";
    const target = byId("target-input").value.trim();
    const targetHost = hostOf(target);
    const adapter = selectedAdapterObj();
    const isRealNet = isBc && !isLoopbackIp(targetHost);

    warnEl.hidden = !isRealNet;
    if (isRealNet) {
        warnEl.textContent = t("udpBroadcastRealWarn", { adapter: `${adapter.name} (${adapter.ip})`, target });
    }

    // Firewall advisory when using non-loopback UDP or TCP server
    const proto = transportName();
    const nonLocalTcpServer = proto === "tcp" && tcpRole() === "server" && !isLoopbackIp(hostOf(byId("target-input").value));
    const nonLocalUdp = isUdp && !isLoopbackIp(adapter.ip) && adapter.ip !== "127.0.0.1";
    const verdict = firewallInfo ? (proto === "tcp" ? firewallInfo.tcp : firewallInfo.udp) : "unknown";
    if ((nonLocalTcpServer || nonLocalUdp) && (verdict === "blocked" || verdict === "not_allowed")) {
        fwEl.hidden = false;
        byId("firewall-ok").hidden = true;
        byId("opts-warn").hidden = false;
        byId("firewall-text").textContent = t(verdict === "blocked" ? "firewallBlocked" : "firewallNotAllowed", {
            program: firewallInfo.program || "horai",
            proto: proto.toUpperCase(),
        });
    } else {
        fwEl.hidden = true;
        byId("opts-warn").hidden = true;
        byId("firewall-ok").hidden = false;
        byId("firewall-ok").textContent = t(firewallInfo ? "settingsFirewallOk" : "settingsFirewallUnknown");
    }
}

byId("adapter-select").onchange = () => {
    const ip = selectedAdapterIp();
    if (transportName() === "udp") {
        if (udpMode() === "broadcast") {
            syncUdpModeDefaults(false);
        } else {
            const bindInput = setup.elements.bind;
            if (bindInput) bindInput.value = `${ip}:${portOf(bindInput.value)}`;
        }
    } else if (transportName() === "tcp" && tcpRole() === "server") {
        byId("target-input").value = `${ip}:${portOf(byId("target-input").value) || 9000}`;
    }
    updateUdpBroadcastWarning();
    updateByteAndMtu();
};

byId("udp-bc-loopback").onclick = () => {
    byId("adapter-select").value = "127.0.0.1";
    const port = portOf(byId("target-input").value) || 9001;
    byId("target-input").value = `127.255.255.255:${port}`;
    setup.elements.bind.value = `127.0.0.1:${portOf(setup.elements.bind.value)}`;
    updateUdpBroadcastWarning();
    updateByteAndMtu();
};

function syncUdpMulticastGroup(grp, sourceId) {
    const drawerInput = byId("udp-mcast-group");
    const inlineInput = byId("udp-mcast-inline");
    if (sourceId !== "udp-mcast-group" && drawerInput) drawerInput.value = grp;
    if (sourceId !== "udp-mcast-inline" && inlineInput) inlineInput.value = grp;
    if (transportName() === "udp" && udpMode() === "multicast") {
        const port = portOf(byId("target-input").value) || 9001;
        if (grp) byId("target-input").value = `${grp}:${port}`;
    }
}

byId("udp-mcast-group").oninput = () => {
    syncUdpMulticastGroup(byId("udp-mcast-group").value.trim(), "udp-mcast-group");
};
byId("udp-mcast-inline")?.addEventListener("input", () => {
    syncUdpMulticastGroup(byId("udp-mcast-inline").value.trim(), "udp-mcast-inline");
});

byId("target-input").oninput = () => updateUdpBroadcastWarning();

function openBroadcastConfirm(profile) {
    pendingBroadcastProfile = profile;
    const adapter = selectedAdapterObj();
    byId("bc-confirm-adapter").textContent = `${adapter.name} (${adapter.ip})`;
    byId("bc-confirm-target").textContent = profile.target;
    byId("bc-confirm-bind").textContent = profile.bind;
    byId("broadcast-modal").hidden = false;
}

function closeBroadcastConfirm() {
    pendingBroadcastProfile = null;
    byId("broadcast-modal").hidden = true;
}

byId("bc-confirm-cancel").onclick = closeBroadcastConfirm;
byId("bc-confirm-close").onclick = closeBroadcastConfirm;
byId("bc-confirm-loopback").onclick = () => {
    closeBroadcastConfirm();
    byId("udp-bc-loopback").click();
};
byId("bc-confirm-proceed").onclick = async () => {
    const profile = pendingBroadcastProfile;
    closeBroadcastConfirm();
    if (profile) await executeOpenSession(profile);
};

// ---- HEX <-> ASCII and packet builder (TCP & UDP only) ------------------

const builderBlocks = [
    { kind: "ctrl", ctrl: "02", label: "STX" },
    { kind: "int", intType: "u16be", val: "1", label: "MsgId" },
    { kind: "str", val: "HORAI", label: "Body" },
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
        box.textContent = t("ctrlPreviewEmpty");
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

let preview = { size: 0, hex: "", spans: [], checksum: "" };
const isBinary = () => transportName() !== "dds" && ["hex", "builder"].includes(sendMode());
function binaryRequest(withChecksum = byId("ck-auto").checked) {
    const request = sendMode() === "hex" ? { hex: byId("hex-in").value } : { blocks: builderBlocks };
    if (withChecksum) request.checksum = byId("ck-algo").value;
    return request;
}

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
        if (!failed && document.activeElement !== byId("ascii-in")) byId("ascii-in").value = bytes.map(printable).join("");
        renderCtrlPreview(bytes);
    } else if (sendMode() === "builder") {
        const cells = byId("builder-blocks").querySelectorAll(".b-hex");
        cells.forEach((cell, i) => {
            const span = preview.spans[i];
            cell.textContent = span ? toHex(bytes.slice(span.offset, span.offset + span.len)) : "";
        });
        const box = byId("builder-preview");
        if (failed) box.textContent = `#${(failed.details?.block ?? 0) + 1}: ${failed.message}`;
        else {
            const full = byId("ck-auto").checked ? [preview.hex, preview.checksum].filter(Boolean).join(" ") : preview.hex;
            const hex = document.createElement("b"); hex.textContent = full || t("builderEmpty");
            box.replaceChildren(t("builderAssembled", { n: hexBytes(full).length }), hex);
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
    grip.onkeydown = e => {
        if (!e.altKey) return;
        if (e.key === "ArrowUp" && idx > 0) { e.preventDefault(); onReorder(idx, idx - 1); }
        else if (e.key === "ArrowDown" && idx < list.length - 1) { e.preventDefault(); onReorder(idx, idx + 1); }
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
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "ff 00";
            inp.oninput = () => { b.val = inp.value; previewSoon(); };
            li.append(inp);
        } else {
            const inp = document.createElement("input");
            inp.className = "grow"; inp.value = b.val; inp.placeholder = "ASCII/UTF-8";
            inp.oninput = () => { b.val = inp.value; previewSoon(); };
            li.append(inp);
        }
        const hexSpan = document.createElement("span");
        hexSpan.className = "b-hex";
        const del = document.createElement("button");
        del.type = "button"; del.className = "btn-del"; del.textContent = "×"; del.title = t("ddsRemoveItem");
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

// ---- Display filter (TCP & UDP only) ------------------------------------

const checkFilter = latest(text => api("GET", "/filters/check?filter=" + encodeURIComponent(text)), (answer, text) => {
    const error = answer?.error;
    const wrap = byId("filter-wrap"), errEl = byId("filter-err");
    wrap.classList.toggle("valid", !!text && !error);
    wrap.classList.toggle("invalid", !!error);
    errEl.hidden = !error;
    errEl.textContent = error ? error.message : "";
    if (error || text === filterText) return;
    filterText = text;
    if (view && transportName() !== "dds") openStream();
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

// ---- Dissector (TCP & UDP only) -----------------------------------------

function highlightRange(name, start, len, nodeEl) {
    for (const el of byId("insp-body").querySelectorAll(".hl, .hl-node")) el.classList.remove("hl", "hl-node");
    if (nodeEl) nodeEl.classList.add("hl-node");
    const end = start + len;
    for (const el of byId("insp-body").querySelectorAll("[data-bidx]")) {
        const idx = Number(el.dataset.bidx);
        if (idx >= start && idx < end) el.classList.add("hl");
    }
    byId("sb-field").textContent = t("sbFieldSelected", { name, offset: start.toString(16).padStart(4, "0"), len });
}

function clearInspector() {
    selectedSeq = 0;
    for (const id of ["insp-copy-text", "insp-copy-hex", "insp-load"]) byId(id).disabled = true;
    byId("insp-meta").textContent = "";
    showInspectorText(t("inspectorEmpty"));
    byId("sb-field").textContent = "";
    window.HORAI_DDS?.renderSampleDetail(null);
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
        const tag = document.createElement("i"); tag.className = "synthetic-tag"; tag.textContent = t("syntheticTag");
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
        byId("insp-meta").textContent = `#${entry.seq} · ${t("unsent")}`;
        return showInspectorText(entry.reason || t("unsent"));
    }
    byId("insp-meta").textContent = `#${entry.seq} · ${entry.size} B` + (packet.synthetic ? ` · ${t("syntheticTag")}` : "");
    if (packet.error) return showInspectorText(packet.error.message);
    const body = byId("insp-body");
    const tree = document.createElement("div");
    tree.className = "dissect-tree";
    tree.append(...packet.layers.map((layer, i) => treeNode(layer, i >= 2 || i === packet.layers.length - 1)));
    const notes = packet.notes.map(text => {
        const p = document.createElement("p"); p.className = "insp-note"; p.textContent = text;
        return p;
    });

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

// ---- State rendering & error helpers ------------------------------------

function showError(message, cause) {
    byId("error").hidden = !message;
    const box = byId("error-text"); box.replaceChildren();
    if (!message) return;
    box.append(message);
    if (cause) {
        const hint = document.createElement("div");
        const strong = document.createElement("strong"); strong.textContent = t("check");
        hint.append(strong, cause); box.append(hint);
    }
}

function explain(reason) {
    const text = String(reason);
    const pairs = [
        [/refused|10061|ECONNREFUSED/i, "hintRefused"],
        [/timed out|timeout|10060/i, "hintTimeout"],
        [/in use|10048|EADDRINUSE/i, "hintInUse"],
        [/invalid.*(addr|socket)|parse|AddrParse/i, "hintAddress"],
        [/dds|xml|topic|qos|domain/i, "hintDds"],
    ];
    const hit = pairs.find(([pattern]) => pattern.test(text));
    return hit ? t(hit[1]) : "";
}

function updateByteAndMtu() {
    const proto = transportName();
    const mode = sendMode();
    let len = encoder.encode(input.value).length;
    if (isBinary()) len = preview.size + (byId("ck-auto").checked ? hexBytes(preview.checksum).length : 0);
    if (proto !== "dds") {
        byId("bytes").textContent = group(len) + " B";
    }
    if (mode === "json") {
        const check = tryParseJson(input.value);
        const badge = byId("json-valid");
        badge.textContent = check.ok ? t("jsonValid") : t("jsonInvalidBadge");
        badge.classList.toggle("bad", !check.ok);
    }
    const mtu = byId("mtu-pill");
    if (mtu && proto === "udp") {
        const info = window.HORAI_ENV?.effectiveMtu?.(selectedAdapterIp())
            || { mtu: 1500, safeUdp: 1472, isOverlay: false };
        mtu.classList.remove("warn", "err");
        const params = {
            len: group(len),
            limit: group(info.safeUdp),
            mtu: group(info.mtu),
        };
        if (len > 65507) {
            mtu.textContent = t("udpMtuErr", params);
            mtu.classList.add("err");
        } else if (len > info.safeUdp) {
            mtu.textContent = t("udpMtuWarn", params);
            mtu.classList.add("warn");
        } else {
            mtu.textContent = t(info.isOverlay ? "udpMtuOverlaySafe" : "udpMtuSafe", params);
        }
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
    const radio = document.querySelector(`input[name=mode][value=${mode}]`);
    if (radio) radio.checked = true;
    input.value = draft?.text ?? "";
    byId("hex-in").value = draft?.hex ?? "";
    byId("ck-auto").checked = draft?.checksum ?? false;
    byId("ck-algo").selectedIndex = 0;
    if (draft) byId("ck-algo").value = draft.algo;
    builderBlocks.splice(0, builderBlocks.length, ...structuredClone(draft?.blocks ?? initialBlocks));
    if (protocol !== "dds") renderBuilderBlocks();
    composeError("");
}

function updateSendAvailability() {
    const dds = transportName() === "dds";
    const hint = byId("send-hint");
    if (dds) {
        const topic = (byId("dds-pub-topic")?.value || window.HORAI_DDS?.state.pubTopic || "").trim();
        const isForm = sendMode() === "form";
        const hasTarget = live && topic.length > 0 && (!isForm || !!window.HORAI_DDS?.state.pubValue);
        const badNum = isForm && [...byId("dds-fields").querySelectorAll("input")].some(i => !i.checkValidity());
        send.disabled = !hasTarget || badNum;
        hint.hidden = !badNum;
        hint.textContent = badNum ? t("sendHintBadNumber") : "";
        byId("repeat-go").disabled = !hasTarget && !repeatTimer;
    } else {
        send.disabled = !live;
        hint.hidden = true;
        byId("repeat-go").disabled = !live && !repeatTimer;
    }
}

function render(state, local) {
    const mode = transportName();
    const tcp = mode === "tcp", udp = mode === "udp", dds = mode === "dds";
    const locked = live || busy;
    document.body.dataset.proto = mode;
    switchDraft(mode);

    // Top bar protocol-specific controls
    byId("endpoint-group").hidden = dds;
    byId("network").disabled = dds || locked;
    byId("tcp-role-seg").hidden = !tcp;
    byId("udp-mode-seg").hidden = !udp;
    byId("settings-net").hidden = dds;
    byId("settings-dds").hidden = !dds;
    byId("profile").disabled = locked;
    byId("locked").hidden = !locked;

    // TCP/UDP options drawer (never shown on DDS)
    byId("tcp-drawer").hidden = !tcp; byId("tcp-drawer").disabled = !tcp || locked;
    byId("udp").hidden = !udp; byId("udp").disabled = !udp || locked;

    // UDP sub-mode fields
    const uMode = udpMode();
    const isUdpMcast = udp && uMode === "multicast";
    byId("udp-bc-bar").hidden = !(udp && uMode === "broadcast");
    byId("udp-mcast-bar").hidden = !isUdpMcast;
    const inlineMcastWrap = byId("udp-mcast-inline-wrap");
    if (inlineMcastWrap) inlineMcastWrap.hidden = !isUdpMcast;
    const inlineMcast = byId("udp-mcast-inline");
    if (inlineMcast) inlineMcast.disabled = locked;
    byId("mtu-pill").hidden = !udp;

    // TCP target placeholder / label
    if (tcp) {
        const isServer = tcpRole() === "server";
        byId("target-input").setAttribute("aria-label", isServer ? t("tcpBind") : t("target"));
    } else if (udp) {
        byId("target-input").setAttribute("aria-label", uMode === "broadcast" ? t("udpBroadcastAddr") : t("target"));
    }
    byId("opts-summary").textContent = dds ? t("optsBtn") : t("optsBtn") + " · " + (tcp ? framingName().toUpperCase() : t(uMode === "broadcast" ? "udpBroadcast" : uMode === "multicast" ? "udpMulticast" : "udpUnicast"));

    // DDS dedicated setup & live health workspace
    byId("dds-workspace-top").hidden = !dds;
    if (dds) {
        window.HORAI_DDS?.renderSetup();
        window.HORAI_DDS?.renderLiveBar();
    }

    // Stream toolbar: DDS vs TCP/UDP
    byId("views").hidden = dds;
    byId("filter-wrap").hidden = dds;
    byId("dds-filter-bar").hidden = !dds;
    byId("rec-quick").hidden = dds;
    byId("stream-head-bytes").hidden = dds;
    byId("stream-head-dds").hidden = !dds;
    byId("filter-lbl-rx").textContent = dds ? t("filterSub") : t("filterRx");
    byId("filter-lbl-tx").textContent = dds ? t("filterPub") : t("filterTx");
    byId("tel-tx-lbl").textContent = dds ? t("statPub") : t("statTx");
    byId("tel-rx-lbl").textContent = dds ? t("statSub") : t("statRx");
    byId("export-label").textContent = dds ? t("exportJson") : t("export");

    // Composer: DDS vs TCP/UDP (NO scenarios, NO HEX, NO builder, NO checksum on DDS!)
    byId("deck-tabs").hidden = false;
    byId("dds-composer-title").hidden = true;
    for (const id of ["sc-rec", "sc-append"]) byId(id).hidden = dds;
    byId("mode-form-wrap").hidden = !dds;
    byId("mode-text-wrap").hidden = dds;
    byId("mode-hex-wrap").hidden = dds;
    byId("mode-builder-wrap").hidden = dds;
    if (dds && !["form", "json"].includes(sendMode())) {
        document.querySelector("input[name=mode][value=form]").checked = true;
    } else if (!dds && sendMode() === "form") {
        document.querySelector("input[name=mode][value=text]").checked = true;
    }

    const activeMode = sendMode();
    const isScenario = deckTab() === "scenario";
    byId("modes").hidden = isScenario;
    byId("gen-meta").hidden = isScenario;
    byId("compose").hidden = isScenario;
    byId("scenario-pane").hidden = !isScenario;
    if (isScenario && !running && !recording) renderScenarioSteps();

    byId("udp-override-bar").hidden = !udp;
    byId("dds-pub-topic-bar").hidden = !dds;
    byId("dds-form-wrap").hidden = !(dds && activeMode === "form");
    byId("hex-dual-wrap").hidden = !(!dds && activeMode === "hex");
    byId("builder-wrap").hidden = !(!dds && activeMode === "builder");
    byId("checksum-bar").hidden = !(!dds && (activeMode === "hex" || activeMode === "builder"));
    byId("json-tools").hidden = activeMode !== "json";
    byId("recent-strip").hidden = dds || store.get("horai-sent", []).length === 0;
    input.hidden = (dds && activeMode === "form") || activeMode === "hex" || activeMode === "builder";

    if (dds) {
        const enteredTopic = (byId("dds-pub-topic")?.value || window.HORAI_DDS?.state.pubTopic || "").trim();
        const pubTopic = window.HORAI_DDS?.findTopicMeta?.(enteredTopic);
        byId("bytes").textContent = pubTopic ? pubTopic.type : "";
        byId("codec").textContent = enteredTopic || "DDS";
        byId("send-label").textContent = t("ddsPublishOnce");
        byId("repeat-go").textContent = repeatTimer ? t("ddsPublishRepeatStop") : t("ddsPublishRepeatStart");
    } else {
        byId("codec").textContent = activeMode === "hex" ? "HEX" : activeMode === "builder" ? "PKT" : activeMode === "json" ? "JSON" : udp ? "UDP" : framingName().toUpperCase();
        byId("send-label").textContent = t("send");
        byId("repeat-go").textContent = repeatTimer ? t("repeatStop") : t("repeatStart");
    }
    input.placeholder = activeMode === "json" ? t("jsonPlaceholder") : t("message");

    // Inspector: Packet Inspector (TCP/UDP) vs Sample Details (DDS)
    byId("insp-bytes-wrap").hidden = dds;
    byId("insp-dds-wrap").hidden = !dds;

    // Statusbar (minimal status only; shortcuts live in Tutorial/Help modal)
    byId("sb-proto").textContent = dds
        ? "DDS · RTPS"
        : udp ? `UDP · ${t(uMode === "broadcast" ? "udpBroadcast" : uMode === "multicast" ? "udpMulticast" : "udpUnicast")}`
        : `${tcpRole() === "server" ? t("tcpServerHelp") : t("tcpHelp")} · ${framingName().toUpperCase()}`;
    byId("sb-field").hidden = dds;
    byId("sb-shortcuts").textContent = "";

    // Connect button
    const connectText = locked && !own && !busy
        ? t("leave")
        : dds ? (locked ? t("disconnectDds") : t("connectDds"))
        : udp ? (locked ? t("disconnectUdp") : t("connectUdp"))
        : tcpRole() === "server" ? (locked ? t("disconnectTcp") : t("connectTcpServer"))
        : (locked ? t("disconnectTcp") : t("connectTcpClient"));

    connect.disabled = busy || (dds && !locked && !window.HORAI_DDS?.canConnect());
    connect.classList.toggle("stop", locked);
    byId("connect-label").textContent = connectText;

    updateSendAvailability();
    byId("run-hint").hidden = true;
    byId("sc-run").disabled = !live || running || recording;
    byId("status").dataset.state = state;
    if (dds && live && window.HORAI_DDS?.state.sessionTopics) {
        byId("status-text").textContent = t("ddsActive", { domain: window.HORAI_DDS.state.sessionTopics.domain });
    } else {
        byId("status-text").textContent = local ? `${t("listening")} ${local}` : t(state);
    }
    for (const chip of document.querySelectorAll("#saved .chip")) chip.disabled = locked;
    updateUdpBroadcastWarning();
    updateByteAndMtu();
    if (!dds) refreshPreview();
    renderEmpty();
    window.HORAI_SAMPLES?.render();
    syncScenarioProto(false);
    const genTab = document.querySelector("input[name=decktab][value=gen] + span");
    if (genTab) genTab.textContent = t(dds ? "tabPublish" : "compose");
    requestAnimationFrame(updateAllSegThumbs);
}

function renderEmpty() {
    const total = rows.children.length;
    const visible = [...rows.children].some(row => !row.hidden);
    const dds = transportName() === "dds";
    byId("empty").hidden = visible;
    byId("empty-body").hidden = true;
    if (total > 0) { byId("empty-title").textContent = t("noMatch"); }
    else if (live) {
        byId("empty-title").textContent = dds ? t("emptyDdsWaitTitle") : t("emptyWaitTitle");
    } else {
        byId("empty-title").textContent = dds ? t("emptyDdsIdleTitle") : t("emptyIdleTitle");
    }
    byId("clear").disabled = byId("export").disabled = total === 0;
}

let lastStats = null;
function renderStats(stats) {
    const now = performance.now();
    const rate = lastStats ? Math.max(0, Math.round(((stats.rx - lastStats.rx) * 1000) / (now - lastStats.at))) : 0;
    lastStats = { rx: stats.rx, at: now };
    const dds = transportName() === "dds";
    byId("st-tx").textContent = group(stats.tx);
    byId("st-txb").textContent = dds ? "" : kib(stats.tx_bytes);
    byId("st-rx").textContent = group(stats.rx);
    byId("st-rxb").textContent = dds ? "" : kib(stats.rx_bytes);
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

async function poll() {
    for (let n = 0; ; n++) {
        const id = view;
        try {
            if (live) {
                const stats = await api("GET", sessionPath("/stats", id));
                if (id === view) {
                    renderStats(stats);
                    if (viewInfo) viewInfo.stats = stats;
                }
            }
            if (recording) await takeRecording("GET", "/record");
            if (n % 2 === 0) {
                const list = (await api("GET", "/sessions")).sessions;
                if (id) {
                    const cur = list.find(s => s.id === id);
                    if (cur && id === view) {
                        viewInfo = cur;
                        if (cur.profile?.transport === "dds") window.HORAI_DDS?.refreshFromSessionInfo(cur);
                    }
                }
                renderSessionsList(list);
                await window.HORAI_SAMPLES?.refresh(list);
            }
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
    if (transportName() === "dds") {
        window.HORAI_DDS?.renderSampleDetail(row.entry);
    } else {
        for (const id of ["insp-copy-text", "insp-copy-hex", "insp-load"]) byId(id).disabled = row.entry.dir === "err";
        renderInspector(row.entry);
    }
}

async function copyFeedback(button, text) {
    const orig = button.textContent;
    try { await navigator.clipboard.writeText(text); button.textContent = t("copied"); } catch {}
    setTimeout(() => (button.textContent = orig), 1400);
}
byId("insp-copy-text").onclick = e => { if (selectedRow) copyFeedback(e.currentTarget, selectedRow.entry.text); };
byId("insp-copy-hex").onclick = e => { if (selectedRow) copyFeedback(e.currentTarget, selectedRow.entry.hex); };
byId("insp-load").onclick = () => {
    if (!selectedRow) return;
    const entry = selectedRow.entry;
    document.querySelector("input[name=decktab][value=gen]").checked = true;
    const useHex = viewMode() === "hex";
    const targetMode = useHex ? "hex" : "text";
    document.querySelector(`input[name=mode][value=${targetMode}]`).checked = true;
    if (useHex) byId("hex-in").value = entry.hex;
    else input.value = entry.text;
    idleOrActive();
};
byId("dds-copy-json").onclick = e => {
    if (!selectedRow) return;
    let out = selectedRow.entry.text;
    try { out = JSON.stringify(JSON.parse(out), null, 2); } catch {}
    copyFeedback(e.currentTarget, out);
};
byId("dds-load-pub").onclick = () => {
    if (!selectedRow) return;
    const topic = window.HORAI_DDS.topicOfEntry(selectedRow.entry);
    document.querySelector("input[name=decktab][value=gen]").checked = true;
    window.HORAI_DDS.loadJsonIntoPublisher(topic, selectedRow.entry.text);
    idleOrActive();
};

const filterValue = () => document.querySelector("input[name=filter]:checked").value;
function matches(row) {
    const dir = filterValue();
    if (dir === "rx" && row.dataset.dir !== "rx") return false;
    if (dir === "tx" && row.dataset.dir === "rx") return false;
    if (transportName() === "dds" && window.HORAI_DDS) {
        if (!window.HORAI_DDS.matchesDdsFilter(row.entry)) return false;
    }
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
    const isDds = entry.transport === "dds";
    row.className = "entry " + (isDds ? "entry-dds" : "entry-bytes");
    row.dataset.dir = entry.dir;
    row.entry = entry;
    const head = document.createElement("button");
    head.type = "button";
    head.className = "entry-head " + (isDds ? "dds-cols" : "byte-cols");
    const rail = document.createElement("span"); rail.className = "rail"; head.append(rail);

    if (isDds) {
        const dirName = entry.dir === "rx" ? t("dirSub") : entry.dir === "tx" ? t("dirPub") : t("dirErr");
        const topic = window.HORAI_DDS.topicOfEntry(entry);
        const fields = entry.reason ?? window.HORAI_DDS.summarizeFields(entry.text);
        const inst = entry.dds ? window.HORAI_DDS.instanceLabel(entry.dds.instance_state) : "";
        for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["topic", topic], ["preview", fields], ["inst", inst]]) {
            const cell = document.createElement("span");
            cell.className = name;
            cell.textContent = value;
            head.append(cell);
        }
    } else {
        const dirName = entry.dir === "rx" ? t("dirRx") : entry.dir === "tx" ? t("dirTx") : t("dirErr");
        for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["peer", entry.peer], ["size", entry.dir === "err" ? t("unsent") : entry.size + " B"], ["preview", previewOf(entry)]]) {
            const cell = document.createElement("span");
            cell.className = name + (name === "peer" && entry.transport === "udp" && entry.dir === "rx" ? " udp-src" : "");
            cell.textContent = value;
            head.append(cell);
        }
    }
    head.onclick = () => selectRow(row);
    row.append(head);
    return row;
}

function enqueue(entry) {
    (paused ? held : queue).push(entry);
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
        if (entry.dir === "rx") window.HORAI_TUTORIAL?.notifyEvent("rx", entry);
        if (entry.dir === "tx") window.HORAI_TUTORIAL?.notifyEvent("tx", entry);
    }
    rows.append(fragment);
    while (rows.children.length > MAX_ENTRIES) { if (rows.firstElementChild === selectedRow) selectedRow = null; rows.firstElementChild.remove(); }
    if (!selectedSeq && lastRow) selectRow(lastRow);
    updateCounts(); renderEmpty();
    if (follow) scroller.scrollTop = scroller.scrollHeight;
    else {
        unseen += batch.length;
        byId("jump").hidden = false;
        byId("jump-text").textContent = (transportName() === "dds" ? t("newSamples") : t("newMessages")) + " " + group(unseen);
    }
}

function updatePause() {
    byId("pause").setAttribute("aria-pressed", String(paused));
    byId("pause-text").textContent = paused ? t("resume") + (held.length ? ` (${group(held.length)})` : "") : t("pause");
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
for (const radio of document.querySelectorAll("input[name=view]")) radio.onchange = () => {
    if (transportName() === "dds") return;
    for (const row of rows.children) row.querySelector(".preview").textContent = previewOf(row.entry);
};

byId("export").onclick = () => {
    const isDds = transportName() === "dds";
    const a = document.createElement("a");
    const fmt = isDds ? "json" : "csv&bom=true";
    const flt = isDds ? "" : encodeURIComponent(filterText);
    a.href = "/api/v1" + sessionPath(`/export?format=${fmt}&after=${clearedAt}&filter=${flt}`);
    a.download = ""; a.click();
};

// ---- Saved Connections & Recent Sends -----------------------------------

const profileKey = p => JSON.stringify(p);
function renderSaved() {
    const list = store.get("horai-profiles", []).filter(p => p.transport !== "dds");
    byId("saved-box").hidden = list.length === 0;
    byId("saved").replaceChildren(...list.map(p => {
        const chip = document.createElement("button"); chip.type = "button"; chip.className = "chip"; chip.disabled = live || busy;
        const kind = document.createElement("b"); kind.textContent = p.transport.toUpperCase() + (p.framing ? "/" + p.framing.toUpperCase() : "");
        const where = document.createElement("span"); where.textContent = p.target || p.bind || "";
        chip.append(kind, where);
        chip.onclick = () => { fillProfile(p); showError(""); render("idle"); };
        return chip;
    }));
}
function fillProfile(p) {
    const trRadio = document.querySelector(`input[name=transport][value=${p.transport}]`);
    if (trRadio) trRadio.checked = true;
    if (p.transport === "tcp") {
        const r = document.querySelector(`input[name=tcp_role][value=${p.role || "client"}]`);
        if (r) r.checked = true;
        if (p.framing) { const fr = document.querySelector(`input[name=framing][value=${p.framing}]`); if (fr) fr.checked = true; }
        byId("target-input").value = (p.role === "server" ? p.bind : p.target) || "127.0.0.1:9000";
    } else if (p.transport === "udp") {
        const m = p.broadcast ? "broadcast" : (p.multicast?.length ? "multicast" : "unicast");
        const mr = document.querySelector(`input[name=udp_mode][value=${m}]`);
        if (mr) mr.checked = true;
        if (p.bind) setup.elements.bind.value = p.bind;
        if (p.target) byId("target-input").value = p.target;
        if (p.multicast?.length) {
            byId("udp-mcast-group").value = p.multicast[0];
            const inlineMcast = byId("udp-mcast-inline");
            if (inlineMcast) inlineMcast.value = p.multicast[0];
        }
    }
}
function remember(p) {
    if (p.transport === "dds") return;
    store.set("horai-profiles", [p, ...store.get("horai-profiles", []).filter(x => profileKey(x) !== profileKey(p))].slice(0, 5));
    renderSaved();
}
function renderRecent() {
    const list = store.get("horai-sent", []);
    byId("recent-strip").hidden = list.length === 0 || transportName() === "dds";
    byId("recent-empty").hidden = true; byId("recent-clear").hidden = list.length === 0;
    byId("recent-list").replaceChildren(...list.map(item => {
        const li = document.createElement("li");
        const load = document.createElement("button"); load.type = "button"; load.className = "chip";
        const kind = document.createElement("b"); kind.textContent = item.mode.toUpperCase();
        const text = document.createElement("span"); text.textContent = item.text.replace(/\s+/g, " ");
        load.append(kind, text);
        load.onclick = () => {
            const m = item.mode;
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
    if (transportName() === "dds") return;
    store.set("horai-sent", [{ mode, text }, ...store.get("horai-sent", []).filter(x => !(x.mode === mode && x.text === text))].slice(0, 8));
    renderRecent();
}
byId("recent-clear").onclick = () => { store.set("horai-sent", []); renderRecent(); };

// ---- Sessions -----------------------------------------------------------

function openStream() {
    stream?.close();
    emptyLog();
    lastSeq = clearedAt;
    byId("total").title = t("totalHint");
    const flt = transportName() === "dds" ? "" : encodeURIComponent(filterText);
    const mine = stream = new EventSource("/api/v1" + sessionPath(`/events?after=${clearedAt}&filter=${flt}`));
    const on = (type, act) => mine.addEventListener(type, e => { if (mine === stream) act(JSON.parse(e.data)); });
    on("frame", entry => { if (entry.seq > lastSeq) { lastSeq = entry.seq; enqueue(entry); } });
    on("missed", ({ missed }) => { byId("total").title = `${t("totalHint")} (${group(missed)}${t("missedHint")})`; });
    on("status", ({ seq, status }) => {
        if (["peers", "qos_mismatch", "deadline_missed"].includes(status.state)) {
            window.HORAI_DDS?.onStatusEvent(status);
            return;
        }
        if (status.state !== "warning" || seq <= warnedSeq) return;
        warnedSeq = seq;
        showError(`${t("errWarning")} (${status.detail})`, explain(status.detail));
    });
    on("closed", ({ reason }) => {
        mine.close();
        if (live) ended(reason ? { message: `${t("errFailed")} (${reason})`, cause: explain(reason) } : stopping ? null : { message: t("errClosedElsewhere") });
    });
    mine.onerror = async () => {
        const id = view;
        try { await api("GET", sessionPath("", id)); }
        catch { if (mine === stream && live) { mine.close(); ended({ message: t("errNetwork") }); } }
    };
}

function show(info, mine) {
    if (live) leave();
    view = info.id; viewInfo = info; live = info.state === "active"; own = mine; stopping = false;
    clearedAt = 0; warnedSeq = info.last_seq; connectedAt = live ? info.created_millis : 0; lastStats = null; localAddress = info.local;
    sessionStorage.setItem("horai-session", JSON.stringify({ id: view, own }));
    fillProfile(info.profile);
    clearInspector();
    openStream();
    renderStats(info.stats);
    renderUptime();
    showError(info.error ? `${t("errFailed")} (${info.error})` : "", explain(info.error ?? ""));
    window.HORAI_DDS?.onSessionOpened(info);
    idleOrActive();
    renderSaved();
    renderRecent();
    refreshSessions().catch(() => {});
}

function ended(problem) {
    live = false; connectedAt = 0;
    stopRepeat();
    if (!problem && !stopping) stopScenario();
    if (recording) { setRecording(false); takeRecording("POST", "/record/stop").catch(() => {}); }
    window.HORAI_DDS?.onSessionClosed();
    render("idle"); renderSaved(); renderRecent(); renderUptime();
    if (problem) showError(problem.message, problem.cause); else showError("");
    refreshSessions().catch(() => {});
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
    setTimeout(() => { if (live && view === id) leave(); }, 1500);
}

async function executeOpenSession(profile) {
    busy = true; render("busy");
    try {
        const info = await api("POST", "/sessions", profile);
        busy = false;
        show(info, true);
        remember(profile);
    } catch (error) {
        busy = false; render("idle");
        showError(`${t("errFailed")} (${error.message})`, explain(error.message));
    }
}

setup.onchange = e => {
    const n = e.target.name;
    if (n === "transport") {
        showError("");
        if (!live) {
            emptyLog();
            clearInspector();
            lastStats = null;
            renderStats({ tx: 0, tx_bytes: 0, rx: 0, rx_bytes: 0 });
        }
        if (transportName() === "udp") syncUdpModeDefaults(false);
        if (transportName() === "dds") window.HORAI_DDS?.renderPublisher();
        render(live ? "active" : "idle", live ? localAddress : null);
        window.HORAI_ENV?.renderBadge?.();
        window.HORAI_TUTORIAL?.updateProtocolPrompt();
    } else if (n === "framing") {
        showError(""); idleOrActive();
    } else if (n === "tcp_role") {
        if (tcpRole() === "server") {
            const ip = selectedAdapterIp();
            byId("target-input").value = `${ip}:${portOf(byId("target-input").value) || 9000}`;
        } else if (hostOf(byId("target-input").value) === "0.0.0.0") {
            byId("target-input").value = `127.0.0.1:${portOf(byId("target-input").value) || 9000}`;
        }
        showError(""); idleOrActive();
    } else if (n === "udp_mode") {
        syncUdpModeDefaults(true);
        showError(""); idleOrActive();
    }
};

setup.onsubmit = async e => {
    e.preventDefault();
    if (busy) return;
    if (live) return disconnect();
    showError("");

    const proto = transportName();
    if (proto === "dds") {
        try {
            const profile = window.HORAI_DDS.buildConnectProfile();
            await executeOpenSession(profile);
        } catch (err) {
            showError(err.message, t("hintDds"));
        }
        return;
    }

    if (proto === "tcp") {
        const role = tcpRole();
        const addr = byId("target-input").value.trim();
        const profile = { transport: "tcp", role, framing: framingName() };
        if (role === "server") {
            profile.bind = addr;
        } else {
            profile.target = addr;
            if (selectedAdapterIp() !== "0.0.0.0") profile.bind = `${selectedAdapterIp()}:0`;
        }
        await executeOpenSession(profile);
        return;
    }

    if (proto === "udp") {
        const mode = udpMode();
        const target = byId("target-input").value.trim();
        const bind = setup.elements.bind.value.trim() || "127.0.0.1:0";
        const profile = { transport: "udp", bind, target };
        if (mode === "broadcast") {
            profile.broadcast = true;
            if (!isLoopbackIp(hostOf(target))) {
                openBroadcastConfirm(profile);
                return;
            }
        } else if (mode === "multicast") {
            const grp = byId("udp-mcast-group").value.trim();
            if (grp) profile.multicast = [grp];
            const adapterIp = selectedAdapterIp();
            if (adapterIp && adapterIp !== "0.0.0.0") profile.interface = adapterIp;
        }
        await executeOpenSession(profile);
    }
};

let shownSessions = "";
async function refreshSessions() {
    const list = (await api("GET", "/sessions")).sessions;
    renderSessionsList(list);
}
function renderSessionsList(allSessions) {
    const all = (allSessions || []).filter(s => s.id !== view);
    const list = [...all.filter(s => s.state === "active"), ...all.filter(s => s.state !== "active").slice(-ENDED_SESSIONS_SHOWN)];
    const key = JSON.stringify([window.HORAI_I18N.lang, list.map(s => [s.id, s.state, s.last_seq])]);
    if (key === shownSessions) return;
    shownSessions = key;
    byId("sessions-box").hidden = list.length === 0;
    byId("sessions").replaceChildren(...list.map(s => {
        const item = document.createElement("span"); item.className = "session-item"; item.dataset.state = s.state;
        const chip = document.createElement("button"); chip.type = "button"; chip.className = "chip"; chip.title = s.id;
        const kind = document.createElement("b"); kind.textContent = s.profile.transport.toUpperCase();
        const text = document.createElement("span");
        const name = s.sample || s.profile.target || s.profile.bind || (s.profile.topics ? s.profile.topics.map(x => x.topic).join(",") : s.local) || s.id;
        text.textContent = `${name} · ${s.state === "active" ? t("sessionActive") : t("sessionClosed")} · ${t("sessionCount", { n: group(s.stats.tx + s.stats.rx) })}`;
        chip.append(kind, text);
        chip.onclick = async () => {
            try { show(await api("GET", sessionPath("", s.id)), false); } catch (e) { showError(e.message); }
        };
        const close = document.createElement("button"); close.type = "button"; close.className = "btn-del"; close.textContent = "×";
        close.title = s.state === "active" ? t("closeSessionTitle") : t("deleteLogTitle");
        close.onclick = async () => {
            try { await api("DELETE", sessionPath("", s.id)); await refreshSessions(); await window.HORAI_SAMPLES?.refresh(); } catch (e) { showError(e.message); }
        };
        item.append(chip, close);
        return item;
    }));
}

async function resumeSession() {
    const last = tryParseJson(sessionStorage.getItem("horai-session")).value;
    if (!last) return;
    try { show(await api("GET", sessionPath("", last.id)), last.own); }
    catch { sessionStorage.removeItem("horai-session"); }
}

// ---- Compose & Send / Publish -------------------------------------------

function composeError(msg) {
    const box = byId("compose-error"); box.hidden = !msg; box.textContent = msg || "";
}
const TEXT_KEYS = { text: "text", json: "json", form: "json", hex: "hex" };
function textRequest(mode, text) {
    const request = { [TEXT_KEYS[mode]]: text };
    if (mode === "hex" && byId("ck-auto").checked) request.checksum = byId("ck-algo").value;
    return withTarget(request);
}
function withTarget(request) {
    const to = transportName() === "udp" ? byId("udp-to").value.trim() : "";
    return to ? { ...request, to } : request;
}
function composed() {
    if (transportName() === "dds") {
        return window.HORAI_DDS.currentPublishRequest();
    }
    const mode = sendMode();
    if (mode === "builder") return builderBlocks.length ? withTarget(structuredClone(binaryRequest())) : null;
    const text = mode === "hex" ? byId("hex-in").value.trim() : input.value;
    return text ? textRequest(mode, text) : null;
}

async function transmit(request) {
    if (!live) return false;
    composeError("");
    if (typeof request.json === "string" && !tryParseJson(request.json).ok) {
        stopRepeat(); composeError(t("errJsonInvalid")); return false;
    }
    inFlight++;
    const id = view;
    try {
        const ack = await api("POST", sessionPath("/send"), request);
        if (!ack?.seq) throw new Error(t("errSend"));
        if (view === id && live && !running) showError("");
        return true;
    } catch (e) {
        stopRepeat();
        if (view === id) showError(`${t("errSend")} (${e.message})`, explain(e.message));
        return false;
    } finally { inFlight--; }
}

async function rememberComposed(request) {
    if (transportName() === "dds") return;
    if (request.blocks) { await refreshPreview(); if (preview.hex) rememberSent("hex", preview.hex); }
    else if (request.hex) rememberSent("hex", request.hex);
    else rememberSent(request.json ? "json" : "text", typeof request.json === "string" ? request.json : JSON.stringify(request.json ?? request.text));
}

async function submit() {
    const request = send.disabled ? null : composed();
    if (request && await transmit(request)) rememberComposed(request);
}

byId("compose").onsubmit = e => { e.preventDefault(); submit(); };
input.onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
byId("hex-in").onkeydown = e => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(); } };
input.oninput = () => {
    updateByteAndMtu();
    if (transportName() === "dds" && sendMode() === "json") {
        const p = tryParseJson(input.value);
        if (p.ok && p.value && typeof p.value === "object") window.HORAI_DDS.state.pubValue = p.value;
    }
    if (!byId("compose-error").hidden) composeError("");
};
for (const radio of document.querySelectorAll("input[name=mode], input[name=decktab]")) {
    radio.onchange = () => {
        composeError("");
        if (transportName() === "dds" && sendMode() === "form") window.HORAI_DDS.renderPublisher();
        idleOrActive();
    };
}
byId("json-format").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value, null, 2); updateByteAndMtu(); } };
byId("json-minify").onclick = () => { const p = tryParseJson(input.value); if (p.ok) { input.value = JSON.stringify(p.value); updateByteAndMtu(); } };

// ---- Repeat / Periodic Publish ------------------------------------------

function stopRepeat() {
    clearInterval(repeatTimer); repeatTimer = 0;
    const go = byId("repeat-go");
    go.textContent = transportName() === "dds" ? t("ddsPublishRepeatStart") : t("repeatStart");
    go.classList.remove("on");
    updateSendAvailability();
    byId("repeat-state").textContent = "";
}
byId("repeat-go").onclick = async () => {
    if (repeatTimer) return stopRepeat();
    const interval = Math.max(20, Number(byId("interval").value) || 1000);
    const times = Math.max(0, Number(byId("times").value) || 0);
    const request = composed();
    if (!request) return composeError(t("message"));
    let count = 1;
    if (times !== 1) {
        const go = byId("repeat-go");
        go.textContent = transportName() === "dds" ? t("ddsPublishRepeatStop") : t("repeatStop");
        go.classList.add("on");
        repeatTimer = setInterval(() => {
            const req = composed() || request;
            if (inFlight < MAX_IN_FLIGHT) { count++; transmit(req); }
            byId("repeat-state").textContent = group(count) + (times ? "/" + group(times) : "");
            if (times && count >= times) stopRepeat();
        }, interval);
    }
    if (await transmit(request)) rememberComposed(request);
};

// ---- Scenario builder, runner and recorder -------------------------------
// Scenarios belong to one protocol (tcp / udp / dds). Each protocol has its own step wording and
// fields over the same four stored kinds (send, delay, expect, loop):
//   TCP  send: text|json|hex data, × n every ms · expect: text|hex in the reply · loop: the n steps above
//   UDP  send: datagram to host:port (empty: session target) · expect: datagram, optionally from host:port
//   DDS  send = publish a JSON sample to a topic, × n every ms · expect = wait for a sample of a topic

let allScenarios = [], scenarios = [], scProto = null;
let activeScenarioIdx = 0, scSteps = [], scStatuses = [];
let runId = null, running = false, recording = false, recorded = 0;

// Scenarios saved before they carried a protocol: guess it from their steps.
function inferScenarioProto(scenario) {
    const to = (scenario.steps || []).filter(s => s.kind === "send" && s.to).map(s => s.to);
    if (to.some(v => v.includes(":"))) return "udp";
    if (to.length) return "dds";
    return "tcp";
}
async function loadScenarios(select) {
    allScenarios = (await api("GET", "/scenarios")).scenarios;
    const untagged = allScenarios.filter(s => !s.proto);
    for (const s of untagged) s.proto = inferScenarioProto(s);
    await Promise.allSettled(untagged.map(s => api("POST", "/scenarios", s)));
    syncScenarioProto(true, select);
}
// Shows the saved scenarios of the protocol on screen; nothing of the other protocols.
function syncScenarioProto(force, select) {
    const proto = transportName();
    if (!force && proto === scProto) return;
    scProto = proto;
    scenarios = allScenarios.filter(s => s.proto === proto);
    activeScenarioIdx = Math.max(0, scenarios.findIndex(s => s.name === select));
    scSteps = scenarios.length ? structuredClone(scenarios[activeScenarioIdx].steps) : [];
    scStatuses = [];
    renderScenarioSelect();
    renderScenarioSteps();
}
async function moveLocalScenarios() {
    const local = store.get("horai-scenarios", []);
    if (!Array.isArray(local) || !local.length) return;
    const known = new Set((await api("GET", "/scenarios")).scenarios.map(s => s.name));
    const failed = [];
    for (const s of local) if (!known.has(s.name)) await api("POST", "/scenarios", { ...s, proto: s.proto || inferScenarioProto(s) }).catch(() => failed.push(s));
    if (failed.length) return store.set("horai-scenarios", failed);
    localStorage.removeItem("horai-scenarios"); localStorage.removeItem("sf-scenarios");
}
function renderScenarioSelect() {
    const sel = byId("sc-select");
    if (scenarios.length) sel.replaceChildren(...scenarios.map((s, i) => new Option(s.name, String(i))));
    else sel.replaceChildren(new Option(t("scenarioNoneSaved"), ""));
    sel.value = scenarios.length ? String(activeScenarioIdx) : "";
    byId("sc-name").value = scenarios[activeScenarioIdx]?.name || "";
    byId("sc-name").placeholder = t("scenarioName");
}
const scDrag = { from: null };
function moveScenarioStep(from, to) {
    const [moved] = scSteps.splice(from, 1);
    scSteps.splice(to, 0, moved);
    if (scStatuses.length) { const [ms] = scStatuses.splice(from, 1); scStatuses.splice(to, 0, ms); }
    renderScenarioSteps();
}

const scKey = kind => `sc_${scProto || transportName()}_${kind}`;
function scInput(value, placeholder, apply, cls = "grow") {
    const el = document.createElement("input");
    el.className = cls; el.value = value || ""; el.placeholder = placeholder || ""; el.title = placeholder || "";
    el.spellcheck = false; el.autocomplete = "off";
    el.oninput = () => apply(el.value);
    return el;
}
function scNumber(value, min, fallback, apply, title, onchange) {
    const el = document.createElement("input");
    el.type = "number"; el.className = "num"; el.min = String(min); el.value = String(value);
    el.title = title || ""; el.setAttribute("aria-label", title || "");
    el.oninput = () => apply(Math.max(min, Math.round(Number(el.value)) || fallback));
    if (onchange) el.onchange = onchange;
    return el;
}
function scSelect(options, value, apply) {
    const el = document.createElement("select");
    for (const [v, label] of options) el.append(new Option(label, v));
    el.value = value; el.onchange = () => apply(el.value);
    return el;
}
const scUnit = text => { const u = document.createElement("span"); u.textContent = text; return u; };
const scJsonSteps = new WeakSet();

function scJsonTextarea(step) {
    const json = document.createElement("textarea");
    json.className = "sc-json"; json.rows = 4; json.spellcheck = false; json.value = step.payload || "";
    json.placeholder = "{ }";
    const check = () => { json.classList.toggle("bad", !!json.value.trim() && !tryParseJson(json.value).ok); };
    json.oninput = () => { step.payload = json.value; check(); };
    check();
    return json;
}

function scDdsEmptyGuide() {
    const box = document.createElement("div");
    box.className = "dds-empty-guide compact";
    const p = document.createElement("p");
    p.className = "dds-note";
    p.textContent = t("ddsNoTopicsGuide");
    const acts = document.createElement("div");
    acts.className = "dds-empty-acts";
    const setupBtn = document.createElement("button");
    setupBtn.type = "button";
    setupBtn.className = "btn-soft compact";
    setupBtn.textContent = t("ddsOpenSetupBtn");
    setupBtn.onclick = () => window.HORAI_DDS?.openSetupForDocs?.();
    const sampleBtn = document.createElement("button");
    sampleBtn.type = "button";
    sampleBtn.className = "btn-soft compact";
    sampleBtn.textContent = t("ddsDocSampleBtn");
    sampleBtn.onclick = () => window.HORAI_SAMPLES?.openDrawer?.();
    acts.append(setupBtn, sampleBtn);
    box.append(p, acts);
    return box;
}

function scSendRows(step, proto) {
    const rows = [];
    const main = document.createElement("div"); main.className = "sc-step-row";
    if (proto === "dds") {
        const dds = window.HORAI_DDS;
        const sel = document.createElement("select");
        sel.className = "sel grow sc-topic-select";
        sel.setAttribute("aria-label", t("ddsPublishTopic"));
        const pop = dds.populateTopicSelect(sel, {
            kind: "publish",
            current: step.to || "",
            includeAny: false,
            includeSecondary: true,
        });
        if (!step.to && pop.selected) {
            step.to = pop.selected;
            if (!step.payload?.trim() || step.payload.trim() === "{}") {
                step.payload = dds.topicSampleJson(step.to);
            }
        }
        sel.onchange = () => {
            step.to = sel.value;
            step.payload = dds.topicSampleJson(step.to);
            renderScenarioSteps();
        };
        main.append(sel);

        const meta = dds.findTopicMeta(step.to);
        const typeInfo = dds.findTypeForTopic(step.to);
        if (meta?.publish) {
            const chip = scUnit(dds.qosBrief(meta.publish)); chip.className = "sc-chip";
            main.append(chip);
        }

        const jsonOpen = scJsonSteps.has(step);
        if (typeInfo) {
            const resetBtn = document.createElement("button");
            resetBtn.type = "button";
            resetBtn.className = "btn-soft compact";
            resetBtn.textContent = t("ddsResetForm");
            resetBtn.onclick = () => {
                step.payload = JSON.stringify(typeInfo.sample, null, 2);
                renderScenarioSteps();
            };
            main.append(resetBtn);
        }
        const jsonToggle = document.createElement("button");
        jsonToggle.type = "button";
        jsonToggle.className = "btn-soft compact sc-json-toggle" + (jsonOpen ? " active" : "");
        jsonToggle.setAttribute("aria-pressed", String(jsonOpen));
        jsonToggle.textContent = t("modeJson");
        jsonToggle.onclick = () => {
            if (scJsonSteps.has(step)) scJsonSteps.delete(step);
            else scJsonSteps.add(step);
            renderScenarioSteps();
        };
        main.append(jsonToggle);
        rows.push(main);

        if (!pop.hasTopics && !typeInfo) {
            rows.push(scDdsEmptyGuide());
            if (jsonOpen) {
                const jrow = document.createElement("div"); jrow.className = "sc-step-row"; jrow.append(scJsonTextarea(step));
                rows.push(jrow);
            }
        } else if (typeInfo && !jsonOpen) {
            const parsed = tryParseJson(step.payload || "");
            const formObj = dds.normalizeStructValue(typeInfo, parsed.ok ? parsed.value : null);
            if (!step.payload?.trim() || step.payload.trim() === "{}") {
                step.payload = JSON.stringify(formObj, null, 2);
            }
            const formWrap = document.createElement("div");
            formWrap.className = "sc-dds-form dds-fields-tree";
            dds.renderStructuredForm(formWrap, typeInfo, formObj, {
                compact: true,
                onChange: () => {
                    step.payload = JSON.stringify(formObj, null, 2);
                },
                onValidityChange: valid => {
                    formWrap.classList.toggle("has-invalid", !valid);
                },
            });
            rows.push(formWrap);
        } else {
            if (!typeInfo && step.to) {
                const note = document.createElement("p");
                note.className = "dds-note sc-dds-note";
                note.textContent = t("ddsNoPublishTopics");
                rows.push(note);
            }
            const jrow = document.createElement("div"); jrow.className = "sc-step-row"; jrow.append(scJsonTextarea(step));
            rows.push(jrow);
        }
    } else {
        const mode = step.mode || "text";
        main.append(scSelect(["text", "json", "hex"].map(m => [m, m.toUpperCase()]), mode, v => { step.mode = v; renderScenarioSteps(); }));
        if (mode !== "json") main.append(scInput(step.payload, t("scPayload"), v => { step.payload = v; }));
        rows.push(main);
        if (mode === "json") {
            const jrow = document.createElement("div"); jrow.className = "sc-step-row"; jrow.append(scJsonTextarea(step));
            rows.push(jrow);
        }
        if (proto === "udp") {
            const dest = document.createElement("div"); dest.className = "sc-step-row";
            dest.append(scUnit(t("scTo")), scInput(step.to, t("scToUdp"), v => { step.to = v.trim(); }));
            rows.push(dest);
        }
    }
    const rep = document.createElement("div"); rep.className = "sc-step-row";
    const n = step.repeat || 1;
    const intervalWrap = document.createElement("span");
    intervalWrap.className = "sc-rep-interval";
    intervalWrap.hidden = n <= 1;
    intervalWrap.append(scUnit(t("scEvery")), scNumber(step.interval_ms || 0, 0, 0, v => { if (v > 0) step.interval_ms = v; else delete step.interval_ms; }, t("scIntervalMs")), scUnit("ms"));
    rep.append(
        scUnit("×"),
        scNumber(n, 1, 1, v => {
            if (v > 1) step.repeat = v; else delete step.repeat;
            intervalWrap.hidden = v <= 1;
        }, t("scRepeatTimes")),
        scUnit(t("scRepeatUnit")),
        intervalWrap,
    );
    rows.push(rep);
    return rows;
}

function scExpectRows(step, proto) {
    const rows = [];
    const main = document.createElement("div"); main.className = "sc-step-row";
    if (proto === "dds") {
        const sel = document.createElement("select");
        sel.className = "sel sc-topic-select";
        sel.setAttribute("aria-label", t("ddsPublishTopic"));
        window.HORAI_DDS.populateTopicSelect(sel, {
            kind: "subscribe",
            current: step.topic || "",
            includeAny: true,
            anyLabel: t("scTopicSub"),
            includeSecondary: true,
        });
        sel.onchange = () => { step.topic = sel.value; };
        main.append(sel,
            scInput(step.pattern, t("scPatternDds"), v => { step.pattern = v; }));
        step.match = "text";
    } else {
        main.append(scSelect([["text", t("scenarioMatchText")], ["hex", t("scenarioMatchHex")]], step.match || "text", v => { step.match = v; }),
            scInput(step.pattern, proto === "udp" ? t("scPatternUdp") : t("scPatternTcp"), v => { step.pattern = v; }));
    }
    rows.push(main);
    const opt = document.createElement("div"); opt.className = "sc-step-row";
    if (proto === "udp") opt.append(scUnit(t("scFrom")), scInput(step.from, t("scFromUdp"), v => { if (v.trim()) step.from = v.trim(); else delete step.from; }));
    opt.append(scUnit(t("scTimeout")), scNumber(step.timeout || 1500, 100, 1500, v => { step.timeout = v; }, t("scTimeout")), scUnit("ms"));
    rows.push(opt);
    return rows;
}

function scLoopRows(step, idx) {
    const row = document.createElement("div"); row.className = "sc-step-row";
    const above = Math.max(idx, 1);
    const covered = Math.min(step.steps || idx || 1, above);
    const range = scUnit(""); range.className = "sc-chip";
    const showRange = () => {
        const k = Math.min(step.steps || idx || 1, above);
        range.textContent = idx ? (k === 1 ? `#${idx}` : `#${idx - k + 1}–#${idx}`) : "";
    };
    row.append(
        scUnit(t("scLoopPre")),
        scNumber(covered, 1, 1, v => { step.steps = Math.min(v, above); showRange(); }, t("scLoopSteps")),
        scUnit(t("scLoopMid")),
        scNumber(step.count || 2, 1, 2, v => { step.count = v; }, t("scenarioLoopTimes")),
        scUnit(t("scLoopPost")),
        scUnit(t("scEvery")),
        scNumber(step.interval_ms || 0, 0, 0, v => { if (v > 0) step.interval_ms = v; else delete step.interval_ms; }, t("scIntervalMs")),
        scUnit("ms"),
        range,
    );
    showRange();
    return [row];
}

function renderScenarioSteps() {
    const proto = transportName();
    if (!running && !recording && !scStatuses.length) {
        byId("sc-summary").className = "sc-summary";
        byId("sc-summary").textContent = t("scenarioReady");
    }
    byId("sc-count").textContent = String(scSteps.length);
    for (const btn of document.querySelectorAll(".sc-addbar [data-add]")) {
        btn.textContent = "+ " + t(scKey(btn.dataset.add));
        btn.hidden = false;
    }
    const list = byId("sc-steps"); list.replaceChildren();
    scSteps.forEach((step, idx) => {
        const st = scStatuses[idx] || { state: "idle", label: t("scenarioStatePending") };
        const li = document.createElement("li"); li.className = "sc-step"; li.dataset.kind = step.kind; li.dataset.st = st.state;
        const grip = makeDragGrip(idx, scSteps, moveScenarioStep);
        const main = document.createElement("div"); main.className = "sc-step-main";

        const head = document.createElement("div"); head.className = "sc-step-head";
        head.innerHTML = `<span class="sc-idx">#${idx + 1}</span><span class="sc-kind"></span>`;
        head.querySelector(".sc-kind").textContent = t(scKey(step.kind));
        const badge = document.createElement("span"); badge.className = "sc-badge " + st.state; badge.textContent = st.label; badge.title = st.title || "";
        const del = document.createElement("button"); del.type = "button"; del.className = "btn-del"; del.textContent = "×";
        del.onclick = () => { scSteps.splice(idx, 1); scStatuses.splice(idx, 1); renderScenarioSteps(); };
        head.append(badge, del);

        let rows;
        if (step.kind === "send") rows = scSendRows(step, proto);
        else if (step.kind === "expect") rows = scExpectRows(step, proto);
        else if (step.kind === "delay") {
            const row = document.createElement("div"); row.className = "sc-step-row";
            row.append(scNumber(step.ms || 200, 10, 100, v => { step.ms = v; }, t("scenarioWaitMs")), scUnit(t("scenarioWaitMs")));
            rows = [row];
        } else rows = scLoopRows(step, idx);
        main.append(head, ...rows);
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
    for (const id of ["sc-rec", "rec-quick"]) {
        const b = byId(id);
        b.setAttribute("aria-pressed", String(on));
        b.textContent = on ? t("recStop") : id === "sc-rec" ? t("recNew") : t("recStart");
    }
    byId("sc-append").hidden = on || transportName() === "dds";
    byId("sc-run").disabled = !live || running || on;
}
async function takeRecording(method, path) {
    const id = view;
    const { steps, missed } = await api(method, sessionPath(path));
    if (id !== view) return;
    if (missed) return showError(`${missed}${t("missedHint")}`);
    if (steps.length <= recorded) return;
    scSteps.push(...steps.slice(recorded));
    recorded = steps.length;
    renderScenarioSteps();
}
async function toggleRecording(fresh = false) {
    if (!live) return showError(t("errNeedSession"));
    const on = !recording;
    if (fresh && on && scSteps.length && !confirm(t("scenarioConfirmReset"))) return;
    try {
        if (on) {
            await api("POST", sessionPath("/record/start"));
            recorded = 0;
            if (fresh) { scSteps = []; byId("sc-name").value = t("recNew"); }
            scStatuses = []; renderScenarioSteps();
            byId("sc-summary").className = "sc-summary";
            byId("sc-summary").textContent = t("scenarioRecOn");
        } else {
            await takeRecording("POST", "/record/stop");
            byId("sc-summary").textContent = t("scenarioRecOff");
        }
        setRecording(on);
    } catch (e) { setRecording(false); showError(e.message); }
}
for (const id of ["sc-rec", "sc-append", "rec-quick"]) byId(id).onclick = () => toggleRecording(id === "sc-rec");
function newScenarioStep(kind) {
    const proto = transportName(), dds = window.HORAI_DDS;
    if (kind === "delay") return { kind, ms: 500 };
    if (kind === "loop") return { kind, count: 2, steps: Math.min(scSteps.length, 1) };
    if (proto === "dds") {
        if (kind === "send") {
            const topics = dds?.scenarioTopics?.("publish") || { primary: [], secondary: [] };
            const topic = topics.primary[0]?.topic || topics.secondary[0]?.topic || "";
            return { kind, mode: "json", to: topic, payload: topic ? dds.topicSampleJson(topic) : "{}" };
        }
        return { kind, match: "text", topic: dds?.subscribableTopics()[0]?.topic || "", pattern: "", timeout: 3000 };
    }
    if (kind === "send") return { kind, mode: "text", payload: "PING", to: "" };
    return { kind, match: "text", pattern: "", timeout: 1500 };
}
for (const btn of document.querySelectorAll(".sc-addbar [data-add]")) {
    btn.onclick = () => { scSteps.push(newScenarioStep(btn.dataset.add)); renderScenarioSteps(); };
}
byId("sc-select").onchange = e => { if (!scenarios.length) return; activeScenarioIdx = Number(e.target.value) || 0; scSteps = structuredClone(scenarios[activeScenarioIdx].steps); scStatuses = []; byId("sc-name").value = scenarios[activeScenarioIdx].name; renderScenarioSteps(); };
async function saveScenario(scenario) {
    try { await api("POST", "/scenarios", scenario); await loadScenarios(scenario.name); return true; }
    catch (e) { showError(e.message); return false; }
    finally { byId("sc-menu").hidden = true; }
}
byId("sc-save").onclick = async () => {
    const name = byId("sc-name").value.trim() || t("scenario");
    if (allScenarios.some(s => s.name === name && s.proto !== scProto)) return showError(t("scenarioNameTaken"));
    if (await saveScenario({ name, proto: scProto, steps: scSteps })) {
        const button = byId("sc-save");
        button.textContent = t("scenarioSaved");
        setTimeout(() => { button.textContent = t("scenarioSave"); }, 1500);
    }
};
byId("sc-export").onclick = () => {
    const blob = new Blob([JSON.stringify({ name: byId("sc-name").value.trim() || "scenario", proto: scProto, steps: scSteps }, null, 2)], { type: "application/json" });
    const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "horai-scenario-" + new Date().toISOString().replace(/[:.]/g, "-") + ".json"; a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 3000);
    byId("sc-menu").hidden = true;
};
byId("sc-import").onchange = async e => {
    const f = e.target.files?.[0]; if (!f) return;
    const value = tryParseJson(await f.text()).value;
    e.target.value = "";
    if (!Array.isArray(value?.steps)) return showError(t("errJsonInvalid"));
    const proto = value.proto || inferScenarioProto(value);
    if (proto !== scProto) return showError(t("scenarioWrongProto", { proto: proto.toUpperCase() }));
    const name = String(value.name || f.name).trim();
    if (allScenarios.some(s => s.name === name && s.proto !== scProto)) return showError(t("scenarioNameTaken"));
    if (await saveScenario({ name, proto, steps: value.steps })) {
        scSteps = structuredClone(scenarios[activeScenarioIdx].steps); scStatuses = [];
        renderScenarioSteps();
    }
};

const STEP_STATES = { pending: "idle", running: "running", passed: "pass", failed: "fail", skipped: "idle" };
function stepLabel(step, result) {
    if (result.status === "running") return t("scenarioStateRunning");
    if (result.status === "skipped") return t("scenarioStateSkipped");
    if (result.status === "failed") return result.error === "timed out" ? t("scenarioStateTimeout") : t("scenarioStateFail");
    if (result.status !== "passed") return t("scenarioStatePending");
    return step?.kind === "loop" ? t("scenarioStateLoopDone", { count: step.count }) : step?.kind === "delay" ? `${result.elapsed_ms}ms` : t("scenarioStatePass", { ms: result.elapsed_ms });
}
function renderRun(run) {
    const statuses = run.steps.map(r => ({ state: STEP_STATES[r.status], label: run.status === "paused" && r.status === "running" ? t("scenarioStatusPaused") : stepLabel(scSteps[r.index], r), title: r.error }));
    if (JSON.stringify(statuses) !== JSON.stringify(scStatuses)) { scStatuses = statuses; renderScenarioSteps(); }
    const sum = byId("sc-summary");
    sum.className = "sc-summary" + (run.status === "failed" ? " fail" : run.status === "passed" ? " pass" : "");
    const statusMap = {
        running: t("scenarioStatusRunning"),
        paused: t("scenarioStatusPaused"),
        stopped: t("scenarioStatusStopped"),
        passed: t("scenarioStatusPassed", { passed: run.passed, failed: run.failed, ms: run.elapsed_ms }),
        failed: t("scenarioStatusFailed", { passed: run.passed, failed: run.failed, ms: run.elapsed_ms }),
    };
    sum.textContent = statusMap[run.status] || run.status;
    if (run.status === "failed") {
        const step = run.steps.find(r => r.status === "failed");
        const reason = step?.error || t("scenarioStateFail");
        showError(`${t("errFailed")} (${reason})`, explain(reason));
    }
    byId("sc-pause").textContent = run.status === "paused" ? t("scenarioResume") : t("scenarioPause");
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
byId("sc-pause").onclick = () => controlRun(byId("sc-pause").textContent === t("scenarioResume") ? "resume" : "pause");
byId("sc-run").onclick = async () => {
    if (running) return;
    if (!live) return showError(t("errNeedSession"));
    showError("");
    scStatuses = []; renderScenarioSteps();
    byId("sc-summary").className = "sc-summary";
    byId("sc-summary").textContent = t("scenarioStatusRunning");
    showRunControls(true);
    try {
        let run = await api("POST", sessionPath("/scenarios/run"), { name: byId("sc-name").value.trim(), proto: scProto, steps: scSteps });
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
        scStatuses = scStatuses.map(st => st.state === "running" ? { state: "fail", label: t("scenarioStateFail") } : st);
        renderScenarioSteps();
        byId("sc-summary").className = "sc-summary fail";
        byId("sc-summary").textContent = t("errFailed");
        showError(e.message);
    }
    runId = null; showRunControls(false);
};

byId("error-close").onclick = () => showError("");

// ---- Keyboard, Theme, Language, Splitters -------------------------------

document.addEventListener("keydown", e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName);
    if ((e.key === "/" && (e.ctrlKey || e.metaKey)) || (e.key === "/" && !typing)) {
        if (transportName() === "dds") {
            e.preventDefault(); byId("dds-search").focus();
        } else {
            e.preventDefault(); byId("query").focus(); byId("query").select();
        }
    }
    if (e.key === "Escape") {
        if (loginPending) return;
        if (!byId("env-modal").hidden) { window.HORAI_ENV?.closeModal(true); return; }
        if (!byId("broadcast-modal").hidden) { closeBroadcastConfirm(); return; }
        if (!byId("opts-drawer").hidden) { setOptsOpen(false); byId("opts-toggle").focus(); return; }
        if (!byId("samples-drawer").hidden) { window.HORAI_SAMPLES.closeDrawer(); byId("samples-open").focus(); return; }
        if (!byId("tut-welcome-modal").hidden) { byId("tut-welcome-skip").click(); return; }
        if (window.HORAI_TUTORIAL?.isActive()) { window.HORAI_TUTORIAL.closeTour(false); return; }
        byId("expr-pop").hidden = true;
        if (document.activeElement === byId("query")) { byId("query").value = ""; updateDisplayFilter(); byId("query").blur(); }
    }
});
byId("theme").onclick = () => {
    const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    localStorage.setItem("horai-theme", next);
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute("content", next === "light" ? "#F5F7FA" : "#101926");
};
byId("lang-toggle").onclick = () => {
    window.HORAI_I18N.toggle();
};

const bench = byId("bench"), side = byId("side"), split = byId("split");
const clampSide = v => Math.min(Math.max(v, 340), Math.min(760, bench.clientWidth - 360));
const setSide = (w, save) => { const c = clampSide(w); bench.style.setProperty("--side", c + "px"); if (save) localStorage.setItem("horai-side", String(c)); };
if (Number(readPref("horai-side"))) setSide(Number(readPref("horai-side")), false);
split.onpointerdown = e => { split.setPointerCapture(e.pointerId); split.classList.add("drag"); document.body.style.userSelect = "none"; };
split.onpointermove = e => { if (split.classList.contains("drag")) setSide(bench.getBoundingClientRect().right - e.clientX, false); };
split.onpointerup = e => { split.classList.remove("drag"); document.body.style.userSelect = ""; setSide(bench.getBoundingClientRect().right - e.clientX, true); };
split.ondblclick = () => { localStorage.removeItem("horai-side"); bench.style.removeProperty("--side"); };

const splitH = byId("split-h");
const clampGen = v => Math.min(Math.max(v, 220), Math.max(250, side.clientHeight - 190));
const setGenHeight = (h, save) => { const c = clampGen(h); side.style.setProperty("--gen-h", c + "px"); if (save) localStorage.setItem("horai-gen-h", String(c)); };
if (Number(readPref("horai-gen-h"))) setGenHeight(Number(readPref("horai-gen-h")), false);
splitH.onpointerdown = e => { splitH.setPointerCapture(e.pointerId); splitH.classList.add("drag"); document.body.style.userSelect = "none"; };
splitH.onpointermove = e => { if (splitH.classList.contains("drag")) setGenHeight(e.clientY - side.getBoundingClientRect().top, false); };
splitH.onpointerup = e => { splitH.classList.remove("drag"); document.body.style.userSelect = ""; setGenHeight(e.clientY - side.getBoundingClientRect().top, true); };
splitH.ondblclick = () => { localStorage.removeItem("horai-gen-h"); side.style.removeProperty("--gen-h"); };

function syncScrim() {
    byId("drawer-scrim").hidden = byId("opts-drawer").hidden && byId("samples-drawer").hidden;
}
function setOptsOpen(open) {
    if (open) window.HORAI_SAMPLES?.closeDrawer();
    byId("opts-drawer").hidden = !open;
    byId("opts-toggle").setAttribute("aria-expanded", String(open));
    syncScrim();
    requestAnimationFrame(updateAllSegThumbs);
    if (open) byId("opts-close").focus();
}
byId("opts-toggle").onclick = () => setOptsOpen(byId("opts-drawer").hidden);
byId("opts-close").onclick = () => { setOptsOpen(false); byId("opts-toggle").focus(); };
byId("drawer-scrim").onclick = () => { setOptsOpen(false); window.HORAI_SAMPLES?.closeDrawer(); };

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
window.addEventListener("resize", () => updateAllSegThumbs());
document.addEventListener("change", e => {
    const seg = e.target.closest?.(".seg");
    if (seg) requestAnimationFrame(updateAllSegThumbs);
});

// ---- Shared Bridge for DDS / Samples / Tutorial modules -----------------

window.HORAI = {
    api,
    updateByteAndMtu,
    getTransport: transportName,
    setTransport(proto) {
        const r = document.querySelector(`input[name=transport][value=${proto}]`);
        if (r && !live && !busy) {
            r.checked = true;
            emptyLog();
            clearInspector();
            lastStats = null;
            renderStats({ tx: 0, tx_bytes: 0, rx: 0, rx_bytes: 0 });
            if (proto === "udp") syncUdpModeDefaults(false);
            if (proto === "dds") window.HORAI_DDS?.renderPublisher();
            render("idle");
            window.HORAI_ENV?.renderBadge?.();
            window.HORAI_TUTORIAL?.updateProtocolPrompt();
        }
    },
    getSession: () => ({ id: view, info: viewInfo, live, own }),
    getSelectedEntry: () => selectedRow?.entry || null,
    openSessionInfo: (info, mine) => show(info, mine),
    syncScrim,
    closeSettings: () => setOptsOpen(false),
    loadScenarioSteps(name, steps) {
        scSteps = structuredClone(steps); scStatuses = [];
        byId("sc-name").value = name;
        const radio = document.querySelector("input[name=decktab][value=scenario]");
        radio.checked = true;
        radio.onchange();
        renderScenarioSteps();
        return true;
    },
    leaveSession: () => leave(),
    showError,
    render: idleOrActive,
    renderScenarioSteps,
    submitComposer: submit,
    updateSendAvailability,
    applyRowFilters: applyFilter,
    clock,
    group,
    kib,
};

window.HORAI_I18N.onLangChange(() => {
    renderAdapterSelect();
    setRecording(recording);
    renderScenarioSteps();
    renderSaved();
    renderRecent();
    idleOrActive();
    shownSessions = "";
    refreshSessions().catch(() => {});
});

// ---- Boot ---------------------------------------------------------------

async function init() {
    window.HORAI_I18N.applyI18n();
    setRecording(false);
    window.HORAI_DDS.init();
    window.HORAI_SAMPLES.init();
    renderSaved();
    renderRecent();
    renderBuilderBlocks();
    render("idle");

    await Promise.all([
        loadInterfaces(),
        loadFirewall(),
        window.HORAI_SAMPLES.refresh(),
        moveLocalScenarios().catch(() => {}).then(() => loadScenarios()).catch(() => {}),
    ]);
    await window.HORAI_ENV.init(interfaces);
    await resumeSession();
    window.HORAI_TUTORIAL.init();
    requestAnimationFrame(updateAllSegThumbs);
    poll();
}

init();
