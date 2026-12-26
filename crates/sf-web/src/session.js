"use strict";

const byId = id => document.getElementById(id);
const labels = JSON.parse(document.body.dataset.labels);
const setup = byId("setup");
const connect = byId("connect");
const send = byId("send");
const input = byId("message");
const statusText = byId("status");
const rows = byId("rows");
let socket;

function showError(message) {
    byId("error").hidden = !message;
    byId("error").textContent = message;
}

function render(state, local) {
    const mode = setup.elements.transport.value;
    const udp = mode === "udp";
    const dds = mode === "dds";
    for (const [name, visible] of [["network", !dds], ["udp", udp], ["dds", dds]]) {
        byId(name).hidden = byId(name).disabled = !visible;
    }
    byId("hint").textContent = udp ? labels.udpHelp : labels.tcpHelp;
    byId("codec").textContent = dds ? "JSON" : udp ? "UTF-8" : "UTF-8 / LF";
    byId("profile").disabled = !!socket;
    connect.disabled = dds && document.body.dataset.dds !== "true";
    connect.classList.toggle("stop", !!socket);
    connect.textContent = udp
        ? (socket ? labels.stop : labels.start)
        : (socket ? labels.disconnect : labels.connect);
    send.disabled = state !== "active";
    statusText.dataset.state = state;
    statusText.textContent = local ? labels.listening + " · " + local : labels[state];
    byId("empty").textContent = socket ? labels.waiting : labels.empty;
}

function receive(sample) {
    const date = new Date(sample.millis);
    const time = date.toTimeString().slice(0, 8) + "." + String(date.getMilliseconds()).padStart(3, "0");
    const row = rows.insertRow(0);
    for (const value of [sample.sequence, time, sample.source, sample.text]) {
        row.insertCell().textContent = value;
    }
    if (rows.rows.length > 50) rows.deleteRow(-1);
    byId("empty").hidden = true;
    byId("received").textContent = sample.sequence;
}

function stop(reason) {
    socket.close();
    socket = null;
    render("idle");
    showError(reason);
}

setup.onchange = event => {
    if (event.target.name === "transport") {
        showError("");
        render("idle");
    }
};

setup.onsubmit = event => {
    event.preventDefault();
    if (socket) return stop("");
    showError("");
    const profile = Object.fromEntries(new FormData(setup));
    const current = new WebSocket("ws://" + location.host + "/session");
    socket = current;
    render("busy");
    current.onopen = () => current.send(JSON.stringify(profile));
    current.onclose = () => {
        if (current === socket) stop(labels.lost);
    };
    current.onmessage = event => {
        if (current !== socket) return;
        const data = JSON.parse(event.data);
        if (data.ready) {
            rows.replaceChildren();
            byId("empty").hidden = false;
            byId("sent").textContent = byId("received").textContent = "0";
            render("active", data.local);
        } else if (data.sample) {
            receive(data.sample);
        } else if (data.error) {
            stop(labels.failed + " · " + (Object.hasOwn(labels, data.error) ? labels[data.error] : data.error));
        } else {
            send.disabled = false;
            if (data.sent) byId("sent").textContent = data.sent;
            if (data.rejected) showError(labels.sendError + " · " + data.rejected);
        }
    };
};

byId("compose").onsubmit = event => {
    event.preventDefault();
    if (send.disabled) return;
    if (setup.elements.transport.value === "tcp" && input.value.includes("\n")) return showError(labels.newline);
    if (new TextEncoder().encode(input.value).length > 65507) return showError(labels.tooLarge);
    showError("");
    send.disabled = true;
    socket.send(input.value);
};
render("idle");
