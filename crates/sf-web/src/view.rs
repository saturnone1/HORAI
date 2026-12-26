use leptos::prelude::*;

const KO: &str = include_str!("ko.json");

#[component]
fn Field(name: &'static str, label: String, value: &'static str) -> impl IntoView {
    view! {<label>{label}<input name=name value=value required autocomplete="off" spellcheck="false"/></label>}
}

pub fn page() -> String {
    let messages: std::collections::HashMap<&str, &str> = serde_json::from_str(KO).unwrap();
    let t = |key: &str| messages[key].to_owned();
    let dds = cfg!(feature = "connext");
    view!{
        <!DOCTYPE html>
        <html lang="ko">
        <head>
            <meta charset="utf-8"/>
            <meta name="viewport" content="width=device-width, initial-scale=1"/>
            <title>{format!("Signal Forge · {}", t("workspace"))}</title>
            <link rel="stylesheet" href="/style.css"/>
            <script defer src="/session.js"></script>
        </head>
        <body data-dds=dds.to_string() data-labels=KO>
        <header><div class="bar">
            <svg viewBox="0 0 36 36" aria-hidden="true"><rect width="36" height="36" rx="9"/><path d="M5 19H11L15 8L21 28L25 16H31"/></svg>
            <strong>"Signal Forge"</strong><span>{t("workspace")}</span>
            <output id="status" role="status">{t("idle")}</output>
        </div></header>
        <main>
        <section class="setup">
            <h2>{t("settings")}</h2>
            <form id="setup">
            <fieldset id="profile">
                <legend>{t("transport")}</legend>
                <div class="switch">
                    <label><input type="radio" name="transport" value="tcp" checked/>"TCP"</label>
                    <label><input type="radio" name="transport" value="udp"/>"UDP"</label>
                    <label><input type="radio" name="transport" value="dds"/>"DDS"</label>
                </div>
                <fieldset id="network">
                    <Field name="target" label=t("target") value="127.0.0.1:9000"/>
                    <fieldset id="udp" hidden disabled>
                        <Field name="bind" label=t("bind") value="127.0.0.1:0"/>
                    </fieldset>
                    <p id="hint">{t("tcpHelp")}</p>
                </fieldset>
                <fieldset id="dds" hidden disabled>
                    <Field name="xml" label=t("xmlLabel") value="app.xml"/>
                    <Field name="participant" label=t("participant") value="App::Node"/>
                    <Field name="writer" label=t("writer") value="P::W"/>
                    <Field name="reader" label=t("reader") value="S::R"/>
                    <p>{t("ddsHelp")}</p>
                    {(!dds).then(||view!{<p class="note">{t("disabled")}</p>})}
                </fieldset>
            </fieldset>
            <button id="connect">{t("connect")}</button>
            </form>
        </section>
        <section class="compose">
            <div class="heading"><h2>{t("compose")}</h2><span id="codec">"UTF-8 / LF"</span></div>
            <form id="compose">
                <textarea id="message" aria-label=t("compose") placeholder=t("message") required spellcheck="false"></textarea>
                <footer><span>{t("sent")} <b id="sent">"0"</b></span>
                <button id="send" disabled>{t("send")}<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 4L21 12L3 20L6 12ZM6 12H20"/></svg></button></footer>
            </form>
        </section>
        <div id="error" role="alert" hidden></div>
        <section class="log">
            <div class="heading"><h2>{t("log")} <b id="received">"0"</b></h2><span>{t("limit")}</span></div>
            <div class="scroll">
                <table><thead><tr><th>"#"</th><th>{t("time")}</th><th>{t("source")}</th><th>{t("body")}</th></tr></thead>
                <tbody id="rows"></tbody></table>
                <p id="empty">{t("empty")}</p>
            </div>
        </section>
        </main></body></html>
    }.to_html()
}
