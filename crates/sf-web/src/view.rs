use leptos::prelude::*;

const KO: &str = include_str!("ko.json");

const LOGO: &str = r##"<svg viewBox="0 0 32 32" aria-hidden="true"><rect width="32" height="32" rx="7" fill="#002F6D" stroke="none"/><path d="M8.64 7.83 A11 11 0 0 1 23.36 7.83" stroke="#A9C9F1" stroke-width="2.1"/><path d="M23.36 24.17 A11 11 0 0 1 8.64 24.17" stroke="#A9C9F1" stroke-width="2.1"/><path d="M10.2 10.2 V21.8 M21.8 10.2 V21.8" stroke="#FFFFFF" stroke-width="2.8"/><path d="M10.2 16 H13.2 M18.8 16 H21.8" stroke="#FFFFFF" stroke-width="2.4"/><rect x="14.1" y="14.1" width="3.8" height="3.8" rx="0.6" transform="rotate(45 16 16)" fill="#A9C9F1" stroke="none"/></svg>"##;
const THEME_ICON: &str = r#"<svg class="ico-sun" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M18.4 5.6L17 7M7 17l-1.4 1.4"/></svg><svg class="ico-moon" viewBox="0 0 24 24" aria-hidden="true"><path d="M20 15.2A8 8 0 0 1 8.8 4a8.2 8.2 0 1 0 11.2 11.2z"/></svg>"#;
const CLOSE: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;
const PAUSE: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8 5v14M16 5v14"/></svg>"#;
const EXPORT: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4v11M7 10l5 5 5-5M5 19h14"/></svg>"#;
const TRASH: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 7h14M10 7V5h4v2M7 7l1 12h8l1-12"/></svg>"#;
const DOWN: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5v14M6 13l6 6 6-6"/></svg>"#;
const SEND: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 12l16-8-6 16-3-7z"/></svg>"#;
const SLIDERS: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M4 17h16"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="17" r="2"/></svg>"#;
const FLASK: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 3h6M10 3v6l-5 9a2 2 0 001.8 3h10.4a2 2 0 001.8-3l-5-9V3M7.5 15h9"/></svg>"#;
const HELP: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M9.5 9.5a2.5 2.5 0 014.3 1.7c0 1.5-2 2-2 3.3M12 17.5h.01"/></svg>"#;

#[component]
fn DrawerField(
    name: &'static str,
    label_key: &'static str,
    label: String,
    value: &'static str,
) -> impl IntoView {
    view! {
        <label class="tf">
            <span data-i18n=label_key>{label}</span>
            <input name=name value=value autocomplete="off" spellcheck="false"/>
        </label>
    }
}

