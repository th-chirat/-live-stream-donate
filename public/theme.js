"use strict";
// Loaded (not deferred) in <head> so the saved theme applies before first paint.
(() => {
  const KEY = "theme";
  const root = document.documentElement;
  const read = () => { try { return localStorage.getItem(KEY); } catch { return null; } };
  const system = () => (window.matchMedia && matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");

  function apply(theme) {
    root.dataset.theme = theme;
    root.style.colorScheme = theme;
    for (const b of document.querySelectorAll("[data-theme-toggle]")) {
      b.setAttribute("aria-pressed", String(theme === "dark"));
    }
    document.dispatchEvent(new CustomEvent("themechange", { detail: theme }));
  }

  apply(read() || system());

  // Follow the OS setting until the viewer picks one themselves.
  if (window.matchMedia) {
    matchMedia("(prefers-color-scheme: dark)").addEventListener?.("change", () => { if (!read()) apply(system()); });
  }

  document.addEventListener("DOMContentLoaded", () => {
    apply(root.dataset.theme);
    for (const b of document.querySelectorAll("[data-theme-toggle]")) {
      b.addEventListener("click", () => {
        const next = root.dataset.theme === "dark" ? "light" : "dark";
        try { localStorage.setItem(KEY, next); } catch { /* private mode */ }
        apply(next);
      });
    }
  });
})();
