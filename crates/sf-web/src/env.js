"use strict";

// HORAI Connection Mode & Multi-Environment Network Profile controller.
// - Loads and persists /api/v1/environment (Linux, Windows, macOS, Docker, Kubernetes)
// - Renders the always-visible top-bar badge (#env-badge) with click-to-configure
// - Opens the setup modal automatically on first visit when unconfigured
// - Applies environment defaults to TCP/UDP/DDS workbench controls and DDS network config

window.HORAI_ENV = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);
    const H = () => window.HORAI;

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
    let dismissedThisLoad = false;

    function modeLabel(mode) {
        return t(MODE_KEYS[mode] || "envModeLocal");
    }

    function envLabel(env) {
        return ENV_LABELS[env] || env || "Linux";
    }

    function discLabel(disc) {
        return t(DISC_KEYS[disc] || "envDdsDiscAuto");
    }

    function networkSummary(profile) {
        const net = profile?.network || {};
        if (profile?.environment === "kubernetes" || profile?.mode === "kubernetes") {
            return net.k8s_service_dns || net.unicast_peers?.[0] || `${net.bind_host}:${net.bind_port}`;
        }
        if (profile?.environment === "docker" || profile?.mode === "docker") {
            const kind = net.docker_network_mode === "host" ? "Host" : "Bridge";
            const addr = net.advertised_address || `${net.bind_host}:${net.bind_port}`;
            return `${kind} · ${addr}`;
        }
        if (profile?.transport === "dds") {
            return `DDS D${net.dds_domain ?? 0} · ${discLabel(net.dds_discovery)}`;
        }
        return `${net.target_host || "127.0.0.1"}:${net.target_port || 9000}`;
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
        badge.dataset.configured = String(!!state.configured);
        if (dot) dot.dataset.state = state.configured ? "configured" : "unconfigured";

        const summary = networkSummary(p);
        if (state.configured) {
            text.textContent = `${modeLabel(p.mode)} · ${envLabel(p.environment)} · ${summary}`;
        } else {
            text.textContent = `${t("envBadgeUnconfigured")} (${envLabel(state.detected_env)})`;
        }

        badge.title = [
            t("envBadgeTitle"),
            `${t("envModeLabel")}: ${modeLabel(p.mode)}`,
            `${t("envTargetLabel")}: ${envLabel(p.environment)}`,
            `${t("envBindHost")}: ${net.bind_host}:${net.bind_port}`,
            `${t("envTargetHost")}: ${net.target_host}:${net.target_port}`,
            `${t("envDdsDiscovery")}: ${discLabel(net.dds_discovery)}`,
        ].join("\n");

        if (drawerSummary) {
            const mcast = net.multicast_enabled ? "Multicast ON" : "Multicast OFF";
            drawerSummary.textContent = `${modeLabel(p.mode)} · ${envLabel(p.environment)} · ${summary} · ${mcast}`;
        }
    }

    function populatePresets() {
        const sel = byId("env-preset-select");
        if (!sel || !state?.presets) return;
        const prev = sel.value;
        sel.replaceChildren();
        for (const preset of state.presets) {
            sel.append(new Option(preset.label, preset.id));
        }
        if ([...sel.options].some(o => o.value === prev)) sel.value = prev;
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
    }

    function writeFormFromProfile(profile) {
        const p = profile || {};
        const n = p.network || {};
        const setVal = (id, v) => {
            const el = byId(id);
            if (el) el.value = v ?? "";
        };
        setVal("env-mode-select", p.mode || "local");
        setVal("env-target-select", p.environment || "linux");
        setVal("env-transport-select", p.transport || "tcp");
        setVal("env-bind-host", n.bind_host || "127.0.0.1");
        setVal("env-bind-port", String(n.bind_port ?? 0));
        setVal("env-target-host", n.target_host || "127.0.0.1");
        setVal("env-target-port", String(n.target_port ?? 9000));
        setVal("env-interface", n.interface || "");
        setVal("env-advertised-addr", n.advertised_address || "");
        const mcastChk = byId("env-multicast-enabled");
        if (mcastChk) mcastChk.checked = n.multicast_enabled !== false;
        setVal("env-multicast-group", n.multicast_group || "");
        setVal("env-dds-domain", String(n.dds_domain ?? 0));
        setVal("env-dds-discovery", n.dds_discovery || "auto");
        setVal("env-unicast-peers", Array.isArray(n.unicast_peers) ? n.unicast_peers.join(", ") : "");
        setVal("env-docker-network", n.docker_network_mode || "bridge");
        setVal("env-k8s-namespace", n.k8s_namespace || "");
        setVal("env-k8s-service-dns", n.k8s_service_dns || "");
        setVal("env-k8s-pod-ip", n.k8s_pod_ip || "");
        updateConditionalSections();
    }

    function readProfileFromForm() {
        const val = id => (byId(id)?.value || "").trim();
        const opt = id => {
            const v = val(id);
            return v ? v : null;
        };
        const num = (id, fallback) => {
            const n = Number(val(id));
            return Number.isFinite(n) && n >= 0 ? Math.trunc(n) : fallback;
        };
        const env = val("env-target-select") || "linux";
        const mode = val("env-mode-select") || "local";
        const peers = val("env-unicast-peers")
            .split(",")
            .map(s => s.trim())
            .filter(Boolean);
        return {
            mode,
            environment: env,
            transport: val("env-transport-select") || "tcp",
            network: {
                bind_host: val("env-bind-host") || "127.0.0.1",
                bind_port: num("env-bind-port", 0),
                target_host: val("env-target-host") || "127.0.0.1",
                target_port: num("env-target-port", 9000),
                interface: opt("env-interface"),
                advertised_address: opt("env-advertised-addr"),
                multicast_enabled: !!byId("env-multicast-enabled")?.checked,
                multicast_group: opt("env-multicast-group"),
                unicast_peers: peers,
                dds_domain: num("env-dds-domain", 0),
                dds_discovery: val("env-dds-discovery") || "auto",
                docker_network_mode: (env === "docker" || mode === "docker") ? (val("env-docker-network") || "bridge") : null,
                k8s_namespace: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-namespace") : null,
                k8s_service_dns: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-service-dns") : null,
                k8s_pod_ip: (env === "kubernetes" || mode === "kubernetes") ? opt("env-k8s-pod-ip") : null,
            },
        };
    }

    function showModalError(msg) {
        const el = byId("env-modal-error");
        if (!el) return;
        el.textContent = msg || "";
        el.hidden = !msg;
    }

    function openModal() {
        const modal = byId("env-modal");
        if (!modal) return;
        H()?.closeSettings?.();
        populatePresets();
        if (state) {
            writeFormFromProfile(state.profile);
            const det = byId("env-detected-pill");
            if (det) det.textContent = t("envDetected", { env: envLabel(state.detected_env) });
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
        byId("env-mode-select")?.focus();
    }

    function closeModal(markDismissed = true) {
        const modal = byId("env-modal");
        if (modal) modal.hidden = true;
        modalOpen = false;
        if (markDismissed) dismissedThisLoad = true;
    }

    function applyToWorkbench(profile, switchTransport = false) {
        if (!profile) return;
        const net = profile.network || {};
        const session = H()?.getSession?.();
        if (switchTransport && !session?.live && profile.transport) {
            H()?.setTransport?.(profile.transport);
        }

        const targetInput = byId("target-input");
        if (targetInput && !session?.live && net.target_host && net.target_port) {
            targetInput.value = `${net.target_host}:${net.target_port}`;
        }

        const bindInput = document.querySelector("input[name=bind]");
        if (bindInput && !session?.live && net.bind_host) {
            bindInput.value = `${net.bind_host}:${net.bind_port ?? 0}`;
        }

        const adapterSel = byId("adapter-select");
        if (adapterSel && net.interface && [...adapterSel.options].some(o => o.value === net.interface)) {
            adapterSel.value = net.interface;
        }

        const mcastInput = byId("udp-mcast-group");
        if (mcastInput && net.multicast_group) {
            mcastInput.value = net.multicast_group;
        }

        const domainInput = byId("dds-domain-input");
        if (domainInput && Number.isFinite(net.dds_domain)) {
            domainInput.value = String(net.dds_domain);
            if (window.HORAI_DDS?.state) window.HORAI_DDS.state.domainId = net.dds_domain;
        }

        const localChk = byId("dds-local-only");
        const isLocalOnly = net.dds_discovery === "local_only";
        if (localChk) {
            localChk.checked = isLocalOnly;
            if (window.HORAI_DDS?.state) window.HORAI_DDS.state.localOnly = isLocalOnly;
        }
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
            applyToWorkbench(state.profile, true);
            closeModal(true);
        } catch (err) {
            showModalError(err?.message || String(err));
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

        const modeSel = byId("env-mode-select");
        const targetSel = byId("env-target-select");
        const onModeOrTargetChange = () => {
            const mode = modeSel?.value;
            const env = targetSel?.value;
            if (mode === "docker" && targetSel) targetSel.value = "docker";
            else if (mode === "kubernetes" && targetSel) targetSel.value = "kubernetes";
            else if (env === "docker" && modeSel && mode !== "custom") modeSel.value = "docker";
            else if (env === "kubernetes" && modeSel && mode !== "custom") modeSel.value = "kubernetes";
            updateConditionalSections();
        };
        if (modeSel) modeSel.onchange = onModeOrTargetChange;
        if (targetSel) targetSel.onchange = onModeOrTargetChange;

        const presetApply = byId("env-preset-apply");
        if (presetApply) {
            presetApply.onclick = () => {
                const id = byId("env-preset-select")?.value;
                const found = state?.presets?.find(p => p.id === id);
                if (found) writeFormFromProfile(found.profile);
            };
        }

        const mcastChk = byId("env-multicast-enabled");
        if (mcastChk) {
            mcastChk.onchange = () => {
                const disc = byId("env-dds-discovery");
                if (!mcastChk.checked && disc && disc.value === "multicast") {
                    disc.value = "unicast";
                }
            };
        }

        const modal = byId("env-modal");
        if (modal) {
            modal.onclick = e => {
                if (e.target === modal) closeModal(true);
            };
        }

        window.HORAI_I18N.onLangChange(() => {
            renderBadge();
            if (state && modalOpen) {
                const det = byId("env-detected-pill");
                if (det) det.textContent = t("envDetected", { env: envLabel(state.detected_env) });
            }
        });
    }

    async function init(interfaces) {
        wireEvents();
        if (interfaces) populateInterfaceList(interfaces);
        try {
            state = await H().api("GET", "/environment");
            renderBadge();
            if (state.configured) {
                applyToWorkbench(state.profile, false);
            } else if (!dismissedThisLoad) {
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
        renderBadge,
    };
})();
