use leptos::prelude::*;

const KO: &str = include_str!("ko.json");

const LOGO: &str = r#"<svg viewBox="0 0 32 32" aria-hidden="true"><path d="M16 5.5 A10.5 10.5 0 0 1 25.1 10.75" stroke="currentColor" stroke-width="2.5"/><path d="M25.1 21.25 A10.5 10.5 0 0 1 16 26.5" stroke="currentColor" stroke-width="2.5"/><path d="M6.9 21.25 A10.5 10.5 0 0 1 6.9 10.75" stroke="var(--rx)" stroke-width="2.5"/><path d="M9.5 16 H13 L15 11.5 L17.5 20.5 L19.5 16 H22.5" stroke="var(--ink)" stroke-width="2.2"/></svg>"#;
const SUN: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M18.4 5.6L17 7M7 17l-1.4 1.4"/></svg>"#;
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
const SLIDERS: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M4 17h16M9 7v0M15 17v0"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="17" r="2"/></svg>"#;
const HELP: &str = r#"<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M9.5 9.5a2.5 2.5 0 014.3 1.7c0 1.5-2 2-2 3.3M12 17.5h.01"/></svg>"#;

#[component]
fn DrawerField(name: &'static str, label: String, value: &'static str) -> impl IntoView {
    view! {
        <label class="tf">
            <span>{label}</span>
            <input name=name value=value required autocomplete="off" spellcheck="false"/>
        </label>
    }
}

