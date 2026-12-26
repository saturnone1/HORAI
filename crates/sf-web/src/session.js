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
const store = {
    get(key, fallback) {
        try {
            return JSON.parse(localStorage.getItem(key)) ?? fallback;
        } catch {
            return fallback;
        }
    },
    set: (key, value) => localStorage.setItem(key, JSON.stringify(value)),
};

let socket;
let peerLabel = "";
let pending = []; // sent commands waiting for the server's ack: {mode, text, bytes}
let unseen = 0;
let paused = false;
let held = [];
let queue = [];
let frame = 0;
let connectedAt = 0;
const totals = { tx: 0, txb: 0, rx: 0, rxb: 0 };
const arrivals = [];
let repeatTimer = 0;
let repeatLeft = 0;

// ---- helpers ------------------------------------------------------------

const transportName = () => setup.elements.transport.value;
const sendMode = () => document.querySelector("input[name=mode]:checked").value;
const viewMode = () => document.querySelector("input[name=view]:checked").value;
const kib = n => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KiB" : (n / 1048576).toFixed(1) + " MiB");
const group = n => n.toLocaleString("ko-KR");

function clock(millis) {
    const date = new Date(millis);
    return date.toTimeString().slice(0, 8) + "." + String(date.getMilliseconds()).padStart(3, "0");
}

function toHex(bytes) {
    return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(" ");
}

// "48 65", "4865", "0x48,0x65" -> Uint8Array, or null when malformed (mirrors sf_app::parse_hex).
function parseHex(text) {
    const digits = text.replace(/0x/gi, " ").replace(/[\s,:-]/g, "");
    if (!digits || digits.length % 2 || !/^[0-9a-f]+$/i.test(digits)) return null;
    return Uint8Array.from(digits.match(/../g), pair => parseInt(pair, 16));
}

function hexDump(hex) {
    const bytes = hex ? hex.split(" ").map(h => parseInt(h, 16)) : [];
    const lines = [];
    for (let i = 0; i < bytes.length; i += 16) {
        const chunk = bytes.slice(i, i + 16);
        const left = chunk.map(b => b.toString(16).padStart(2, "0")).join(" ").padEnd(47);
        const right = chunk.map(b => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".")).join("");
        lines.push(i.toString(16).padStart(4, "0") + "  " + left + "  " + right);
    }
    return lines.join("\n");
}

function showError(message, cause) {
    byId("error").hidden = !message;
    const box = byId("error-text");
    box.replaceChildren();
    if (!message) return;
    box.append(message);
    if (cause) {
        const hint = document.createElement("div");
        const strong = document.createElement("strong");
        strong.textContent = labels.check;
        hint.append(strong, cause);
        box.append(hint);
    }
}

function explain(reason) {
    const text = String(reason);
    const pairs = [
        [/refused|10061|ECONNREFUSED/i, "hintRefused"],
        [/timed out|timeout|10060/i, "hintTimeout"],
        [/in use|10048|EADDRINUSE/i, "hintInUse"],
        [/invalid.*(addr|socket)|parse|AddrParse/i, "hintAddress"],
        [/connext|unsupported|disabled/i, "hintSdk"],
        [/xml/i, "hintXml"],
    ];
    const hit = pairs.find(([pattern]) => pattern.test(text));
    return hit ? labels[hit[1]] : "";
}

// ---- state rendering ----------------------------------------------------

function render(state, local) {
    const mode = transportName();
    const udp = mode === "udp";
    const dds = mode === "dds";
    for (const [name, visible] of [["network", !dds], ["udp", udp], ["dds", dds]]) {
        byId(name).hidden = byId(name).disabled = !visible;
    }
    byId("hint").textContent = udp ? labels.udpHelp : labels.tcpHelp;
    const hexRadio = document.querySelector("input[name=mode][value=hex]");
    hexRadio.disabled = dds;
    if (dds && sendMode() === "hex") document.querySelector("input[name=mode][value=text]").checked = true;
    byId("codec").textContent = dds ? "JSON" : sendMode() === "hex" ? "HEX → bytes" : udp ? "UTF-8" : "UTF-8 / LF";
    input.placeholder = sendMode() === "hex" ? labels.hexPlaceholder : labels.message;
    byId("profile").disabled = !!socket;
    byId("locked").hidden = !socket;
    connect.disabled = dds && document.body.dataset.dds !== "true";
    connect.classList.toggle("stop", !!socket);
    connect.textContent = udp
        ? (socket ? labels.stop : labels.start)
        : (socket ? labels.disconnect : labels.connect);
    send.disabled = state !== "active";
    byId("repeat-go").disabled = state !== "active" && !repeatTimer;
    const status = byId("status");
    status.dataset.state = state;
    byId("status-text").textContent = local ? labels.listening + " · " + local : labels[state];
    byId("summary").textContent = socket ? describe() : "";
    for (const chip of document.querySelectorAll("#saved .chip")) chip.disabled = !!socket;
    renderEmpty();
}

