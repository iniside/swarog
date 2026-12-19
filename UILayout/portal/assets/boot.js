// Theme preference for the LoreHub pages and the mockups: ?theme=light|dark, else the saved choice, else the OS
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

  var WKEY = "lore.width";
  var WIDTHS = ["standard", "wide", "full"];
  var width;
  try { width = localStorage.getItem(WKEY); } catch (e) { width = null; }
  if (WIDTHS.indexOf(width) < 0) width = "standard";
  document.documentElement.dataset.width = width;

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
    ".acct .menu-item { text-decoration: none; }" +
    "[data-pop] { position: relative; display: inline-flex; }" +
    "[data-pop] > .menu, [data-pop] > .popover { display: none; position: absolute; top: calc(100% + 6px); z-index: 55; }" +
    "[data-pop] > .menu { left: 0; } [data-pop] > .popover { right: 0; }" +
    "[data-pop].open > .menu, [data-pop].open > .popover { display: block; }";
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

  // Popovers, in the portal and the mockups: a [data-pop-toggle] button opens or closes its closest [data-pop] (the
  // bell's list, a filter chip's options); a click anywhere outside an open one closes it.
  function setOpen(pop, open) {
    pop.classList.toggle("open", open);
    var toggle = pop.querySelector("[data-pop-toggle]");
    if (toggle) toggle.setAttribute("aria-expanded", String(open));
  }
  document.addEventListener("click", function (e) {
    var toggle = e.target.closest("[data-pop-toggle]");
    var mine = toggle ? toggle.closest("[data-pop]") : null;
    var inside = e.target.closest("[data-pop]");
    var open = document.querySelectorAll("[data-pop].open");
    for (var i = 0; i < open.length; i++) {
      if (open[i] !== mine && open[i] !== inside) setOpen(open[i], false);
    }
    if (mine) setOpen(mine, !mine.classList.contains("open"));
  });

  // Copy buttons: a button copies its data-copy value; one without it (a mockup's bare Copy) does nothing. On success
  // the label turns into the design system's copied feedback (UI.copied). navigator.clipboard exists only on HTTPS or
  // localhost: without it, or when the browser refuses, the button does nothing.
  var CHECK = '<path d="m5 12.5 4.5 4.5L19 7"></path>';
  document.addEventListener("click", function (e) {
    var btn = e.target.closest("button");
    if (!btn) return;
    var text = btn.getAttribute("data-copy");
    if (text === null || !navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(function () {
      btn.innerHTML = icon(CHECK) + " Copied";
    }, function () { /* refused: nothing to show */ });
  });

  // Confirmation dialogs (plan D8): a link with data-open="<id>" opens the <dialog id="<id>"> as a modal instead of
  // following its ?confirm= href (which renders the same dialog open, so without script the page still works). A
  // dialog the server rendered open becomes a modal too. Closing one drops ?confirm= so a reload does not reopen it.
  function dropConfirm() {
    var url = new URL(location.href);
    if (!url.searchParams.has("confirm")) return;
    url.searchParams.delete("confirm");
    history.replaceState(null, "", url.pathname + url.search + url.hash);
  }
  document.addEventListener("click", function (e) {
    var link = e.target.closest("[data-open]");
    if (!link) return;
    var dlg = document.getElementById(link.getAttribute("data-open"));
    if (!dlg || typeof dlg.showModal !== "function") return;
    e.preventDefault();
    if (!dlg.open) dlg.showModal();
  });
  // A [data-close] link (Cancel) closes its dialog; without script, or where <dialog> is unsupported, it follows
  // its href: the page without ?confirm=.
  document.addEventListener("click", function (e) {
    var link = e.target.closest("[data-close]");
    var dlg = link ? link.closest("dialog") : null;
    if (!dlg || typeof dlg.close !== "function") return;
    e.preventDefault();
    dlg.close();
  });
  document.addEventListener("DOMContentLoaded", function () {
    var dialogs = document.querySelectorAll("dialog[data-opened]");
    for (var d = 0; d < dialogs.length; d++) {
      if (typeof dialogs[d].showModal !== "function") continue;
      dialogs[d].removeAttribute("open");
      dialogs[d].showModal();
      dialogs[d].addEventListener("close", dropConfirm);
    }
  });

  document.addEventListener("DOMContentLoaded", function () {
    var bar = document.querySelector(".topbar");
    var choices = document.querySelectorAll("[data-theme-choice]");
    function currentChoice() {
      try {
        var saved = localStorage.getItem(KEY);
        if (saved === "light" || saved === "dark") return saved;
      } catch (e) { /* ignore */ }
      return "system";
    }
    function applyChoice(choice) {
      if (choice === "light" || choice === "dark") {
        try { localStorage.setItem(KEY, choice); } catch (e) { /* ignore */ }
        document.documentElement.dataset.theme = choice;
      } else {
        try { localStorage.removeItem(KEY); } catch (e) { /* ignore */ }
        document.documentElement.dataset.theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
      }
    }
    var group = null;
    if (bar) {
      group = document.createElement("div");
      group.className = "width-switch";
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", "Page width");
      WIDTHS.forEach(function (w) {
        var b = document.createElement("button");
        b.type = "button";
        b.setAttribute("data-w", w);
        b.textContent = w.charAt(0).toUpperCase() + w.slice(1);
        b.setAttribute("aria-pressed", String(w === document.documentElement.dataset.width));
        b.addEventListener("click", function () {
          document.documentElement.dataset.width = w;
          try { localStorage.setItem(WKEY, w); } catch (e) { /* ignore */ }
          var all = group.querySelectorAll("button");
          for (var j = 0; j < all.length; j++) all[j].setAttribute("aria-pressed", String(all[j] === b));
        });
        group.appendChild(b);
      });
    }
    var btn = null;
    if (bar) {
      btn = document.createElement("button");
      btn.className = "top-btn";
      btn.type = "button";
    }
    function paint() {
      if (btn) {
        var dark = document.documentElement.dataset.theme === "dark";
        btn.innerHTML = icon(dark ? SUN : MOON);
        btn.setAttribute("aria-label", dark ? "Switch to light theme" : "Switch to dark theme");
      }
      var choice = currentChoice();
      for (var i = 0; i < choices.length; i++) {
        choices[i].classList.toggle("on", choices[i].getAttribute("data-theme-choice") === choice);
      }
    }
    for (var i = 0; i < choices.length; i++) {
      choices[i].addEventListener("click", function () {
        applyChoice(this.getAttribute("data-theme-choice"));
        paint();
      });
    }
    if (btn) {
      btn.addEventListener("click", function () {
        var next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
        applyChoice(next);
        paint();
      });
      paint();
      var account = bar.querySelector('[aria-label="Account menu"]');
      var anchor = account ? (account.closest(".acct") || account) : null;
      bar.insertBefore(group, anchor);
      bar.insertBefore(btn, anchor);
    } else {
      paint();
    }
  });
})();
