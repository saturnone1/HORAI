"use strict";

// HORAI Connection Mode & Multi-Environment Network Profile controller.
// - Loads and persists /api/v1/environment (Linux, Windows, macOS, Docker, Kubernetes)
// - Renders a compact top-bar chip (#env-badge) synced with active transport (no duplication)
// - Non-blocking first visit on desktop (local loopback ready out of the box)
// - 2-tier modal: 4 connection mode cards + collapsed-by-default Advanced Network Settings
// - Respects HORAI_* locked_fields by disabling locked inputs with a clear badge
// - Keeps environment profile separate from per-session protocol, target, and UDP multicast group

window.HORAI_ENV = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);
    const H = () => window.HORAI;

    const DISMISS_KEY = "horai-env-dismissed-v1";

    const ENV_LABELS = {
        linux: "Linux",
        windows: "Windows",
        macos: "macOS",
        docker: "Docker",
        kubernetes: "Kubernetes",
    };

    const MODE_KEYS = {
        local: "envModeLocal",
        lan: "envModeLan",
        docker: "envModeDocker",
        kubernetes: "envModeKubernetes",
        custom: "envModeCustom",
    };

    const DISC_KEYS = {
        auto: "envDdsDiscAuto",
        local_only: "envDdsDiscLocal",
        multicast: "envDdsDiscMulticast",
        unicast: "envDdsDiscUnicast",
    };

    let state = null;
    let modalOpen = false;
    let previouslyFocused = null;
    let toastTimer = 0;

    function modeLabel(mode) {
        return t(MODE_KEYS[mode] || "envModeLocal");
    }

    function envLabel(env) {
        return ENV_LABELS[env] || env || "Linux";
    }

    function discLabel(disc) {
        return t(DISC_KEYS[disc] || "envDdsDiscAuto");
    }

    function dockerNetShort(mode) {
        return mode === "host" ? t("envDockerHostShort") : t("envDockerBridgeShort");
    }

    function isDesktopEnv(env) {
        return env === "linux" || env === "windows" || env === "macos";
    }

    function loadDismissed() {
        try { return localStorage.getItem(DISMISS_KEY) === "1"; } catch { return false; }
    }

    function saveDismissed() {
        try { localStorage.setItem(DISMISS_KEY, "1"); } catch {}
    }

    /** Compact single-chip text for #env-badge (no Docker·Docker duplication, fits 1280px single row). */
    function compactBadgeLabel(profile) {
        if (!profile) return t("envBadgeUnconfigured");
        const mode = profile.mode || "local";
        const net = profile.network || {};
        if (mode === "docker" || profile.environment === "docker") {
            return net.docker_network_mode === "host"
                ? t("envBadgeDockerHost")
                : t("envBadgeDockerBridge");
        }
        if (mode === "kubernetes" || profile.environment === "kubernetes") {
            return t("envBadgeK8s");
        }
        if (mode === "lan") return t("envBadgeLan");
        if (mode === "custom") return t("envBadgeCustom");
        return t("envBadgeLocal");
    }

    /** Context-aware summary reflecting the currently active workbench protocol. */
    function activeProtocolSummary(profile) {
        const net = profile?.network || {};
        const proto = H()?.getTransport?.() || profile?.transport || "tcp";
        if (profile?.environment === "kubernetes" || profile?.mode === "kubernetes") {
            return net.k8s_service_dns || net.unicast_peers?.[0] || `${net.bind_host}:${net.bind_port}`;
        }
        if (profile?.environment === "docker" || profile?.mode === "docker") {
            const kind = dockerNetShort(net.docker_network_mode);
            const addr = net.advertised_address || `${net.bind_host}:${net.bind_port}`;
            return `${kind} · ${addr}`;
        }
        if (proto === "dds") {
            const dom = window.HORAI_DDS?.state?.domainId ?? net.dds_domain ?? 0;
            const localOnly = window.HORAI_DDS?.state?.localOnly;
            const disc = localOnly ? t("envDdsDiscLocal") : discLabel(net.dds_discovery);
            return `DDS D${dom} · ${disc}`;
        }
        return `${net.bind_host || "127.0.0.1"}:${net.bind_port ?? 0}`;
    }

    function renderBadge() {
        const badge = byId("env-badge");
        const text = byId("env-badge-text");
        const dot = byId("env-badge-dot");
        const drawerSummary = byId("opts-env-summary");
        if (!badge || !text) return;

        if (!state || !state.profile) {
            badge.dataset.configured = "false";
            text.textContent = t("envBadgeUnconfigured");
            if (dot) dot.dataset.state = "unconfigured";
            return;
        }

        const p = state.profile;
        const net = p.network || {};
        const effectiveConfigured = !!state.configured || isDesktopEnv(state.detected_env);
        badge.dataset.configured = String(effectiveConfigured);
        if (dot) dot.dataset.state = state.configured ? "configured" : "unconfigured";

        text.textContent = compactBadgeLabel(p);

        const summary = activeProtocolSummary(p);
        const mcast = net.multicast_enabled ? t("envMulticastOn") : t("envMulticastOff");
        const envPart = (p.mode === "docker" && p.environment === "docker")
            || (p.mode === "kubernetes" && p.environment === "kubernetes")
            ? modeLabel(p.mode)
            : `${modeLabel(p.mode)} (${envLabel(p.environment)})`;

        badge.title = [
            t("envBadgeTitle"),
            `${t("envModeLabel")}: ${envPart}`,
            `${t("envBindHost")}: ${net.bind_host}:${net.bind_port}`,
            `${t("envDdsDiscovery")}: ${discLabel(net.dds_discovery)}`,
            mcast,
        ].join("\n");

        if (drawerSummary) {
            drawerSummary.textContent = `${envPart} · ${summary} · ${mcast}`;
        }

        const tutSummary = byId("tut-env-summary");
        if (tutSummary) {
            tutSummary.textContent = t("tutEnvSummary", {
                mode: modeLabel(p.mode),
                env: envLabel(p.environment),
            });
        }
    }

    function populateInterfaceList(interfaces) {
        const dl = byId("env-interface-list");
        if (!dl || !Array.isArray(interfaces)) return;
        dl.replaceChildren();
        for (const iface of interfaces) {
            if (iface.is_ipv6) continue;
            const opt = document.createElement("option");
            opt.value = iface.ip;
            opt.label = `${iface.ip} (${iface.name})`;
            dl.append(opt);
        }
    }

    function updateConditionalSections() {
        const env = byId("env-target-select")?.value || "linux";
        const mode = byId("env-mode-select")?.value || "local";
        const dockerSec = byId("env-docker-sec");
        const k8sSec = byId("env-k8s-sec");
        if (dockerSec) dockerSec.hidden = !(env === "docker" || mode === "docker");
        if (k8sSec) k8sSec.hidden = !(env === "kubernetes" || mode === "kubernetes");
        updateAdvSummary();
    }

    function updateModeCards(activeMode) {
        const modeVal = byId("env-mode-select");
        if (modeVal) modeVal.value = activeMode || "local";
        for (const card of document.querySelectorAll(".env-mode-card[data-env-mode]")) {
            const isActive = card.dataset.envMode === activeMode;
            card.classList.toggle("active", isActive);
            card.setAttribute("aria-checked", String(isActive));
        }
    }

    function updateAdvSummary() {
        const el = byId("env-adv-summary");
        if (!el) return;
        const bindHost = byId("env-bind-host")?.value?.trim() || "127.0.0.1";
        const disc = byId("env-dds-discovery")?.value || "local_only";
        el.textContent = `${bindHost} · ${discLabel(disc)}`;
    }

    function presetForMode(mode) {
        const presets = state?.presets || [];
        const os = state?.detected_os || "linux";
        let targetId = `${os}-local`;
        if (mode === "lan") targetId = `${os}-lan`;
        else if (mode === "docker") targetId = "docker-bridge";
        else if (mode === "kubernetes") targetId = "kubernetes-headless";
        return presets.find(p => p.id === targetId)?.profile || null;
    }

    function applyLockedFields() {
        const locked = new Set(state?.locked_fields || []);
        const lockMode = locked.has("mode") || locked.has("environment");
        for (const card of document.querySelectorAll(".env-mode-card[data-env-mode]")) {
            card.disabled = lockMode;
        }
        for (const wrapper of document.querySelectorAll("#env-modal [data-env-field]")) {
            const field = wrapper.dataset.envField;
            const isLocked = locked.has(field);
            for (const ctrl of wrapper.querySelectorAll("input, select")) {
                ctrl.disabled = isLocked;
            }
            const lbl = wrapper.querySelector(".env-field-lbl");
            if (!lbl) continue;
            let badge = lbl.querySelector(".env-lock-badge");
            if (isLocked) {
                if (!badge) {
                    badge = document.createElement("span");
                    badge.className = "env-lock-badge";
                    lbl.append(badge);
                }
                badge.textContent = t("envFieldLocked");
            } else if (badge) {
                badge.remove();
            }
        }
    }

    function writeFormFromProfile(profile) {
        const p = profile || {};
        const n = p.network || {};
        const setVal = (id, v) => {
            const el = byId(id);
            if (el) el.value = v ?? "";
        };
        updateModeCards(p.mode || "local");
        setVal("env-target-select", p.environment || state?.detected_os || "linux");
        setVal("env-bind-host", n.bind_host || "127.0.0.1");
        setVal("env-bind-port", String(n.bind_port ?? 0));
        setVal("env-interface", n.interface || "");
        setVal("env-advertised-addr", n.advertised_address || "");
        const mcastChk = byId("env-multicast-enabled");
        if (mcastChk) mcastChk.checked = n.multicast_enabled !== false;
        setVal("env-multicast-group", n.multicast_group || "");
        setVal("env-dds-discovery", n.dds_discovery || "local_only");
        setVal("env-dds-data-port", n.dds_data_port ? String(n.dds_data_port) : "");
        setVal("env-unicast-peers", Array.isArray(n.unicast_peers) ? n.unicast_peers.join(", ") : "");
        setVal("env-docker-network", n.docker_network_mode || "bridge");
        setVal("env-k8s-namespace", n.k8s_namespace || "");
        setVal("env-k8s-service-dns", n.k8s_service_dns || "");
        setVal("env-k8s-pod-ip", n.k8s_pod_ip || "");
        updateConditionalSections();
        applyLockedFields();
    }

    function readProfileFromForm() {
        const val = id => (byId(id)?.value || "").trim();
        const opt = id => {
            const v = val(id);
            return v ? v : null;
        };
        const num = (id, fallback) => {
            const raw = val(id);
            if (!raw) return fallback;
            const n = Number(raw);
            return Number.isFinite(n) && n >= 0 ? Math.trunc(n) : fallback;
        };
        const optPort = id => {
            const raw = val(id);
            if (!raw) return null;
            const n = Number(raw);
            return Number.isFinite(n) && n > 0 && n <= 65535 ? Math.trunc(n) : null;
        };

        // Preserve session-scoped defaults (transport, target_host/port, dds_domain) from server state
        // so editing the environment profile never clobbers the user's active protocol or target address.
        const prev = state?.profile || {};
        const prevNet = prev.network || {};
        const env = val("env-target-select") || "linux";
        const mode = val("env-mode-select") || "local";
        const peers = val("env-unicast-peers")
            .split(",")
            .map(s => s.trim())
            .filter(Boolean);
        return {
            mode,
            environment: env,
            transport: prev.transport || "tcp",
            network: {
                bind_host: val("env-bind-host") || "127.0.0.1",
                bind_port: num("env-bind-port", 0),
                target_host: prevNet.target_host || "127.0.0.1",
                target_port: prevNet.target_port || 9000,
                interface: opt("env-interface"),
                advertised_address: opt("env-advertised-addr"),
                multicast_enabled: !!byId("env-multicast-enabled")?.checked,
                multicast_group: opt("env-multicast-group"),
                unicast_peers: peers,
                dds_domain: Number.isFinite(prevNet.dds_domain) ? prevNet.dds_domain : 0,
                dds_discovery: val("env-dds-discovery") || "local_only",
                dds_data_port: optPort("env-dds-data-port"),
                docker_network_mode: (env === "docker" || mode === "docker") ? (val("env-docker-network") || "bridge") : null,
                k8s_namespace: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-namespace") : null,
                k8s_service_dns: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-service-dns") : null,
                k8s_pod_ip: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-pod-ip") : null,
            },
        };
    }

    function localizeError(err) {
        const field = err?.field || "";
        const msg = err?.message || String(err || "");
        if (field === "network.bind_host" || msg.includes("bind_host")) return t("envErrBindHost");
        if (field === "network.target_host" || msg.includes("target_host")) return t("envErrTargetHost");
        if (field === "network.target_port" || msg.includes("target_port")) return t("envErrTargetPort");
        if (field === "network.dds_domain" || msg.includes("dds_domain")) return t("envErrDdsDomain");
        if (field === "network.multicast_group" || msg.includes("multicast address")) return t("envErrMulticastGroup");
        if (field === "network.advertised_address" || msg.includes("advertised_address")) return t("envErrAdvertised");
        if (field === "network.unicast_peers" || msg.includes("unicast peer")) return t("envErrUnicastPeer");
        if (field === "network.dds_discovery" || msg.includes("multicast_enabled = true")) return t("envErrDdsMulticast");
        if (field === "network.k8s_pod_ip" || msg.includes("not a valid IP address")) return t("envErrK8sPodIp");
        return msg;
    }

    function showModalError(msg) {
        const el = byId("env-modal-error");
        if (!el) return;
        el.textContent = msg || "";
        el.hidden = !msg;
    }

    function showToast(msg) {
        const el = byId("env-toast");
        if (!el) return;
        clearTimeout(toastTimer);
        el.textContent = msg;
        el.hidden = false;
        toastTimer = setTimeout(() => { el.hidden = true; }, 2800);
    }

    function trapModalFocus(e) {
        if (!modalOpen || e.key !== "Tab") return;
        const modal = byId("env-modal");
        if (!modal) return;
        const focusables = [...modal.querySelectorAll(
            'button:not([disabled]):not([hidden]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), summary, [tabindex]:not([tabindex="-1"])'
        )].filter(el => el.offsetParent !== null);
        if (!focusables.length) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (e.shiftKey && document.activeElement === first) {
            e.preventDefault();
            last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
            e.preventDefault();
            first.focus();
        }
    }

    function openModal() {
        const modal = byId("env-modal");
        if (!modal) return;
        previouslyFocused = document.activeElement;
        H()?.closeSettings?.();
        const adv = byId("env-adv-fold");
        if (adv) adv.open = false;
        if (state) {
            writeFormFromProfile(state.profile);
            const det = byId("env-detected-pill");
            if (det) det.textContent = t("envDetected", { env: envLabel(state.detected_os || state.detected_env) });
            const ov = byId("env-overrides-banner");
            if (ov) {
                const vars = state.env_overrides || [];
                ov.hidden = vars.length === 0;
                if (vars.length > 0) ov.textContent = t("envOverridesNote", { vars: vars.join(", ") });
            }
        }
        showModalError("");
        modal.hidden = false;
        modalOpen = true;
        const activeCard = modal.querySelector(".env-mode-card.active:not([disabled])")
            || modal.querySelector(".env-mode-card:not([disabled])")
            || byId("env-save-btn");
        activeCard?.focus();
    }

    function closeModal(markDismissed = true) {
        const modal = byId("env-modal");
        if (modal) modal.hidden = true;
        modalOpen = false;
        if (markDismissed) saveDismissed();
        const restore = previouslyFocused && document.contains(previouslyFocused)
            ? previouslyFocused
            : byId("env-badge");
        previouslyFocused = null;
        restore?.focus?.();
    }

    function syncDdsLocalOnly(profile) {
        const net = profile?.network || {};
        const localChk = byId("dds-local-only");
        const hint = byId("dds-local-only-hint");
        const isLocalMode = (profile?.mode || "local") === "local" || net.dds_discovery === "local_only";
        if (localChk) {
            localChk.checked = isLocalMode;
            if (window.HORAI_DDS?.state) window.HORAI_DDS.state.localOnly = isLocalMode;
        }
        if (hint) {
            hint.hidden = !isLocalMode;
            if (isLocalMode) hint.textContent = t("ddsLocalOnlyByEnv");
        }
    }

    function onDdsLocalOnlyChanged(checked) {
        if (state?.profile?.network) {
            state.profile.network.dds_discovery = checked
                ? "local_only"
                : (state.profile.network.multicast_enabled ? "multicast" : "unicast");
        }
        const hint = byId("dds-local-only-hint");
        if (hint) hint.hidden = !checked;
        renderBadge();
    }

    /**
     * Applies only environment-level defaults (adapter, DDS local-only) to the workbench.
     * Deliberately does NOT overwrite active protocol, manual #target-input, or UDP #udp-mcast-group.
     */
    function applyToWorkbench(profile) {
        if (!profile) return;
        const net = profile.network || {};
        const session = H()?.getSession?.();

        const adapterSel = byId("adapter-select");
        if (adapterSel && !session?.live && net.interface
            && [...adapterSel.options].some(o => o.value === net.interface)) {
            adapterSel.value = net.interface;
        }

        syncDdsLocalOnly(profile);
    }

    /** Returns optional `network` object for DDS sessions when non-loopback discovery is active. */
    function ddsNetworkSettings() {
        const net = state?.profile?.network;
        if (!net || net.dds_discovery === "local_only") return null;
        const out = {};
        if (net.interface) out.interface = net.interface;
        if (net.advertised_address) out.advertised_address = net.advertised_address;
        if (net.dds_discovery === "unicast") {
            out.multicast_enabled = false;
        } else if (net.dds_discovery === "multicast") {
            out.multicast_enabled = true;
        } else {
            out.multicast_enabled = !!net.multicast_enabled;
        }
        if (net.multicast_group) out.multicast_group = net.multicast_group;
        if (Array.isArray(net.unicast_peers) && net.unicast_peers.length > 0) {
            out.unicast_peers = net.unicast_peers;
        }
        if (Number.isFinite(net.dds_data_port) && net.dds_data_port > 0) {
            out.data_port = net.dds_data_port;
        }
        return Object.keys(out).length > 0 ? out : null;
    }

    async function saveFromModal(e) {
        if (e) e.preventDefault();
        showModalError("");
        const profile = readProfileFromForm();
        const saveBtn = byId("env-save-btn");
        if (saveBtn) saveBtn.disabled = true;
        try {
            state = await H().api("PUT", "/environment", profile);
            renderBadge();
            applyToWorkbench(state.profile);
            closeModal(true);
            showToast(t("envSavedToast"));
        } catch (err) {
            showModalError(localizeError(err));
        } finally {
            if (saveBtn) saveBtn.disabled = false;
        }
    }

    function wireEvents() {
        const badge = byId("env-badge");
        if (badge) badge.onclick = () => openModal();

        const optsBtn = byId("opts-open-env");
        if (optsBtn) optsBtn.onclick = () => openModal();

        const closeBtn = byId("env-modal-close");
        if (closeBtn) closeBtn.onclick = () => closeModal(true);

        const laterBtn = byId("env-later-btn");
        if (laterBtn) laterBtn.onclick = () => closeModal(true);

        const form = byId("env-form");
        if (form) form.onsubmit = saveFromModal;

        // 4 Connection Mode Cards: one click applies recommended defaults immediately
        for (const card of document.querySelectorAll(".env-mode-card[data-env-mode]")) {
            card.onclick = () => {
                const mode = card.dataset.envMode;
                const preset = presetForMode(mode);
                if (preset) {
                    writeFormFromProfile(preset);
                } else {
                    updateModeCards(mode);
                    updateConditionalSections();
                }
            };
        }

        const targetSel = byId("env-target-select");
        if (targetSel) {
            targetSel.onchange = () => {
                const env = targetSel.value;
                if (env === "docker") updateModeCards("docker");
                else if (env === "kubernetes") updateModeCards("kubernetes");
                updateConditionalSections();
            };
        }

        const dockerNetSel = byId("env-docker-network");
        if (dockerNetSel) {
            dockerNetSel.onchange = () => {
                const isHost = dockerNetSel.value === "host";
                const mcastChk = byId("env-multicast-enabled");
                const discSel = byId("env-dds-discovery");
                if (mcastChk && !mcastChk.disabled) mcastChk.checked = isHost;
                if (discSel && !discSel.disabled) discSel.value = isHost ? "multicast" : "unicast";
                updateAdvSummary();
            };
        }

        const mcastChk = byId("env-multicast-enabled");
        const discSel = byId("env-dds-discovery");
        if (mcastChk) {
            mcastChk.onchange = () => {
                if (!mcastChk.checked && discSel && discSel.value === "multicast" && !discSel.disabled) {
                    discSel.value = "unicast";
                }
                updateAdvSummary();
            };
        }
        if (discSel) {
            discSel.onchange = () => {
                if (discSel.value === "multicast" && mcastChk && !mcastChk.checked && !mcastChk.disabled) {
                    mcastChk.checked = true;
                }
                updateAdvSummary();
            };
        }

        byId("env-bind-host")?.addEventListener("input", updateAdvSummary);

        const modal = byId("env-modal");
        if (modal) {
            modal.onclick = e => {
                if (e.target === modal) closeModal(true);
            };
            modal.addEventListener("keydown", trapModalFocus);
        }

        window.HORAI_I18N.onLangChange(() => {
            renderBadge();
            updateAdvSummary();
            if (state && modalOpen) {
                const det = byId("env-detected-pill");
                if (det) det.textContent = t("envDetected", { env: envLabel(state.detected_os || state.detected_env) });
                applyLockedFields();
            }
        });
    }

    async function init(interfaces) {
        wireEvents();
        if (interfaces) populateInterfaceList(interfaces);
        try {
            state = await H().api("GET", "/environment");
            renderBadge();
            applyToWorkbench(state.profile);
            // Non-blocking desktop entry: only open modal automatically in unconfigured container runtimes
            // when the user hasn't dismissed it yet.
            const isContainer = !isDesktopEnv(state.detected_env);
            if (!state.configured && isContainer && !loadDismissed()) {
                openModal();
            }
        } catch {
            renderBadge();
        }
    }

    return {
        init,
        openModal,
        closeModal,
        isModalOpen: () => modalOpen,
        getState: () => state,
        populateInterfaceList,
        ddsNetworkSettings,
        applyToWorkbench,
        onDdsLocalOnlyChanged,
        renderBadge,
        localizeError,
    };
})();