// Disabled fields are skipped by FormData, so the summary is captured at connect time.
let summaryText = "";
function describe() {
    return summaryText;
}

function renderEmpty() {
    const total = rows.children.length;
    const visible = [...rows.children].some(row => !row.hidden);
    byId("empty").hidden = visible;
    if (total > 0) {
        byId("empty-title").textContent = labels.noMatch;
        byId("empty-body").textContent = labels.noMatchBody;
    } else if (socket) {
        byId("empty-title").textContent = labels.emptyWaitTitle;
        byId("empty-body").textContent = labels.emptyWaitBody;
    } else {
        byId("empty-title").textContent = labels.emptyIdleTitle;
        byId("empty-body").textContent = labels.emptyIdleBody;
    }
    byId("clear").disabled = byId("export").disabled = total === 0;
}

function renderStats() {
    byId("st-tx").textContent = group(totals.tx);
    byId("st-txb").textContent = kib(totals.txb);
    byId("st-rx").textContent = group(totals.rx);
    byId("st-rxb").textContent = kib(totals.rxb);
    const now = performance.now();
    while (arrivals.length && now - arrivals[0] > 1000) arrivals.shift();
    byId("st-rate").textContent = group(arrivals.length);
    if (connectedAt) {
        const s = Math.floor((Date.now() - connectedAt) / 1000);
        byId("st-up").textContent = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(n => String(n).padStart(2, "0")).join(":");
    } else {
        byId("st-up").textContent = "–";
    }
}
setInterval(renderStats, 500);

// ---- log ----------------------------------------------------------------

function filterValue() {
    return document.querySelector("input[name=filter]:checked").value;
}

function matches(row) {
    const filter = filterValue();
    const query = byId("query").value.trim().toLowerCase();
    if (filter === "rx" && row.dataset.dir !== "rx") return false;
    if (filter === "tx" && row.dataset.dir === "rx") return false;
    return !query || row.dataset.search.includes(query);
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

function atBottom() {
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
}

function previewOf(entry) {
    return viewMode() === "hex" ? entry.hex : entry.text.replace(/\s+/g, " ");
}

function buildRow(entry) {
    const row = document.createElement("li");
    row.className = "entry";
    row.dataset.dir = entry.dir;
    row.dataset.new = "";
    row.dataset.search = (entry.peer + " " + entry.text + " " + entry.hex).toLowerCase();
    row.entry = entry;
    const head = document.createElement("button");
    head.type = "button";
    head.className = "entry-head";
    head.title = labels.detailHint;
    head.setAttribute("aria-expanded", "false");
    const dirName = entry.dir === "rx" ? labels.dirRx : entry.dir === "tx" ? labels.dirTx : labels.dirErr;
    for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["peer", entry.peer], ["size", entry.size + " B"], ["preview", previewOf(entry)]]) {
        const cell = document.createElement("span");
        cell.className = name;
        cell.textContent = value;
        head.append(cell);
    }
    const caret = document.createElement("span");
    caret.className = "caret";
    caret.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>';
    head.append(caret);
    head.onclick = () => toggleRow(row, head);
    row.append(head);
    return row;
}

// Detail bodies are built on demand: thousands of rows stay cheap.
function toggleRow(row, head) {
    const open = row.classList.toggle("open");
    head.setAttribute("aria-expanded", String(open));
    if (!open || row.querySelector(".entry-body")) return;
    const entry = row.entry;
    const body = document.createElement("div");
    body.className = "entry-body";
    const pre = document.createElement("pre");
    pre.textContent = viewMode() === "hex" ? hexDump(entry.hex) : prettyText(entry.text);
    const acts = document.createElement("div");
    acts.className = "acts";
    acts.append(
        action(labels.copy, () => entry.text),
        action(labels.copyHex, () => entry.hex),
    );
    body.append(pre, acts);
    row.append(body);
}

function prettyText(text) {
    try {
        return JSON.stringify(JSON.parse(text), null, 2);
    } catch {
        return text;
    }
}

function action(label, value) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "quiet";
    button.textContent = label;
    button.onclick = async () => {
        try {
            await navigator.clipboard.writeText(value());
            button.textContent = labels.copied;
        } catch {
            button.textContent = label;
        }
        setTimeout(() => (button.textContent = label), 1400);
    };
    return button;
}

