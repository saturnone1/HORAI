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
const kib = n => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KiB" : (n / 1048576).toFixed(1) + " MiB");
const group = n => n.toLocaleString("ko-KR");

const FRAMING_NOTES = {
    lf: "줄바꿈(0x0A)으로 프레임을 구분합니다.",
    crlf: "CRLF(0x0D 0x0A)로 프레임을 구분합니다.",
    raw: "프레이밍 없이 수신된 바이트 청크를 그대로 표시합니다.",
    len2be: "2바이트 Big-Endian 길이 헤더를 붙여 프레임을 구분합니다.",
    len4be: "4바이트 Big-Endian 길이 헤더를 붙여 프레임을 구분합니다.",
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
    try {
        return { ok: true, value: JSON.parse(text) };
    } catch {
        return { ok: false, value: null };
    }
}

function prettyText(text) {
    const p = tryParseJson(text);
    return p.ok ? JSON.stringify(p.value, null, 2) : text;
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

// ---- DDS XML schema introspection & field form --------------------------

const SAMPLE_DDS_XML = `<?xml version="1.0" encoding="UTF-8"?>
<dds>
  <types>
    <enum name="ForceIdentifier">
      <enumerator name="Friend" value="1"/>
      <enumerator name="Hostile" value="2"/>
      <enumerator name="Neutral" value="3"/>
      <enumerator name="Unknown" value="5"/>
    </enum>
    <enum name="SimulationStatus">
      <enumerator name="On" value="1"/>
      <enumerator name="Off" value="2"/>
      <enumerator name="Start" value="4"/>
      <enumerator name="Stop" value="5"/>
    </enum>
    <struct name="SetScenario">
      <member name="ScenarioName" type="string"/>
      <member name="ScenarioVersion" type="string"/>
      <member name="DurationSec" type="uint32"/>
      <member name="AutoStart" type="boolean"/>
    </struct>
    <struct name="AirThreatSample">
      <member name="TrackId" type="uint16"/>
      <member name="Force" type="nonBasic" nonBasicTypeName="ForceIdentifier"/>
      <member name="AltitudeM" type="float64"/>
      <member name="Active" type="boolean"/>
    </struct>
    <struct name="SetSimulation">
      <member name="Command" type="nonBasic" nonBasicTypeName="SimulationStatus"/>
      <member name="TickMs" type="uint32"/>
    </struct>
  </types>
  <qos_library name="SignalForgeQos">
    <qos_profile name="ReliableTelemetry"/>
    <qos_profile name="BestEffortSensor"/>
  </qos_library>
</dds>`;

let ddsSchema = { source: "샘플 스키마", enums: {}, structs: {}, qos: [] };

function parseDdsXml(xmlText, sourceName) {
    const doc = new DOMParser().parseFromString(xmlText, "application/xml");
    if (doc.querySelector("parsererror")) return null;
    const enums = {};
    for (const en of doc.querySelectorAll("enum")) {
        const name = (en.getAttribute("name") || "").trim();
        if (!name) continue;
        enums[name] = [...en.querySelectorAll("enumerator")].map(e => ({
            name: (e.getAttribute("name") || "").trim(),
            value: Number(e.getAttribute("value") || 0),
        }));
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
    const qos = [...doc.querySelectorAll("qos_profile")]
        .map(q => (q.getAttribute("name") || "").trim())
        .filter(Boolean);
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
    const qosSel = byId("dds-qos-select");
    qosSel.replaceChildren(...schema.qos.map(q => new Option(q, q)));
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
            for (const opt of ddsSchema.enums[shortNonBasic]) {
                ctrl.append(new Option(`${opt.name} (${opt.value})`, opt.name));
            }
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
        ctrl.oninput = ctrl.onchange = () => syncDdsFormToJson(structName);
        ctrl.dataset.field = m.name;
        ctrl.dataset.type = m.type;
        ctrl.dataset.seq = String(m.isSeq);
        field.append(lbl, ctrl);
        wrap.append(field);
    }
    if (transportName() === "dds") {
        input.value = JSON.stringify(obj, null, 2);
        updateByteAndMtu();
    }
}

function syncDdsFormToJson(structName) {
    const obj = {};
    for (const ctrl of byId("dds-fields").querySelectorAll("[data-field]")) {
        const name = ctrl.dataset.field;
        const type = ctrl.dataset.type;
        const isSeq = ctrl.dataset.seq === "true";
        if (type === "boolean") obj[name] = ctrl.value === "true";
        else if (isSeq || (type === "nonBasic" && ctrl.tagName === "INPUT")) {
            const parsed = tryParseJson(ctrl.value);
            obj[name] = parsed.ok ? parsed.value : ctrl.value;
        } else if (/int|uint|byte|short|long|float|double/i.test(type)) {
            obj[name] = Number(ctrl.value || 0);
        } else {
            obj[name] = ctrl.value;
        }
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
        applyDdsSchema(parsed);
        showError("");
    } catch {
        showError("XML 불러오기 실패 (" + file + ")", "서버 폴더에 파일이 없으면 [파일 열기] 또는 [샘플 스키마]를 사용하세요.");
    }
};
byId("dds-xml-file").onchange = async e => {
    const file = e.target.files?.[0];
    if (!file) return;
    const parsed = parseDdsXml(await file.text(), file.name);
    if (parsed) {
        setup.elements.xml.value = file.name;
        applyDdsSchema(parsed);
        showError("");
    } else {
        showError("XML 파싱 오류", "올바른 RTI Connext DDS XML 파일인지 확인하세요.");
    }
};

// ---- state rendering ----------------------------------------------------

function updateByteAndMtu() {
    const mode = sendMode();
    let len = 0;
    if (mode === "hex") {
        const bytes = parseHex(input.value);
        len = bytes ? bytes.length : 0;
    } else {
        len = encoder.encode(input.value).length;
    }
    byId("bytes").textContent = group(len) + " B";

    // JSON validity badge
    if (mode === "json" || (transportName() === "dds" && mode === "form")) {
        const check = tryParseJson(input.value);
        const badge = byId("json-valid");
        badge.textContent = check.ok ? "JSON 유효" : "JSON 구문 오류";
        badge.classList.toggle("bad", !check.ok);
    }

    // UDP MTU gauge
    const mtu = byId("mtu-pill");
    if (mtu) {
        mtu.classList.remove("warn", "err");
        if (len > 65507) {
            mtu.textContent = "UDP 한도 초과 (" + group(len) + " / 65,507 B)";
            mtu.classList.add("err");
        } else if (len > 1472) {
            mtu.textContent = "MTU 단편화 주의 (" + group(len) + " / 1,472 B)";
            mtu.classList.add("warn");
        } else {
            mtu.textContent = "MTU 안전 (" + group(len) + " / 1,472 B)";
        }
    }
}

function render(state, local) {
    const mode = transportName();
    const tcp = mode === "tcp";
    const udp = mode === "udp";
    const dds = mode === "dds";
    const locked = !!socket;

    byId("network").hidden = dds;
    byId("network").disabled = dds || locked;
    byId("tcp-drawer").hidden = !tcp;
    byId("tcp-drawer").disabled = !tcp || locked;
    byId("udp").hidden = !udp;
    byId("udp").disabled = !udp || locked;
    byId("dds").hidden = !dds;
    byId("dds").disabled = !dds || locked;
    byId("profile").disabled = locked;
    byId("locked").hidden = !locked;

    byId("tcp-framing-note").textContent = FRAMING_NOTES[framingName()] || "";
    byId("sb-proto").textContent = dds
        ? labels.ddsHelp + " (" + (byId("dds-type-select").value || "Schema") + ")"
        : udp ? labels.udpHelp : "TCP " + framingName().toUpperCase() + " 프레이밍";

    // Protocol-tailored composer modes
    byId("mode-form-wrap").hidden = !dds;
    byId("mode-text-wrap").hidden = dds;
    byId("mode-hex-wrap").hidden = dds;
    if (dds && (sendMode() === "text" || sendMode() === "hex")) {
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

    byId("udp-override-bar").hidden = !udp;
    byId("dds-form-wrap").hidden = !(dds && activeMode === "form");
    byId("json-tools").hidden = !(activeMode === "json");
    input.hidden = dds && activeMode === "form";

    byId("codec").textContent = dds
        ? "DDS·JSON"
        : activeMode === "hex" ? "HEX"
        : activeMode === "json" ? "JSON"
        : udp ? "UDP" : framingName().toUpperCase();

    input.placeholder = activeMode === "hex" ? labels.hexPlaceholder : activeMode === "json" ? labels.jsonPlaceholder : labels.message;

    connect.disabled = dds && document.body.dataset.dds !== "true";
    connect.classList.toggle("stop", locked);
    byId("connect-label").textContent = udp
        ? (locked ? labels.stop : labels.start)
        : (locked ? labels.disconnect : labels.connect);

    send.disabled = state !== "active";
    byId("repeat-go").disabled = state !== "active" && !repeatTimer;
    const status = byId("status");
    status.dataset.state = state;
    byId("status-text").textContent = local ? labels.listening + " " + local : labels[state];
    for (const chip of document.querySelectorAll("#saved .chip")) chip.disabled = locked;
    updateByteAndMtu();
    renderEmpty();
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

function renderSparkline() {
    const line = byId("spark-line");
    if (!line) return;
    const max = Math.max(4, ...sparkBuckets);
    const pts = sparkBuckets.map((v, i) => {
        const x = (i / (sparkBuckets.length - 1)) * 64;
        const y = 16 - (v / max) * 14;
        return x.toFixed(1) + "," + y.toFixed(1);
    });
    line.setAttribute("points", pts.join(" "));
}

function renderStats() {
    byId("st-tx").textContent = group(totals.tx);
    byId("st-txb").textContent = kib(totals.txb);
    byId("st-rx").textContent = group(totals.rx);
    byId("st-rxb").textContent = kib(totals.rxb);
    const now = performance.now();
    while (arrivals.length && now - arrivals[0] > 1000) arrivals.shift();
    byId("st-rate").textContent = group(arrivals.length);
    sparkBuckets.shift();
    sparkBuckets.push(arrivals.length);
    renderSparkline();
    if (connectedAt) {
        const s = Math.floor((Date.now() - connectedAt) / 1000);
        byId("st-up").textContent = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(n => String(n).padStart(2, "0")).join(":");
    } else {
        byId("st-up").textContent = "–";
    }
}
setInterval(renderStats, 500);

// ---- byte & structured inspector ----------------------------------------

function renderInspector(entry) {
    const body = byId("insp-body");
    const has = !!entry;
    byId("insp-copy-text").disabled = !has;
    byId("insp-copy-hex").disabled = !has;
    byId("insp-load").disabled = !has;
    byId("insp-meta").textContent = has ? "#" + entry.seq + " (" + entry.size + " B)" : "";
    body.replaceChildren();
    if (!has) {
        const p = document.createElement("p");
        p.className = "insp-empty";
        p.textContent = labels.inspectorEmpty;
        body.append(p);
        return;
    }

    const dirName = entry.dir === "rx" ? labels.dirRx + " (RX)" : entry.dir === "tx" ? labels.dirTx + " (TX)" : labels.dirErr;
    const protoTag = entry.proto || transportName().toUpperCase();
    const meta = document.createElement("div");
    meta.className = "insp-meta";
    for (const [lbl, val] of [[labels.inspectorDir, dirName + " · " + protoTag], [labels.inspectorTime, clock(entry.millis)], [labels.inspectorPeer, entry.peer]]) {
        const d = document.createElement("div");
        const s = document.createElement("span");
        s.textContent = lbl;
        const b = document.createElement("b");
        b.textContent = val;
        d.append(s, b);
        meta.append(d);
    }
    body.append(meta);

    // Structured field view when payload is JSON object (DDS / JSON)
    const parsed = tryParseJson(entry.text);
    if (parsed.ok && parsed.value && typeof parsed.value === "object" && !Array.isArray(parsed.value)) {
        const tbl = document.createElement("div");
        tbl.className = "insp-fields";
        for (const [k, v] of Object.entries(parsed.value)) {
            const row = document.createElement("div");
            row.className = "insp-frow";
            const sk = document.createElement("span");
            sk.textContent = k;
            const bv = document.createElement("b");
            bv.textContent = typeof v === "object" ? JSON.stringify(v) : String(v);
            row.append(sk, bv);
            tbl.append(row);
        }
        body.append(tbl);
    }

    const pre = document.createElement("pre");
    pre.className = "insp-text";
    pre.textContent = prettyText(entry.text);
    body.append(pre);

    const grid = document.createElement("div");
    grid.className = "hex-grid";
    const bytes = entry.hex ? entry.hex.split(" ").map(h => parseInt(h, 16)) : [];
    for (let i = 0; i < bytes.length; i += 8) {
        const chunk = bytes.slice(i, i + 8);
        const line = document.createElement("div");
        line.className = "hex-line";
        const off = document.createElement("span");
        off.className = "hex-off";
        off.textContent = i.toString(16).padStart(4, "0");
        const hexSpan = document.createElement("span");
        hexSpan.className = "hex-bytes";
        chunk.forEach((b, idx) => {
            if (idx > 0) hexSpan.append(" ");
            const el = document.createElement("i");
            el.textContent = b.toString(16).padStart(2, "0");
            hexSpan.append(el);
        });
        const asc = document.createElement("span");
        asc.className = "hex-ascii";
        asc.textContent = chunk.map(b => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".")).join("");
        line.append(off, hexSpan, asc);
        grid.append(line);
    }
    body.append(grid);
}

function selectRow(row) {
    if (selectedRow) selectedRow.classList.remove("selected");
    selectedRow = row;
    if (selectedRow) {
        selectedRow.classList.add("selected");
        renderInspector(selectedRow.entry);
    } else {
        renderInspector(null);
    }
}

async function copyFeedback(button, text) {
    const orig = button.textContent;
    try {
        await navigator.clipboard.writeText(text);
        button.textContent = labels.copied;
    } catch {
        button.textContent = orig;
    }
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
    input.value = useHex ? entry.hex : entry.text;
    render(socket ? "active" : "idle");
    input.focus();
};

// ---- log ----------------------------------------------------------------

const filterValue = () => document.querySelector("input[name=filter]:checked").value;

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

const atBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
const previewOf = entry => (viewMode() === "hex" ? entry.hex : entry.text.replace(/\s+/g, " "));

function buildRow(entry) {
    entry.seq = ++seq;
    const row = document.createElement("li");
    row.className = "entry";
    row.dataset.dir = entry.dir;
    row.dataset.search = (entry.peer + " " + entry.text + " " + entry.hex).toLowerCase();
    row.entry = entry;
    const head = document.createElement("button");
    head.type = "button";
    head.className = "entry-head";
    head.title = labels.detailHint;
    const rail = document.createElement("span");
    rail.className = "rail";
    head.append(rail);
    const dirName = entry.dir === "rx" ? labels.dirRx : entry.dir === "tx" ? labels.dirTx : labels.dirErr;
    for (const [name, value] of [["dir", dirName], ["time", clock(entry.millis)], ["peer", entry.peer], ["size", entry.size + " B"], ["preview", previewOf(entry)]]) {
        const cell = document.createElement("span");
        cell.className = name + (name === "peer" && transportName() === "udp" && entry.dir === "rx" ? " udp-src" : "");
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
        totals.rx++;
        totals.rxb += entry.size;
        arrivals.push(performance.now());
        if (expectWaiter) expectWaiter(entry);
        if (recording && !scRunning) recordRx(entry);
    }
    (paused ? held : queue).push(entry);
    if (paused && held.length > MAX_HELD) held.shift();
    if (paused) return updatePause();
    if (!frame) frame = requestAnimationFrame(flush);
}

function flush() {
    frame = 0;
    if (!queue.length) return;
    const follow = atBottom();
    const batch = queue.splice(0);
    const fragment = document.createDocumentFragment();
    let lastRow = null;
    for (const entry of batch.slice(-MAX_ENTRIES)) {
        const row = buildRow(entry);
        row.hidden = !matches(row);
        fragment.append(row);
        lastRow = row;
    }
    rows.append(fragment);
    while (rows.children.length > MAX_ENTRIES) {
        if (rows.firstElementChild === selectedRow) selectedRow = null;
        rows.firstElementChild.remove();
    }
    if (!selectedRow && lastRow) selectRow(lastRow);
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
        ? labels.resume + (held.length ? " (" + group(held.length) + ")" : "")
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
scroller.onscroll = () => { if (atBottom()) { unseen = 0; byId("jump").hidden = true; } };
byId("jump").onclick = () => scroller.scrollTo({ top: scroller.scrollHeight, behavior: "smooth" });
byId("clear").onclick = () => {
    rows.replaceChildren();
    queue = [];
    held = [];
    unseen = 0;
    seq = 0;
    selectRow(null);
    byId("jump").hidden = true;
    updateCounts();
    updatePause();
    renderEmpty();
};
byId("query").oninput = applyFilter;
for (const radio of document.querySelectorAll("input[name=filter]")) radio.onchange = applyFilter;
for (const radio of document.querySelectorAll("input[name=view]")) {
    radio.onchange = () => { for (const row of rows.children) row.querySelector(".preview").textContent = previewOf(row.entry); };
}

const csvCell = value => '"' + String(value).replaceAll('"', '""') + '"';
byId("export").onclick = () => {
    const header = [labels.colTime, labels.colDir, labels.colPeer, labels.colSize, labels.colBody, "HEX"];
    const lines = [header.map(csvCell).join(",")];
    for (const row of rows.children) {
        const e = row.entry;
        const dir = e.dir === "rx" ? labels.dirRx : e.dir === "tx" ? labels.dirTx : labels.dirErr;
        lines.push([new Date(e.millis).toISOString(), dir, e.peer, e.size, e.text, e.hex].map(csvCell).join(","));
    }
    const blob = new Blob(["\ufeff" + lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = "signal-forge-log-" + new Date().toISOString().replace(/[:.]/g, "-") + ".csv";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 4000);
};

// ---- saved connections + recent sends ----------------------------------

const profileKey = profile => JSON.stringify(profile);

function renderSaved() {
    const list = store.get("sf-profiles", []);
    byId("saved-box").hidden = list.length === 0;
    byId("saved").replaceChildren(...list.map(profile => {
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = "chip";
        chip.disabled = !!socket;
        const kind = document.createElement("b");
        kind.textContent = profile.transport.toUpperCase() + (profile.framing ? "/" + profile.framing.toUpperCase() : "");
        const where = document.createElement("span");
        where.textContent = profile.transport === "dds" ? profile.xml : profile.target;
        chip.append(kind, where);
        chip.title = labels.savedHint;
        chip.onclick = () => {
            document.querySelector(`input[name=transport][value=${profile.transport}]`).checked = true;
            if (profile.framing) {
                const fr = document.querySelector(`input[name=framing][value=${profile.framing}]`);
                if (fr) fr.checked = true;
            }
            for (const [name, value] of Object.entries(profile)) {
                if (setup.elements[name] && name !== "transport" && name !== "framing") setup.elements[name].value = value;
            }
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
        kind.textContent = item.mode === "hex" ? "HEX" : item.mode === "json" ? "JSON" : "TXT";
        const text = document.createElement("span");
        text.textContent = item.text.replace(/\s+/g, " ");
        load.append(kind, text);
        load.onclick = () => {
            const m = transportName() === "dds" ? "json" : item.mode;
            const r = document.querySelector(`input[name=mode][value=${m}]`);
            if (r) r.checked = true;
            input.value = item.text;
            render(socket ? "active" : "idle");
            input.focus();
        };
        const again = document.createElement("button");
        again.type = "button";
        again.className = "chip resend";
        again.textContent = "↻";
        again.title = labels.resend;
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

byId("recent-clear").onclick = () => { store.set("sf-sent", []); renderRecent(); };

// ---- session ------------------------------------------------------------

function stop(reason) {
    stopRepeat();
    stopScenario();
    if (socket) socket.close();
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
    if (event.target.name === "transport" || event.target.name === "framing") {
        showError("");
        render("idle");
    }
};

setup.onsubmit = event => {
    event.preventDefault();
    if (socket) return stop(null);
    showError("");
    const profile = Object.fromEntries(new FormData(setup));
    for (const key of ["framing", "bind", "target", "xml", "participant", "writer", "reader"]) {
        const relevant = key === "framing" ? profile.transport === "tcp"
            : key === "bind" ? profile.transport === "udp"
            : key === "target" ? profile.transport !== "dds"
            : profile.transport === "dds";
        if (!relevant) delete profile[key];
    }
    const current = new WebSocket("ws://" + location.host + "/session");
    socket = current;
    peerLabel = transportName() === "dds" ? profile.writer : profile.target;
    render("busy");
    current.onopen = () => current.send(JSON.stringify(profile));
    current.onclose = () => { if (current === socket) stop({ message: labels.lost, cause: "" }); };
    current.onmessage = event => {
        if (current !== socket) return;
        const data = JSON.parse(event.data);
        if (data.ready) {
            connectedAt = Date.now();
            Object.assign(totals, { tx: 0, txb: 0, rx: 0, rxb: 0 });
            remember(profile);
            render("active", data.local);
            renderRecent();
            if (!input.hidden) input.focus();
        } else if (data.sample) {
            const s = data.sample;
            const proto = transportName() === "tcp" ? "TCP/" + framingName().toUpperCase() : transportName().toUpperCase();
            enqueue({ dir: "rx", proto, millis: s.millis, peer: s.source, text: s.text, hex: s.hex, size: s.size });
        } else if (data.error) {
            const raw = Object.hasOwn(labels, data.error) ? labels[data.error] : data.error;
            stop({ message: labels.failed + " (" + raw + ")", cause: explain(data.error) });
        } else {
            const item = pending.shift();
            if (data.sent && item) {
                totals.tx++;
                totals.txb += data.size;
                const proto = transportName() === "tcp" ? "TCP/" + framingName().toUpperCase() : transportName().toUpperCase();
                enqueue({ dir: "tx", proto, millis: item.at, peer: item.to || peerLabel, text: item.text, hex: toHex(item.bytes), size: data.size });
            }
            if (data.rejected) {
                if (item) enqueue({ dir: "err", millis: item.at, peer: item.to || peerLabel, text: item.text, hex: toHex(item.bytes), size: item.bytes.length });
                stopRepeat();
                showError(labels.sendError + " (" + data.rejected + ")", explain(data.rejected));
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

function transmit(mode, text, toOverride) {
    if (!socket || pending.length >= MAX_IN_FLIGHT) return false;
    const effMode = mode === "form" ? "json" : mode;
    let bytes;
    let command;
    if (effMode === "hex") {
        bytes = parseHex(text);
        if (!bytes) return composeError(labels.hexInvalid), false;
        command = { hex: text };
    } else {
        if (effMode === "json" || transportName() === "dds") {
            const parsed = tryParseJson(text);
            if (!parsed.ok) return composeError(labels.jsonInvalid), false;
            text = JSON.stringify(parsed.value);
        }
        bytes = encoder.encode(text);
        command = { text };
    }
    if (transportName() === "tcp" && framingName() === "lf" && bytes.includes(10)) {
        return composeError(labels.newline), false;
    }
    if (bytes.length > 65507) return composeError(labels.tooLarge), false;
    const to = toOverride ?? (transportName() === "udp" ? byId("udp-to").value.trim() : "");
    if (to) command.to = to;
    composeError("");
    pending.push({ mode: effMode, text, bytes, to, at: Date.now() });
    socket.send(JSON.stringify(command));
    if (recording && !scRunning) recordTx(effMode, text, to);
    return true;
}

function submit() {
    if (send.disabled || !input.value) return;
    const m = sendMode();
    if (transmit(m, input.value)) rememberSent(m === "form" ? "json" : m, input.value);
}

byId("compose").onsubmit = event => { event.preventDefault(); submit(); };
input.onkeydown = event => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        submit();
    }
};
input.oninput = () => {
    updateByteAndMtu();
    if (!byId("compose-error").hidden) composeError("");
};
for (const radio of document.querySelectorAll("input[name=mode], input[name=decktab]")) {
    radio.onchange = () => {
        composeError("");
        render(socket ? "active" : "idle");
    };
}
byId("json-format").onclick = () => {
    const p = tryParseJson(input.value);
    if (p.ok) { input.value = JSON.stringify(p.value, null, 2); updateByteAndMtu(); }
};
byId("json-minify").onclick = () => {
    const p = tryParseJson(input.value);
    if (p.ok) { input.value = JSON.stringify(p.value); updateByteAndMtu(); }
};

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
    rememberSent(mode === "form" ? "json" : mode, text);
    if (repeatLeft === 1) return;
    let sentCount = 1;
    const go = byId("repeat-go");
    go.textContent = labels.repeatStop;
    go.classList.add("on");
    repeatTimer = setInterval(() => {
        if (transmit(mode, text)) sentCount++;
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

let scenarios = store.get("sf-scenarios", [DEFAULT_SCENARIO]);
if (!Array.isArray(scenarios) || !scenarios.length) scenarios = [structuredClone(DEFAULT_SCENARIO)];
let activeScenarioIdx = 0;
let scSteps = structuredClone(scenarios[0].steps);
let scStatuses = [];
let scRunning = false;
let scPaused = false;
let scAbort = false;
let recording = false;
let lastRecAt = 0;

function renderScenarioSelect() {
    const sel = byId("sc-select");
    sel.replaceChildren(...scenarios.map((s, i) => new Option(s.name, String(i))));
    sel.value = String(activeScenarioIdx);
    byId("sc-name").value = scenarios[activeScenarioIdx]?.name || "새 시나리오";
}

function renderScenarioSteps() {
    byId("sc-count").textContent = String(scSteps.length);
    const list = byId("sc-steps");
    list.replaceChildren();
    scSteps.forEach((step, idx) => {
        const st = scStatuses[idx] || { state: "idle", label: "대기" };
        const li = document.createElement("li");
        li.className = "sc-step";
        li.dataset.kind = step.kind;
        li.dataset.st = st.state;

        const head = document.createElement("div");
        head.className = "sc-step-head";
        const kindLabel = step.kind === "send" ? "송신" : step.kind === "delay" ? "대기" : step.kind === "expect" ? "수신 기대" : "반복";
        head.innerHTML = `<span class="sc-idx">#${idx + 1}</span><span class="sc-kind">${kindLabel}</span>`;
        const badge = document.createElement("span");
        badge.className = "sc-badge " + st.state;
        badge.textContent = st.label;

        const acts = document.createElement("div");
        acts.className = "sc-acts";
        for (const [sym, title, fn] of [
            ["↑", "위로 이동", () => { if (idx > 0) { [scSteps[idx - 1], scSteps[idx]] = [scSteps[idx], scSteps[idx - 1]]; renderScenarioSteps(); } }],
            ["↓", "아래로 이동", () => { if (idx < scSteps.length - 1) { [scSteps[idx + 1], scSteps[idx]] = [scSteps[idx], scSteps[idx + 1]]; renderScenarioSteps(); } }],
            ["×", "삭제", () => { scSteps.splice(idx, 1); scStatuses.splice(idx, 1); renderScenarioSteps(); }],
        ]) {
            const b = document.createElement("button");
            b.type = "button";
            b.textContent = sym;
            b.title = title;
            b.onclick = fn;
            acts.append(b);
        }
        head.append(badge, acts);

        const row = document.createElement("div");
        row.className = "sc-step-row";
        if (step.kind === "send") {
            const msel = document.createElement("select");
            for (const m of ["text", "json", "hex"]) msel.append(new Option(m.toUpperCase(), m));
            msel.value = step.mode || "text";
            msel.onchange = () => { step.mode = msel.value; };
            const pin = document.createElement("input");
            pin.className = "grow";
            pin.value = step.payload || "";
            pin.placeholder = "보낼 페이로드";
            pin.oninput = () => { step.payload = pin.value; };
            row.append(msel, pin);
        } else if (step.kind === "delay") {
            const din = document.createElement("input");
            din.type = "number";
            din.className = "num";
            din.min = "10";
            din.value = String(step.ms || 200);
            din.oninput = () => { step.ms = Math.max(10, Number(din.value) || 100); };
            const u = document.createElement("span");
            u.textContent = "ms 대기";
            row.append(din, u);
        } else if (step.kind === "expect") {
            const esel = document.createElement("select");
            esel.append(new Option("포함 문자열", "text"), new Option("HEX 포함", "hex"));
            esel.value = step.match || "text";
            esel.onchange = () => { step.match = esel.value; };
            const pat = document.createElement("input");
            pat.className = "grow";
            pat.value = step.pattern || "";
            pat.placeholder = "기대 패턴";
            pat.oninput = () => { step.pattern = pat.value; };
            const tout = document.createElement("input");
            tout.type = "number";
            tout.className = "num";
            tout.value = String(step.timeout || 1500);
            tout.oninput = () => { step.timeout = Math.max(100, Number(tout.value) || 1500); };
            const u = document.createElement("span");
            u.textContent = "ms";
            row.append(esel, pat, tout, u);
        } else if (step.kind === "loop") {
            const cin = document.createElement("input");
            cin.type = "number";
            cin.className = "num";
            cin.min = "1";
            cin.value = String(step.count || 2);
            cin.oninput = () => { step.count = Math.max(1, Number(cin.value) || 1); };
            const u = document.createElement("span");
            u.textContent = "회 (이전 스텝 구간 반복)";
            row.append(cin, u);
        }

        li.append(head, row);
        list.append(li);
    });
}

function setRecording(on) {
    recording = on;
    lastRecAt = Date.now();
    for (const id of ["sc-rec", "rec-quick"]) {
        const b = byId(id);
        b.setAttribute("aria-pressed", String(on));
        b.textContent = on ? "● 녹화 중" : "● 녹화";
    }
    if (on) byId("sc-summary").textContent = "수동 송수신 자동 기록 중";
}

function recordTx(mode, payload, to) {
    const now = Date.now();
    if (scSteps.length && now - lastRecAt > 400) {
        scSteps.push({ kind: "delay", ms: Math.min(5000, now - lastRecAt) });
    }
    lastRecAt = now;
    scSteps.push({ kind: "send", mode, payload, to: to || "" });
    renderScenarioSteps();
}

function recordRx(entry) {
    lastRecAt = Date.now();
    scSteps.push({ kind: "expect", match: "text", pattern: entry.text.slice(0, 64), timeout: 1500 });
    renderScenarioSteps();
}

for (const id of ["sc-rec", "rec-quick"]) {
    byId(id).onclick = () => setRecording(!recording);
}

for (const btn of document.querySelectorAll(".sc-addbar [data-add]")) {
    btn.onclick = () => {
        const kind = btn.dataset.add;
        const step = kind === "send" ? { kind, mode: transportName() === "dds" ? "json" : "text", payload: input.value || "PING", to: "" }
            : kind === "delay" ? { kind, ms: 200 }
            : kind === "expect" ? { kind, match: "text", pattern: "echo", timeout: 1500 }
            : { kind: "loop", count: 2 };
        scSteps.push(step);
        renderScenarioSteps();
    };
}

byId("sc-select").onchange = e => {
    activeScenarioIdx = Number(e.target.value) || 0;
    scSteps = structuredClone(scenarios[activeScenarioIdx].steps);
    scStatuses = [];
    byId("sc-name").value = scenarios[activeScenarioIdx].name;
    renderScenarioSteps();
};

byId("sc-save").onclick = () => {
    const name = byId("sc-name").value.trim() || "시나리오";
    const existing = scenarios.findIndex(s => s.name === name);
    const payload = { name, steps: structuredClone(scSteps) };
    if (existing >= 0) { scenarios[existing] = payload; activeScenarioIdx = existing; }
    else { scenarios.push(payload); activeScenarioIdx = scenarios.length - 1; }
    store.set("sf-scenarios", scenarios);
    renderScenarioSelect();
    byId("sc-summary").textContent = "저장됨 (" + name + ")";
};

byId("sc-export").onclick = () => {
    const data = { name: byId("sc-name").value.trim() || "scenario", steps: scSteps };
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "signal-forge-scenario.json";
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 3000);
};

byId("sc-import").onchange = async e => {
    const file = e.target.files?.[0];
    if (!file) return;
    const parsed = tryParseJson(await file.text());
    if (parsed.ok && Array.isArray(parsed.value?.steps)) {
        const item = { name: parsed.value.name || file.name.replace(/\.json$/i, ""), steps: parsed.value.steps };
        scenarios.push(item);
        activeScenarioIdx = scenarios.length - 1;
        scSteps = structuredClone(item.steps);
        scStatuses = [];
        store.set("sf-scenarios", scenarios);
        renderScenarioSelect();
        renderScenarioSteps();
        byId("sc-summary").textContent = "불러옴 (" + item.steps.length + " 스텝)";
    } else {
        showError("시나리오 파일 오류", "steps 배열이 포함된 시나리오 JSON 파일인지 확인하세요.");
    }
};

function stopScenario() {
    scAbort = true;
    scPaused = false;
    scRunning = false;
    expectWaiter = null;
    byId("sc-run").disabled = false;
    byId("sc-pause").disabled = true;
    byId("sc-pause").textContent = "일시정지";
    byId("sc-stop").disabled = true;
}

byId("sc-stop").onclick = () => { stopScenario(); byId("sc-summary").textContent = "중지됨"; };
byId("sc-pause").onclick = () => {
    scPaused = !scPaused;
    byId("sc-pause").textContent = scPaused ? "재개" : "일시정지";
};

function waitMs(ms) {
    return new Promise(resolve => {
        const start = performance.now();
        const tick = () => {
            if (scAbort) return resolve();
            if (!scPaused && performance.now() - start >= ms) return resolve();
            setTimeout(tick, 25);
        };
        tick();
    });
}

function waitForExpect(step) {
    return new Promise(resolve => {
        const t0 = performance.now();
        const pat = (step.pattern || "").toLowerCase();
        const timer = setTimeout(() => {
            expectWaiter = null;
            resolve({ ok: false, ms: Math.round(performance.now() - t0), reason: "타임아웃" });
        }, step.timeout || 1500);
        expectWaiter = entry => {
            const hay = (step.match === "hex" ? entry.hex : entry.text).toLowerCase();
            if (!pat || hay.includes(pat)) {
                clearTimeout(timer);
                expectWaiter = null;
                resolve({ ok: true, ms: Math.round(performance.now() - t0) });
            }
        };
    });
}

byId("sc-run").onclick = async () => {
    if (scRunning) return;
    if (!socket) {
        showError("시나리오 실행 불가", "먼저 상단 베젤에서 세션에 연결하세요.");
        return;
    }
    scRunning = true;
    scPaused = false;
    scAbort = false;
    scStatuses = scSteps.map(() => ({ state: "idle", label: "대기" }));
    byId("sc-run").disabled = true;
    byId("sc-pause").disabled = false;
    byId("sc-stop").disabled = false;
    const sum = byId("sc-summary");
    sum.className = "sc-summary";
    sum.textContent = "실행 중…";
    renderScenarioSteps();

    const tStart = performance.now();
    let passed = 0;
    let failed = 0;
    const loopLeft = new Map();

    for (let i = 0; i < scSteps.length && !scAbort; i++) {
        while (scPaused && !scAbort) await waitMs(40);
        if (scAbort) break;
        const step = scSteps[i];
        const s0 = performance.now();
        scStatuses[i] = { state: "running", label: "실행 중" };
        renderScenarioSteps();

        if (step.kind === "send") {
            const ok = transmit(step.mode || "text", step.payload || "", step.to || "");
            const dt = Math.round(performance.now() - s0);
            scStatuses[i] = ok ? { state: "pass", label: "통과 " + dt + "ms" } : { state: "fail", label: "송신 실패" };
            ok ? passed++ : failed++;
            if (!ok) break;
        } else if (step.kind === "delay") {
            await waitMs(step.ms || 200);
            const dt = Math.round(performance.now() - s0);
            scStatuses[i] = { state: "pass", label: dt + "ms" };
            passed++;
        } else if (step.kind === "expect") {
            const res = await waitForExpect(step);
            scStatuses[i] = res.ok ? { state: "pass", label: "통과 " + res.ms + "ms" } : { state: "fail", label: res.reason };
            res.ok ? passed++ : failed++;
            if (!res.ok) break;
        } else if (step.kind === "loop") {
            const left = loopLeft.has(i) ? loopLeft.get(i) : Math.max(1, step.count || 2) - 1;
            if (left > 0) {
                loopLeft.set(i, left - 1);
                scStatuses[i] = { state: "running", label: "남은 " + left + "회" };
                i = -1;
                continue;
            }
            scStatuses[i] = { state: "pass", label: (step.count || 2) + "회 완료" };
            passed++;
        }
        renderScenarioSteps();
    }

    const totalMs = Math.round(performance.now() - tStart);
    if (!scAbort) {
        sum.className = "sc-summary " + (failed ? "fail" : "pass");
        sum.textContent = (failed ? "실패 · " : "완료 · ") + passed + " 통과 / " + failed + " 실패 (" + totalMs + " ms)";
    }
    stopScenario();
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

// ---- splitters (vertical & horizontal) ----------------------------------

const bench = byId("bench");
const side = byId("side");
const split = byId("split");
const clampSide = v => Math.min(Math.max(v, 320), Math.min(740, bench.clientWidth - 360));
function setSide(width, save) {
    const w = clampSide(width);
    bench.style.setProperty("--side", w + "px");
    if (save) localStorage.setItem("sf-side", String(w));
}
const savedSide = Number(localStorage.getItem("sf-side"));
if (savedSide) setSide(savedSide, false);

split.onpointerdown = event => { split.setPointerCapture(event.pointerId); split.classList.add("drag"); document.body.style.userSelect = "none"; };
split.onpointermove = event => { if (split.classList.contains("drag")) setSide(bench.getBoundingClientRect().right - event.clientX, false); };
split.onpointerup = event => { split.classList.remove("drag"); document.body.style.userSelect = ""; setSide(bench.getBoundingClientRect().right - event.clientX, true); };
split.ondblclick = () => { localStorage.removeItem("sf-side"); bench.style.removeProperty("--side"); };
split.onkeydown = event => {
    const cur = side.getBoundingClientRect().width;
    if (event.key === "ArrowLeft") setSide(cur + 24, true);
    if (event.key === "ArrowRight") setSide(cur - 24, true);
};

const splitH = byId("split-h");
const composer = byId("composer");
const clampGen = v => Math.min(Math.max(v, 220), Math.max(250, side.clientHeight - 190));
function setGenHeight(height, save) {
    const h = clampGen(height);
    side.style.setProperty("--gen-h", h + "px");
    if (save) localStorage.setItem("sf-gen-h", String(h));
}
const savedGenH = Number(localStorage.getItem("sf-gen-h"));
if (savedGenH) setGenHeight(savedGenH, false);

splitH.onpointerdown = event => { splitH.setPointerCapture(event.pointerId); splitH.classList.add("drag"); document.body.style.userSelect = "none"; };
splitH.onpointermove = event => { if (splitH.classList.contains("drag")) setGenHeight(event.clientY - side.getBoundingClientRect().top, false); };
splitH.onpointerup = event => { splitH.classList.remove("drag"); document.body.style.userSelect = ""; setGenHeight(event.clientY - side.getBoundingClientRect().top, true); };
splitH.ondblclick = () => { localStorage.removeItem("sf-gen-h"); side.style.removeProperty("--gen-h"); };
splitH.onkeydown = event => {
    const cur = composer.getBoundingClientRect().height;
    if (event.key === "ArrowUp") setGenHeight(cur - 20, true);
    if (event.key === "ArrowDown") setGenHeight(cur + 20, true);
};

// Boot
applyDdsSchema(parseDdsXml(SAMPLE_DDS_XML, "샘플 스키마"));
renderScenarioSelect();
renderScenarioSteps();
render("idle");
renderSaved();
renderRecent();
renderStats();
updatePause();
renderInspector(null);
