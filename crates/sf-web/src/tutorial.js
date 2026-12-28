"use strict";

// Per-protocol interactive tutorial (TCP, UDP Unicast/Broadcast/Multicast, DDS):
// - First launch picker modal (choose TCP / UDP / DDS or Skip)
// - Step-by-step spotlight walkthrough using the real samples and verifying live data flow
// - Skip or replay anytime via the top bar Guide button
// - Non-intrusive inline prompt when visiting an unseen protocol for the first time

window.HORAI_TUTORIAL = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);
    const H = () => window.HORAI;

    const STORE_KEY = "horai-tutorial-v1";

    function loadPrefs() {
        try {
            const raw = localStorage.getItem(STORE_KEY);
            if (raw) {
                const parsed = JSON.parse(raw);
                return {
                    welcomed: !!parsed.welcomed,
                    seen: { tcp: false, udp: false, dds: false, ...(parsed.seen || {}) },
                    dismissed: { tcp: false, udp: false, dds: false, ...(parsed.dismissed || {}) },
                };
            }
        } catch {}
        return {
            welcomed: false,
            seen: { tcp: false, udp: false, dds: false },
            dismissed: { tcp: false, udp: false, dds: false },
        };
    }

    let prefs = loadPrefs();
    function savePrefs() {
        try { localStorage.setItem(STORE_KEY, JSON.stringify(prefs)); } catch {}
    }

    const TRACKS = {
        tcp: [
            { sel: "#profile", key: "tut_tcp_1" },
            { sel: "#samples-open", key: "tut_tcp_2", sampleId: "tcp-request-response", verify: "rx" },
            { sel: "#composer", key: "tut_tcp_3", verify: "tx" },
            { sel: "#samples-open", key: "tut_tcp_4", stopSampleId: "tcp-request-response" },
        ],
        udp: [
            { sel: "#udp-mode-seg", key: "tut_udp_1" },
            { sel: "#samples-open", key: "tut_udp_2", sampleId: "udp-unicast", verify: "rx" },
            { sel: "#samples-open", key: "tut_udp_3", sampleId: "udp-broadcast", verify: "broadcast2" },
            { sel: "#samples-open", key: "tut_udp_4", sampleId: "udp-multicast", verify: "rx", stopSampleId: "udp-multicast" },
        ],
        dds: [
            { sel: "#dds-setup-card", key: "tut_dds_1" },
            { sel: "#samples-open", key: "tut_dds_2", sampleId: "dds-robot", verify: "rx" },
            { sel: "#composer", key: "tut_dds_3", verify: "tx" },
            { sel: "#samples-open", key: "tut_dds_4", stopSampleId: "dds-robot" },
        ],
    };

    let activeProto = null;
    let stepIdx = 0;
    let verified = false;
    let verifyTimer = 0;

    function setModalTab(tab) {
        const isTour = tab === "tour";
        const btnTour = byId("tut-tab-tour"), btnRef = byId("tut-tab-ref");
        const paneTour = byId("tut-pane-tour"), paneRef = byId("tut-pane-ref");
        if (btnTour) { btnTour.classList.toggle("active", isTour); btnTour.setAttribute("aria-selected", String(isTour)); }
        if (btnRef) { btnRef.classList.toggle("active", !isTour); btnRef.setAttribute("aria-selected", String(!isTour)); }
        if (paneTour) paneTour.hidden = !isTour;
        if (paneRef) paneRef.hidden = isTour;
    }

    function openWelcome(tab = "tour") {
        const modal = byId("tut-welcome-modal");
        if (!modal) return;
        for (const p of ["tcp", "udp", "dds"]) {
            const done = byId(`tut-done-${p}`);
            if (done) done.hidden = !prefs.seen[p];
        }
        window.HORAI_ENV?.renderBadge?.();
        setModalTab(tab);
        modal.hidden = false;
    }

    function closeWelcome(markWelcomed = true) {
        const modal = byId("tut-welcome-modal");
        if (modal) modal.hidden = true;
        if (markWelcomed) {
            prefs.welcomed = true;
            savePrefs();
            updateProtocolPrompt();
        }
    }

    function updateProtocolPrompt() {
        // Guidance stays consolidated inside the Tutorial & Help modal (opened on first visit or via ?).
        const banner = byId("tut-prompt-banner");
        if (banner) banner.hidden = true;
    }

    function startTrack(proto) {
        if (!TRACKS[proto]) return;
        closeWelcome(true);
        if (H().getTransport() !== proto) {
            H().setTransport(proto);
        }
        activeProto = proto;
        stepIdx = 0;
        verified = false;
        byId("tut-prompt-banner").hidden = true;
        byId("tour-layer").hidden = false;
        renderStep();
        startVerifier();
    }

    function closeTour(markSeen = false) {
        clearInterval(verifyTimer);
        verifyTimer = 0;
        if (activeProto && markSeen) {
            prefs.seen[activeProto] = true;
            savePrefs();
        } else if (activeProto) {
            prefs.dismissed[activeProto] = true;
            savePrefs();
        }
        activeProto = null;
        byId("tour-layer").hidden = true;
        updateProtocolPrompt();
    }

    function startVerifier() {
        clearInterval(verifyTimer);
        verifyTimer = setInterval(checkVerification, 600);
    }

    function checkVerification() {
        if (!activeProto) return;
        const step = TRACKS[activeProto][stepIdx];
        if (!step?.verify || verified) return;

        if (step.verify === "broadcast2") {
            const running = window.HORAI_SAMPLES?.getRunning("udp-broadcast");
            if (running) {
                const r1 = running.sessions.find(s => s.role === "receiver-1");
                const r2 = running.sessions.find(s => s.role === "receiver-2");
                const rx1 = r1 ? (window.HORAI_SAMPLES.getSessionStats(r1.session_id)?.rx || 0) : 0;
                const rx2 = r2 ? (window.HORAI_SAMPLES.getSessionStats(r2.session_id)?.rx || 0) : 0;
                if (rx1 > 0 && rx2 > 0) {
                    verified = true;
                    renderStepStatus();
                }
            }
            return;
        }
        if (step.verify === "rx") {
            const sess = H().getSession();
            if (sess?.live && (sess.info?.stats?.rx > 0 || byId("rows")?.children?.length > 0)) {
                verified = true;
                renderStepStatus();
            }
        }
    }

    function notifyEvent(kind, data) {
        if (!activeProto) return;
        const step = TRACKS[activeProto][stepIdx];
        if (!step) return;
        if (kind === "tx" && step.verify === "tx") {
            verified = true;
            renderStepStatus();
        } else if (kind === "rx" && step.verify === "rx") {
            verified = true;
            renderStepStatus();
        } else if (kind === "sample_started" && step.sampleId === data?.id) {
            renderStepAction();
        } else if (kind === "sample_stopped" && step.stopSampleId === data?.id) {
            renderStepAction();
        }
    }

    function renderStepStatus() {
        const el = byId("tour-verify");
        if (!el || !activeProto) return;
        const step = TRACKS[activeProto][stepIdx];
        if (!step?.verify) {
            el.hidden = true;
            return;
        }
        el.hidden = false;
        el.className = "tour-verify" + (verified ? " ok" : "");
        el.textContent = verified ? t("tutVerified") : t("tutWaiting");
    }

    function renderStepAction() {
        const btn = byId("tour-action");
        if (!btn || !activeProto) return;
        const step = TRACKS[activeProto][stepIdx];
        if (step.sampleId && !window.HORAI_SAMPLES?.getRunning(step.sampleId)) {
            btn.hidden = false;
            btn.textContent = t("tutActionStartSample");
            btn.onclick = async () => {
                // Stop previous UDP sample if switching between UDP modes in tutorial
                if (activeProto === "udp") {
                    for (const sid of ["udp-unicast", "udp-broadcast", "udp-multicast"]) {
                        if (sid !== step.sampleId && window.HORAI_SAMPLES.getRunning(sid)) {
                            await window.HORAI_SAMPLES.stopSample(sid);
                        }
                    }
                }
                await window.HORAI_SAMPLES.startSample(step.sampleId);
                renderStepAction();
            };
        } else if (step.stopSampleId && window.HORAI_SAMPLES?.getRunning(step.stopSampleId)) {
            btn.hidden = false;
            btn.textContent = t("tutActionStopSample");
            btn.onclick = async () => {
                await window.HORAI_SAMPLES.stopSample(step.stopSampleId);
                renderStepAction();
            };
        } else {
            btn.hidden = true;
        }
    }

    function renderStep() {
        if (!activeProto) return;
        const steps = TRACKS[activeProto];
        const step = steps[stepIdx];
        byId("tour-step-badge").textContent = t("tutStepBadge", {
            proto: activeProto.toUpperCase(),
            step: stepIdx + 1,
            total: steps.length,
        });
        byId("tour-title").textContent = t(`${step.key}_title`);
        byId("tour-desc").textContent = t(`${step.key}_desc`);
        byId("tour-prev").disabled = stepIdx === 0;
        byId("tour-next").textContent = stepIdx === steps.length - 1 ? t("tutFinish") : t("tutNext");
        renderStepStatus();
        renderStepAction();
        requestAnimationFrame(positionTour);
    }

    function positionTour() {
        if (!activeProto) return;
        const step = TRACKS[activeProto][stepIdx];
        const target = document.querySelector(step.sel);
        const spot = byId("tour-spot");
        const card = byId("tour-card");
        const pad = 6;
        const vw = window.innerWidth;
        const vh = window.innerHeight;
        const cw = Math.min(370, vw - 24);
        const ch = card.offsetHeight || 190;

        if (!target || target.offsetParent === null) {
            spot.style.width = "0px";
            spot.style.height = "0px";
            card.style.transform = `translate(${Math.round((vw - cw) / 2)}px, ${Math.round(Math.max(20, (vh - ch) / 2))}px)`;
            return;
        }
        const r = target.getBoundingClientRect();
        spot.style.transform = `translate(${Math.round(r.left - pad)}px, ${Math.round(r.top - pad)}px)`;
        spot.style.width = `${Math.round(r.width + pad * 2)}px`;
        spot.style.height = `${Math.round(r.height + pad * 2)}px`;

        let x = Math.min(Math.max(12, r.left), vw - cw - 12);
        let y = r.bottom + 14;
        if (y + ch > vh - 12) y = Math.max(12, r.top - ch - 14);
        card.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
    }

    function init() {
        byId("help-tour").onclick = () => openWelcome("tour");
        byId("tut-tab-tour")?.addEventListener("click", () => setModalTab("tour"));
        byId("tut-tab-ref")?.addEventListener("click", () => setModalTab("ref"));
        byId("tut-welcome-skip").onclick = () => closeWelcome(true);
        byId("tut-welcome-close").onclick = () => closeWelcome(true);
        byId("tut-env-change")?.addEventListener("click", () => {
            closeWelcome(true);
            window.HORAI_ENV?.openModal?.();
        });
        for (const btn of document.querySelectorAll("[data-tut-pick]")) {
            btn.onclick = () => startTrack(btn.dataset.tutPick);
        }
        byId("tut-prompt-start").onclick = () => startTrack(H().getTransport());
        byId("tut-prompt-dismiss").onclick = () => {
            prefs.dismissed[H().getTransport()] = true;
            savePrefs();
            updateProtocolPrompt();
        };
        byId("tour-close").onclick = () => closeTour(false);
        byId("tour-skip").onclick = () => closeTour(false);
        byId("tour-prev").onclick = () => {
            if (stepIdx > 0) { stepIdx--; verified = false; renderStep(); }
        };
        byId("tour-next").onclick = () => {
            const steps = TRACKS[activeProto] || [];
            if (stepIdx < steps.length - 1) {
                stepIdx++;
                verified = false;
                renderStep();
            } else {
                closeTour(true);
            }
        };

        window.addEventListener("resize", () => { if (activeProto) positionTour(); });
        window.HORAI_I18N.onLangChange(() => {
            updateProtocolPrompt();
            if (activeProto) renderStep();
        });

        // Show first-launch picker unless user already saw/skipped it, env setup modal is open, or URL has ?notour=1
        const noTour = new URLSearchParams(location.search).get("notour") === "1";
        if (!prefs.welcomed && !noTour && !window.HORAI_ENV?.isModalOpen?.()) {
            setTimeout(openWelcome, 260);
        } else {
            updateProtocolPrompt();
        }
    }

    return {
        init,
        openWelcome,
        startTrack,
        closeTour,
        updateProtocolPrompt,
        notifyEvent,
        isActive: () => !!activeProto,
    };
})();