function enqueue(entry) {
    if (entry.dir === "rx") {
        totals.rx++;
        totals.rxb += entry.size;
        arrivals.push(performance.now());
    }
    (paused ? held : queue).push(entry);
    if (paused && held.length > MAX_HELD) held.shift();
    if (paused) return updatePause();
    if (!frame) frame = requestAnimationFrame(flush);
}

// One DOM write per animation frame no matter how many messages arrived.
function flush() {
    frame = 0;
    if (!queue.length) return;
    const follow = atBottom();
    const batch = queue.splice(0);
    const fragment = document.createDocumentFragment();
    for (const entry of batch.slice(-MAX_ENTRIES)) {
        const row = buildRow(entry);
        row.hidden = !matches(row);
        fragment.append(row);
    }
    rows.append(fragment);
    while (rows.children.length > MAX_ENTRIES) rows.firstElementChild.remove();
    updateCounts();
    renderEmpty();
    if (follow) {
        scroller.scrollTop = scroller.scrollHeight;
    } else {
        unseen += batch.length;
        byId("jump").hidden = false;
        byId("jump-text").textContent = labels.newMessages + " " + group(unseen);
    }
}

function updatePause() {
    const button = byId("pause");
    button.setAttribute("aria-pressed", String(paused));
    byId("pause-text").textContent = paused
        ? labels.resume + (held.length ? " · " + labels.held + " " + group(held.length) : "")
        : labels.pause;
}

byId("pause").onclick = () => {
    paused = !paused;
    if (!paused) {
        queue.push(...held);
        held = [];
        if (!frame) frame = requestAnimationFrame(flush);
    }
    updatePause();
};

scroller.onscroll = () => {
    if (atBottom()) {
        unseen = 0;
        byId("jump").hidden = true;
    }
};
byId("jump").onclick = () => scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" });
byId("clear").onclick = () => {
    rows.replaceChildren();
    queue = [];
    held = [];
    unseen = 0;
    byId("jump").hidden = true;
    updateCounts();
    updatePause();
    renderEmpty();
};
byId("query").oninput = applyFilter;
for (const radio of document.querySelectorAll("input[name=filter]")) radio.onchange = applyFilter;
for (const radio of document.querySelectorAll("input[name=view]")) {
    radio.onchange = () => {
        for (const row of rows.children) {
            row.querySelector(".preview").textContent = previewOf(row.entry);
            row.querySelector(".entry-body")?.remove();
            if (row.classList.contains("open")) {
                row.classList.remove("open");
                toggleRow(row, row.firstElementChild);
            }
        }
    };
}

function csvCell(value) {
    return '"' + String(value).replaceAll('"', '""') + '"';
}

