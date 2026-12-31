"use strict";

// Runtime Korean / English i18n helper. Dictionaries are injected by /i18n-data.js.
(function () {
    const LANG_KEY = "horai-lang";
    const dicts = window.HORAI_DICTS || { ko: {}, en: {} };
    const urlLang = new URLSearchParams(location.search).get("lang");
    let current = (urlLang === "en" || urlLang === "ko")
        ? urlLang
        : (localStorage.getItem(LANG_KEY) === "en" ? "en" : "ko");

    const listeners = [];

    function t(key, params) {
        const dict = dicts[current] || dicts.ko;
        let text = dict[key] ?? dicts.ko[key] ?? dicts.en[key] ?? key;
        if (params) {
            for (const [k, v] of Object.entries(params)) {
                text = text.replaceAll(`{${k}}`, String(v ?? ""));
            }
        }
        return text;
    }

    function applyI18n(root = document) {
        document.documentElement.lang = current;
        document.title = `Horai — ${t("workspace")}`;
        for (const el of root.querySelectorAll("[data-i18n]")) {
            el.textContent = t(el.dataset.i18n);
        }
        for (const el of root.querySelectorAll("[data-i18n-title]")) {
            el.title = t(el.dataset.i18nTitle);
        }
        for (const el of root.querySelectorAll("[data-i18n-aria]")) {
            el.setAttribute("aria-label", t(el.dataset.i18nAria));
        }
        for (const el of root.querySelectorAll("[data-i18n-placeholder]")) {
            el.placeholder = t(el.dataset.i18nPlaceholder);
        }
    }

    function setLang(lang) {
        if (lang !== "ko" && lang !== "en") return;
        current = lang;
        localStorage.setItem(LANG_KEY, lang);
        applyI18n();
        for (const fn of listeners) {
            try { fn(current); } catch (e) { console.error(e); }
        }
    }

    function onLangChange(fn) {
        listeners.push(fn);
    }

    function locale() {
        return current === "en" ? "en-US" : "ko-KR";
    }

    window.HORAI_I18N = {
        get lang() { return current; },
        t,
        applyI18n,
        setLang,
        toggle: () => setLang(current === "ko" ? "en" : "ko"),
        onLangChange,
        locale,
    };
})();
