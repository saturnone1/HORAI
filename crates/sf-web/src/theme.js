// Runs before first paint so the page never flashes the wrong theme.
(() => {
    const saved = localStorage.getItem("sf-theme");
    const dark = saved ? saved === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
    document.documentElement.dataset.theme = dark ? "dark" : "light";
})();