byId("export").onclick = () => {
    const header = [labels.colTime, labels.colDir, labels.colPeer, labels.colSize, labels.colBody, "HEX"];
    const lines = [header.map(csvCell).join(",")];
    for (const row of rows.children) {
        const e = row.entry;
        const dir = e.dir === "rx" ? labels.dirRx : e.dir === "tx" ? labels.dirTx : labels.dirErr;
        lines.push([new Date(e.millis).toISOString(), dir, e.peer, e.size, e.text, e.hex].map(csvCell).join(","));
    }
    // BOM so Excel opens the Korean text correctly.
    const blob = new Blob(["\ufeff" + lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = "signal-forge-log-" + new Date().toISOString().replace(/[:.]/g, "-") + ".csv";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 4000);
};

// ---- saved connections + recent sends ----------------------------------

function profileKey(profile) {
    return JSON.stringify(profile);
}

function renderSaved() {
    const list = store.get("sf-profiles", []);
    byId("saved-box").hidden = list.length === 0;
    byId("saved").replaceChildren(...list.map(profile => {
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = "chip";
        chip.disabled = !!socket;
        const kind = document.createElement("b");
        kind.textContent = profile.transport.toUpperCase();
        const where = document.createElement("span");
        where.textContent = profile.transport === "dds" ? profile.xml : profile.target;
        chip.append(kind, where);
        chip.title = labels.savedHint;
        chip.onclick = () => {
            document.querySelector(`input[name=transport][value=${profile.transport}]`).checked = true;
            for (const [name, value] of Object.entries(profile)) if (setup.elements[name] && name !== "transport") setup.elements[name].value = value;
            showError("");
            render("idle");
        };
        return chip;
    }));
}

function remember(profile) {
    const key = profileKey(profile);
    const list = [profile, ...store.get("sf-profiles", []).filter(p => profileKey(p) !== key)].slice(0, 5);
    store.set("sf-profiles", list);
    renderSaved();
}

function renderRecent() {
    const list = store.get("sf-sent", []);
    byId("recent-empty").hidden = list.length > 0;
    byId("recent-clear").hidden = list.length === 0;
    byId("recent-list").replaceChildren(...list.map(item => {
        const li = document.createElement("li");
        const load = document.createElement("button");
        load.type = "button";
        load.className = "chip";
        load.title = labels.load;
        const kind = document.createElement("b");
        kind.textContent = item.mode === "hex" ? "HEX" : "TXT";
        const text = document.createElement("span");
        text.textContent = item.text.replace(/\s+/g, " ");
        load.append(kind, text);
        load.onclick = () => {
            document.querySelector(`input[name=mode][value=${item.mode}]`).checked = true;
            input.value = item.text;
            input.oninput();
            render(socket ? "active" : "idle");
            input.focus();
        };
        const again = document.createElement("button");
        again.type = "button";
        again.className = "chip resend";
        again.textContent = "↻";
        again.title = labels.resend;
        again.setAttribute("aria-label", labels.resend + ": " + item.text);
        again.disabled = !socket;
        again.onclick = () => transmit(item.mode, item.text);
        li.append(load, again);
        return li;
    }));
}

function rememberSent(mode, text) {
    const list = store.get("sf-sent", []).filter(item => !(item.mode === mode && item.text === text));
    store.set("sf-sent", [{ mode, text }, ...list].slice(0, 8));
    renderRecent();
}

byId("recent-clear").onclick = () => {
    store.set("sf-sent", []);
    renderRecent();
};

// ---- session ------------------------------------------------------------

function stop(reason) {
    stopRepeat();
    socket.close();
    socket = null;
    connectedAt = 0;
    pending = [];
    render("idle");
    renderRecent();
    renderStats();
    if (reason) showError(reason.message, reason.cause);
    else showError("");
}

setup.onchange = event => {
    if (event.target.name === "transport") {
        showError("");
        render("idle");
    }
};

setup.onsubmit = event => {
    event.preventDefault();
    if (socket) return stop(null);
    showError("");
    const profile = Object.fromEntries(new FormData(setup));
    for (const key of ["bind", "target", "xml", "participant", "writer", "reader"]) {
        const relevant = key === "bind" ? profile.transport === "udp" : key === "target" ? profile.transport !== "dds" : profile.transport === "dds";
        if (!relevant) delete profile[key];
    }
    const current = new WebSocket("ws://" + location.host + "/session");
    socket = current;
    peerLabel = transportName() === "dds" ? profile.writer : profile.target;
    summaryText = profile.transport.toUpperCase() + " · " + (profile.transport === "dds" ? profile.xml : profile.target);
    render("busy");
    current.onopen = () => current.send(JSON.stringify(profile));
    current.onclose = () => {
        if (current === socket) stop({ message: labels.lost, cause: "" });
    };
    current.onmessage = event => {
        if (current !== socket) return;
        const data = JSON.parse(event.data);
        if (data.ready) {
            connectedAt = Date.now();
            Object.assign(totals, { tx: 0, txb: 0, rx: 0, rxb: 0 });
            remember(profile);
            render("active", data.local);
            renderRecent();
            input.focus();
        } else if (data.sample) {
            const s = data.sample;
            enqueue({ dir: "rx", millis: s.millis, peer: s.source, text: s.text, hex: s.hex, size: s.size });
        } else if (data.error) {
            const raw = Object.hasOwn(labels, data.error) ? labels[data.error] : data.error;
            stop({ message: labels.failed + " · " + raw, cause: explain(data.error) });
        } else {
            const item = pending.shift();
            if (data.sent && item) {
                totals.tx++;
                totals.txb += data.size;
                enqueue({ dir: "tx", millis: item.at, peer: peerLabel, text: item.text, hex: toHex(item.bytes), size: data.size });
            }
            if (data.rejected) {
                if (item) enqueue({ dir: "err", millis: item.at, peer: peerLabel, text: item.text, hex: toHex(item.bytes), size: item.bytes.length });
                stopRepeat();
                showError(labels.sendError + " · " + data.rejected, explain(data.rejected));
            }
        }
    };
};

// ---- compose / send -----------------------------------------------------

function composeError(message) {
    const box = byId("compose-error");
    box.hidden = !message;
    box.textContent = message || "";
    input.setAttribute("aria-invalid", String(!!message));
}

function transmit(mode, text) {
    if (!socket || pending.length >= MAX_IN_FLIGHT) return false;
    let bytes;
    let command;
    if (mode === "hex") {
        bytes = parseHex(text);
        if (!bytes) return composeError(labels.hexInvalid), false;
        command = { hex: text };
    } else {
        bytes = encoder.encode(text);
        command = { text };
        if (transportName() === "dds") {
            try {
                JSON.parse(text);
            } catch {
                return composeError(labels.jsonInvalid), false;
            }
        }
    }
    if (transportName() === "tcp" && bytes.includes(10)) return composeError(labels.newline), false;
    if (bytes.length > 65507) return composeError(labels.tooLarge), false;
    composeError("");
    pending.push({ mode, text, bytes, at: Date.now() });
    socket.send(JSON.stringify(command));
    return true;
}

function submit() {
    if (send.disabled || !input.value) return;
    if (transmit(sendMode(), input.value)) rememberSent(sendMode(), input.value);
}

byId("compose").onsubmit = event => {
    event.preventDefault();
    submit();
};
input.onkeydown = event => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        submit();
    }
};
input.oninput = () => {
    const mode = sendMode();
    const bytes = mode === "hex" ? parseHex(input.value) : null;
    byId("bytes").textContent = group(mode === "hex" ? (bytes ? bytes.length : 0) : encoder.encode(input.value).length) + " B";
    if (byId("compose-error").hidden === false) composeError("");
};
for (const radio of document.querySelectorAll("input[name=mode]")) {
    radio.onchange = () => {
        composeError("");
        input.oninput();
        render(socket ? "active" : "idle");
    };
}

