"use strict";

// DDS workspace: QoS & topic document reading, entity preparation, effective QoS,
// recursive structured publishing form, matched peer counts, QoS mismatch alerts,
// and structured DDS sample inspection (no byte/HEX/packet dissector UI).

window.HORAI_DDS = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);

    const state = {
        // Loaded documents: [{ name, content: string|null, role: 'topic'|'qos'|'extra' }]
        documents: [],
        // Last CatalogInfo from POST /api/v1/dds/documents
        catalog: null,
        // User topic configuration keyed by topic name
        // { selected, direction, qosMode: 'auto'|'dds'|string, splitQos, pubQos, subQos }
        topicConfig: new Map(),
        domainId: 0,
        localOnly: true,
        setupExpanded: true,
        catalogTab: "participants",
        // Active session DDS metadata
        sessionTopics: null, // TopicsView from GET /sessions/{id}/topics
        endpoints: new Map(), // key `${topic}:${side}` -> { topic, side, matched, refused, refused_policies, deadline_missed }
        mismatches: new Map(), // key `${topic}:${side}` -> { topic, side, policies, count }
        selectedTopicFilter: "", // "" = all
        searchQuery: "",
        // Publisher state
        pubTopic: "",
        pubValue: null, // live JS object matching current topic's struct
        showLiveQos: false,
    };

    const NUMERIC_RE = /int|byte|octet|short|long|float|double|char/i;
    const isFloatType = type => /float|double/i.test(type);
    const isIntType = type => NUMERIC_RE.test(type) && !isFloatType(type);
    const isNumType = type => NUMERIC_RE.test(type);

    const INT_BOUNDS = {
        byte: [0, 255],
        octet: [0, 255],
        uint8: [0, 255],
        char8: [0, 255],
        char: [0, 255],
        int8: [-128, 127],
        int16: [-32768, 32767],
        short: [-32768, 32767],
        uint16: [0, 65535],
        "unsigned short": [0, 65535],
        int32: [-2147483648, 2147483647],
        long: [-2147483648, 2147483647],
        uint32: [0, 4294967295],
        "unsigned long": [0, 4294967295],
        int64: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER],
        "long long": [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER],
        uint64: [0, Number.MAX_SAFE_INTEGER],
        "unsigned long long": [0, Number.MAX_SAFE_INTEGER],
    };

    let fieldUid = 0;
    const nextFieldId = () => `ddsf-${++fieldUid}`;

    function H() { return window.HORAI; }

    function formatDurationNs(ns) {
        if (ns === null || ns === undefined) return t("qosInfinite");
        if (ns === 0) return "0 ms";
        if (ns >= 1e9 && ns % 1e9 === 0) return `${ns / 1e9} s`;
        if (ns >= 1e6 && ns % 1e6 === 0) return `${ns / 1e6} ms`;
        if (ns >= 1e6) return `${(ns / 1e6).toFixed(1)} ms`;
        if (ns >= 1e3) return `${(ns / 1e3).toFixed(1)} µs`;
        return `${ns} ns`;
    }

    function formatProblem(p) {
        const key = "prob_" + p.code;
        const translated = t(key, p.params);
        if (translated !== key) return translated;
        return p.message;
    }

    function formatPlace(p) {
        if (!p.document) return "";
        if (p.line && p.column) return `${p.document}:${p.line}:${p.column}`;
        if (p.line) return `${p.document}:${p.line}`;
        return p.document;
    }

    function activeTypes() {
        return state.sessionTopics?.types ?? state.catalog?.types ?? [];
    }

    function activeEnums() {
        return state.sessionTopics?.enums ?? state.catalog?.enums ?? [];
    }

    function findType(name) {
        const list = activeTypes();
        return list.find(x => x.name === name) || list.find(x => x.name.endsWith("::" + name)) || null;
    }

    function findEnum(name) {
        const list = activeEnums();
        return list.find(x => x.name === name) || list.find(x => x.name.endsWith("::" + name)) || null;
    }

    // ---- Document loading (immediate, no separate "read schema" step) ----

    async function readDocumentsNow() {
        if (!state.documents.length) {
            state.catalog = null;
            state.topicConfig.clear();
            renderSetup();
            renderPublisher();
            H()?.renderScenarioSteps?.();
            H()?.render();
            return;
        }
        try {
            const payload = state.documents.map(d => d.content !== null ? { name: d.name, content: d.content } : { name: d.name });
            const catalog = await H().api("POST", "/dds/documents", { documents: payload });
            state.catalog = catalog;
            reconcileSelection(catalog);
            renderSetup();
            renderPublisher();
            H()?.renderScenarioSteps?.();
            H()?.showError("");
            H()?.render();
        } catch (e) {
            H()?.showError(`${t("errFailed")} (${e.message})`, t("hintDds"));
        }
    }

    function reconcileSelection(catalog) {
        // Domain default: first discovered domain if any, else keep current
        if (catalog.domains.length) {
            if (!catalog.domains.some(d => d.id === state.domainId)) {
                state.domainId = catalog.domains[0].id;
            }
        }
        const prev = state.topicConfig;
        const next = new Map();
        const usableTopics = catalog.topics.filter(tp => tp.usable);
        const hadPrev = prev.size > 0;
        for (const tp of catalog.topics) {
            const existing = prev.get(tp.name);
            if (existing) {
                next.set(tp.name, { ...existing, selected: tp.usable ? existing.selected : false });
            } else {
                // Default: select usable topics automatically so user can inspect QoS and connect immediately
                next.set(tp.name, {
                    selected: tp.usable && (!hadPrev || usableTopics.length <= 4),
                    direction: "both",
                    qosMode: "auto",
                    splitQos: false,
                    pubQos: "auto",
                    subQos: "auto",
                });
            }
        }
        state.topicConfig = next;
    }

    function addOrReplaceDoc(doc) {
        if (doc.role === "topic" || doc.role === "qos") {
            const idx = state.documents.findIndex(d => d.role === doc.role);
            if (idx >= 0) state.documents[idx] = doc;
            else state.documents.push(doc);
        } else {
            const idx = state.documents.findIndex(d => d.name === doc.name);
            if (idx >= 0) state.documents[idx] = doc;
            else state.documents.push(doc);
        }
        return readDocumentsNow();
    }

    async function loadServerDocuments(names) {
        state.documents = names.map((name, i) => ({
            name,
            content: null,
            role: name.includes("qos") ? "qos" : i === 0 ? "topic" : "extra",
        }));
        state.topicConfig.clear();
        state.setupExpanded = true;
        await readDocumentsNow();
    }

    function removeDocument(index) {
        state.documents.splice(index, 1);
        state.topicConfig.clear();
        readDocumentsNow();
    }

    function clearDocuments() {
        state.documents = [];
        state.catalog = null;
        state.topicConfig.clear();
        renderSetup();
        renderPublisher();
        H()?.renderScenarioSteps?.();
        H()?.render();
    }

    function applyParticipantPreset(participant) {
        if (!state.catalog) return;
        if (participant.domain_id !== null && participant.domain_id !== undefined) {
            state.domainId = participant.domain_id;
        }
        const byTopic = new Map();
        for (const w of participant.writers || []) {
            const cur = byTopic.get(w.topic) || { pub: false, sub: false, pubQos: "auto", subQos: "auto" };
            cur.pub = true;
            if (w.qos_profile) cur.pubQos = w.qos_profile;
            byTopic.set(w.topic, cur);
        }
        for (const r of participant.readers || []) {
            const cur = byTopic.get(r.topic) || { pub: false, sub: false, pubQos: "auto", subQos: "auto" };
            cur.sub = true;
            if (r.qos_profile) cur.subQos = r.qos_profile;
            byTopic.set(r.topic, cur);
        }
        for (const [name, cfg] of state.topicConfig.entries()) {
            const hit = byTopic.get(name);
            if (!hit) {
                cfg.selected = false;
            } else {
                cfg.selected = true;
                cfg.direction = hit.pub && hit.sub ? "both" : hit.pub ? "publish" : "subscribe";
                cfg.splitQos = hit.pub && hit.sub && hit.pubQos !== hit.subQos;
                cfg.qosMode = hit.pub ? hit.pubQos : hit.subQos;
                cfg.pubQos = hit.pubQos;
                cfg.subQos = hit.subQos;
            }
        }
        state.catalogTab = "participants";
        renderSetup();
        H()?.render();
    }

    // ---- Effective QoS computation (client-side preview matching backend plan()) ----

    function resolveSideQos(topic, side, wanted) {
        const isPub = side === "publish";
        if (wanted === "auto" || wanted === undefined || wanted === null) {
            const def = isPub ? topic.publish : topic.subscribe;
            return { qos: def.qos, origin: def.from, name: def.name };
        }
        if (wanted === "dds" || wanted === "") {
            return {
                qos: {
                    reliability: isPub ? "reliable" : "best_effort",
                    durability: "volatile",
                    history_depth: 1,
                    deadline_ns: null,
                    lifespan_ns: null,
                    minimum_separation_ns: 0,
                    exclusive_ownership: false,
                    ownership_strength: 0,
                    by_source_timestamp: false,
                    max_samples: null,
                    max_instances: null,
                    max_samples_per_instance: null,
                    partitions: [],
                    from_document: [],
                },
                origin: "dds",
                name: null,
            };
        }
        const prof = state.catalog?.qos_profiles?.find(p => p.name === wanted);
        if (prof) {
            return { qos: isPub ? prof.publish : prof.subscribe, origin: "profile", name: prof.name };
        }
        const def = isPub ? topic.publish : topic.subscribe;
        return { qos: def.qos, origin: def.from, name: def.name };
    }

    function qosRows(qos, isPub) {
        const from = new Set(qos.from_document || []);
        const rel = qos.reliability === "reliable" ? t("qosReliable") : t("qosBestEffort");
        const durMap = {
            volatile: t("qosVolatile"),
            transient_local: t("qosTransientLocal"),
            transient: t("qosTransient"),
            persistent: t("qosPersistent"),
        };
        const dur = durMap[qos.durability] || qos.durability;
        const hist = qos.history_depth == null ? t("qosKeepAll") : t("qosKeepLast", { n: qos.history_depth });
        const own = qos.exclusive_ownership
            ? (isPub ? t("qosExclusive", { s: qos.ownership_strength }) : t("qosExclusiveSub"))
            : t("qosShared");
        const order = qos.by_source_timestamp ? t("qosBySource") : t("qosByReception");
        const lim = [qos.max_samples, qos.max_instances, qos.max_samples_per_instance]
            .every(v => v == null)
            ? t("qosUnlimited")
            : `${qos.max_samples ?? "∞"} / ${qos.max_instances ?? "∞"} / ${qos.max_samples_per_instance ?? "∞"}`;
        const part = qos.partitions?.length ? qos.partitions.join(", ") : t("qosNone");

        const items = [
            { key: "reliability", label: t("qosReliability"), value: rel, doc: from.has("reliability") },
            { key: "durability", label: t("qosDurability"), value: dur, doc: from.has("durability") },
            { key: "history", label: t("qosHistory"), value: hist, doc: from.has("history") },
            { key: "deadline", label: t("qosDeadline"), value: formatDurationNs(qos.deadline_ns), doc: from.has("deadline") },
        ];
        if (isPub) {
            items.push({ key: "lifespan", label: t("qosLifespan"), value: formatDurationNs(qos.lifespan_ns), doc: from.has("lifespan") });
        } else {
            items.push({ key: "time_based_filter", label: t("qosMinSep"), value: formatDurationNs(qos.minimum_separation_ns || 0), doc: from.has("time_based_filter") });
        }
        items.push(
            { key: "ownership", label: t("qosOwnership"), value: own, doc: from.has("ownership") || from.has("ownership_strength") },
            { key: "destination_order", label: t("qosOrder"), value: order, doc: from.has("destination_order") },
            { key: "resource_limits", label: t("qosLimits"), value: lim, doc: from.has("resource_limits") },
            { key: "partition", label: t("qosPartition"), value: part, doc: from.has("partition") },
        );
        return items;
    }

    function renderQosTable(entries) {
        const wrap = document.createElement("div");
        wrap.className = "qos-grid";
        for (const item of entries) {
            const card = document.createElement("div");
            card.className = "qos-card";
            const head = document.createElement("div");
            head.className = "qos-card-head";
            const title = document.createElement("strong");
            title.textContent = item.title;
            const side = document.createElement("span");
            side.className = "qos-side-badge " + (item.isPub ? "pub" : "sub");
            side.textContent = item.isPub ? t("qosSidePub") : t("qosSideSub");
            head.append(title, side);
            if (item.sourceLabel) {
                const src = document.createElement("small");
                src.className = "qos-src";
                src.textContent = item.sourceLabel;
                head.append(src);
            }
            const dl = document.createElement("dl");
            dl.className = "qos-dl";
            for (const row of qosRows(item.qos, item.isPub)) {
                const dt = document.createElement("dt");
                dt.textContent = row.label;
                const dd = document.createElement("dd");
                dd.textContent = row.value;
                if (row.doc) dd.className = "from-doc";
                dl.append(dt, dd);
            }
            card.append(head, dl);
            wrap.append(card);
        }
        return wrap;
    }

    // ---- Setup Panel Rendering ----

    function renderSetup() {
        const card = byId("dds-setup-card");
        if (!card) return;
        const body = byId("dds-setup-body");
        body.hidden = !state.setupExpanded;
        byId("dds-setup-collapse").textContent = state.setupExpanded ? t("ddsSetupCollapse") : t("ddsSetupExpand");
        byId("dds-setup-collapse").setAttribute("aria-expanded", String(state.setupExpanded));

        const summaryEl = byId("dds-setup-summary");
        const cat = state.catalog;
        if (!cat) {
            summaryEl.textContent = isLocked() ? t("ddsNextLive") : t("ddsNextDoc");
        } else {
            summaryEl.textContent = isLocked() ? t("ddsNextLive") : canConnect() ? t("ddsNextConnect") : t("ddsNextTopic");
        }

        // Loaded documents pills
        const docList = byId("dds-doc-list");
        docList.replaceChildren();
        state.documents.forEach((doc, idx) => {
            const info = cat?.documents?.find(d => d.name === doc.name);
            const pill = document.createElement("span");
            pill.className = "doc-pill" + (info && !info.readable ? " unreadable" : "");
            const fmt = document.createElement("b");
            fmt.textContent = (info?.format || doc.name.split(".").pop() || "XML").toUpperCase();
            const nm = document.createElement("span");
            nm.className = "doc-name";
            nm.textContent = doc.name;
            const meta = document.createElement("small");
            meta.textContent = info
                ? (info.readable ? t("ddsDocFileMeta", { topics: info.topics, types: info.types, qos: info.qos_profiles }) : t("ddsDocUnreadable"))
                : "";
            const del = document.createElement("button");
            del.type = "button";
            del.className = "btn-del";
            del.textContent = "×";
            del.title = t("ddsRemoveItem");
            del.disabled = isLocked();
            del.onclick = () => removeDocument(idx);
            pill.append(fmt, nm, meta, del);
            docList.append(pill);
        });
        byId("dds-doc-clear").hidden = state.documents.length === 0;
        byId("dds-doc-clear").disabled = isLocked();

        // Problems
        const probBox = byId("dds-problems");
        const problems = cat?.problems || [];
        probBox.hidden = problems.length === 0;
        if (problems.length) {
            const heading = document.createElement("div");
            heading.className = "dds-prob-head";
            heading.textContent = t("ddsProblemsTitle", { n: problems.length });
            const ul = document.createElement("ul");
            ul.className = "dds-prob-list";
            for (const p of problems) {
                const li = document.createElement("li");
                li.className = "dds-prob-item " + p.severity;
                const badge = document.createElement("span");
                badge.className = "prob-badge " + p.severity;
                badge.textContent = p.severity === "error" ? t("ddsSeverityError") : t("ddsSeverityWarning");
                const place = formatPlace(p);
                const placeEl = document.createElement("code");
                placeEl.className = "prob-place";
                placeEl.textContent = place;
                const msg = document.createElement("span");
                msg.className = "prob-msg";
                msg.textContent = formatProblem(p);
                li.append(badge, ...(place ? [placeEl] : []), msg);
                ul.append(li);
            }
            probBox.replaceChildren(heading, ul);
        }

        // Discovered catalog section
        const discovered = byId("dds-discovered");
        discovered.hidden = !cat;
        byId("dds-cat-adv").hidden = !cat;
        byId("dds-topic-qos-wrap").hidden = !cat;
        if (!cat) return;

        // Tab buttons
        byId("dds-tab-participants").textContent = t("ddsTabParticipants", { n: cat.participants.length });
        byId("dds-tab-qos").textContent = t("ddsTabQos", { n: cat.qos_profiles.length });
        for (const tab of ["participants", "qos"]) {
            const btn = byId("dds-tab-" + tab);
            const pane = byId("dds-pane-" + tab);
            const active = state.catalogTab === tab;
            btn.classList.toggle("active", active);
            btn.setAttribute("aria-selected", String(active));
            pane.hidden = !active;
        }

        renderTopicsPane(cat);
        renderTopicQosSettings(cat);
        renderParticipantsPane(cat);
        renderQosProfilesPane(cat);
        renderEffectiveQosPreview(cat);
    }

    function isLocked() {
        const s = H()?.getSession();
        return !!(s && s.live);
    }

    function renderTopicsPane(cat) {
        const locked = isLocked();
        const domSel = byId("dds-domain-select");
        domSel.replaceChildren();
        const seenIds = new Set();
        for (const d of cat.domains) {
            seenIds.add(d.id);
            domSel.append(new Option(`${d.name} (ID ${d.id})`, String(d.id)));
        }
        domSel.append(new Option(t("ddsDomainCustom"), "custom"));
        domSel.value = seenIds.has(state.domainId) ? String(state.domainId) : "custom";
        domSel.disabled = locked;

        const domInput = byId("dds-domain-input");
        domInput.value = String(state.domainId);
        domInput.disabled = locked;

        const localChk = byId("dds-local-only");
        localChk.checked = state.localOnly;
        localChk.disabled = locked;

        const tbody = byId("dds-topic-rows");
        tbody.replaceChildren();
        for (const tp of cat.topics) {
            const cfg = state.topicConfig.get(tp.name);
            if (!cfg) continue;
            const tr = document.createElement("tr");
            tr.className = tp.usable ? "" : "unusable";

            // Checkbox
            const tdChk = document.createElement("td");
            const chk = document.createElement("input");
            chk.type = "checkbox";
            chk.checked = cfg.selected && tp.usable;
            chk.disabled = locked || !tp.usable;
            chk.setAttribute("aria-label", tp.name);
            chk.onchange = () => {
                cfg.selected = chk.checked;
                renderEffectiveQosPreview(cat);
                H()?.render();
            };
            tdChk.append(chk);

            // Topic name
            const tdName = document.createElement("td");
            const strong = document.createElement("strong");
            strong.textContent = tp.name;
            tdName.append(strong);
            if (tp.suggested) {
                const tag = document.createElement("span");
                tag.className = "tag-soft";
                tag.textContent = t("ddsTopicSuggested");
                tdName.append(" ", tag);
            }
            if (!tp.usable) {
                const tag = document.createElement("span");
                tag.className = "tag-err";
                tag.textContent = t("ddsTopicUnusable");
                tdName.append(" ", tag);
            }

            // Data Type
            const tdType = document.createElement("td");
            const code = document.createElement("code");
            code.textContent = tp.type;
            tdType.append(code);

            // Direction
            const tdDir = document.createElement("td");
            const dirSel = document.createElement("select");
            dirSel.className = "sel";
            dirSel.disabled = locked || !tp.usable;
            dirSel.append(
                new Option(t("ddsDirBoth"), "both"),
                new Option(t("ddsDirPublish"), "publish"),
                new Option(t("ddsDirSubscribe"), "subscribe"),
            );
            dirSel.value = cfg.direction;
            dirSel.onchange = () => {
                cfg.direction = dirSel.value;
                renderTopicQosSettings(cat);
                renderEffectiveQosPreview(cat);
            };
            tdDir.append(dirSel);

            tr.append(tdChk, tdName, tdType, tdDir);
            tbody.append(tr);
        }
    }

    function renderTopicQosSettings(cat) {
        const wrap = byId("dds-topic-qos-wrap");
        const box = byId("dds-topic-qos-list");
        if (!wrap || !box) return;
        box.replaceChildren();
        const locked = isLocked();
        const usable = (cat?.topics || []).filter(tp => tp.usable);
        wrap.hidden = usable.length === 0;
        for (const tp of usable) {
            const cfg = state.topicConfig.get(tp.name);
            if (!cfg) continue;
            const row = document.createElement("div");
            row.className = "dds-topic-qos-row";
            const head = document.createElement("strong");
            head.textContent = tp.name;
            row.append(head);

            const buildQosSelect = (val, onChange, aria) => {
                const sel = document.createElement("select");
                sel.className = "sel";
                sel.disabled = locked;
                sel.setAttribute("aria-label", aria);
                const defOrigin = tp.publish.from === "endpoint" ? t("ddsQosFromEndpoint", { name: tp.publish.name })
                    : tp.publish.from === "default_profile" ? t("ddsQosFromDefaultProfile", { name: tp.publish.name })
                    : t("ddsQosFromDds");
                sel.append(new Option(t("ddsQosAuto", { label: defOrigin }), "auto"));
                for (const prof of cat.qos_profiles) {
                    const label = prof.is_default ? `${prof.name} ★` : prof.name;
                    sel.append(new Option(label, prof.name));
                }
                sel.append(new Option(t("ddsQosDdsDefault"), "dds"));
                sel.value = val;
                sel.onchange = () => { onChange(sel.value); renderEffectiveQosPreview(cat); };
                return sel;
            };

            if (cfg.direction === "both" && cfg.splitQos) {
                const splitWrap = document.createElement("div");
                splitWrap.className = "qos-split-wrap";
                const l1 = document.createElement("label");
                l1.textContent = t("ddsQosPubLabel");
                l1.append(buildQosSelect(cfg.pubQos, v => { cfg.pubQos = v; }, `${tp.name} publish QoS`));
                const l2 = document.createElement("label");
                l2.textContent = t("ddsQosSubLabel");
                l2.append(buildQosSelect(cfg.subQos, v => { cfg.subQos = v; }, `${tp.name} subscribe QoS`));
                splitWrap.append(l1, l2);
                row.append(splitWrap);
            } else {
                row.append(buildQosSelect(cfg.qosMode, v => { cfg.qosMode = v; cfg.pubQos = v; cfg.subQos = v; }, `${tp.name} QoS`));
            }
            if (cfg.direction === "both") {
                const splitLbl = document.createElement("label");
                splitLbl.className = "split-qos-chk";
                const splitChk = document.createElement("input");
                splitChk.type = "checkbox";
                splitChk.checked = cfg.splitQos;
                splitChk.disabled = locked;
                splitChk.onchange = () => { cfg.splitQos = splitChk.checked; renderTopicQosSettings(cat); renderEffectiveQosPreview(cat); };
                splitLbl.append(splitChk, " ", t("ddsQosSplitToggle"));
                row.append(splitLbl);
            }
            box.append(row);
        }
    }

    function renderParticipantsPane(cat) {
        const box = byId("dds-pane-participants");
        box.replaceChildren();
        if (!cat.participants.length) {
            const p = document.createElement("p");
            p.className = "dds-note";
            p.textContent = t("ddsNoParticipants");
            box.append(p);
            return;
        }
        const grid = document.createElement("div");
        grid.className = "dds-card-grid";
        for (const part of cat.participants) {
            const card = document.createElement("div");
            card.className = "dds-entity-card";
            const head = document.createElement("div");
            head.className = "dds-entity-head";
            const title = document.createElement("strong");
            title.textContent = part.name;
            const dom = document.createElement("span");
            dom.className = "tag-soft";
            dom.textContent = part.domain ? `${part.domain} (ID ${part.domain_id ?? 0})` : `Domain ${part.domain_id ?? 0}`;
            const useBtn = document.createElement("button");
            useBtn.type = "button";
            useBtn.className = "btn-soft compact";
            useBtn.textContent = t("ddsUseParticipant");
            useBtn.disabled = isLocked();
            useBtn.onclick = () => applyParticipantPreset(part);
            head.append(title, dom, useBtn);

            const body = document.createElement("div");
            body.className = "dds-entity-lists";
            const mkList = (label, items) => {
                const sec = document.createElement("div");
                const lbl = document.createElement("span");
                lbl.className = "strip-lbl";
                lbl.textContent = `${label} (${items.length})`;
                sec.append(lbl);
                const ul = document.createElement("ul");
                for (const ep of items) {
                    const li = document.createElement("li");
                    li.textContent = `${ep.name} → ${ep.topic}` + (ep.qos_profile ? ` [${ep.qos_profile}]` : "");
                    ul.append(li);
                }
                sec.append(ul);
                return sec;
            };
            body.append(mkList(t("ddsWriters"), part.writers || []), mkList(t("ddsReaders"), part.readers || []));
            card.append(head, body);
            grid.append(card);
        }
        box.append(grid);
    }

    function renderQosProfilesPane(cat) {
        const box = byId("dds-pane-qos");
        box.replaceChildren();
        if (!cat.qos_profiles.length) {
            const p = document.createElement("p");
            p.className = "dds-note";
            p.textContent = t("ddsQosDdsDefault");
            box.append(p);
            return;
        }
        const entries = [];
        for (const prof of cat.qos_profiles) {
            const suffix = prof.is_default ? " ★" : "";
            const base = prof.base ? `← ${prof.base}` : prof.document;
            entries.push({ title: prof.name + suffix, isPub: true, qos: prof.publish, sourceLabel: base });
            entries.push({ title: prof.name + suffix, isPub: false, qos: prof.subscribe, sourceLabel: base });
        }
        box.append(renderQosTable(entries));
    }

    function renderEffectiveQosPreview(cat) {
        const box = byId("dds-effective-qos-body");
        box.replaceChildren();
        const entries = [];
        for (const tp of cat.topics) {
            const cfg = state.topicConfig.get(tp.name);
            if (!cfg?.selected || !tp.usable) continue;
            if (cfg.direction !== "subscribe") {
                const wanted = cfg.splitQos ? cfg.pubQos : cfg.qosMode;
                const res = resolveSideQos(tp, "publish", wanted);
                entries.push({
                    title: tp.name,
                    isPub: true,
                    qos: res.qos,
                    sourceLabel: res.name || t("ddsQosDdsDefault"),
                });
            }
            if (cfg.direction !== "publish") {
                const wanted = cfg.splitQos ? cfg.subQos : cfg.qosMode;
                const res = resolveSideQos(tp, "subscribe", wanted);
                entries.push({
                    title: tp.name,
                    isPub: false,
                    qos: res.qos,
                    sourceLabel: res.name || t("ddsQosDdsDefault"),
                });
            }
        }
        if (!entries.length) {
            const p = document.createElement("p");
            p.className = "dds-note";
            p.textContent = t("ddsEffectiveQosEmpty");
            box.append(p);
            return;
        }
        box.append(renderQosTable(entries));
    }

    // ---- Build TopicsProfile for POST /api/v1/sessions ----

    function buildConnectProfile() {
        if (!state.documents.length || !state.catalog) {
            throw new Error(t("errSelectDoc"));
        }
        const topics = [];
        for (const tp of state.catalog.topics) {
            const cfg = state.topicConfig.get(tp.name);
            if (!cfg?.selected || !tp.usable) continue;
            const choice = {
                topic: tp.name,
                direction: cfg.direction,
            };
            if (tp.suggested) choice.type = tp.type;
            const encodeQos = v => v === "auto" ? undefined : v === "dds" ? "" : v;
            if (cfg.direction === "both" && cfg.splitQos) {
                const pq = encodeQos(cfg.pubQos);
                const sq = encodeQos(cfg.subQos);
                if (pq !== undefined) choice.publish_qos = pq;
                if (sq !== undefined) choice.subscribe_qos = sq;
            } else {
                const q = encodeQos(cfg.qosMode);
                if (q !== undefined) choice.qos = q;
            }
            topics.push(choice);
        }
        if (!topics.length) {
            throw new Error(t("errSelectTopic"));
        }
        const domain = Math.max(0, Math.min(232, Math.round(Number(state.domainId)) || 0));
        const profile = {
            transport: "dds",
            documents: state.documents.map(d => d.content !== null ? { name: d.name, content: d.content } : { name: d.name }),
            domain,
            local_only: state.localOnly,
            topics,
        };
        const net = !state.localOnly ? window.HORAI_ENV?.ddsNetworkSettings?.() : null;
        if (net) profile.network = net;
        return profile;
    }

    function canConnect() {
        if (!state.catalog) return false;
        for (const tp of state.catalog.topics) {
            const cfg = state.topicConfig.get(tp.name);
            if (cfg?.selected && tp.usable) return true;
        }
        return false;
    }

    // ---- Live Session Integration ----

    async function onSessionOpened(info) {
        state.endpoints.clear();
        state.mismatches.clear();
        state.selectedTopicFilter = "";
        state.showLiveQos = false;
        state.sessionTopics = null;

        if (!info || info.profile?.transport !== "dds") {
            renderLiveBar();
            renderPublisher();
            return;
        }

        // Collapse setup card when connected so user gets full workspace for live samples
        if (info.state === "active") {
            state.setupExpanded = false;
        }

        // Seed endpoint states from SessionInfo
        applyEndpoints(info.endpoints || []);

        // Fetch authoritative TopicsView (works for samples & sessions opened by other clients too!)
        try {
            state.sessionTopics = await H().api("GET", `/sessions/${encodeURIComponent(info.id)}/topics`);
        } catch {
            state.sessionTopics = null;
        }

        // Seed topic & structured form sample when opening a DDS session
        const pubTopics = publishableTopics();
        if (!pubTopics.some(tp => tp.topic === state.pubTopic)) {
            state.pubTopic = pubTopics[0]?.topic || "";
            resetPubValue();
        } else if (!state.pubValue) {
            resetPubValue();
        }
        if (H()?.getTransport() === "dds") {
            const msg = byId("message");
            if (msg && state.pubValue !== null) msg.value = JSON.stringify(state.pubValue, null, 2);
        }

        renderSetup();
        renderLiveBar();
        renderTopicFilterChips();
        renderPublisher();
        H()?.renderScenarioSteps?.();
        H()?.render();
    }

    function onSessionClosed() {
        renderLiveBar();
        renderSetup();
        renderPublisher();
        H()?.renderScenarioSteps?.();
    }

    function applyEndpoints(list) {
        for (const ep of list || []) {
            const key = `${ep.topic}:${ep.side}`;
            state.endpoints.set(key, ep);
            if (ep.refused > 0) {
                state.mismatches.set(key, {
                    topic: ep.topic,
                    side: ep.side,
                    policies: ep.refused_policies || [],
                    count: ep.refused,
                });
            }
        }
    }

    function onStatusEvent(status) {
        if (!status) return;
        const d = status.detail;
        if (status.state === "peers" && d) {
            const key = `${d.topic}:${d.side}`;
            const cur = state.endpoints.get(key) || { topic: d.topic, side: d.side, matched: 0, refused: 0, refused_policies: [], deadline_missed: 0 };
            cur.matched = d.count;
            state.endpoints.set(key, cur);
            renderLiveBar();
        } else if (status.state === "qos_mismatch" && d) {
            const key = `${d.topic}:${d.side}`;
            const cur = state.endpoints.get(key) || { topic: d.topic, side: d.side, matched: 0, refused: 0, refused_policies: [], deadline_missed: 0 };
            cur.refused = d.count;
            cur.refused_policies = d.policies || [];
            state.endpoints.set(key, cur);
            state.mismatches.set(key, { topic: d.topic, side: d.side, policies: d.policies || [], count: d.count });
            renderLiveBar();
        } else if (status.state === "deadline_missed" && d) {
            const key = `${d.topic}:${d.side}`;
            const cur = state.endpoints.get(key) || { topic: d.topic, side: d.side, matched: 0, refused: 0, refused_policies: [], deadline_missed: 0 };
            cur.deadline_missed = d.count;
            state.endpoints.set(key, cur);
            renderLiveBar();
        }
    }

    function refreshFromSessionInfo(info) {
        if (!info || info.profile?.transport !== "dds") return;
        applyEndpoints(info.endpoints || []);
        renderLiveBar();
    }

    function catalogUsableTopics() {
        return (state.catalog?.topics || [])
            .filter(tp => tp.usable)
            .map(tp => ({
                topic: tp.name,
                type: tp.type,
                publish: tp.publish?.qos || null,
                subscribe: tp.subscribe?.qos || null,
                source: "catalog",
            }));
    }

    function sessionPublishableTopics() {
        if (state.sessionTopics?.topics) {
            return state.sessionTopics.topics.filter(tp => tp.publish !== null);
        }
        return [];
    }

    function publishableTopics() {
        if (state.sessionTopics?.topics) {
            return sessionPublishableTopics();
        }
        return catalogUsableTopics();
    }

    function allSessionTopics() {
        return state.sessionTopics?.topics || [];
    }

    function subscribableTopics() {
        if (state.sessionTopics?.topics) {
            return allSessionTopics().filter(tp => tp.subscribe != null);
        }
        return catalogUsableTopics();
    }

    function scenarioTopics(kind = "publish") {
        const primary = kind === "subscribe" ? subscribableTopics() : publishableTopics();
        const seen = new Set(primary.map(tp => tp.topic));
        const secondary = [];
        for (const tp of [...allSessionTopics(), ...catalogUsableTopics()]) {
            if (!seen.has(tp.topic)) {
                seen.add(tp.topic);
                secondary.push(tp);
            }
        }
        return { primary, secondary };
    }

    function findTopicMeta(topicName) {
        if (!topicName) return null;
        const fromSession = allSessionTopics().find(x => x.topic === topicName);
        if (fromSession) return fromSession;
        const fromCatalog = (state.catalog?.topics || []).find(x => x.name === topicName);
        if (fromCatalog) {
            return {
                topic: fromCatalog.name,
                type: fromCatalog.type,
                publish: fromCatalog.publish?.qos || null,
                subscribe: fromCatalog.subscribe?.qos || null,
                source: "catalog",
            };
        }
        return null;
    }

    function findTypeForTopic(topicName) {
        const meta = findTopicMeta(topicName);
        return meta ? findType(meta.type) : null;
    }

    // Populate a <select> with available DDS topics (and preserve legacy/unknown topic values cleanly).
    function populateTopicSelect(selectEl, opts = {}) {
        const {
            kind = "publish",
            current = "",
            includeAny = false,
            anyLabel = "",
            includeSecondary = false,
        } = opts;
        selectEl.replaceChildren();

        const { primary, secondary } = scenarioTopics(kind);
        const allKnown = includeSecondary ? [...primary, ...secondary] : primary;
        const knownNames = new Set(allKnown.map(tp => tp.topic));

        if (includeAny) {
            selectEl.append(new Option(anyLabel || t("ddsAnyTopic"), ""));
        } else if (!allKnown.length && !current) {
            const ph = new Option(t("ddsNoTopicsOption"), "");
            ph.disabled = true;
            ph.selected = true;
            selectEl.append(ph);
        }

        for (const tp of primary) {
            selectEl.append(new Option(`${tp.topic} (${tp.type})`, tp.topic));
        }

        if (includeSecondary && secondary.length) {
            const group = document.createElement("optgroup");
            group.label = t("ddsOtherDocTopics");
            for (const tp of secondary) {
                group.append(new Option(`${tp.topic} (${tp.type})`, tp.topic));
            }
            selectEl.append(group);
        }

        if (current && !knownNames.has(current)) {
            const legacy = new Option(`${current} (${t("ddsTopicNotInDoc")})`, current);
            selectEl.append(legacy);
        }

        selectEl.value = current && (knownNames.has(current) || [...selectEl.options].some(o => o.value === current))
            ? current
            : includeAny
                ? ""
                : (primary[0]?.topic || (includeSecondary ? secondary[0]?.topic : "") || "");
        selectEl.disabled = !includeAny && !allKnown.length && !current;
        return {
            hasTopics: allKnown.length > 0,
            selected: selectEl.value,
        };
    }

    function openSetupForDocs() {
        state.setupExpanded = true;
        renderSetup();
        byId("dds-setup-card")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }

    // A starting JSON sample for a topic (from live session or loaded catalog documents).
    function topicSampleJson(topic) {
        const info = findTypeForTopic(topic);
        return JSON.stringify(info ? info.sample : {}, null, 2);
    }

    // "Reliable · Transient local · Keep last 10": the QoS a topic side runs with, on one line.
    function qosBrief(qos) {
        if (!qos) return "";
        const rel = qos.reliability === "reliable" ? t("qosReliable") : t("qosBestEffort");
        const dur = { volatile: t("qosVolatile"), transient_local: t("qosTransientLocal"), transient: t("qosTransient"), persistent: t("qosPersistent") }[qos.durability] || qos.durability;
        const hist = qos.history_depth == null ? t("qosKeepAll") : t("qosKeepLast", { n: qos.history_depth });
        return [rel, dur, hist].join(" · ");
    }

    function renderLiveBar() {
        const bar = byId("dds-live-bar");
        if (!bar) return;
        const sess = H()?.getSession();
        const isDdsSess = !!(sess?.info && sess.info.profile?.transport === "dds" && state.sessionTopics);
        bar.hidden = !isDdsSess;
        if (!isDdsSess) return;

        byId("dds-live-domain").textContent = `Domain ${state.sessionTopics.domain}`;
        byId("dds-live-scope").textContent = state.sessionTopics.local_only ? t("ddsLocalOnlyLabel") : "LAN";

        const pills = byId("dds-topic-pills");
        pills.replaceChildren();
        for (const tp of state.sessionTopics.topics) {
            const pill = document.createElement("div");
            pill.className = "dds-topic-pill";
            const name = document.createElement("strong");
            name.textContent = tp.topic;
            const ty = document.createElement("code");
            ty.textContent = tp.type;
            pill.append(name, ty);

            if (tp.publish) {
                const ep = state.endpoints.get(`${tp.topic}:publish`);
                const m = document.createElement("span");
                m.className = "match-badge pub" + ((ep?.matched || 0) > 0 ? " on" : "");
                m.textContent = t("ddsMatchedSubs", { n: ep?.matched ?? 0 });
                pill.append(m);
                if (ep?.deadline_missed > 0) {
                    const dm = document.createElement("span");
                    dm.className = "deadline-badge";
                    dm.textContent = t("ddsDeadlineMissedBadge", { n: ep.deadline_missed });
                    pill.append(dm);
                }
            }
            if (tp.subscribe) {
                const ep = state.endpoints.get(`${tp.topic}:subscribe`);
                const m = document.createElement("span");
                m.className = "match-badge sub" + ((ep?.matched || 0) > 0 ? " on" : "");
                m.textContent = t("ddsMatchedPubs", { n: ep?.matched ?? 0 });
                pill.append(m);
                if (ep?.deadline_missed > 0) {
                    const dm = document.createElement("span");
                    dm.className = "deadline-badge";
                    dm.textContent = t("ddsDeadlineMissedBadge", { n: ep.deadline_missed });
                    pill.append(dm);
                }
            }
            pills.append(pill);
        }

        // QoS mismatch alert banner
        const mismatchBox = byId("dds-qos-mismatch");
        const mismatches = [...state.mismatches.values()];
        mismatchBox.hidden = mismatches.length === 0;
        if (mismatches.length) {
            mismatchBox.replaceChildren(...mismatches.map(m => {
                const div = document.createElement("div");
                div.className = "mismatch-row";
                div.textContent = t("ddsQosMismatchBanner", {
                    topic: m.topic,
                    side: m.side === "publish" ? t("qosSidePub") : t("qosSideSub"),
                    policies: (m.policies || []).join(", ") || "QoS",
                    count: m.count,
                });
                return div;
            }));
        }

        // Optional live effective QoS drawer
        const liveQos = byId("dds-live-qos-drawer");
        liveQos.hidden = !state.showLiveQos;
        if (state.showLiveQos) {
            const entries = [];
            for (const tp of state.sessionTopics.topics) {
                if (tp.publish) entries.push({ title: tp.topic, isPub: true, qos: tp.publish });
                if (tp.subscribe) entries.push({ title: tp.topic, isPub: false, qos: tp.subscribe });
            }
            liveQos.replaceChildren(renderQosTable(entries));
        }
    }

    function renderTopicFilterChips() {
        const box = byId("dds-topic-filter-chips");
        if (!box) return;
        box.replaceChildren();
        const topics = allSessionTopics();
        if (topics.length <= 1) {
            box.hidden = true;
            return;
        }
        box.hidden = false;
        const mk = (val, label) => {
            const btn = document.createElement("button");
            btn.type = "button";
            btn.className = "chip" + (state.selectedTopicFilter === val ? " active" : "");
            btn.textContent = label;
            btn.onclick = () => {
                state.selectedTopicFilter = val;
                renderTopicFilterChips();
                H()?.applyRowFilters();
            };
            return btn;
        };
        box.append(mk("", t("ddsAllTopics")));
        for (const tp of topics) box.append(mk(tp.topic, tp.topic));
    }

    // ---- Recursive Structured Form Generator (shared by Publisher & Scenarios) ----

    function defaultForField(field) {
        if (field.sequence) return [];
        if (field.array_len !== null && field.array_len !== undefined) {
            const arr = [];
            for (let i = 0; i < field.array_len; i++) arr.push(defaultScalar(field));
            return arr;
        }
        return defaultScalar(field);
    }

    function defaultScalar(field) {
        if (field.kind === "enum") {
            const en = findEnum(field.type);
            return en?.values?.[0]?.name ?? 0;
        }
        if (field.kind === "struct") {
            const st = findType(field.type);
            return st ? structuredClone(st.sample) : {};
        }
        if (field.type === "boolean") return false;
        if (field.type === "string" || field.type === "wstring") return "";
        if (isNumType(field.type)) return 0;
        return "";
    }

    function normalizeScalarValue(field, raw, depth) {
        if (raw === undefined || raw === null) return defaultScalar(field);
        if (field.kind === "enum") {
            const en = findEnum(field.type);
            if (en?.values?.length) {
                const byName = en.values.find(v => v.name === String(raw));
                if (byName) return byName.name;
                const num = Number(raw);
                const byNum = Number.isFinite(num) ? en.values.find(v => v.value === num) : null;
                if (byNum) return byNum.name;
                return en.values[0].name;
            }
            return raw;
        }
        if (field.kind === "struct") {
            const st = findType(field.type);
            if (st && depth < 6) {
                return normalizeStructValue(st, typeof raw === "object" && !Array.isArray(raw) ? raw : null, depth + 1);
            }
            return typeof raw === "object" && raw !== null ? structuredClone(raw) : {};
        }
        if (field.type === "boolean") {
            return typeof raw === "boolean" ? raw : raw === "true" || raw === 1;
        }
        if (field.type === "string" || field.type === "wstring") {
            return typeof raw === "string" ? raw : String(raw);
        }
        if (isNumType(field.type)) {
            const n = Number(raw);
            if (!Number.isFinite(n)) return 0;
            return isIntType(field.type) ? Math.trunc(n) : n;
        }
        return raw;
    }

    function normalizeStructValue(typeInfo, rawObj, depth = 0) {
        const src = rawObj && typeof rawObj === "object" && !Array.isArray(rawObj) ? rawObj : {};
        const out = {};
        for (const f of typeInfo.fields) {
            const raw = src[f.name];
            if (f.sequence) {
                out[f.name] = Array.isArray(raw)
                    ? raw.map(item => normalizeScalarValue(f, item, depth))
                    : [];
            } else if (f.array_len !== null && f.array_len !== undefined) {
                const srcArr = Array.isArray(raw) ? raw : [];
                const arr = [];
                for (let i = 0; i < f.array_len; i++) {
                    arr.push(normalizeScalarValue(f, srcArr[i], depth));
                }
                out[f.name] = arr;
            } else {
                out[f.name] = normalizeScalarValue(f, raw, depth);
            }
        }
        return out;
    }

    function validateNumberField(typeName, rawStr) {
        const trimmed = String(rawStr).trim();
        if (!trimmed) return { ok: false, msg: t("sendHintBadNumber") };
        const n = Number(trimmed);
        if (!Number.isFinite(n)) return { ok: false, msg: t("sendHintBadNumber") };
        if (isIntType(typeName)) {
            if (!Number.isInteger(n)) return { ok: false, msg: t("ddsErrIntegerOnly") };
            const bounds = INT_BOUNDS[typeName.toLowerCase()];
            if (bounds && (n < bounds[0] || n > bounds[1])) {
                return { ok: false, msg: t("ddsErrRange", { min: bounds[0], max: bounds[1] }) };
            }
        }
        return { ok: true, value: isIntType(typeName) ? Math.trunc(n) : n, msg: "" };
    }

    function renderStructuredForm(container, typeInfo, targetObj, options = {}) {
        const {
            onChange = () => {},
            onValidityChange = () => {},
            onSubmit = null,
            compact = false,
        } = options;

        const notifyValidity = () => {
            const invalid = [...container.querySelectorAll("input, select")].some(el => !el.checkValidity());
            onValidityChange(!invalid);
        };

        const rerender = () => {
            container.replaceChildren();
            renderStructFieldsInto(container, typeInfo, targetObj, 0, {
                onChange,
                notifyValidity,
                onSubmit,
                rerender,
                compact,
            });
            notifyValidity();
        };

        rerender();
        return { rerender, notifyValidity };
    }

    function renderStructFieldsInto(container, typeInfo, targetObj, depth, ctx) {
        for (const f of typeInfo.fields) {
            if (targetObj[f.name] === undefined) {
                targetObj[f.name] = defaultForField(f);
            }
            // Sequence or Fixed Array
            if (f.sequence || (f.array_len !== null && f.array_len !== undefined)) {
                container.append(renderListField(f, targetObj, depth, ctx));
                continue;
            }
            // Nested struct
            if (f.kind === "struct") {
                const nestedType = findType(f.type);
                if (nestedType && depth < 6) {
                    if (!targetObj[f.name] || typeof targetObj[f.name] !== "object") {
                        targetObj[f.name] = structuredClone(nestedType.sample);
                    }
                    const fs = document.createElement("fieldset");
                    fs.className = "dds-struct-group" + (ctx.compact ? " compact" : "");
                    const leg = document.createElement("legend");
                    leg.textContent = f.name;
                    const sm = document.createElement("small");
                    sm.textContent = f.type;
                    leg.append(" ", sm);
                    fs.append(leg);
                    const inner = document.createElement("div");
                    inner.className = "dds-struct-children";
                    renderStructFieldsInto(inner, nestedType, targetObj[f.name], depth + 1, ctx);
                    fs.append(inner);
                    container.append(fs);
                    continue;
                }
            }
            // Scalar (basic / enum / boolean)
            container.append(renderScalarControl(f, targetObj[f.name], val => {
                targetObj[f.name] = val;
                ctx.onChange(targetObj);
            }, f.name, false, ctx));
        }
    }

    function renderListField(f, targetObj, depth, ctx) {
        const isFixed = !f.sequence && f.array_len !== null && f.array_len !== undefined;
        if (!Array.isArray(targetObj[f.name])) {
            targetObj[f.name] = defaultForField(f);
        }
        const arr = targetObj[f.name];

        const box = document.createElement("div");
        box.className = "dds-list-group" + (ctx.compact ? " compact" : "");
        const head = document.createElement("div");
        head.className = "dds-list-head";
        const title = document.createElement("span");
        title.className = "dds-list-title";
        title.textContent = f.name;
        const typeTag = document.createElement("small");
        typeTag.textContent = `${f.type}[]`;
        const countTag = document.createElement("span");
        countTag.className = "tag-soft";
        countTag.textContent = isFixed ? t("ddsArrayLen", { n: f.array_len }) : t("ddsSeqLen", { n: arr.length });
        head.append(title, typeTag, countTag);

        if (!isFixed) {
            const addBtn = document.createElement("button");
            addBtn.type = "button";
            addBtn.className = "btn-soft compact";
            addBtn.textContent = t("ddsAddItem");
            addBtn.onclick = () => {
                arr.push(defaultScalar(f));
                ctx.onChange(targetObj);
                ctx.rerender();
            };
            head.append(addBtn);
        }
        box.append(head);

        const itemsBox = document.createElement("div");
        itemsBox.className = "dds-list-items";
        arr.forEach((itemVal, idx) => {
            const row = document.createElement("div");
            row.className = "dds-list-item";
            const idxBadge = document.createElement("span");
            idxBadge.className = "dds-list-idx";
            idxBadge.textContent = `[${idx}]`;

            const content = document.createElement("div");
            content.className = "dds-list-item-body";
            if (f.kind === "struct") {
                const itemType = findType(f.type);
                if (itemType && depth < 5) {
                    if (!arr[idx] || typeof arr[idx] !== "object") arr[idx] = structuredClone(itemType.sample);
                    renderStructFieldsInto(content, itemType, arr[idx], depth + 1, ctx);
                }
            } else {
                const scalarField = { ...f, sequence: false, array_len: null };
                content.append(renderScalarControl(scalarField, itemVal, val => {
                    arr[idx] = val;
                    ctx.onChange(targetObj);
                }, `${f.name}[${idx}]`, true, ctx));
            }
            row.append(idxBadge, content);
            if (!isFixed) {
                const del = document.createElement("button");
                del.type = "button";
                del.className = "btn-del";
                del.textContent = "×";
                del.title = t("ddsRemoveItem");
                del.onclick = () => {
                    arr.splice(idx, 1);
                    ctx.onChange(targetObj);
                    ctx.rerender();
                };
                row.append(del);
            }
            itemsBox.append(row);
        });
        box.append(itemsBox);
        return box;
    }

    function renderScalarControl(f, value, onChange, ariaLabel, compactItem, ctx) {
        const wrap = document.createElement("div");
        wrap.className = "dds-field" + (compactItem ? " compact" : "");
        const id = nextFieldId();

        if (!compactItem) {
            const lbl = document.createElement("label");
            lbl.htmlFor = id;
            lbl.textContent = f.name;
            const sm = document.createElement("small");
            sm.textContent = f.type;
            lbl.append(sm);
            wrap.append(lbl);
        }

        const wireSubmit = el => {
            if (!ctx.onSubmit) return;
            el.addEventListener("keydown", e => {
                if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
                    e.preventDefault();
                    ctx.onSubmit();
                }
            });
        };

        let ctrl;
        if (f.kind === "enum") {
            const en = findEnum(f.type);
            if (en?.values?.length) {
                ctrl = document.createElement("select");
                ctrl.id = id;
                for (const opt of en.values) ctrl.append(new Option(`${opt.name} (${opt.value})`, opt.name));
                const normalized = normalizeScalarValue(f, value, 0);
                ctrl.value = String(normalized ?? en.values[0].name);
                ctrl.onchange = () => onChange(ctrl.value);
                wireSubmit(ctrl);
            }
        }
        if (!ctrl && f.type === "boolean") {
            const lbl = document.createElement("label");
            lbl.className = "dds-bool-toggle";
            ctrl = document.createElement("input");
            ctrl.id = id;
            ctrl.type = "checkbox";
            ctrl.checked = Boolean(value);
            ctrl.setAttribute("aria-label", ariaLabel);
            const txt = document.createElement("span");
            txt.textContent = ctrl.checked ? "true" : "false";
            ctrl.onchange = () => {
                txt.textContent = ctrl.checked ? "true" : "false";
                onChange(ctrl.checked);
            };
            wireSubmit(ctrl);
            lbl.append(ctrl, txt);
            wrap.append(lbl);
            return wrap;
        }
        if (!ctrl) {
            ctrl = document.createElement("input");
            ctrl.id = id;
            if (f.kind === "basic" && isNumType(f.type)) {
                ctrl.type = "number";
                ctrl.step = isIntType(f.type) ? "1" : "any";
                ctrl.inputMode = isIntType(f.type) ? "numeric" : "decimal";
                const bounds = INT_BOUNDS[f.type.toLowerCase()];
                if (bounds) {
                    ctrl.min = String(bounds[0]);
                    ctrl.max = String(bounds[1]);
                }
                ctrl.value = String(value ?? 0);
                const errHint = document.createElement("small");
                errHint.className = "dds-field-err";
                errHint.hidden = true;
                ctrl.oninput = () => {
                    const res = validateNumberField(f.type, ctrl.value);
                    ctrl.setCustomValidity(res.ok ? "" : res.msg);
                    ctrl.classList.toggle("invalid", !res.ok);
                    errHint.hidden = res.ok;
                    errHint.textContent = res.msg;
                    if (res.ok) onChange(res.value);
                    ctx.notifyValidity();
                };
                wireSubmit(ctrl);
                ctrl.setAttribute("aria-label", ariaLabel);
                wrap.append(ctrl, errHint);
                return wrap;
            } else {
                ctrl.type = "text";
                ctrl.spellcheck = false;
                ctrl.autocomplete = "off";
                ctrl.value = typeof value === "object" && value !== null ? JSON.stringify(value) : String(value ?? "");
                ctrl.oninput = () => onChange(ctrl.value);
                wireSubmit(ctrl);
            }
        }
        ctrl.setAttribute("aria-label", ariaLabel);
        wrap.append(ctrl);
        return wrap;
    }

    function resetPubValue() {
        const typeInfo = findTypeForTopic(state.pubTopic);
        state.pubValue = typeInfo ? structuredClone(typeInfo.sample) : null;
    }

    function renderPublisher() {
        const pubSel = byId("dds-pub-topic");
        const fieldsWrap = byId("dds-fields");
        const noPubNote = byId("dds-no-pub-note");
        const noPubText = byId("dds-no-pub-text");
        const noPubActs = byId("dds-no-pub-acts");
        const formHead = byId("dds-form-head");
        if (!pubSel || !fieldsWrap) return;

        const pubs = publishableTopics();
        if (state.pubTopic && !pubs.some(tp => tp.topic === state.pubTopic)) {
            state.pubTopic = pubs[0]?.topic || "";
            resetPubValue();
        } else if (!state.pubTopic && pubs.length) {
            state.pubTopic = pubs[0].topic;
            resetPubValue();
        }

        populateTopicSelect(pubSel, {
            kind: "publish",
            current: state.pubTopic,
            includeAny: false,
            includeSecondary: false,
        });

        fieldsWrap.replaceChildren();
        const curTopic = pubs.find(tp => tp.topic === state.pubTopic);
        const typeInfo = curTopic ? findType(curTopic.type) : null;
        const hasAnyDocs = !!(state.sessionTopics?.topics?.length || state.catalog?.topics?.length);

        noPubNote.hidden = !!typeInfo;
        formHead.hidden = !typeInfo;
        if (!typeInfo) {
            if (!hasAnyDocs) {
                if (noPubText) noPubText.textContent = t("ddsNoTopicsGuide");
                if (noPubActs) {
                    const setupCard = byId("dds-setup-card");
                    const setupExpanded = setupCard && !setupCard.hidden && !setupCard.classList.contains("collapsed");
                    noPubActs.hidden = !!setupExpanded;
                }
            } else if (state.sessionTopics && !pubs.length) {
                if (noPubText) noPubText.textContent = t("ddsSessionNoPublishTopics");
                if (noPubActs) noPubActs.hidden = true;
            } else {
                if (noPubText) noPubText.textContent = t("ddsNoPublishTopics");
                if (noPubActs) noPubActs.hidden = true;
            }
            if (byId("dds-schema-badge")) byId("dds-schema-badge").textContent = "";
            H()?.updateSendAvailability();
            return;
        }

        if (byId("dds-schema-badge")) {
            byId("dds-schema-badge").textContent = `${curTopic.topic} · ${curTopic.type}`;
        }
        state.pubValue = normalizeStructValue(typeInfo, state.pubValue);
        renderStructuredForm(fieldsWrap, typeInfo, state.pubValue, {
            onChange: () => syncPubValueToTextarea(),
            onValidityChange: () => H()?.updateSendAvailability(),
            onSubmit: () => H()?.submitComposer?.(),
        });
        if (document.querySelector("input[name=mode]:checked")?.value === "form") {
            syncPubValueToTextarea();
        }
    }

    function syncPubValueToTextarea() {
        if (H()?.getTransport() !== "dds") return;
        const msg = byId("message");
        if (state.pubValue !== null) {
            msg.value = JSON.stringify(state.pubValue, null, 2);
        }
        H()?.updateSendAvailability();
    }

    function loadJsonIntoPublisher(topicName, jsonText) {
        if (topicName) state.pubTopic = topicName;
        const pubInput = byId("dds-pub-topic");
        if (pubInput) pubInput.value = state.pubTopic;
        try {
            const parsed = JSON.parse(jsonText);
            state.pubValue = parsed;
            byId("message").value = JSON.stringify(parsed, null, 2);
            renderPublisher();
        } catch {
            byId("message").value = jsonText;
        }
        H()?.updateSendAvailability();
    }

    function currentPublishRequest() {
        const topic = (byId("dds-pub-topic")?.value || state.pubTopic || "").trim();
        if (!topic) return null;
        const mode = document.querySelector("input[name=mode]:checked")?.value || "form";
        if (mode === "form") {
            if (!state.pubValue) return null;
            return { json: state.pubValue, to: topic };
        }
        const text = byId("message").value.trim();
        if (!text) return null;
        return { json: text, to: topic };
    }

    // ---- DDS Sample Stream Formatting & Detail Inspector (NO HEX, NO Dissector) ----

    function topicOfEntry(entry) {
        return entry.dds?.topic || entry.peer || "";
    }

    function fmtVal(v) {
        if (typeof v === "number" && !Number.isInteger(v)) return Number(v.toFixed(3));
        return v;
    }

    function summarizeFields(text) {
        try {
            const obj = JSON.parse(text);
            if (!obj || typeof obj !== "object") return text;
            const parts = [];
            for (const [k, v] of Object.entries(obj)) {
                if (v === null || v === undefined) parts.push(`${k}=null`);
                else if (typeof v === "object") {
                    if (Array.isArray(v)) parts.push(`${k}=[${v.length}]`);
                    else {
                        const sub = Object.entries(v).slice(0, 2).map(([sk, sv]) => `${sk}:${Array.isArray(sv) ? `[${sv.length}]` : fmtVal(sv)}`).join(",");
                        parts.push(`${k}={${sub}}`);
                    }
                } else {
                    parts.push(`${k}=${fmtVal(v)}`);
                }
                if (parts.length >= 5) break;
            }
            return parts.join(" · ");
        } catch {
            return text;
        }
    }

    function instanceLabel(stateStr) {
        if (stateStr === "alive") return t("ddsInstanceAlive");
        if (stateStr === "disposed") return t("ddsInstanceDisposed");
        if (stateStr === "no_writers") return t("ddsInstanceNoWriters");
        return "";
    }

    function formatMicros(micros) {
        if (micros === null || micros === undefined) return t("ddsMetaNotProvided");
        const ms = Math.floor(micros / 1000);
        const date = new Date(ms);
        return date.toTimeString().slice(0, 8) + "." + String(date.getMilliseconds()).padStart(3, "0");
    }

    function matchesDdsFilter(entry) {
        const topic = topicOfEntry(entry);
        if (state.selectedTopicFilter && topic !== state.selectedTopicFilter) return false;
        const q = state.searchQuery.trim().toLowerCase();
        if (q) {
            const hay = `${topic} ${entry.text || ""} ${entry.reason || ""}`.toLowerCase();
            if (!hay.includes(q)) return false;
        }
        return true;
    }

    function renderFieldTree(value, container, keyName = null) {
        if (value === null || typeof value !== "object") {
            const row = document.createElement("div");
            row.className = "dds-kv-row";
            const k = document.createElement("span");
            k.className = "dds-kv-key";
            k.textContent = keyName ?? "";
            const v = document.createElement("code");
            v.className = "dds-kv-val " + (typeof value);
            v.textContent = String(value);
            row.append(k, v);
            container.append(row);
            return;
        }
        if (Array.isArray(value)) {
            const det = document.createElement("details");
            det.open = true;
            const sum = document.createElement("summary");
            sum.textContent = `${keyName ?? ""} [${value.length}]`;
            const kids = document.createElement("div");
            kids.className = "dds-kv-kids";
            if (!value.length) {
                const empty = document.createElement("div");
                empty.className = "dds-kv-empty";
                empty.textContent = "[]";
                kids.append(empty);
            } else {
                value.forEach((item, i) => renderFieldTree(item, kids, `[${i}]`));
            }
            det.append(sum, kids);
            container.append(det);
            return;
        }
        if (keyName === null) {
            for (const [k, v] of Object.entries(value)) renderFieldTree(v, container, k);
            return;
        }
        const det = document.createElement("details");
        det.open = true;
        const sum = document.createElement("summary");
        sum.textContent = keyName;
        const kids = document.createElement("div");
        kids.className = "dds-kv-kids";
        for (const [k, v] of Object.entries(value)) renderFieldTree(v, kids, k);
        det.append(sum, kids);
        container.append(det);
    }

    function renderSampleDetail(entry) {
        const body = byId("dds-detail-body");
        const metaEl = byId("dds-detail-meta");
        const copyBtn = byId("dds-copy-json");
        const loadBtn = byId("dds-load-pub");
        if (!body) return;

        if (!entry) {
            metaEl.textContent = "";
            copyBtn.disabled = true;
            loadBtn.disabled = true;
            const p = document.createElement("p");
            p.className = "insp-empty";
            p.textContent = t("ddsDetailEmpty");
            body.replaceChildren(p);
            return;
        }

        const topic = topicOfEntry(entry);
        const topicInfo = allSessionTopics().find(x => x.topic === topic);
        metaEl.textContent = `#${entry.seq} · ${topic || "DDS"}`;
        copyBtn.disabled = entry.dir === "err";
        loadBtn.disabled = entry.dir === "err" || !publishableTopics().length;

        if (entry.dir === "err") {
            const p = document.createElement("p");
            p.className = "insp-empty";
            p.textContent = entry.reason || t("unsent");
            body.replaceChildren(p);
            return;
        }

        // Metadata card
        const metaGrid = document.createElement("dl");
        metaGrid.className = "dds-meta-grid";
        const metaItems = [
            [t("ddsMetaTopic"), topic || "–"],
            [t("ddsMetaType"), topicInfo?.type || t("ddsMetaNotProvided")],
            [t("ddsMetaRecvTime"), H().clock(entry.millis)],
            [t("ddsMetaSourceTime"), entry.dds ? formatMicros(entry.dds.source_micros) : t("ddsMetaNotProvided")],
            [t("ddsMetaWriter"), entry.dds?.writer || t("ddsMetaNotProvided")],
            [t("ddsMetaInstance"), entry.dds ? instanceLabel(entry.dds.instance_state) : t("ddsMetaNotProvided")],
        ];
        for (const [k, v] of metaItems) {
            const dt = document.createElement("dt"); dt.textContent = k;
            const dd = document.createElement("dd"); dd.textContent = v;
            metaGrid.append(dt, dd);
        }

        // Structured fields
        const tree = document.createElement("div");
        tree.className = "dds-kv-tree";
        try {
            renderFieldTree(JSON.parse(entry.text), tree);
        } catch {
            tree.textContent = entry.text;
        }
        body.replaceChildren(metaGrid, tree);
    }

    // ---- Wiring DOM events ----

    function init() {
        const pickFile = (inputId, role) => {
            const inp = byId(inputId);
            if (!inp) return;
            inp.onchange = async e => {
                const files = Array.from(e.target.files || []);
                e.target.value = "";
                if (!files.length) return;
                for (const file of files) {
                    const content = await file.text();
                    await addOrReplaceDoc({ name: file.name, content, role: files.length > 1 ? "extra" : role });
                }
            };
        };
        pickFile("dds-file-topic", "topic");
        pickFile("dds-file-qos", "qos");
        pickFile("dds-file-extra", "extra");

        byId("dds-doc-clear").onclick = clearDocuments;
        byId("dds-doc-sample").onclick = () => window.HORAI_SAMPLES?.openDrawer();
        byId("dds-setup-collapse").onclick = () => {
            state.setupExpanded = !state.setupExpanded;
            renderSetup();
        };
        const liveSetupBtn = byId("dds-setup-toggle-btn");
        if (liveSetupBtn) {
            liveSetupBtn.onclick = () => {
                state.setupExpanded = !state.setupExpanded;
                renderSetup();
            };
        }
        byId("dds-live-qos-toggle").onclick = () => {
            state.showLiveQos = !state.showLiveQos;
            renderLiveBar();
        };
        for (const tab of ["participants", "qos"]) {
            byId("dds-tab-" + tab).onclick = () => {
                state.catalogTab = tab;
                renderSetup();
            };
        }
        byId("dds-domain-select").onchange = e => {
            if (e.target.value !== "custom") {
                state.domainId = Number(e.target.value) || 0;
                byId("dds-domain-input").value = String(state.domainId);
            }
        };
        byId("dds-domain-input").oninput = e => {
            const n = Number(e.target.value);
            if (Number.isFinite(n)) state.domainId = Math.max(0, Math.min(232, Math.trunc(n)));
            renderTopicsPane(state.catalog);
        };
        byId("dds-local-only").onchange = e => {
            state.localOnly = e.target.checked;
            window.HORAI_ENV?.onDdsLocalOnlyChanged?.(state.localOnly);
        };

        // Quick-load sample document buttons
        for (const btn of document.querySelectorAll("[data-dds-docs]")) {
            btn.onclick = () => {
                const names = btn.dataset.ddsDocs.split(",").map(s => s.trim()).filter(Boolean);
                loadServerDocuments(names);
            };
        }

        // Publisher controls (topic select + structured form)
        byId("dds-pub-topic").onchange = e => {
            state.pubTopic = e.target.value;
            resetPubValue();
            if (state.pubValue !== null) {
                byId("message").value = JSON.stringify(state.pubValue, null, 2);
            }
            renderPublisher();
            H()?.render();
        };
        const guideSetupBtn = byId("dds-guide-setup");
        if (guideSetupBtn) guideSetupBtn.onclick = openSetupForDocs;
        const guideSamplesBtn = byId("dds-guide-samples");
        if (guideSamplesBtn) guideSamplesBtn.onclick = () => window.HORAI_SAMPLES?.openDrawer();
        byId("dds-reset-fields").onclick = () => {
            resetPubValue();
            if (state.pubValue !== null) byId("message").value = JSON.stringify(state.pubValue, null, 2);
            renderPublisher();
        };
        byId("dds-search").oninput = e => {
            state.searchQuery = e.target.value;
            H()?.applyRowFilters();
        };

        window.HORAI_I18N.onLangChange(() => {
            renderSetup();
            renderLiveBar();
            renderTopicFilterChips();
            renderPublisher();
            const sel = H()?.getSelectedEntry?.();
            if (H()?.getTransport() === "dds") renderSampleDetail(sel);
        });

        renderSetup();
    }

    return {
        init,
        state,
        loadServerDocuments,
        buildConnectProfile,
        canConnect,
        publishableTopics,
        subscribableTopics,
        scenarioTopics,
        findTopicMeta,
        findTypeForTopic,
        populateTopicSelect,
        openSetupForDocs,
        normalizeStructValue,
        renderStructuredForm,
        topicSampleJson,
        qosBrief,
        currentPublishRequest,
        onSessionOpened,
        onSessionClosed,
        onStatusEvent,
        refreshFromSessionInfo,
        topicOfEntry,
        summarizeFields,
        instanceLabel,
        matchesDdsFilter,
        renderSampleDetail,
        loadJsonIntoPublisher,
        renderSetup,
        renderLiveBar,
        renderPublisher,
    };
})();
