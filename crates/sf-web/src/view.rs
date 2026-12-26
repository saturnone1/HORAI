use leptos::prelude::*;

const KO: &str = include_str!("ko.json");

// One stroke weight (1.75) and one 24px grid for every icon.
const CHEVRON: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>"#;
const SEND: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 12l16-8-6 16-3-7z"/></svg>"#;
const TRASH: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 7h14M10 7V5h4v2M7 7l1 12h8l1-12"/></svg>"#;
const SEARCH: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="6"/><path d="M16 16l4 4"/></svg>"#;
const DOWN: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5v14M6 13l6 6 6-6"/></svg>"#;
const INBOX: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 13l2-7h12l2 7M4 13v5h16v-5M4 13h5l1 2h4l1-2h5"/></svg>"#;
const CLOSE: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;
const SUN: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M18.4 5.6L17 7M7 17l-1.4 1.4"/></svg>"#;
const PAUSE: &str =
    r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8 5v14M16 5v14"/></svg>"#;
const EXPORT: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4v11M7 10l5 5 5-5M5 19h14"/></svg>"#;
const REPEAT: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 12a6 6 0 016-6h8M15 3l3 3-3 3M20 12a6 6 0 01-6 6H6M9 21l-3-3 3-3"/></svg>"#;
const LOGO: &str = r#"<svg viewBox="0 0 36 36" aria-hidden="true"><rect width="36" height="36" rx="9"/><path d="M5 19H11L15 8L21 28L25 16H31"/></svg>"#;

#[component]
fn Field(name: &'static str, label: String, value: &'static str) -> impl IntoView {
    view! {<label class="field"><span>{label}</span><input name=name value=value required autocomplete="off" spellcheck="false"/></label>}
}

#[component]
fn Filter(value: &'static str, label: String, checked: bool) -> impl IntoView {
    view! {<label><input type="radio" name="filter" value=value checked=checked/><span>{label}<b id=format!("count-{value}")>"0"</b></span></label>}
}

