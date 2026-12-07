// Before the page paints: the theme chosen on this browser (the header's
// button, ui/core.js), else the system's. A plain script, so it runs first.
try {
  const theme = localStorage.getItem("monitor.theme");
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
} catch { /* a private window: the system's */ }
