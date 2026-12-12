// Theme preference for the Lore Portal pages and the mockups: ?theme=light|dark, else the saved choice, else the OS
// setting. The portal serves this file as /assets/boot.js.
(function () {
  var KEY = "lore.theme";
  var params = new URLSearchParams(location.search);
  var theme = params.get("theme");
  if (theme !== "light" && theme !== "dark") {
    try { theme = localStorage.getItem(KEY); } catch (e) { theme = null; }
  }
  if (theme !== "light" && theme !== "dark") {
    theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  document.documentElement.dataset.theme = theme;

  var MOON = '<path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z"></path>';
  var SUN = '<circle cx="12" cy="12" r="4"></circle><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"></path>';
  function icon(body) {
    return '<svg class="i" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">' + body + "</svg>";
  }

  // The account menu, in the portal and the mockups: the design system's .menu, anchored under the avatar button.
  var style = document.createElement("style");
  style.textContent = ".acct { position: relative; display: inline-flex; }" +
    ".acct .menu { display: none; position: absolute; right: 0; top: calc(100% + 6px); }" +
    ".acct.open .menu { display: block; }" +
    ".acct .menu-item { text-decoration: none; }";
  document.head.appendChild(style);

  document.addEventListener("click", function (e) {
    var acct = document.querySelector(".acct");
    if (!acct) return;
    var onBtn = e.target.closest('[aria-label="Account menu"]');
    var open = onBtn ? !acct.classList.contains("open") : false;
    if (onBtn || !e.target.closest(".acct")) {
      acct.classList.toggle("open", open);
      acct.querySelector('[aria-label="Account menu"]').setAttribute("aria-expanded", String(open));
    }
  });

  // Copy buttons, in the portal and the mockups: a button's data-copy value, else the command of the .clone box it
  // sits in, else (a mockup's bare "Copy path") the path of the page's current crumb. On success the label turns into
  // the design system's copied feedback (UI.copied). navigator.clipboard exists only on HTTPS or localhost: without
  // it, or when the browser refuses, the button does nothing.
  var CHECK = '<path d="m5 12.5 4.5 4.5L19 7"></path>';
  document.addEventListener("click", function (e) {
    var btn = e.target.closest("button");
    if (!btn) return;
    var text = btn.getAttribute("data-copy");
    if (text === null) {
      var box = btn.closest(".clone");
      var from = box ? box.querySelector(".mono")
        : btn.textContent.trim() === "Copy path" ? document.querySelector(".crumbs .cur") : null;
      text = from ? from.textContent : null;
    }
    if (text === null || !navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(function () {
      btn.innerHTML = icon(CHECK) + " Copied";
    }, function () { /* refused: nothing to show */ });
  });

  document.addEventListener("DOMContentLoaded", function () {
    var bar = document.querySelector(".topbar");
    if (!bar) return;
    var btn = document.createElement("button");
    btn.className = "top-btn";
    btn.type = "button";
    function paint() {
      var dark = document.documentElement.dataset.theme === "dark";
      btn.innerHTML = icon(dark ? SUN : MOON);
      btn.setAttribute("aria-label", dark ? "Switch to light theme" : "Switch to dark theme");
    }
    btn.addEventListener("click", function () {
      var next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
      document.documentElement.dataset.theme = next;
      try { localStorage.setItem(KEY, next); } catch (e) { /* ignore */ }
      paint();
    });
    paint();
    var account = bar.querySelector('[aria-label="Account menu"]');
    bar.insertBefore(btn, account.closest(".acct") || account);
  });
})();
