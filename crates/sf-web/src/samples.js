"use strict";

// Samples & scenarios drawer. Opened on demand only (header "Samples" button); nothing of it is
// shown on the main screen. Each protocol lists its own, different scenarios:
//   TCP: request/response, server-push heartbeat, length-framed binary
//   UDP: unicast, broadcast, multicast
//   DDS: simple topic (sensor), nested/reliable topics (robot)
// A scenario can open both ends on loopback (live sample) and/or load runnable steps into the
// Scenario tab of the composer.

window.HORAI_SAMPLES = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);
    const H = () => window.HORAI;

    let catalog = []; // SampleView[] from GET /api/v1/samples
    let sessionsById = new Map(); // live stats from GET /api/v1/sessions
    let busyId = null;

    // Preferred role to open in the main view when a user clicks Start Sample
    const PREFERRED_ROLE = {
        "tcp-request-response": "client",
        "udp-unicast": "sender",
        "udp-broadcast": "sender",
        "udp-multicast": "sender",
        "tcp-heartbeat": "client",
        "tcp-framed": "client",
        "dds-sensor": "display",
        "dds-robot": "control-room",
    };

    // Runnable steps per scenario, in the step model of their protocol (see session.js):
    //   TCP: send data, expect the reply · UDP: send a datagram to the target, expect answers from
    //   receivers · DDS: publish JSON samples to a topic, wait for samples of a topic.
    // They run on the attached session (see PREFERRED_ROLE).
    const send = (mode, payload, extra = {}) => ({ kind: "send", mode, payload, ...extra });
    const expect = (pattern, timeout, extra = {}) => ({ kind: "expect", match: "text", pattern, timeout, ...extra });
    const order = (n, mode, x, y, extra = {}) => send("json", JSON.stringify({ order_number: n, mode, destination: { x_m: x, y_m: y, heading_deg: 0.0 } }, null, 2), { to: "RobotOrder", ...extra });
    const STEPS = {
        // client: ask three times (steps 1-2 repeated), then a free text
        "tcp-request-response": [
            send("text", "READ temperature"),
            expect("temperature", 2000),
            { kind: "loop", count: 3, steps: 2 },
            send("text", "hello"),
            expect("got \"hello\"", 2000),
        ],
        // client: only listens, then answers
        "tcp-heartbeat": [
            expect("HEARTBEAT", 3000),
            expect("HEARTBEAT", 3000),
            send("text", "ack"),
            expect("got \"ack\"", 2000),
        ],
        // client, 2-byte length framing: one text request, one HEX request
        "tcp-framed": [
            send("text", "READ temperature"),
            expect("temperature", 2000),
            send("hex", "68 69"),
            expect("got \"hi\"", 2000),
        ],
        // sender: one datagram to the receiver, then HEX; the receiver answers each
        "udp-unicast": [
            send("text", "ping", { repeat: 3, interval_ms: 300 }),
            expect("got \"ping\"", 2000, { from: "127.0.0.1" }),
            { kind: "loop", count: 3, steps: 1 },
            send("hex", "70 6F 6E 67"),
            expect("got \"pong\"", 2000),
        ],
        // sender: one broadcast, answered by both receivers
        "udp-broadcast": [
            send("text", "hello all"),
            expect("got \"hello all\"", 2000),
            { kind: "loop", count: 2, steps: 1 },
        ],
        // sender: one datagram to the group, answered by both members
        "udp-multicast": [
            send("text", "hello group"),
            expect("got \"hello group\"", 2000),
            { kind: "loop", count: 2, steps: 1 },
        ],
        // display (subscriber): repeat receiving RoomClimate + delay 3 times
        "dds-sensor": [
            expect("temperature_c", 4000, { topic: "RoomClimate" }),
            { kind: "delay", ms: 300 },
            { kind: "loop", count: 3, steps: 2, interval_ms: 100 },
        ],
        // control room: repeat publish RobotOrder + expect RobotState, then repeat-publish PARKED 3 times
        "dds-robot": [
            expect("robot-1", 4000, { topic: "RobotState" }),
            order(900, "AUTOMATIC", 3.0, 2.0),
            expect("AUTOMATIC", 4000, { topic: "RobotState" }),
            { kind: "loop", count: 2, steps: 2, interval_ms: 200 },
            order(901, "PARKED", 0.0, 0.0, { repeat: 3, interval_ms: 400 }),
            expect("PARKED", 4000, { topic: "RobotState" }),
        ],
    };

    function openDrawer() {
        window.HORAI?.closeSettings?.();
        byId("samples-drawer").hidden = false;
        byId("samples-open").setAttribute("aria-expanded", "true");
        H().syncScrim();
        render();
        byId("samples-close").focus();
    }

    function closeDrawer() {
        const el = byId("samples-drawer");
        if (!el || el.hidden) return;
        el.hidden = true;
        byId("samples-open").setAttribute("aria-expanded", "false");
        H().syncScrim();
    }

    function roleLabel(role) {
        const key = "role_" + role;
        const res = t(key);
        return res !== key ? res : role;
    }

    async function refresh(allSessions = null) {
        try {
            const [res, sessRes] = await Promise.all([
                H().api("GET", "/samples"),
                allSessions ? Promise.resolve({ sessions: allSessions }) : H().api("GET", "/sessions"),
            ]);
            catalog = res.samples || [];
            sessionsById = new Map((sessRes.sessions || []).map(s => [s.id, s]));
            render();
            return catalog;
        } catch {
            return catalog;
        }
    }

    function getSample(id) {
        return catalog.find(s => s.id === id) || null;
    }

    function getRunning(id) {
        return getSample(id)?.running || null;
    }

    function getSessionStats(sessionId) {
        return sessionsById.get(sessionId)?.stats || null;
    }

    async function startSample(id) {
        if (busyId) return;
        busyId = id;
        render();
        H().showError("");
        try {
            const started = await H().api("POST", `/samples/${encodeURIComponent(id)}/start`, {});
            await refresh();
            const preferred = PREFERRED_ROLE[id];
            const pick = started.sessions.find(s => s.role === preferred) || started.sessions[0];
            if (pick) {
                const info = await H().api("GET", `/sessions/${encodeURIComponent(pick.session_id)}`);
                // For DDS samples, also load their documents into the setup panel so the user can inspect them
                const sampleInfo = getSample(id);
                if (sampleInfo?.transport === "dds" && sampleInfo.documents?.length) {
                    window.HORAI_DDS?.loadServerDocuments(sampleInfo.documents).catch(() => {});
                }
                H().openSessionInfo(info, false);
            }
            closeDrawer();
            window.HORAI_TUTORIAL?.notifyEvent("sample_started", { id });
        } catch (e) {
            H().showError(`${t("errFailed")} (${e.message})`);
        } finally {
            busyId = null;
            render();
        }
    }

    async function stopSample(id) {
        if (busyId) return;
        busyId = id;
        render();
        try {
            const running = getRunning(id);
            const currentId = H().getSession()?.id;
            const watchingThis = running?.sessions?.some(s => s.session_id === currentId);
            await H().api("POST", `/samples/${encodeURIComponent(id)}/stop`, {});
            if (watchingThis) H().leaveSession();
            await refresh();
            window.HORAI_TUTORIAL?.notifyEvent("sample_stopped", { id });
        } catch (e) {
            H().showError(e.message);
        } finally {
            busyId = null;
            render();
        }
    }

    async function watchSession(sessionId) {
        try {
            const info = await H().api("GET", `/sessions/${encodeURIComponent(sessionId)}`);
            H().openSessionInfo(info, false);
            render();
        } catch (e) {
            H().showError(e.message);
        }
    }

    function render() {
        const listEl = byId("samples-list");
        if (!listEl) return;
        const proto = H()?.getTransport?.() || "tcp";
        const currentSessionId = H()?.getSession?.()?.id;
        const items = catalog.filter(s => s.transport === proto);
        listEl.replaceChildren();
        byId("samples-proto").textContent = t("samplesForProto", { proto: proto.toUpperCase() });
        byId("samples-docs").hidden = proto !== "dds";
        const live = document.createElement("h4");
        live.className = "drawer-h";
        live.textContent = t("samplesGroupLive");
        listEl.append(live);

        for (const s of items) {
            const card = document.createElement("div");
            card.className = "sample-card" + (s.running ? " running" : "");
            card.dataset.sampleId = s.id;

            const top = document.createElement("div");
            top.className = "sample-top";
            const infoWrap = document.createElement("div");
            infoWrap.className = "sample-info";
            const titleRow = document.createElement("div");
            titleRow.className = "sample-title-row";
            const title = document.createElement("strong");
            title.textContent = t(`sample_${s.id}_name`);
            titleRow.append(title);
            if (s.running) {
                const badge = document.createElement("span");
                badge.className = "sample-run-badge";
                badge.textContent = t("sampleRunning");
                titleRow.append(badge);
            }
            const desc = document.createElement("p");
            desc.className = "sample-about";
            desc.textContent = t(`sample_${s.id}_about`);
            infoWrap.append(titleRow, desc);

            const acts = document.createElement("div");
            acts.className = "sample-acts";
            if (s.transport === "dds" && s.documents?.length) {
                const loadBtn = document.createElement("button");
                loadBtn.type = "button";
                loadBtn.className = "btn-soft compact";
                loadBtn.textContent = t("sampleLoadDocs");
                loadBtn.disabled = busyId === s.id;
                loadBtn.onclick = () => window.HORAI_DDS.loadServerDocuments(s.documents);
                acts.append(loadBtn);
            }
            if (STEPS[s.id]) {
                const stepsBtn = document.createElement("button");
                stepsBtn.type = "button";
                stepsBtn.className = "btn-soft compact";
                stepsBtn.dataset.sampleAction = "steps";
                stepsBtn.textContent = t("sampleLoadSteps");
                stepsBtn.title = t("sampleStepsLoaded");
                stepsBtn.onclick = async () => {
                    if (s.transport === "dds" && s.documents?.length && !H().getSession().live && !window.HORAI_DDS?.state.documents.length) {
                        await window.HORAI_DDS.loadServerDocuments(s.documents).catch(() => {});
                    }
                    if (H().loadScenarioSteps(t(`sample_${s.id}_name`), STEPS[s.id])) {
                        closeDrawer();
                        window.HORAI_TUTORIAL?.notifyEvent("steps_loaded", { id: s.id });
                    }
                };
                acts.append(stepsBtn);
            }
            const toggleBtn = document.createElement("button");
            toggleBtn.type = "button";
            toggleBtn.className = s.running ? "btn-soft compact danger" : "btn-tx compact";
            toggleBtn.dataset.sampleAction = s.running ? "stop" : "start";
            toggleBtn.textContent = s.running ? t("sampleStop") : t("sampleStart");
            toggleBtn.disabled = busyId === s.id;
            toggleBtn.onclick = () => s.running ? stopSample(s.id) : startSample(s.id);
            acts.append(toggleBtn);
            top.append(infoWrap, acts);
            card.append(top);

            if (s.running?.sessions?.length) {
                const rolesRow = document.createElement("div");
                rolesRow.className = "sample-roles";
                for (const rs of s.running.sessions) {
                    const chip = document.createElement("button");
                    chip.type = "button";
                    chip.className = "chip sample-role-chip" + (rs.session_id === currentSessionId ? " active" : "");
                    chip.dataset.role = rs.role;
                    const lbl = document.createElement("b");
                    lbl.textContent = roleLabel(rs.role);
                    chip.append(lbl);
                    const st = getSessionStats(rs.session_id);
                    if (st) {
                        const stat = document.createElement("span");
                        if (rs.role.startsWith("receiver") || rs.role === "display" || rs.role === "server") {
                            stat.textContent = t("sampleRxBadge", { n: st.rx });
                        } else if (rs.role === "sender" || rs.role === "sensor") {
                            stat.textContent = t("sampleTxBadge", { n: st.tx });
                        } else {
                            stat.textContent = `${t("sampleRxBadge", { n: st.rx })} · ${t("sampleTxBadge", { n: st.tx })}`;
                        }
                        chip.append(stat);
                    }
                    chip.onclick = () => watchSession(rs.session_id);
                    rolesRow.append(chip);
                }
                card.append(rolesRow);
            }

            listEl.append(card);
        }
    }

    function init() {
        byId("samples-open").onclick = () => (byId("samples-drawer").hidden ? openDrawer() : closeDrawer());
        byId("samples-close").onclick = () => { closeDrawer(); byId("samples-open").focus(); };
        window.HORAI_I18N.onLangChange(render);
    }

    return {
        init,
        refresh,
        render,
        startSample,
        stopSample,
        openDrawer,
        closeDrawer,
        getSample,
        getRunning,
        getSessionStats,
    };
})();