pub fn page() -> String {
    let messages: std::collections::HashMap<&str, &str> = serde_json::from_str(KO).unwrap();
    let t = |key: &str| messages[key].to_owned();
    let dds = cfg!(feature = "connext");
    view! {
        <!DOCTYPE html>
        <html lang="ko">
        <head>
            <meta charset="utf-8"/>
            <meta name="viewport" content="width=device-width, initial-scale=1"/>
            <title>{format!("Signal Forge · {}", t("workspace"))}</title>
            <meta name="color-scheme" content="light dark"/>
            <meta name="theme-color" content="#0f2238"/>
            <script src="/theme.js"></script>
            <link rel="stylesheet" href="/style.css"/>
            <script defer src="/session.js"></script>
        </head>
        <body data-dds=dds.to_string() data-labels=KO>
        <a class="skip" href="#bench">{t("skip")}</a>
        <header><div class="bar">
            <span class="logo" inner_html=LOGO></span>
            <strong translate="no">"Signal Forge"</strong><span class="product">{t("workspace")}</span>
            <output id="status" role="status" aria-live="polite"><i></i><span id="status-text">{t("idle")}</span></output>
            <button type="button" id="theme" class="icon" title=t("theme") aria-label=t("theme") inner_html=SUN></button>
        </div></header>
        <div id="stats" role="group" aria-label=t("workspace")><div class="in">
            <div><span>{t("statTx")}</span><b id="st-tx">"0"</b><small id="st-txb">"0 B"</small></div>
            <div><span>{t("statRx")}</span><b id="st-rx">"0"</b><small id="st-rxb">"0 B"</small></div>
            <div><span>{t("statRate")}</span><b id="st-rate">"0"</b><small>{t("unitRate")}</small></div>
            <div><span>{t("statUptime")}</span><b id="st-up">"–"</b></div>
            <p class="help">{t("shortcuts")}</p>
        </div></div>
        <div id="error" role="alert" hidden>
            <span id="error-text"></span>
            <button type="button" id="error-close" title=t("dismiss") aria-label=t("dismiss") inner_html=CLOSE></button>
        </div>
        <main id="bench" tabindex="-1">
        <aside id="side">
            <details class="panel" id="conn" open>
                <summary title=t("toggleHint")>
                    <span class="chev" inner_html=CHEVRON></span>
                    <h2>{t("settings")}</h2>
                    <span id="summary"></span>
                    <span class="toggle"><span class="when-open">{t("collapse")}</span><span class="when-closed">{t("expand")}</span></span>
                </summary>
                <form id="setup">
                <fieldset id="profile">
                    <legend>{t("transport")}</legend>
                    <div class="switch">
                        <label><input type="radio" name="transport" value="tcp" checked/><span>"TCP"</span></label>
                        <label><input type="radio" name="transport" value="udp"/><span>"UDP"</span></label>
                        <label><input type="radio" name="transport" value="dds"/><span>"DDS"</span></label>
                    </div>
                    <fieldset id="network">
                        <Field name="target" label=t("target") value="127.0.0.1:9000"/>
                        <fieldset id="udp" hidden disabled>
                            <Field name="bind" label=t("bind") value="127.0.0.1:0"/>
                        </fieldset>
                        <p class="help" id="hint">{t("tcpHelp")}</p>
                    </fieldset>
                    <fieldset id="dds" hidden disabled>
                        <Field name="xml" label=t("xmlLabel") value="app.xml"/>
                        <Field name="participant" label=t("participant") value="App::Node"/>
                        <Field name="writer" label=t("writer") value="P::W"/>
                        <Field name="reader" label=t("reader") value="S::R"/>
                        <p class="help">{t("ddsHelp")}</p>
                        {(!dds).then(||view!{<p class="note">{t("disabled")}</p>})}
                    </fieldset>
                </fieldset>
                <div id="saved-box" hidden><p class="sub">{t("saved")}<small>{t("savedHint")}</small></p><div id="saved"></div></div>
                <p class="help locked" id="locked" hidden>{t("lockedHint")}</p>
                <button id="connect" class="primary">{t("connect")}</button>
                </form>
            </details>
            <section class="panel" id="composer">
                <div class="head"><h2>{t("compose")}</h2><span class="tag" id="codec">"UTF-8 / LF"</span>
                    <div class="switch small" id="modes" role="radiogroup" aria-label=t("compose")>
                        <label><input type="radio" name="mode" value="text" checked/><span>{t("modeText")}</span></label>
                        <label><input type="radio" name="mode" value="hex"/><span>{t("modeHex")}</span></label>
                    </div>
                </div>
                <form id="compose">
                    <textarea id="message" name="message" aria-label=t("compose") placeholder=t("message") required spellcheck="false" autocomplete="off" rows="5"></textarea>
                    <p class="field-error" id="compose-error" hidden></p>
                    <footer>
                        <span class="help"><span id="bytes">"0 B"</span>" · "<kbd>"Ctrl"</kbd>"+"<kbd>"Enter"</kbd></span>
                        <button id="send" class="primary" disabled>{t("send")}<span inner_html=SEND></span></button>
                    </footer>
                </form>
                <details class="sub-panel" id="repeat">
                    <summary title=t("toggleHint")><span class="chev" inner_html=CHEVRON></span><span class="ico" inner_html=REPEAT></span>{t("repeat")}<span class="grow"></span><span id="repeat-state"></span><span class="toggle"><span class="when-open">{t("collapse")}</span><span class="when-closed">{t("expand")}</span></span></summary>
                    <div class="repeat-body">
                        <label class="field"><span>{t("interval")}</span><input id="interval" type="number" inputmode="numeric" min="20" step="10" value="1000" autocomplete="off"/></label>
                        <label class="field"><span>{t("times")}</span><input id="times" type="number" inputmode="numeric" min="0" step="1" value="0" autocomplete="off"/></label>
                        <button type="button" id="repeat-go" class="quiet strong" disabled>{t("repeatStart")}</button>
                        <p class="help wide">{t("repeatHelp")}</p>
                    </div>
                </details>
                <div class="recent">
                    <p class="sub">{t("recent")}<button type="button" id="recent-clear" class="link" hidden>{t("forget")}</button></p>
                    <ul id="recent-list"></ul>
                    <p class="help" id="recent-empty">{t("recentEmpty")}</p>
                </div>
            </section>
        </aside>
        <div id="split" role="separator" aria-orientation="vertical" tabindex="0" title=t("splitHint") aria-label=t("splitHint")><i></i></div>
        <section class="panel" id="logpane">
            <div class="head"><h2>{t("log")}</h2><span class="tag" id="total">"0"</span><span class="tag faint">{t("limit")}</span>
                <span class="tools">
                <label class="search"><span inner_html=SEARCH></span><input id="query" type="search" placeholder=t("search") aria-label=t("search") autocomplete="off" spellcheck="false"/></label>
                </span>
            </div>
            <div class="bar2">
                <div class="filters" role="radiogroup" aria-label=t("filter")>
                    <Filter value="all" label=t("filterAll") checked=true/>
                    <Filter value="rx" label=t("filterRx") checked=false/>
                    <Filter value="tx" label=t("filterTx") checked=false/>
                </div>
                <div class="switch small" id="views" role="radiogroup" aria-label=t("view")>
                    <label><input type="radio" name="view" value="text" checked/><span>{t("viewText")}</span></label>
                    <label><input type="radio" name="view" value="hex"/><span>{t("viewHex")}</span></label>
                </div>
                <button type="button" id="pause" class="quiet" title=t("pauseHint") aria-pressed="false"><span inner_html=PAUSE></span><span id="pause-text">{t("pause")}</span></button>
                <button type="button" id="export" class="quiet" title=t("exportHint") disabled><span inner_html=EXPORT></span>{t("export")}</button>
                <button type="button" id="clear" class="quiet danger" title=t("clearHint") disabled><span inner_html=TRASH></span>{t("clear")}</button>
            </div>
            <div class="cols" aria-hidden="true"><span>{t("colDir")}</span><span>{t("colTime")}</span><span>{t("colPeer")}</span><span>{t("colSize")}</span><span>{t("colBody")}</span></div>
            <div class="scroll" id="scroll">
                <ul id="rows"></ul>
                <div id="empty"><span inner_html=INBOX></span><strong id="empty-title">{t("emptyIdleTitle")}</strong><p id="empty-body">{t("emptyIdleBody")}</p></div>
                <button type="button" id="jump" hidden><span inner_html=DOWN></span><span id="jump-text"></span></button>
            </div>
        </section>
        </main></body></html>
    }.to_html()
}
