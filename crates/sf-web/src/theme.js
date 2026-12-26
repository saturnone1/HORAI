// Runs before first paint so the page never flashes the wrong theme.
// BenchScope defaults to dark instrument mode unless the user explicitly chose light.
(() => {
    const saved = localStorage.getItem("sf-theme");
    const theme = saved === "light" || saved === "dark" ? saved : "dark";
    document.documentElement.dataset.theme = theme;
})();