#[component]
fn Filter(value: &'static str, label: String, checked: bool) -> impl IntoView {
    view! {
        <label>
            <input type="radio" name="filter" value=value checked=checked/>
            <span>{label}<b id=format!("count-{value}")>"0"</b></span>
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
            <title>{format!("HORAI — {}", t("workspace"))}</title>
            <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>
            <meta name="color-scheme" content="dark light"/>
            <meta name="theme-color" content="#0d0f12"/>
            <script src="/theme.js"></script>
            <link rel="stylesheet" href="/style.css"/>
            <script defer src="/session.js"></script>
        </head>
        <body data-dds="true" data-dds-connext=dds_connext.to_string() data-labels=KO>
        <a class="skip" href="#bench">{t("skip")}</a>
        <div class="app">
            <form id="setup" class="top-form">
                <!-- Single Slim Command Bar -->
                <header class="bezel">
                    <div class="brand">
                        <span class="brand-mark" inner_html=LOGO></span>
                        <strong translate="no">"HORAI"</strong>
                    </div>

                    <fieldset id="profile" class="bezel-controls">
                        <div class="seg" id="transport-seg" role="radiogroup" aria-label=t("transport")>
                            <label><input type="radio" name="transport" value="tcp" checked/><span>"TCP"</span></label>
                            <label><input type="radio" name="transport" value="udp"/><span>"UDP"</span></label>
                            <label><input type="radio" name="transport" value="dds"/><span>"DDS"</span></label>
                        </div>

                        <div class="endpoint-group" id="endpoint-group">
                            <label id="adapter-wrap" class="adapter-bar" title="송수신에 바인딩할 네트워크 어댑터 선택">
                                <select id="adapter-select" aria-label="네트워크 어댑터">
                                    <option value="0.0.0.0">"0.0.0.0 (전체)"</option>
                                    <option value="127.0.0.1">"127.0.0.1 (Loopback)"</option>
                                </select>
                            </label>
                            <fieldset id="network" class="endpoint-bar">
                                <input id="target-input" name="target" value="127.0.0.1:9000" aria-label=t("target") required autocomplete="off" spellcheck="false"/>
                            </fieldset>
                        </div>
                    </fieldset>

                    <button id="connect" class="btn-latch" type="submit">
                        <i class="led" id="status-led"></i>
                        <span id="connect-label">{t("connect")}</span>
                    </button>

                    <button type="button" id="opts-toggle" class="btn-soft opts-btn" aria-expanded="false" title="프로토콜 세부 옵션 및 최근 연결">
                        <span class="ico" inner_html=SLIDERS></span>
                        <span id="opts-summary">"옵션 · LF"</span>
                    </button>

                    <output id="status" class="status-readout" role="status" aria-live="polite" data-state="idle">
                        <i class="st-dot"></i>
                        <span id="status-text">{t("idle")}</span>
                    </output>

                    <div class="bezel-telemetry" role="group" aria-label=t("workspace")>
                        <div class="tel-item tx"><span>{t("statTx")}</span><b id="st-tx">"0"</b><small id="st-txb">"0 B"</small></div>
                        <div class="tel-item rx"><span>{t("statRx")}</span><b id="st-rx">"0"</b><small id="st-rxb">"0 B"</small></div>
                        <div class="tel-item"><span>{t("statRate")}</span><b id="st-rate">"0"</b><small>{t("unitRate")}</small></div>
                        <div class="tel-item"><span>{t("statUptime")}</span><b id="st-up">"–"</b></div>
                        <svg class="spark" viewBox="0 0 64 18" aria-hidden="true">
                            <polyline id="spark-line" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" points="0,16 64,16"/>
                        </svg>
                    </div>

                    <button type="button" id="help-tour" class="btn-icon" title="튜토리얼 투어 다시 보기" aria-label="튜토리얼 투어 다시 보기" inner_html=HELP></button>
                    <button type="button" id="theme" class="btn-icon" title=t("theme") aria-label=t("theme") inner_html=SUN></button>
                </header>

                <!-- Collapsible Sub-Strip (Error always visible when active; Options drawer on demand or DDS) -->
                <div class="sub-strip">
                    <div id="error" class="err-banner" role="alert" hidden>
                        <span id="error-text" class="cause"></span>
                        <button type="button" id="error-close" title=t("dismiss") aria-label=t("dismiss") inner_html=CLOSE></button>
                    </div>

                    <div id="sessions-box" class="sessions-strip" hidden>
                        <span class="strip-lbl">{t("openSessions")}</span>
                        <div id="sessions" class="saved-chips"></div>
                    </div>

                    <div id="opts-drawer" class="opts-drawer" hidden>
                        <fieldset id="tcp-drawer" class="transport-drawer">
                            <span class="strip-lbl">"프레이밍"</span>
                            <div class="seg" role="radiogroup" aria-label="TCP 프레이밍">
                                <label><input type="radio" name="framing" value="lf" checked/><span>"LF (\\n)"</span></label>
                                <label><input type="radio" name="framing" value="crlf"/><span>"CRLF"</span></label>
                                <label><input type="radio" name="framing" value="raw"/><span>"Raw"</span></label>
                                <label><input type="radio" name="framing" value="len2be"/><span>"Len-2B"</span></label>
                                <label><input type="radio" name="framing" value="len4be"/><span>"Len-4B"</span></label>
                            </div>
                            <span class="drawer-note" id="tcp-framing-note">"줄바꿈(0x0A)으로 프레임을 구분합니다."</span>
                        </fieldset>

                        <fieldset id="udp" class="transport-drawer" hidden disabled>
                            <DrawerField name="bind" label=t("bind") value="127.0.0.1:0"/>
                            <span class="drawer-note">{t("udpHelp")}</span>
                            <span class="mtu-pill" id="mtu-pill">"MTU 안전 (0 / 1,472 B)"</span>
                        </fieldset>

                        <fieldset id="dds" class="transport-drawer" hidden disabled>
                            <DrawerField name="xml" label=t("xmlLabel") value="DDSSim.xml"/>
                            <button type="button" id="dds-load-xml" class="btn-soft compact">"스키마 읽기"</button>
                            <label class="btn-soft compact file-btn">"로컬 미리보기"<input type="file" id="dds-xml-file" accept=".xml,.idl,.msg" hidden/></label>
                            <button type="button" id="dds-sample-xml" class="btn-soft compact">"샘플"</button>
                            <label class="tf"><span>"타입"</span><select id="dds-type-select" class="sel"></select></label>
                            <output id="dds-binding" class="drawer-note"></output>
                            <DrawerField name="participant" label=t("participant") value="App::Node"/>
                            <DrawerField name="writer" label=t("writer") value="P::W"/>
                            <DrawerField name="reader" label=t("reader") value="S::R"/>
                            <span class="mtu-pill">{if dds_connext { t("ddsConnext") } else { t("disabled") }}</span>
                        </fieldset>

                        <div id="saved-box" class="saved-strip" hidden>
                            <span class="strip-lbl">{t("saved")}</span>
                            <div id="saved" class="saved-chips"></div>
                            <span class="lock-pill" id="locked" hidden>{t("lockedHint")}</span>
                        </div>
                    </div>
                </div>
            </form>

            <main id="bench" class="deck" tabindex="-1">
                <section id="logpane" class="pane-stream">
                    <!-- Stream Toolbar + Integrated Display Filter -->
                    <div class="toolbar">
                        <div class="seg filters" role="radiogroup" aria-label=t("filter")>
                            <Filter value="all" label=t("filterAll") checked=true/>
                            <Filter value="rx" label=t("filterRx") checked=false/>
                            <Filter value="tx" label=t("filterTx") checked=false/>
                        </div>
                        <div class="seg" id="views" role="radiogroup" aria-label=t("view")>
                            <label><input type="radio" name="view" value="text" checked/><span>"ASCII"</span></label>
                            <label><input type="radio" name="view" value="hex"/><span>"HEX"</span></label>
                        </div>

                        <!-- Unified Wireshark Display Filter Pill -->
                        <div class="filter-unified" id="filter-wrap">
                            <i class="f-dot" aria-hidden="true"></i>
                            <input id="query" type="text" placeholder="디스플레이 필터 (예: tcp && frame.len > 20)  Ctrl+/" aria-label="디스플레이 필터" autocomplete="off" spellcheck="false"/>
                            <span id="filter-err" class="filter-err" hidden></span>
                            <button type="button" id="filter-clear" class="f-btn" title="필터 지우기" hidden>"×"</button>
                            <button type="button" id="filter-apply" class="f-btn" hidden>"적용"</button>
                            <div class="expr-anchor">
                                <button type="button" id="expr-btn" class="f-expr">"Expression"</button>
                                <div id="expr-pop" class="expr-pop" hidden>
                                    <div class="expr-title">"디스플레이 필터 도우미"</div>
                                    <div class="expr-group">
                                        <span>"프로토콜 · 방향"</span>
                                        <div class="expr-chips">
                                            <button type="button" data-expr="tcp">"tcp"</button>
                                            <button type="button" data-expr="udp">"udp"</button>
                                            <button type="button" data-expr="dds">"dds"</button>
                                            <button type="button" data-expr="rx">"rx"</button>
                                            <button type="button" data-expr="tx">"tx"</button>
                                        </div>
                                    </div>
                                    <div class="expr-group">
                                        <span>"자주 쓰는 표현식"</span>
                                        <div class="expr-chips">
                                            <button type="button" data-expr="tcp && frame.len > 20">"tcp && frame.len > 20"</button>
                                            <button type="button" data-expr="udp.port == 9001">"udp.port == 9001"</button>
                                            <button type="button" data-expr="ip.addr == 127.0.0.1">"ip.addr == 127.0.0.1"</button>
                                            <button type="button" data-expr="rx && payload contains &quot;echo&quot;">"rx && payload contains \"echo\""</button>
                                            <button type="button" data-expr="hex contains &quot;ff 00&quot;">"hex contains \"ff 00\""</button>
                                        </div>
                                    </div>
                                    <div class="expr-group">
                                        <span>"연산자"</span>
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

                        <div class="stream-acts">
                            <span class="count-num" id="total" title=t("totalHint")>"0"</span>
                            <button type="button" id="rec-quick" class="btn-soft rec-btn" title="수동 송수신을 시나리오 스텝으로 자동 기록" aria-pressed="false">"● 녹화"</button>
                            <button type="button" id="pause" class="btn-soft" title=t("pauseHint") aria-pressed="false">
                                <span class="ico" inner_html=PAUSE></span><span id="pause-text">{t("pause")}</span>
                            </button>
                            <button type="button" id="export" class="btn-soft" title=t("exportHint") disabled>
                                <span class="ico" inner_html=EXPORT></span><span>{t("export")}</span>
                            </button>
                            <button type="button" id="clear" class="btn-soft danger" title=t("clearHint") disabled>
                                <span class="ico" inner_html=TRASH></span>
                            </button>
                        </div>
                    </div>

                    <div class="stream-head" aria-hidden="true">
                        <span></span><span>{t("colDir")}</span><span>{t("colTime")}</span><span>{t("colPeer")}</span><span>{t("colSize")}</span><span>{t("colBody")}</span>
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

                <div id="split" class="split-v" role="separator" aria-orientation="vertical" tabindex="0" title=t("splitHint") aria-label=t("splitHint")></div>

                <aside id="side" class="pane-right">
                    <section id="composer" class="gen-pane">
                        <div class="pane-head">
                            <div class="seg" id="deck-tabs" role="tablist" aria-label="작업 모드">
                                <label><input type="radio" name="decktab" value="gen" checked/><span>{t("compose")}</span></label>
                                <label><input type="radio" name="decktab" value="scenario"/><span>{t("scenario")}<b id="sc-count">"0"</b></span></label>
                            </div>
                            <div class="seg" id="modes" role="radiogroup" aria-label="페이로드 형식">
                                <label id="mode-form-wrap" hidden><input type="radio" name="mode" value="form"/><span>{t("modeForm")}</span></label>
                                <label id="mode-text-wrap"><input type="radio" name="mode" value="text" checked/><span>{t("modeText")}</span></label>
                                <label id="mode-json-wrap"><input type="radio" name="mode" value="json"/><span>{t("modeJson")}</span></label>
                                <label id="mode-hex-wrap"><input type="radio" name="mode" value="hex"/><span>"HEX"</span></label>
                                <label id="mode-builder-wrap"><input type="radio" name="mode" value="builder"/><span>"빌더"</span></label>
                            </div>
                            <span class="meta" id="gen-meta"><span id="bytes">"0 B"</span>" "<span id="codec">"LF"</span></span>
                        </div>

                        <!-- Tab 1: Protocol-Tailored Generator + ComAnalyzer HEX/Builder -->
                        <form id="compose" class="gen-body">
                            <div id="udp-override-bar" class="override-bar" hidden>
                                <label for="udp-to">"대상 오버라이드"</label>
                                <input id="udp-to" placeholder="비워두면 기본 TARGET 사용 (예: 127.0.0.1:9002)" autocomplete="off" spellcheck="false"/>
                            </div>

                            <div id="json-tools" class="json-tools" hidden>
                                <span id="json-valid" class="valid-pill">"JSON 유효"</span>
                                <button type="button" id="json-format" class="btn-soft compact">"정렬"</button>
                                <button type="button" id="json-minify" class="btn-soft compact">"압축"</button>
                            </div>

                            <div id="dds-form-wrap" class="dds-form-wrap" hidden>
                                <div class="dds-form-head">
                                    <span id="dds-schema-badge" class="schema-badge">"샘플 스키마"</span>
                                    <button type="button" id="dds-reset-fields" class="btn-soft compact">"기본값"</button>
                                </div>
                                <div id="dds-fields" class="dds-fields"></div>
                            </div>

                            <div id="hex-dual-wrap" class="hex-dual-wrap" hidden>
                                <div class="dual-col">
                                    <span class="dual-lbl">"HEX 바이트 (02 48 69 03 또는 02486903)"</span>
                                    <textarea id="hex-in" spellcheck="false" autocomplete="off" placeholder="02 31 36 54 0D 03"></textarea>
                                </div>
                                <div class="dual-col">
                                    <span class="dual-lbl">"ASCII · 제어문자 실시간 동기화"</span>
                                    <input id="ascii-in" spellcheck="false" autocomplete="off" placeholder="ASCII 입력 시 HEX 자동 변환"/>
                                    <div id="ctrl-preview" class="ctrl-preview"></div>
                                </div>
                            </div>

                            <div id="builder-wrap" class="builder-wrap" hidden>
                                <div class="builder-add">
                                    <span class="strip-lbl">"블록"</span>
                                    <button type="button" class="btn-soft compact" data-badd="ctrl">"+ 제어"</button>
                                    <button type="button" class="btn-soft compact" data-badd="hex">"+ HEX"</button>
                                    <button type="button" class="btn-soft compact" data-badd="int">"+ 정수"</button>
                                    <button type="button" class="btn-soft compact" data-badd="str">"+ 문자열"</button>
                                </div>
                                <ol id="builder-blocks" class="builder-blocks"></ol>
                                <div class="builder-preview" id="builder-preview"></div>
                            </div>

                            <div id="checksum-bar" class="checksum-bar" hidden>
                                <select id="ck-algo" class="sel" aria-label="체크섬 알고리즘">
                                    <option value="sum8">"Sum8"</option>
                                    <option value="sum16">"Sum16"</option>
                                    <option value="xor">"XOR (BCC)"</option>
                                    <option value="crc16m" selected>"CRC16-Modbus"</option>
                                    <option value="crc16c">"CRC16-CCITT"</option>
                                </select>
                                <span id="ck-val" class="ck-val">"00 00"</span>
                                <button type="button" id="ck-insert" class="btn-soft compact">"+ 삽입"</button>
                                <label class="ck-auto"><input type="checkbox" id="ck-auto"/><span>"자동 첨부"</span></label>
                            </div>

                            <textarea id="message" name="message" aria-label=t("compose") placeholder=t("message") spellcheck="false" autocomplete="off"></textarea>
                            <p class="field-error" id="compose-error" hidden></p>

                            <div class="gen-actions">
                                <div class="repeat-inline" title=t("repeatHelp")>
                                    <span>{t("repeat")}</span>
                                    <input id="interval" type="number" inputmode="numeric" min="20" step="10" value="1000" aria-label=t("interval") autocomplete="off"/>
                                    <span>"ms ×"</span>
                                    <input id="times" type="number" inputmode="numeric" min="0" step="1" value="0" aria-label=t("times") autocomplete="off"/>
                                    <button type="button" id="repeat-go" class="btn-soft compact" disabled>{t("repeatStart")}</button>
                                    <span id="repeat-state" class="rep-state"></span>
                                </div>
                                <span id="send-hint" class="connect-hint">"먼저 연결하세요"</span>
                                <button id="send" class="btn-tx" type="submit" disabled>
                                    <span>{t("send")}</span><span class="ico" inner_html=SEND></span>
                                </button>
                            </div>

                            <div class="recent-strip">
                                <span class="lbl">{t("recent")}</span>
                                <ul id="recent-list" class="recent-chips"></ul>
                                <span id="recent-empty" class="recent-empty">{t("recentEmpty")}</span>
                                <button type="button" id="recent-clear" class="link-btn" hidden>{t("forget")}</button>
                            </div>
                        </form>

                        <!-- Tab 2: Visual Scenario Builder / Runner / Recorder -->
                        <div id="scenario-pane" class="sc-body" hidden>
                            <div class="sc-bar">
                                <div class="sc-identity">
                                    <select id="sc-select" class="sel" aria-label="저장된 시나리오 선택"></select>
                                    <input id="sc-name" class="sc-name" value="루프백 기본 검증" aria-label="시나리오 이름" spellcheck="false"/>
                                </div>
                                <div class="sc-controls">
                                    <button type="button" id="sc-run" disabled class="btn-tx compact">"▶ 실행"</button>
                                    <button type="button" id="sc-pause" class="btn-soft compact" hidden disabled>"일시정지"</button>
                                    <button type="button" id="sc-stop" class="btn-soft compact danger" hidden disabled>"■ 정지"</button>
                                    <button type="button" id="sc-rec" class="btn-soft compact rec-btn" aria-pressed="false">"● 녹화"</button>
                                    <button type="button" id="sc-append" class="btn-soft compact">"이어 녹화"</button>
                                    <button type="button" id="sc-save" class="btn-soft compact">"저장"</button>
                                    <div class="sc-menu-anchor">
                                        <button type="button" id="sc-menu-btn" class="btn-soft compact" aria-expanded="false" title="내보내기 · 불러오기">"⋯"</button>
                                        <div id="sc-menu" class="sc-menu" hidden>
                                            <button type="button" id="sc-export">"JSON 내보내기"</button>
                                            <label class="sc-menu-file">"JSON 불러오기"<input type="file" id="sc-import" accept=".json" hidden/></label>
                                        </div>
                                    </div>
                                </div>
                                <span id="run-hint" class="connect-hint">"먼저 연결하세요"</span>
                                <span id="sc-summary" class="sc-summary">"준비됨"</span>
                            </div>

                            <ol id="sc-steps" class="sc-steps"></ol>

                            <div class="sc-addbar">
                                <button type="button" class="sc-add-btn" data-add="send">"+ 송신"</button>
                                <button type="button" class="sc-add-btn" data-add="delay">"+ 대기"</button>
                                <button type="button" class="sc-add-btn" data-add="expect">"+ 기대"</button>
                                <button type="button" class="sc-add-btn" data-add="loop">"+ 반복"</button>
                            </div>
                        </div>
                    </section>

                    <div id="split-h" class="split-h" role="separator" aria-orientation="horizontal" tabindex="0" title=t("splitHHint") aria-label=t("splitHHint")></div>

                    <section id="inspector" class="insp-pane">
                        <div class="pane-head">
                            <h3>"패킷 디섹터"</h3>
                            <span class="meta" id="insp-meta"></span>
                            <button type="button" id="insp-copy-text" class="btn-soft compact" disabled>"복사"</button>
                            <button type="button" id="insp-copy-hex" class="btn-soft compact" disabled>"HEX"</button>
                            <button type="button" id="insp-load" class="btn-soft compact" disabled>"불러오기"</button>
                        </div>
                        <div class="insp-body" id="insp-body">
                            <p class="insp-empty">{t("inspectorEmpty")}</p>
                        </div>
                    </section>
                </aside>
            </main>

            <footer class="statusbar">
                <span><b id="sb-proto">{t("tcpHelp")}</b></span>
                <span id="sb-field" class="sb-field">"트리 필드 클릭 시 HEX 바이트 범위 하이라이트"</span>
                <span class="right">"Ctrl+Enter 송신 · Ctrl+/ 필터 · Esc 초기화"</span>
            </footer>
        </div>

        <!-- Interactive Spotlight Tutorial Tour -->
        <div id="tour-layer" class="tour-layer" role="dialog" aria-modal="true" aria-labelledby="tour-title" hidden>
            <div id="tour-spot" class="tour-spot"></div>
            <div id="tour-card" class="tour-card">
                <div class="tour-head">
                    <span id="tour-step-badge" class="tour-badge">"1 / 5"</span>
                    <strong id="tour-title"></strong>
                    <button type="button" id="tour-close" class="tour-x" aria-label="투어 닫기" inner_html=CLOSE></button>
                </div>
                <p id="tour-desc" class="tour-desc"></p>
                <div class="tour-foot">
                    <label class="tour-opt"><input type="checkbox" id="tour-dont-show"/><span>"다시 표시하지 않기"</span></label>
                    <div class="tour-nav">
                        <button type="button" id="tour-prev" class="btn-soft compact">"이전"</button>
                        <button type="button" id="tour-next" class="btn-tx compact">"다음"</button>
                    </div>
                </div>
            </div>
        </div>
        </body>
        </html>
    }.to_html()
}
