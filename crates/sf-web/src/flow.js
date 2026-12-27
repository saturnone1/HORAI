"use strict";

// "What do I do now?" guide. One strip under the header, the same for TCP, UDP and DDS:
// numbered core steps (required), the step the user is on, and one sentence on the next action.
// Also captions the three work areas so it is clear which one is the main task and which are aids.

window.HORAI_FLOW = (function () {
    const byId = id => document.getElementById(id);
    const t = (k, p) => window.HORAI_I18N.t(k, p);

    // key -> number of core steps; labels are flow_<key>_s<i>, next-action texts flow_<key>_n<i>.
    const FLOWS = { "tcp-client": 3, "tcp-server": 3, udp: 3, dds: 4 };

    function flowKey(c) {
        return c.proto === "tcp" ? (c.role === "server" ? "tcp-server" : "tcp-client") : c.proto;
    }

    // Index of the step the user is on.
    function current(c, key) {
        if (c.proto === "dds") {
            if (!c.ddsDocs) return 0;
            if (!c.ddsReady && !c.live) return 1;
            if (!c.live) return 2;
            return 3;
        }
        if (!c.live) return 0;
        return c.tx + c.rx === 0 ? 1 : 2;
    }

    function update(c) {
        const key = flowKey(c);
        const n = FLOWS[key];
        const cur = current(c, key);
        const ol = byId("flow-steps");
        ol.replaceChildren();
        for (let i = 0; i < n; i++) {
            const li = document.createElement("li");
            li.className = "flow-step " + (i < cur ? "done" : i === cur ? "now" : "todo");
            if (i === cur) li.setAttribute("aria-current", "step");
            const no = document.createElement("span");
            no.className = "step-no";
            no.textContent = i < cur ? "✓" : String(i + 1);
            const label = document.createElement("span");
            label.textContent = t(`flow_${key}_s${i}`);
            li.append(no, label);
            // The last step is the result to look at, not something to fill in.
            const tag = document.createElement("span");
            tag.className = "role-tag " + (i === n - 1 ? "opt" : "req");
            tag.textContent = i === n - 1 ? t("tagCheck") : t("tagRequired");
            li.append(tag);
            ol.append(li);
        }
        byId("flow-next").textContent = t(`flow_${key}_n${cur}`) + " " + t("flowOptionalTools");

        // Work area captions: what each area is for, and how important it is.
        const scen = c.tab === "scenario";
        byId("cap-compose").textContent = scen ? t("capScenario") : t(c.proto === "dds" ? "capComposeDds" : "capCompose");
        const tabLbl = document.querySelector("input[name=decktab][value=gen] + span");
        if (tabLbl) tabLbl.textContent = t(c.proto === "dds" ? "tabPublish" : "compose");
        byId("cap-log").textContent = t("capLog");
        byId("cap-insp").textContent = t("capInsp");
    }

    return { update };
})();