// ---- repeat -------------------------------------------------------------

function stopRepeat() {
    clearInterval(repeatTimer);
    repeatTimer = 0;
    const go = byId("repeat-go");
    go.textContent = labels.repeatStart;
    go.classList.remove("on");
    go.disabled = !socket;
    byId("repeat-state").textContent = "";
}

byId("repeat-go").onclick = () => {
    if (repeatTimer) return stopRepeat();
    if (!input.value) return composeError(labels.message);
    const interval = Math.max(20, Number(byId("interval").value) || 1000);
    repeatLeft = Math.max(0, Number(byId("times").value) || 0);
    const mode = sendMode();
    const text = input.value;
    if (!transmit(mode, text)) return;
    rememberSent(mode, text);
    if (repeatLeft === 1) return;
    let sentCount = 1;
    const go = byId("repeat-go");
    go.textContent = labels.repeatStop;
    go.classList.add("on");
    repeatTimer = setInterval(() => {
        if (transmit(mode, text)) sentCount++;
        byId("repeat-state").textContent = labels.repeating + " · " + group(sentCount) + (repeatLeft ? " / " + group(repeatLeft) : "");
        if (repeatLeft && sentCount >= repeatLeft) stopRepeat();
    }, interval);
};

byId("error-close").onclick = () => showError("");

// ---- keyboard, theme ----------------------------------------------------

document.addEventListener("keydown", event => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName);
    if (event.key === "/" && !typing) {
        event.preventDefault();
        byId("query").focus();
    }
    if (event.key === "Escape" && document.activeElement === byId("query")) {
        byId("query").value = "";
        applyFilter();
        byId("query").blur();
    }
});

byId("theme").onclick = () => {
    const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    localStorage.setItem("sf-theme", next);
};

// ---- splitter -----------------------------------------------------------

const bench = byId("bench");
const split = byId("split");
const clamp = value => Math.min(Math.max(value, 320), Math.min(700, bench.clientWidth - 380));
function setSide(width, save) {
    bench.style.setProperty("--side", clamp(width) + "px");
    if (save) localStorage.setItem("sf-side", String(clamp(width)));
}
const saved = Number(localStorage.getItem("sf-side"));
if (saved) setSide(saved);
split.onpointerdown = event => {
    split.setPointerCapture(event.pointerId);
    split.classList.add("drag");
    document.body.style.userSelect = "none";
};
split.onpointermove = event => {
    if (split.classList.contains("drag")) setSide(event.clientX - bench.getBoundingClientRect().left, false);
};
split.onpointerup = event => {
    split.classList.remove("drag");
    document.body.style.userSelect = "";
    setSide(event.clientX - bench.getBoundingClientRect().left, true);
};
split.ondblclick = () => {
    localStorage.removeItem("sf-side");
    bench.style.removeProperty("--side");
};
split.onkeydown = event => {
    const current = byId("side").getBoundingClientRect().width;
    if (event.key === "ArrowLeft") setSide(current - 24, true);
    if (event.key === "ArrowRight") setSide(current + 24, true);
};

render("idle");
renderSaved();
renderRecent();
renderStats();
updatePause();