pub fn page() -> String {
    let messages: std::collections::HashMap<String, String> = serde_json::from_str(KO).unwrap();
    let t = |key: &str| messages[key].clone();
    let dds_connext = cfg!(feature = "connext");
    view! {
        <!DOCTYPE html>
        <html lang="ko" data-theme="dark">
        <head>
            <meta charset="utf-8"/>
            <meta name="viewport" content="width=device-width, initial-scale=1"/>
            <title>{format!("Horai — {}", t("workspace"))}</title>
            <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>
            <link rel="icon" href="/favicon.ico" sizes="32x32"/>
            <link rel="apple-touch-icon" href="/brand/apple-touch-icon.png"/>
            <link rel="manifest" href="/manifest.webmanifest"/>
            <meta name="color-scheme" content="dark light"/>
            <meta name="theme-color" content="#101926"/>
            <script src="/theme.js"></script>
            <link rel="stylesheet" href="/style.css"/>
            <script defer src="/i18n-data.js"></script>
            <script defer src="/i18n.js"></script>
            <script defer src="/env.js"></script>
            <script defer src="/dds.js"></script>
            <script defer src="/samples.js"></script>
            <script defer src="/tutorial.js"></script>
            <script defer src="/session.js"></script>
        </head>
        <body data-dds="true" data-dds-connext=dds_connext.to_string() data-proto="tcp">
        <a class="skip" href="#bench" data-i18n="skip">{t("skip")}</a>
        <div class="app">
            <form id="setup" class="top-form" novalidate>
                <!-- Top Command Bar -->
                <header class="bezel">
                    <div class="brand">
                        <span class="brand-mark" inner_html=LOGO></span>
                        <strong translate="no">"Horai"</strong>
                    </div>

                    <button type="button" id="env-badge" class="env-badge" data-configured="false" data-i18n-title="envBadgeTitle" title=t("envBadgeTitle")>
                        <i class="env-dot" id="env-badge-dot" data-state="unconfigured" aria-hidden="true"></i>
                        <span id="env-badge-text">{t("envBadgeUnconfigured")}</span>
                    </button>

                    <fieldset id="profile" class="bezel-controls">
                        <div class="seg" id="transport-seg" role="radiogroup" data-i18n-aria="transport" aria-label=t("transport")>
                            <label><input type="radio" name="transport" value="tcp" checked/><span>"TCP"</span></label>
                            <label><input type="radio" name="transport" value="udp"/><span>"UDP"</span></label>
                            <label><input type="radio" name="transport" value="dds"/><span>"DDS"</span></label>
                        </div>

                        <div class="seg" id="tcp-role-seg" role="radiogroup" data-i18n-aria="tcpRole" aria-label=t("tcpRole")>
                            <label><input type="radio" name="tcp_role" value="client" checked/><span data-i18n="tcpRoleClient">{t("tcpRoleClient")}</span></label>
                            <label><input type="radio" name="tcp_role" value="server"/><span data-i18n="tcpRoleServer">{t("tcpRoleServer")}</span></label>
                        </div>

                        <div class="seg" id="udp-mode-seg" role="radiogroup" data-i18n-aria="udpMode" aria-label=t("udpMode") hidden>
                            <label><input type="radio" name="udp_mode" value="unicast" checked/><span data-i18n="udpUnicast">{t("udpUnicast")}</span></label>
                            <label><input type="radio" name="udp_mode" value="broadcast"/><span data-i18n="udpBroadcast">{t("udpBroadcast")}</span></label>
                            <label><input type="radio" name="udp_mode" value="multicast"/><span data-i18n="udpMulticast">{t("udpMulticast")}</span></label>
                        </div>

                        <div class="endpoint-group" id="endpoint-group">
                            <fieldset id="network" class="endpoint-bar">
                                <input id="target-input" name="target" value="127.0.0.1:9000" aria-label=t("target") autocomplete="off" spellcheck="false"/>
                            </fieldset>
                            <label id="udp-mcast-inline-wrap" class="udp-mcast-inline" hidden>
                                <span data-i18n="udpMcastInlineLabel">{t("udpMcastInlineLabel")}</span>
                                <input id="udp-mcast-inline" value="239.255.77.1" data-i18n-placeholder="udpMulticastPlaceholder" placeholder=t("udpMulticastPlaceholder") data-i18n-aria="udpMulticastGroup" aria-label=t("udpMulticastGroup") autocomplete="off" spellcheck="false"/>
                            </label>
                        </div>
                    </fieldset>

                    <button id="connect" class="btn-latch" type="submit">
                        <i class="led" id="status-led"></i>
                        <span id="connect-label">{t("connectTcpClient")}</span>
                    </button>

                    <button type="button" id="samples-open" class="btn-soft opts-btn" aria-expanded="false" aria-controls="samples-drawer" data-i18n-title="samplesOpenTitle" title=t("samplesOpenTitle")>
                        <span class="ico" inner_html=FLASK></span>
                        <span data-i18n="samplesOpen">{t("samplesOpen")}</span>
                    </button>

                    <button type="button" id="opts-toggle" class="btn-soft opts-btn" aria-expanded="false" aria-controls="opts-drawer">
                        <span class="ico" inner_html=SLIDERS></span><i class="warn-dot" id="opts-warn" hidden></i>
                        <span id="opts-summary">{format!("{} · LF", t("optsBtn"))}</span>
                    </button>

                    <output id="status" class="status-readout" role="status" aria-live="polite" data-state="idle">
                        <i class="st-dot"></i>
                        <span id="status-text">{t("idle")}</span>
                    </output>

                    <div class="bezel-telemetry" role="group" data-i18n-aria="workspace" aria-label=t("workspace")>
                        <div class="tel-item tx"><span id="tel-tx-lbl">{t("statTx")}</span><b id="st-tx">"0"</b><small id="st-txb">"0 B"</small></div>
                        <div class="tel-item rx"><span id="tel-rx-lbl">{t("statRx")}</span><b id="st-rx">"0"</b><small id="st-rxb">"0 B"</small></div>
                        <div class="tel-item"><span data-i18n="statRate">{t("statRate")}</span><b id="st-rate">"0"</b><small data-i18n="unitRate">{t("unitRate")}</small></div>
                        <div class="tel-item"><span data-i18n="statUptime">{t("statUptime")}</span><b id="st-up">"–"</b></div>
                        <svg class="spark" viewBox="0 0 64 18" aria-hidden="true">
                            <polyline id="spark-line" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" points="0,16 64,16"/>
                        </svg>
                    </div>

                    <div class="bezel-util">
                        <button type="button" id="help-tour" class="btn-icon" data-i18n-title="guideBtnTitle" data-i18n-aria="guideBtnTitle" aria-label=t("guideBtnTitle") title=t("guideBtnTitle")>
                            <span class="ico" inner_html=HELP></span>
                        </button>
                        <button type="button" id="lang-toggle" class="btn-soft compact lang-btn" data-i18n="langToggle" data-i18n-title="langToggleTitle" title=t("langToggleTitle")>{t("langToggle")}</button>
                        <button type="button" id="theme" class="btn-icon theme-btn" data-i18n-title="theme" data-i18n-aria="theme" title=t("theme") aria-label=t("theme") inner_html=THEME_ICON></button>
                    </div>
                </header>

                <!-- Sub-Strip: Errors, Firewall, Tutorial Prompt, Samples, Options, DDS Setup -->
                <div class="sub-strip">
                    <div id="error" class="err-banner" role="alert" hidden>
                        <span id="error-text" class="cause"></span>
                        <button type="button" id="error-close" data-i18n-title="dismiss" data-i18n-aria="dismiss" title=t("dismiss") aria-label=t("dismiss") inner_html=CLOSE></button>
                    </div>

                    <div id="tut-prompt-banner" class="prompt-banner" hidden>
                        <span id="tut-prompt-text"></span>
                        <div class="prompt-acts">
                            <button type="button" id="tut-prompt-start" class="btn-tx compact"></button>
                            <button type="button" id="tut-prompt-dismiss" class="btn-soft compact" data-i18n="tutPromptDismiss">{t("tutPromptDismiss")}</button>
                        </div>
                    </div>

                    <div id="sessions-box" class="sessions-strip" hidden>
                        <span class="strip-lbl" data-i18n="openSessions">{t("openSessions")}</span>
                        <div id="sessions" class="saved-chips"></div>
                    </div>

                    <!-- Dedicated DDS Workspace Top: Document Setup + Live Topic Health -->
                    <section id="dds-workspace-top" class="dds-workspace-top" hidden>
                        <!-- Live Connected DDS Session Health Bar -->
                        <div id="dds-live-bar" class="dds-live-bar" hidden>
                            <div class="dds-live-head">
                                <span class="dds-domain-pill" id="dds-live-domain">"Domain 0"</span>
                                <span class="tag-soft" id="dds-live-scope"></span>
                                <div id="dds-topic-pills" class="dds-topic-pills"></div>
                                <div class="dds-live-acts">
                                    <button type="button" id="dds-live-qos-toggle" class="btn-soft compact" data-i18n="ddsSessionQosBtn">{t("ddsSessionQosBtn")}</button>
                                </div>
                            </div>
                            <div id="dds-qos-mismatch" class="dds-mismatch-banner" role="alert" hidden></div>
                            <div id="dds-live-qos-drawer" class="dds-live-qos-drawer" hidden></div>
                        </div>

                        <!-- DDS setup: required steps first (documents, topics, domain connect); QoS/participants are optional and folded -->
                        <div id="dds-setup-card" class="dds-setup-card">
                            <div class="dds-setup-head">
                                <div class="dds-setup-title-wrap">
                                    <strong data-i18n="ddsSetupTitle">{t("ddsSetupTitle")}</strong>
                                    <span id="dds-setup-summary" class="dds-setup-summary">{t("ddsNextDoc")}</span>
                                </div>
                                <button type="button" id="dds-setup-collapse" class="btn-soft compact" aria-expanded="true" data-i18n="ddsSetupCollapse">{t("ddsSetupCollapse")}</button>
                            </div>

                            <div id="dds-setup-body" class="dds-setup-body">
                                <section class="dds-step" id="dds-step-docs">
                                    <h4 class="dds-step-h"><span class="step-no">"1"</span><span data-i18n="ddsStepDocs">{t("ddsStepDocs")}</span></h4>
                                    <div class="dds-doc-bar">
                                        <label class="btn-soft compact file-btn">
                                            <span data-i18n="ddsDocTopicBtn">{t("ddsDocTopicBtn")}</span>
                                            <input type="file" id="dds-file-topic" accept=".xml,.idl,.msg" hidden/>
                                        </label>
                                        <button type="button" id="dds-doc-clear" class="btn-soft compact danger" data-i18n="ddsDocClearBtn" hidden>{t("ddsDocClearBtn")}</button>
                                        <button type="button" id="dds-doc-sample" class="btn-soft compact" data-i18n="ddsDocSampleBtn">{t("ddsDocSampleBtn")}</button>
                                    </div>
                                    <div id="dds-doc-list" class="dds-doc-list"></div>
                                    <div id="dds-problems" class="dds-problems" role="region" hidden></div>
                                </section>

                                <div id="dds-discovered" class="dds-discovered" hidden>
                                    <section class="dds-step" id="dds-step-topics">
                                        <h4 class="dds-step-h"><span class="step-no">"2"</span><span data-i18n="ddsStepTopics">{t("ddsStepTopics")}</span></h4>
                                        <div id="dds-pane-topics" class="dds-cat-pane">
                                            <div class="dds-table-wrap">
                                                <table class="dds-topic-table">
                                                    <thead>
                                                        <tr>
                                                            <th data-i18n="ddsColUse">{t("ddsColUse")}</th>
                                                            <th data-i18n="ddsColTopicName">{t("ddsColTopicName")}</th>
                                                            <th data-i18n="ddsColTypeName">{t("ddsColTypeName")}</th>
                                                            <th data-i18n="ddsColDirection">{t("ddsColDirection")}</th>
                                                        </tr>
                                                    </thead>
                                                    <tbody id="dds-topic-rows"></tbody>
                                                </table>
                                            </div>
                                        </div>
                                    </section>

                                    <section class="dds-step" id="dds-step-connect">
                                        <h4 class="dds-step-h"><span class="step-no">"3"</span><span data-i18n="ddsStepConnect">{t("ddsStepConnect")}</span></h4>
                                        <div class="dds-domain-row">
                                            <label class="tf">
                                                <span data-i18n="ddsDomainLabel">{t("ddsDomainLabel")}</span>
                                                <select id="dds-domain-select" class="sel"></select>
                                            </label>
                                            <input id="dds-domain-input" type="number" min="0" max="232" value="0" class="num-sm" data-i18n-aria="ddsDomainLabel" aria-label=t("ddsDomainLabel")/>
                                        </div>
                                    </section>
                                </div>
                            </div>
                        </div>
                    </section>
                </div>
        <!-- Settings Drawer: rarely-touched connection options, bind/port, DDS QoS/participants, firewall -->
        <aside id="opts-drawer" class="side-drawer" role="dialog" aria-labelledby="opts-title" hidden>
            <div class="drawer-head">
                <strong id="opts-title" data-i18n="settingsTitle">{t("settingsTitle")}</strong>
                <button type="button" id="opts-close" class="tour-x" data-i18n-aria="settingsClose" aria-label=t("settingsClose") inner_html=CLOSE></button>
            </div>
            <div class="drawer-body">
                <section id="settings-env" class="drawer-sec">
                    <h4 data-i18n="settingsEnvTitle">{t("settingsEnvTitle")}</h4>
                    <p id="opts-env-summary" class="drawer-note">{t("envBadgeUnconfigured")}</p>
                    <div>
                        <button type="button" id="opts-open-env" class="btn-soft compact" data-i18n="settingsEnvEditBtn">{t("settingsEnvEditBtn")}</button>
                    </div>
                </section>
                <section id="settings-net" class="drawer-sec">
                    <h4 data-i18n="settingsNetwork">{t("settingsNetwork")}</h4>
                    <label id="adapter-wrap" class="adapter-bar" data-i18n-title="adapterLabel" title=t("adapterLabel")>
                                <select id="adapter-select" data-i18n-aria="adapterLabel" aria-label=t("adapterLabel")>
                                    <option value="127.0.0.1">{t("adapterLoopback")}</option>
                                    <option value="0.0.0.0">{t("adapterAny")}</option>
                                </select>
                            </label>
                    <fieldset id="tcp-drawer" class="transport-drawer">
                            <span class="strip-lbl" data-i18n="tcpFraming">{t("tcpFraming")}</span>
                            <div class="seg" role="radiogroup" data-i18n-aria="tcpFraming" aria-label=t("tcpFraming")>
                                <label><input type="radio" name="framing" value="lf" checked/><span>"LF (\\n)"</span></label>
                                <label><input type="radio" name="framing" value="crlf"/><span>"CRLF"</span></label>
                                <label><input type="radio" name="framing" value="raw"/><span>"Raw"</span></label>
                                <label><input type="radio" name="framing" value="len2be"/><span>"Len-2B"</span></label>
                                <label><input type="radio" name="framing" value="len4be"/><span>"Len-4B"</span></label>
                            </div>
                        </fieldset>
                    <fieldset id="udp" class="transport-drawer" hidden disabled>
                            <DrawerField name="bind" label_key="bind" label=t("bind") value="127.0.0.1:0"/>
                            <div id="udp-bc-bar" class="udp-sub-bar" hidden>
                                <button type="button" id="udp-bc-loopback" class="btn-soft compact" data-i18n="udpBroadcastLoopbackBtn">{t("udpBroadcastLoopbackBtn")}</button>
                                <span id="udp-bc-real-warn" class="udp-real-warn" hidden></span>
                            </div>
                            <div id="udp-mcast-bar" class="udp-sub-bar" hidden>
                                <label class="tf">
                                    <span data-i18n="udpMulticastGroup">{t("udpMulticastGroup")}</span>
                                    <input id="udp-mcast-group" value="239.255.77.1" data-i18n-placeholder="udpMulticastPlaceholder" placeholder=t("udpMulticastPlaceholder") autocomplete="off" spellcheck="false"/>
                                </label>
                            </div>
                            <span class="mtu-pill" id="mtu-pill">{t("udpMtuSafe")}</span>
                        </fieldset>
                </section>
                <section id="settings-dds" class="drawer-sec" hidden>
                    <h4 data-i18n="ddsAdvTitle">{t("ddsAdvTitle")}</h4>
                    <label class="dds-local-chk">
                        <input type="checkbox" id="dds-local-only" checked/>
                        <span data-i18n="ddsLocalOnlyLabel">{t("ddsLocalOnlyLabel")}</span>
                    </label>
                    <p id="dds-local-only-hint" class="drawer-note" hidden></p>
                    <div class="dds-doc-bar">
                        <label class="btn-soft compact file-btn">
                            <span data-i18n="ddsDocQosBtn">{t("ddsDocQosBtn")}</span>
                            <input type="file" id="dds-file-qos" accept=".xml" hidden/>
                        </label>
                        <label class="btn-soft compact file-btn">
                            <span data-i18n="ddsDocExtraBtn">{t("ddsDocExtraBtn")}</span>
                            <input type="file" id="dds-file-extra" accept=".xml,.idl,.msg" multiple hidden/>
                        </label>
                    </div>
                    <div id="dds-topic-qos-wrap" class="dds-topic-qos-wrap" hidden>
                        <span class="strip-lbl" data-i18n="ddsColQosProfile">{t("ddsColQosProfile")}</span>
                        <div id="dds-topic-qos-list" class="dds-topic-qos-list"></div>
                    </div>
                    <div id="dds-cat-adv" hidden>
                        <div class="dds-cat-tabs" role="tablist">
                            <button type="button" id="dds-tab-participants" class="cat-tab active" role="tab" aria-selected="true"></button>
                            <button type="button" id="dds-tab-qos" class="cat-tab" role="tab" aria-selected="false"></button>
                        </div>
                        <div id="dds-pane-participants" class="dds-cat-pane"></div>
                        <div id="dds-pane-qos" class="dds-cat-pane" hidden></div>
                        <div id="dds-effective-qos" class="dds-effective-qos">
                            <div class="dds-eq-head">
                                <strong data-i18n="ddsEffectiveQosTitle">{t("ddsEffectiveQosTitle")}</strong>
                            </div>
                            <div id="dds-effective-qos-body"></div>
                        </div>
                    </div>
                </section>
                <section class="drawer-sec">
                    <h4 data-i18n="settingsFirewall">{t("settingsFirewall")}</h4>
                    <div id="firewall-banner" class="warn-banner" role="status" hidden>
                        <strong data-i18n="firewallWarnTitle">{t("firewallWarnTitle")}</strong>
                        <span id="firewall-text"></span>
                    </div>
                    <p id="firewall-ok" class="drawer-note" data-i18n="settingsFirewallOk">{t("settingsFirewallOk")}</p>
                </section>
                <div id="saved-box" class="saved-strip" hidden>
                            <span class="strip-lbl" data-i18n="saved">{t("saved")}</span>
                            <div id="saved" class="saved-chips"></div>
                            <span class="lock-pill" id="locked" data-i18n="lockedHint" hidden>{t("lockedHint")}</span>
                        </div>
            </div>
        </aside>

            </form>

            <!-- Main Split Workbench -->
            <main id="bench" class="deck" tabindex="-1">
                <section id="logpane" class="pane-stream">
                    <div class="toolbar">
                        <div class="seg filters" role="radiogroup" data-i18n-aria="filter" aria-label=t("filter")>
                            <label><input type="radio" name="filter" value="all" checked/><span><span data-i18n="filterAll">{t("filterAll")}</span><b id="count-all">"0"</b></span></label>
                            <label><input type="radio" name="filter" value="rx"/><span><span id="filter-lbl-rx">{t("filterRx")}</span><b id="count-rx">"0"</b></span></label>
                            <label><input type="radio" name="filter" value="tx"/><span><span id="filter-lbl-tx">{t("filterTx")}</span><b id="count-tx">"0"</b></span></label>
                        </div>

                        <!-- TCP/UDP ASCII/HEX Toggle (hidden on DDS) -->
                        <div class="seg" id="views" role="radiogroup" data-i18n-aria="view" aria-label=t("view")>
                            <label><input type="radio" name="view" value="text" checked/><span>"ASCII"</span></label>
                            <label><input type="radio" name="view" value="hex"/><span>"HEX"</span></label>
                        </div>

                        <!-- TCP/UDP Byte Display Filter (hidden on DDS) -->
                        <div class="filter-unified" id="filter-wrap">
                            <i class="f-dot" aria-hidden="true"></i>
                            <input id="query" type="text" data-i18n-placeholder="displayFilterPlaceholder" placeholder=t("displayFilterPlaceholder") data-i18n-aria="displayFilterPlaceholder" aria-label=t("displayFilterPlaceholder") autocomplete="off" spellcheck="false"/>
                            <span id="filter-err" class="filter-err" hidden></span>
                            <button type="button" id="filter-clear" class="f-btn" data-i18n-title="filterClear" title=t("filterClear") hidden>"×"</button>
                            <button type="button" id="filter-apply" class="f-btn" hidden>"OK"</button>
                            <div class="expr-anchor">
                                <button type="button" id="expr-btn" class="f-expr" data-i18n="filterHelperBtn">{t("filterHelperBtn")}</button>
                                <div id="expr-pop" class="expr-pop" hidden>
                                    <div class="expr-title" data-i18n="filterHelperTitle">{t("filterHelperTitle")}</div>
                                    <div class="expr-group">
                                        <span data-i18n="filterGroupProto">{t("filterGroupProto")}</span>
                                        <div class="expr-chips">
                                            <button type="button" data-expr="tcp">"tcp"</button>
                                            <button type="button" data-expr="udp">"udp"</button>
                                            <button type="button" data-expr="rx">"rx"</button>
                                            <button type="button" data-expr="tx">"tx"</button>
                                        </div>
                                    </div>
                                    <div class="expr-group">
                                        <span data-i18n="filterGroupCommon">{t("filterGroupCommon")}</span>
                                        <div class="expr-chips">
                                            <button type="button" data-expr="tcp && frame.len > 20">"tcp && frame.len > 20"</button>
                                            <button type="button" data-expr="udp.port == 9001">"udp.port == 9001"</button>
                                            <button type="button" data-expr="ip.addr == 127.0.0.1">"ip.addr == 127.0.0.1"</button>
                                            <button type="button" data-expr="rx && payload contains &quot;temperature&quot;">"rx && payload contains \"temperature\""</button>
                                            <button type="button" data-expr="hex contains &quot;ff 00&quot;">"hex contains \"ff 00\""</button>
                                        </div>
                                    </div>
                                    <div class="expr-group">
                                        <span data-i18n="filterGroupOps">{t("filterGroupOps")}</span>
                                        <div class="expr-chips">
                                            <button type="button" data-ins=" && ">"&&"</button>
                                            <button type="button" data-ins=" || ">"||"</button>
                                            <button type="button" data-ins="!">"!"</button>
                                            <button type="button" data-ins=" == ">"=="</button>
                                            <button type="button" data-ins=" != ">"!="</button>
                                            <button type="button" data-ins=" > ">">"</button>
                                            <button type="button" data-ins=" contains ">"contains"</button>
                                        </div>
                                    </div>
                                </div>
                            </div>
                        </div>

                        <!-- DDS Topic Filter & Plain Search (shown ONLY on DDS) -->
                        <div class="dds-filter-bar" id="dds-filter-bar" hidden>
                            <div id="dds-topic-filter-chips" class="saved-chips" hidden></div>
                            <input id="dds-search" type="search" class="dds-search" data-i18n-placeholder="ddsSearchPlaceholder" placeholder=t("ddsSearchPlaceholder") autocomplete="off" spellcheck="false"/>
                        </div>

                        <div class="stream-acts">
                            <span class="count-num" id="total" data-i18n-title="totalHint" title=t("totalHint")>"0"</span>
                            <button type="button" id="rec-quick" class="btn-soft rec-btn" data-i18n-title="recQuickTitle" title=t("recQuickTitle") aria-pressed="false">{t("recStart")}</button>
                            <button type="button" id="pause" class="btn-soft" data-i18n-title="pauseHint" title=t("pauseHint") aria-pressed="false">
                                <span class="ico" inner_html=PAUSE></span><span id="pause-text">{t("pause")}</span>
                            </button>
                            <button type="button" id="export" class="btn-soft" data-i18n-title="exportHint" title=t("exportHint") disabled>
                                <span class="ico" inner_html=EXPORT></span><span id="export-label">{t("export")}</span>
                            </button>
                            <button type="button" id="clear" class="btn-soft danger" data-i18n-title="clearHint" title=t("clearHint") disabled>
                                <span class="ico" inner_html=TRASH></span>
                            </button>
                        </div>
                    </div>

                    <div id="stream-head-bytes" class="stream-head byte-cols" aria-hidden="true">
                        <span></span><span data-i18n="colDir">{t("colDir")}</span><span data-i18n="colTime">{t("colTime")}</span><span data-i18n="colPeer">{t("colPeer")}</span><span data-i18n="colSize">{t("colSize")}</span><span data-i18n="colBody">{t("colBody")}</span>
                    </div>
                    <div id="stream-head-dds" class="stream-head dds-cols" aria-hidden="true" hidden>
                        <span></span><span data-i18n="colDir">{t("colDir")}</span><span data-i18n="colTime">{t("colTime")}</span><span data-i18n="colTopic">{t("colTopic")}</span><span data-i18n="colFields">{t("colFields")}</span><span data-i18n="colInstance">{t("colInstance")}</span>
                    </div>

                    <div class="stream-scroll" id="scroll">
                        <ul id="rows"></ul>
                        <div id="empty" class="empty-well">
                            <strong id="empty-title">{t("emptyIdleTitle")}</strong>
                            <p id="empty-body">{t("emptyIdleBody")}</p>
                        </div>
                        <button type="button" id="jump" hidden><span class="ico" inner_html=DOWN></span><span id="jump-text"></span></button>
                    </div>
                </section>

                <div id="split" class="split-v" role="separator" aria-orientation="vertical" tabindex="0"></div>

                <aside id="side" class="pane-right">
                    <section id="composer" class="gen-pane">
                        <div class="pane-head">
                            <div class="seg" id="deck-tabs" role="tablist">
                                <label><input type="radio" name="decktab" value="gen" checked/><span data-i18n="compose">{t("compose")}</span></label>
                                <label><input type="radio" name="decktab" value="scenario"/><span><span data-i18n="scenario">{t("scenario")}</span><b id="sc-count">"0"</b></span></label>
                            </div>
                            <h3 id="dds-composer-title" data-i18n="ddsPublishTitle" hidden>{t("ddsPublishTitle")}</h3>
                            <div class="seg" id="modes" role="radiogroup">
                                <label id="mode-form-wrap" hidden><input type="radio" name="mode" value="form"/><span data-i18n="modeForm">{t("modeForm")}</span></label>
                                <label id="mode-text-wrap"><input type="radio" name="mode" value="text" checked/><span data-i18n="modeText">{t("modeText")}</span></label>
                                <label id="mode-json-wrap"><input type="radio" name="mode" value="json"/><span data-i18n="modeJson">{t("modeJson")}</span></label>
                                <label id="mode-hex-wrap"><input type="radio" name="mode" value="hex"/><span data-i18n="modeHex">{t("modeHex")}</span></label>
                                <label id="mode-builder-wrap"><input type="radio" name="mode" value="builder"/><span data-i18n="modeBuilder">{t("modeBuilder")}</span></label>
                            </div>
                            <span class="meta" id="gen-meta"><span id="bytes">"0 B"</span>" "<span id="codec">"LF"</span></span>
                        </div>

                        <form id="compose" class="gen-body">
                            <div id="udp-override-bar" class="override-bar" hidden>
                                <label for="udp-to" data-i18n="udpOverrideLabel">{t("udpOverrideLabel")}</label>
                                <input id="udp-to" data-i18n-placeholder="udpOverridePlaceholder" placeholder=t("udpOverridePlaceholder") autocomplete="off" spellcheck="false"/>
                            </div>

                            <div id="dds-pub-topic-bar" class="override-bar" hidden>
                                <label for="dds-pub-topic" data-i18n="ddsPublishTopic">{t("ddsPublishTopic")}</label>
                                <select id="dds-pub-topic" class="sel grow" data-i18n-aria="ddsPublishTopic" aria-label=t("ddsPublishTopic")></select>
                            </div>

                            <div id="json-tools" class="json-tools" hidden>
                                <span id="json-valid" class="valid-pill">{t("jsonValid")}</span>
                                <button type="button" id="json-format" class="btn-soft compact" data-i18n="jsonFormat">{t("jsonFormat")}</button>
                                <button type="button" id="json-minify" class="btn-soft compact" data-i18n="jsonMinify">{t("jsonMinify")}</button>
                            </div>

                            <div id="dds-form-wrap" class="dds-form-wrap" hidden>
                                <div id="dds-form-head" class="dds-form-head">
                                    <span id="dds-schema-badge" class="schema-badge"></span>
                                    <button type="button" id="dds-reset-fields" class="btn-soft compact" data-i18n="ddsResetForm">{t("ddsResetForm")}</button>
                                </div>
                                <div id="dds-no-pub-note" class="dds-empty-guide" hidden>
                                    <p id="dds-no-pub-text" class="dds-note" data-i18n="ddsNoPublishTopics">{t("ddsNoPublishTopics")}</p>
                                    <div id="dds-no-pub-acts" class="dds-empty-acts" hidden>
                                        <button type="button" id="dds-guide-setup" class="btn-soft compact" data-i18n="ddsOpenSetupBtn">{t("ddsOpenSetupBtn")}</button>
                                        <button type="button" id="dds-guide-samples" class="btn-soft compact" data-i18n="ddsDocSampleBtn">{t("ddsDocSampleBtn")}</button>
                                    </div>
                                </div>
                                <div id="dds-fields" class="dds-fields-tree"></div>
                            </div>

                            <div id="hex-dual-wrap" class="hex-dual-wrap" hidden>
                                <div class="dual-col">
                                    <span class="dual-lbl" data-i18n="hexLabel">{t("hexLabel")}</span>
                                    <textarea id="hex-in" spellcheck="false" autocomplete="off" placeholder="02 31 36 54 0D 03"></textarea>
                                </div>
                                <div class="dual-col">
                                    <span class="dual-lbl" data-i18n="asciiLabel">{t("asciiLabel")}</span>
                                    <input id="ascii-in" spellcheck="false" autocomplete="off" data-i18n-placeholder="asciiPlaceholder" placeholder=t("asciiPlaceholder")/>
                                    <div id="ctrl-preview" class="ctrl-preview"></div>
                                </div>
                            </div>

                            <div id="builder-wrap" class="builder-wrap" hidden>
                                <div class="builder-add">
                                    <span class="strip-lbl" data-i18n="builderBlocks">{t("builderBlocks")}</span>
                                    <button type="button" class="btn-soft compact" data-badd="ctrl" data-i18n="builderAddCtrl">{t("builderAddCtrl")}</button>
                                    <button type="button" class="btn-soft compact" data-badd="hex" data-i18n="builderAddHex">{t("builderAddHex")}</button>
                                    <button type="button" class="btn-soft compact" data-badd="int" data-i18n="builderAddInt">{t("builderAddInt")}</button>
                                    <button type="button" class="btn-soft compact" data-badd="str" data-i18n="builderAddStr">{t("builderAddStr")}</button>
                                </div>
                                <ol id="builder-blocks" class="builder-blocks"></ol>
                                <div class="builder-preview" id="builder-preview"></div>
                            </div>

                            <div id="checksum-bar" class="checksum-bar" hidden>
                                <select id="ck-algo" class="sel">
                                    <option value="sum8">"Sum8"</option>
                                    <option value="sum16">"Sum16"</option>
                                    <option value="xor">"XOR (BCC)"</option>
                                    <option value="crc16m" selected>"CRC16-Modbus"</option>
                                    <option value="crc16c">"CRC16-CCITT"</option>
                                </select>
                                <span id="ck-val" class="ck-val">"00 00"</span>
                                <button type="button" id="ck-insert" class="btn-soft compact" data-i18n="checksumInsert">{t("checksumInsert")}</button>
                                <label class="ck-auto"><input type="checkbox" id="ck-auto"/><span data-i18n="checksumAuto">{t("checksumAuto")}</span></label>
                            </div>

                            <textarea id="message" name="message" data-i18n-aria="compose" aria-label=t("compose") placeholder=t("message") spellcheck="false" autocomplete="off"></textarea>
                            <p class="field-error" id="compose-error" hidden></p>

                            <div class="gen-actions">
                                <div class="repeat-inline">
                                    <span data-i18n="repeat">{t("repeat")}</span>
                                    <input id="interval" type="number" inputmode="numeric" min="20" step="10" value="1000" data-i18n-aria="interval" aria-label=t("interval") autocomplete="off"/>
                                    <span>"ms ×"</span>
                                    <input id="times" type="number" inputmode="numeric" min="0" step="1" value="0" data-i18n-aria="times" aria-label=t("times") autocomplete="off"/>
                                    <button type="button" id="repeat-go" class="btn-soft compact" disabled>{t("repeatStart")}</button>
                                    <span id="repeat-state" class="rep-state"></span>
                                </div>
                                <span id="send-hint" class="connect-hint" hidden></span>
                                <button id="send" class="btn-tx" type="submit" disabled>
                                    <span id="send-label">{t("send")}</span><span class="ico" inner_html=SEND></span>
                                </button>
                            </div>

                            <div id="recent-strip" class="recent-strip" hidden>
                                <span class="lbl" data-i18n="recent">{t("recent")}</span>
                                <ul id="recent-list" class="recent-chips"></ul>
                                <span id="recent-empty" class="recent-empty" hidden></span>
                                <button type="button" id="recent-clear" class="link-btn" data-i18n="forget" hidden>{t("forget")}</button>
                            </div>
                        </form>

                        <!-- TCP & UDP Scenario Builder (Completely hidden on DDS) -->
                        <div id="scenario-pane" class="sc-body" hidden>
                            <div class="sc-bar">
                                <div class="sc-identity">
                                    <select id="sc-select" class="sel"></select>
                                    <input id="sc-name" class="sc-name" spellcheck="false"/>
                                </div>
                                <div class="sc-controls">
                                    <button type="button" id="sc-run" disabled class="btn-tx compact" data-i18n="scenarioRun">{t("scenarioRun")}</button>
                                    <button type="button" id="sc-pause" class="btn-soft compact" hidden disabled>{t("scenarioPause")}</button>
                                    <button type="button" id="sc-stop" class="btn-soft compact danger" hidden disabled data-i18n="scenarioStop">{t("scenarioStop")}</button>
                                    <button type="button" id="sc-rec" class="btn-soft compact rec-btn" aria-pressed="false">{t("recNew")}</button>
                                    <button type="button" id="sc-append" class="btn-soft compact" data-i18n="recAppend">{t("recAppend")}</button>
                                    <button type="button" id="sc-save" class="btn-soft compact" data-i18n="scenarioSave">{t("scenarioSave")}</button>
                                    <div class="sc-menu-anchor">
                                        <button type="button" id="sc-menu-btn" class="btn-soft compact" aria-expanded="false">"⋯"</button>
                                        <div id="sc-menu" class="sc-menu" hidden>
                                            <button type="button" id="sc-export" data-i18n="scenarioExport">{t("scenarioExport")}</button>
                                            <label class="sc-menu-file"><span data-i18n="scenarioImport">{t("scenarioImport")}</span><input type="file" id="sc-import" accept=".json" hidden/></label>
                                        </div>
                                    </div>
                                </div>
                                <span id="run-hint" class="connect-hint" hidden></span>
                                <span id="sc-summary" class="sc-summary">{t("scenarioReady")}</span>
                            </div>

                            <ol id="sc-steps" class="sc-steps"></ol>

                            <div class="sc-addbar">
                                <button type="button" class="sc-add-btn" data-add="send"></button>
                                <button type="button" class="sc-add-btn" data-add="delay"></button>
                                <button type="button" class="sc-add-btn" data-add="expect"></button>
                                <button type="button" class="sc-add-btn" data-add="loop"></button>
                            </div>
                        </div>
                    </section>

                    <div id="split-h" class="split-h" role="separator" aria-orientation="horizontal" tabindex="0"></div>

                    <section id="inspector" class="insp-pane">
                        <!-- TCP/UDP Packet Inspector -->
                        <div id="insp-bytes-wrap" class="insp-mode-wrap">
                            <div class="pane-head">
                                <h3 data-i18n="inspectorTitle">{t("inspectorTitle")}</h3>
                                <span class="meta" id="insp-meta"></span>
                                <button type="button" id="insp-copy-text" class="btn-soft compact" data-i18n="copyText" disabled>{t("copyText")}</button>
                                <button type="button" id="insp-copy-hex" class="btn-soft compact" data-i18n="copyHex" disabled>{t("copyHex")}</button>
                                <button type="button" id="insp-load" class="btn-soft compact" data-i18n="loadToSender" disabled>{t("loadToSender")}</button>
                            </div>
                            <div class="insp-body" id="insp-body">
                                <p class="insp-empty">{t("inspectorEmpty")}</p>
                            </div>
                        </div>

                        <!-- DDS Sample Detail Inspector (Zero HEX, Zero Packet Dissector) -->
                        <div id="insp-dds-wrap" class="insp-mode-wrap" hidden>
                            <div class="pane-head">
                                <h3 data-i18n="ddsDetailTitle">{t("ddsDetailTitle")}</h3>
                                <span class="meta" id="dds-detail-meta"></span>
                                <button type="button" id="dds-copy-json" class="btn-soft compact" data-i18n="copyJson" disabled>{t("copyJson")}</button>
                                <button type="button" id="dds-load-pub" class="btn-soft compact" data-i18n="loadToPublisher" disabled>{t("loadToPublisher")}</button>
                            </div>
                            <div class="insp-body" id="dds-detail-body">
                                <p class="insp-empty">{t("ddsDetailEmpty")}</p>
                            </div>
                        </div>
                    </section>
                </aside>
            </main>

            <footer class="statusbar">
                <span><b id="sb-proto">{t("tcpHelp")}</b></span>
                <span id="sb-field" class="sb-field"></span>
                <span id="sb-shortcuts" class="right"></span>
            </footer>
        </div>

        <!-- Samples Drawer: opened on demand only; protocol-specific scenarios -->
        <aside id="samples-drawer" class="side-drawer" role="dialog" aria-labelledby="samples-title" hidden>
            <div class="drawer-head">
                <strong id="samples-title" data-i18n="samplesTitle">{t("samplesTitle")}</strong>
                <span id="samples-proto" class="tag-soft"></span>
                <button type="button" id="samples-close" class="tour-x" data-i18n-aria="samplesClose" aria-label=t("samplesClose") inner_html=CLOSE></button>
            </div>
            <div class="drawer-body">
                <div id="samples-list" class="samples-list"></div>
                <div id="samples-docs" class="drawer-sec" hidden>
                    <h4 data-i18n="samplesGroupDocs">{t("samplesGroupDocs")}</h4>
                    <div class="dds-doc-quick">
                        <button type="button" class="chip" data-dds-docs="sensor_topics.xml,sensor_qos.xml" data-i18n="sample_dds-sensor_name">{t("sample_dds-sensor_name")}</button>
                        <button type="button" class="chip" data-dds-docs="robot_topics.xml,robot_qos.xml" data-i18n="sample_dds-robot_name">{t("sample_dds-robot_name")}</button>
                        <button type="button" class="chip" data-dds-docs="horai_sample.idl">"horai_sample.idl"</button>
                    </div>
                </div>
            </div>
        </aside>
        <div id="drawer-scrim" class="drawer-scrim" hidden></div>

        <!-- Token of a server that other computers can reach -->
        <div id="login-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="login-title" hidden>
            <form id="login-form" class="modal-card">
                <div class="modal-head">
                    <strong id="login-title" data-i18n="loginTitle">{t("loginTitle")}</strong>
                </div>
                <p class="modal-desc" data-i18n="loginBody">{t("loginBody")}</p>
                <input type="password" id="login-token" autocomplete="current-password" required data-i18n-aria="loginToken" aria-label=t("loginToken") data-i18n-placeholder="loginToken" placeholder=t("loginToken")/>
                <p id="login-error" class="modal-error" role="alert" hidden></p>
                <div class="modal-foot">
                    <button type="submit" id="login-submit" class="btn-tx" data-i18n="loginSubmit">{t("loginSubmit")}</button>
                </div>
            </form>
        </div>

        <!-- UDP Real-Network Broadcast Confirmation Modal -->
        <div id="broadcast-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="bc-modal-title" hidden>
            <div class="modal-card">
                <div class="modal-head">
                    <strong id="bc-modal-title" data-i18n="broadcastConfirmTitle">{t("broadcastConfirmTitle")}</strong>
                    <button type="button" id="bc-confirm-close" class="tour-x" data-i18n-aria="dismiss" aria-label=t("dismiss") inner_html=CLOSE></button>
                </div>
                <p class="modal-desc" data-i18n="broadcastConfirmBody">{t("broadcastConfirmBody")}</p>
                <dl class="modal-kv">
                    <dt data-i18n="broadcastConfirmAdapter">{t("broadcastConfirmAdapter")}</dt><dd id="bc-confirm-adapter"></dd>
                    <dt data-i18n="broadcastConfirmTarget">{t("broadcastConfirmTarget")}</dt><dd id="bc-confirm-target"></dd>
                    <dt data-i18n="broadcastConfirmBind">{t("broadcastConfirmBind")}</dt><dd id="bc-confirm-bind"></dd>
                </dl>
                <div class="modal-foot">
                    <button type="button" id="bc-confirm-cancel" class="btn-soft" data-i18n="broadcastConfirmCancel">{t("broadcastConfirmCancel")}</button>
                    <button type="button" id="bc-confirm-loopback" class="btn-soft" data-i18n="broadcastConfirmUseLoopback">{t("broadcastConfirmUseLoopback")}</button>
                    <button type="button" id="bc-confirm-proceed" class="btn-tx" data-i18n="broadcastConfirmProceed">{t("broadcastConfirmProceed")}</button>
                </div>
            </div>
        </div>

        <!-- Connection Mode & Multi-Environment Network Setup Modal (2-Tier: Cards + Collapsible Advanced) -->
        <div id="env-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="env-modal-title" hidden>
            <form id="env-form" class="modal-card modal-wide env-modal-card" novalidate>
                <div class="modal-head">
                    <strong id="env-modal-title" data-i18n="envModalTitle">{t("envModalTitle")}</strong>
                    <span id="env-detected-pill" class="tag-soft"></span>
                    <button type="button" id="env-modal-close" class="tour-x" data-i18n-aria="dismiss" aria-label=t("dismiss") inner_html=CLOSE></button>
                </div>
                <p class="modal-desc" data-i18n="envModalDesc">{t("envModalDesc")}</p>
                <div id="env-overrides-banner" class="env-overrides" hidden></div>

                <input type="hidden" id="env-mode-select" value="local"/>
                <div class="env-mode-cards" id="env-mode-cards" role="radiogroup" data-i18n-aria="envModeLabel" aria-label=t("envModeLabel")>
                    <button type="button" class="env-mode-card active" data-env-mode="local" role="radio" aria-checked="true">
                        <div class="env-card-top">
                            <strong data-i18n="envCardLocalTitle">{t("envCardLocalTitle")}</strong>
                            <span class="env-card-tag">"127.0.0.1"</span>
                        </div>
                        <span class="env-card-desc" data-i18n="envCardLocalDesc">{t("envCardLocalDesc")}</span>
                    </button>
                    <button type="button" class="env-mode-card" data-env-mode="lan" role="radio" aria-checked="false">
                        <div class="env-card-top">
                            <strong data-i18n="envCardLanTitle">{t("envCardLanTitle")}</strong>
                            <span class="env-card-tag">"LAN · Multicast"</span>
                        </div>
                        <span class="env-card-desc" data-i18n="envCardLanDesc">{t("envCardLanDesc")}</span>
                    </button>
                    <button type="button" class="env-mode-card" data-env-mode="docker" role="radio" aria-checked="false">
                        <div class="env-card-top">
                            <strong data-i18n="envCardDockerTitle">{t("envCardDockerTitle")}</strong>
                            <span class="env-card-tag">"Bridge / Host"</span>
                        </div>
                        <span class="env-card-desc" data-i18n="envCardDockerDesc">{t("envCardDockerDesc")}</span>
                    </button>
                    <button type="button" class="env-mode-card" data-env-mode="kubernetes" role="radio" aria-checked="false">
                        <div class="env-card-top">
                            <strong data-i18n="envCardK8sTitle">{t("envCardK8sTitle")}</strong>
                            <span class="env-card-tag">"Pod · Headless DNS"</span>
                        </div>
                        <span class="env-card-desc" data-i18n="envCardK8sDesc">{t("envCardK8sDesc")}</span>
                    </button>
                </div>

                <details id="env-adv-fold" class="adv-fold env-adv-fold">
                    <summary>
                        <span data-i18n="envAdvToggle">{t("envAdvToggle")}</span>
                        <span id="env-adv-summary" class="adv-sum"></span>
                    </summary>

                    <div class="env-grid">
                        <label class="env-field" data-env-field="environment">
                            <span class="env-field-lbl"><span data-i18n="envTargetLabel">{t("envTargetLabel")}</span></span>
                            <select id="env-target-select" class="sel">
                                <option value="linux">"Linux"</option>
                                <option value="windows">"Windows"</option>
                                <option value="macos">"macOS"</option>
                                <option value="docker">"Docker"</option>
                                <option value="kubernetes">"Kubernetes"</option>
                            </select>
                        </label>
                        <label class="env-field" data-env-field="network.interface">
                            <span class="env-field-lbl"><span data-i18n="envInterface">{t("envInterface")}</span></span>
                            <input id="env-interface" list="env-interface-list" data-i18n-placeholder="envInterfacePlaceholder" placeholder=t("envInterfacePlaceholder") autocomplete="off" spellcheck="false"/>
                            <datalist id="env-interface-list"></datalist>
                        </label>
                        <label class="env-field" data-env-field="network.bind_host">
                            <span class="env-field-lbl"><span data-i18n="envBindHost">{t("envBindHost")}</span></span>
                            <input id="env-bind-host" value="127.0.0.1" autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.bind_port">
                            <span class="env-field-lbl"><span data-i18n="envBindPort">{t("envBindPort")}</span></span>
                            <input id="env-bind-port" type="number" min="0" max="65535" value="0"/>
                        </label>
                        <label class="env-field" data-env-field="network.advertised_address">
                            <span class="env-field-lbl"><span data-i18n="envAdvertisedAddr">{t("envAdvertisedAddr")}</span></span>
                            <input id="env-advertised-addr" data-i18n-placeholder="envAdvertisedPlaceholder" placeholder=t("envAdvertisedPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.multicast_group">
                            <span class="env-field-lbl"><span data-i18n="envMulticastGroup">{t("envMulticastGroup")}</span></span>
                            <input id="env-multicast-group" value="239.255.0.1" data-i18n-placeholder="envMulticastGroupPlaceholder" placeholder=t("envMulticastGroupPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.dds_discovery">
                            <span class="env-field-lbl"><span data-i18n="envDdsDiscovery">{t("envDdsDiscovery")}</span></span>
                            <select id="env-dds-discovery" class="sel">
                                <option value="local_only" data-i18n="envDdsDiscLocal">{t("envDdsDiscLocal")}</option>
                                <option value="auto" data-i18n="envDdsDiscAuto">{t("envDdsDiscAuto")}</option>
                                <option value="multicast" data-i18n="envDdsDiscMulticast">{t("envDdsDiscMulticast")}</option>
                                <option value="unicast" data-i18n="envDdsDiscUnicast">{t("envDdsDiscUnicast")}</option>
                            </select>
                        </label>
                        <label class="env-field" data-env-field="network.dds_data_port">
                            <span class="env-field-lbl"><span data-i18n="envDdsDataPort">{t("envDdsDataPort")}</span></span>
                            <input id="env-dds-data-port" type="number" min="0" max="65535" data-i18n-placeholder="envDdsDataPortPlaceholder" placeholder=t("envDdsDataPortPlaceholder")/>
                        </label>
                        <label class="env-field" data-env-field="network.mtu">
                            <span class="env-field-lbl"><span data-i18n="envMtu">{t("envMtu")}</span></span>
                            <input id="env-mtu" type="number" min="576" max="9000" data-i18n-placeholder="envMtuPlaceholder" placeholder=t("envMtuPlaceholder")/>
                        </label>
                        <label class="env-field env-span-2" data-env-field="network.unicast_peers">
                            <span class="env-field-lbl"><span data-i18n="envUnicastPeers">{t("envUnicastPeers")}</span></span>
                            <input id="env-unicast-peers" data-i18n-placeholder="envUnicastPeersPlaceholder" placeholder=t("envUnicastPeersPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-check env-span-2" data-env-field="network.multicast_enabled">
                            <input type="checkbox" id="env-multicast-enabled" checked/>
                            <span class="env-field-lbl"><span data-i18n="envMulticastEnabled">{t("envMulticastEnabled")}</span></span>
                        </label>
                    </div>

                    <div id="env-docker-sec" class="env-grid env-subsec" hidden>
                        <label class="env-field env-span-2" data-env-field="network.docker_network_mode">
                            <span class="env-field-lbl"><span data-i18n="envDockerNetMode">{t("envDockerNetMode")}</span></span>
                            <select id="env-docker-network" class="sel">
                                <option value="bridge" data-i18n="envDockerBridge">{t("envDockerBridge")}</option>
                                <option value="host" data-i18n="envDockerHost">{t("envDockerHost")}</option>
                                <option value="ovs" data-i18n="envDockerOvs">{t("envDockerOvs")}</option>
                                <option value="macvlan" data-i18n="envDockerMacvlan">{t("envDockerMacvlan")}</option>
                            </select>
                        </label>
                    </div>

                    <div id="env-k8s-sec" class="env-grid env-subsec" hidden>
                        <label class="env-field" data-env-field="network.k8s_namespace">
                            <span class="env-field-lbl"><span data-i18n="envK8sNamespace">{t("envK8sNamespace")}</span></span>
                            <input id="env-k8s-namespace" data-i18n-placeholder="envK8sNamespacePlaceholder" placeholder=t("envK8sNamespacePlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.k8s_pod_ip">
                            <span class="env-field-lbl"><span data-i18n="envK8sPodIp">{t("envK8sPodIp")}</span></span>
                            <input id="env-k8s-pod-ip" data-i18n-placeholder="envK8sPodIpPlaceholder" placeholder=t("envK8sPodIpPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.k8s_service_dns">
                            <span class="env-field-lbl"><span data-i18n="envK8sServiceDns">{t("envK8sServiceDns")}</span></span>
                            <input id="env-k8s-service-dns" data-i18n-placeholder="envK8sServiceDnsPlaceholder" placeholder=t("envK8sServiceDnsPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                        <label class="env-field" data-env-field="network.k8s_multus_network">
                            <span class="env-field-lbl"><span data-i18n="envK8sMultusNet">{t("envK8sMultusNet")}</span></span>
                            <input id="env-k8s-multus-network" data-i18n-placeholder="envK8sMultusNetPlaceholder" placeholder=t("envK8sMultusNetPlaceholder") autocomplete="off" spellcheck="false"/>
                        </label>
                    </div>
                </details>

                <p id="env-modal-error" class="field-error" hidden></p>

                <div class="modal-foot">
                    <button type="button" id="env-later-btn" class="btn-soft" data-i18n="envLaterBtn">{t("envLaterBtn")}</button>
                    <button type="submit" id="env-save-btn" class="btn-tx" data-i18n="envSaveBtn">{t("envSaveBtn")}</button>
                </div>
            </form>
        </div>

        <div id="env-toast" class="env-toast" role="status" aria-live="polite" hidden></div>

        <!-- Unified Tutorial & Help Modal (First-Visit & Help Button) -->
        <div id="tut-welcome-modal" class="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="tut-welcome-title" hidden>
            <div class="modal-card modal-wide">
                <div class="modal-head">
                    <strong id="tut-welcome-title" data-i18n="tutWelcomeTitle">{t("tutWelcomeTitle")}</strong>
                    <div class="dds-cat-tabs" role="tablist">
                        <button type="button" id="tut-tab-tour" class="cat-tab active" role="tab" aria-selected="true" data-i18n="tutTabTour">{t("tutTabTour")}</button>
                        <button type="button" id="tut-tab-ref" class="cat-tab" role="tab" aria-selected="false" data-i18n="tutTabRef">{t("tutTabRef")}</button>
                    </div>
                    <button type="button" id="tut-welcome-close" class="tour-x" data-i18n-aria="dismiss" aria-label=t("dismiss") inner_html=CLOSE></button>
                </div>
                <div id="tut-pane-tour" class="tut-pane">
                    <div id="tut-env-bar" class="tut-env-bar">
                        <span id="tut-env-summary"></span>
                        <button type="button" id="tut-env-change" class="btn-soft compact" data-i18n="tutEnvChangeBtn">{t("tutEnvChangeBtn")}</button>
                    </div>
                    <p class="modal-desc" data-i18n="tutWelcomeDesc">{t("tutWelcomeDesc")}</p>
                    <div class="tut-pick-grid">
                        <button type="button" class="tut-pick-card" data-tut-pick="tcp">
                            <div class="tut-pick-top"><strong>"TCP"</strong><span id="tut-done-tcp" class="tag-ok" data-i18n="tutDoneTag" hidden>{t("tutDoneTag")}</span></div>
                            <span data-i18n="tutWelcomeTcpDesc">{t("tutWelcomeTcpDesc")}</span>
                        </button>
                        <button type="button" class="tut-pick-card" data-tut-pick="udp">
                            <div class="tut-pick-top"><strong>"UDP"</strong><span id="tut-done-udp" class="tag-ok" data-i18n="tutDoneTag" hidden>{t("tutDoneTag")}</span></div>
                            <span data-i18n="tutWelcomeUdpDesc">{t("tutWelcomeUdpDesc")}</span>
                        </button>
                        <button type="button" class="tut-pick-card" data-tut-pick="dds">
                            <div class="tut-pick-top"><strong>"DDS"</strong><span id="tut-done-dds" class="tag-ok" data-i18n="tutDoneTag" hidden>{t("tutDoneTag")}</span></div>
                            <span data-i18n="tutWelcomeDdsDesc">{t("tutWelcomeDdsDesc")}</span>
                        </button>
                    </div>
                </div>
                <div id="tut-pane-ref" class="tut-pane tut-ref" hidden>
                    <dl class="tut-ref-list">
                        <dt data-i18n="tutRefKeysTitle">{t("tutRefKeysTitle")}</dt>
                        <dd data-i18n="tutRefKeysBody">{t("tutRefKeysBody")}</dd>
                        <dt data-i18n="tutRefNetTitle">{t("tutRefNetTitle")}</dt>
                        <dd data-i18n="tutRefNetBody">{t("tutRefNetBody")}</dd>
                        <dt data-i18n="tutRefDdsTitle">{t("tutRefDdsTitle")}</dt>
                        <dd data-i18n="tutRefDdsBody">{t("tutRefDdsBody")}</dd>
                        <dt data-i18n="tutRefScenarioTitle">{t("tutRefScenarioTitle")}</dt>
                        <dd data-i18n="tutRefScenarioBody">{t("tutRefScenarioBody")}</dd>
                        <dt data-i18n="tutRefSamplesTitle">{t("tutRefSamplesTitle")}</dt>
                        <dd data-i18n="tutRefSamplesBody">{t("tutRefSamplesBody")}</dd>
                    </dl>
                </div>
                <div class="modal-foot">
                    <button type="button" id="tut-welcome-skip" class="btn-soft" data-i18n="tutWelcomeSkip">{t("tutWelcomeSkip")}</button>
                </div>
            </div>
        </div>

        <!-- Interactive Spotlight Tutorial Walkthrough -->
        <div id="tour-layer" class="tour-layer" role="dialog" aria-modal="false" aria-labelledby="tour-title" hidden>
            <div id="tour-spot" class="tour-spot"></div>
            <div id="tour-card" class="tour-card">
                <div class="tour-head">
                    <span id="tour-step-badge" class="tour-badge"></span>
                    <strong id="tour-title"></strong>
                    <button type="button" id="tour-close" class="tour-x" data-i18n-aria="dismiss" aria-label=t("dismiss") inner_html=CLOSE></button>
                </div>
                <p id="tour-desc" class="tour-desc"></p>
                <div id="tour-verify" class="tour-verify" hidden></div>
                <div class="tour-foot">
                    <button type="button" id="tour-skip" class="btn-soft compact" data-i18n="tutSkip">{t("tutSkip")}</button>
                    <div class="tour-nav">
                        <button type="button" id="tour-action" class="btn-soft compact on" hidden></button>
                        <button type="button" id="tour-prev" class="btn-soft compact" data-i18n="tutPrev">{t("tutPrev")}</button>
                        <button type="button" id="tour-next" class="btn-tx compact" data-i18n="tutNext">{t("tutNext")}</button>
                    </div>
                </div>
            </div>
        </div>
        </body>
        </html>
    }.to_html()
}
