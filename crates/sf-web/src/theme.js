// Runs before first paint so the page never flashes the wrong theme.
// Horai defaults to dark mode unless the user explicitly chose light.
(() => {
    const saved = localStorage.getItem("horai-theme") || localStorage.getItem("sf-theme");
    const theme = saved === "light" || saved === "dark" ? saved : "dark";
    document.documentElement.dataset.theme = theme;
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute("content", theme === "light" ? "#F5F7FA" : "#101926");
})();
