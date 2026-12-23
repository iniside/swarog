// Swarog Admin portal behaviour: data-attribute delegation only (CSP `default-src 'self'`).
(function () {
  "use strict";

  // Loaded in <head> without defer so the theme is set before first paint.
  var root = document.documentElement;
  function storedTheme() {
    try {
      return localStorage.getItem("swg.theme");
    } catch (e) {
      return null;
    }
  }
  root.dataset.theme = storedTheme() ||
    (window.matchMedia && matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");

  var WIDTHS = ["standard", "wide", "full"];
  function storedWidth() {
    try {
      var w = localStorage.getItem("swg.width");
      return WIDTHS.indexOf(w) >= 0 ? w : "standard";
    } catch (e) {
      return "standard";
    }
  }
  root.dataset.width = storedWidth();

  function paintWidth() {
    document.querySelectorAll(".width-switch button").forEach(function (b) {
      b.setAttribute("aria-pressed", String(b.dataset.w === root.dataset.width));
    });
  }

  function setWidth(w) {
    if (WIDTHS.indexOf(w) < 0) return;
    root.dataset.width = w;
    try {
      localStorage.setItem("swg.width", w);
    } catch (e) { /* storage unavailable */ }
    paintWidth();
  }

  function toggleTheme() {
    root.dataset.theme = root.dataset.theme === "dark" ? "light" : "dark";
    try {
      localStorage.setItem("swg.theme", root.dataset.theme);
    } catch (e) { /* storage unavailable */ }
  }

  // ---------- popovers and menus (bundle.js placeAt / openMenu / popover) ----------
  function placeAt(el, anchor, align) {
    var r = anchor.getBoundingClientRect();
    el.style.left = "0px";
    el.style.top = "0px";
    var w = el.offsetWidth, h = el.offsetHeight;
    var left = align === "left" ? r.left : r.right - w;
    left = Math.max(8, Math.min(left, innerWidth - w - 8));
    var top = r.bottom + 4;
    if (top + h > innerHeight - 8) top = Math.max(8, r.top - h - 4);
    el.style.left = left + "px";
    el.style.top = top + "px";
  }

  function closePop() {
    document.querySelectorAll(".menu[data-menu-popup]").forEach(function (m) { m.remove(); });
    document.querySelectorAll(".popover[data-popover-panel]").forEach(function (p) {
      p.hidden = true;
      delete p.dataset.src;
    });
  }

  function togglePopover(btn) {
    var panel = document.querySelector('.popover[data-popover-panel="' + btn.dataset.popover + '"]');
    if (!panel) return;
    var wasOpen = !panel.hidden;
    closePop();
    if (wasOpen) return;
    panel.hidden = false;
    placeAt(panel, btn, "right");
  }

  function openMenu(btn) {
    closePop();
    var el = document.createElement("div");
    el.className = "menu";
    el.dataset.menuPopup = "";
    el.setAttribute("aria-busy", "true");
    document.body.appendChild(el);
    placeAt(el, btn, "right");
    fetch(btn.dataset.menuUrl, { headers: { "HX-Request": "true" }, credentials: "same-origin" })
      .then(function (res) {
        if (res.redirected) {
          location.href = res.url;
          return "";
        }
        return res.text();
      })
      .then(function (html) {
        if (!el.isConnected) return;
        el.innerHTML = html;
        // The menu route answers the popover itself, whose root carries the menu's data-state.
        var menu = el.firstElementChild;
        if (menu && menu.matches(".menu[data-menu-popup]")) {
          el.replaceWith(menu);
          el = menu;
        }
        el.removeAttribute("aria-busy");
        if (window.htmx) htmx.process(el);
        placeAt(el, btn, "right");
      });
  }

  // ---------- row selection ----------
  function syncSelection(wrap) {
    var rows = wrap.querySelectorAll("[data-select=row]");
    var n = 0;
    rows.forEach(function (c) {
      var tr = c.closest("tr");
      if (c.checked) {
        n++;
        tr.classList.add("sel");
        tr.dataset.picked = "";
      } else if (tr.hasAttribute("data-picked")) {
        // Only a row this script marked loses .sel; a server highlight stays.
        tr.classList.remove("sel");
        tr.removeAttribute("data-picked");
      }
    });
    var all = wrap.querySelector("[data-select=all]");
    if (all) {
      all.checked = n > 0 && n === rows.length;
      all.indeterminate = n > 0 && n < rows.length;
    }
    var bar = wrap.previousElementSibling;
    if (bar && bar.matches("[data-bulkbar]")) {
      bar.hidden = n === 0;
      bar.querySelector("[data-selected]").textContent = n + " selected";
    }
  }

  function openBulk(btn) {
    var wrap = btn.closest(".bulkbar").nextElementSibling;
    var url = btn.dataset.bulkUrl;
    var sep = url.indexOf("?") >= 0 ? "&" : "?";
    wrap.querySelectorAll("[data-select=row]:checked").forEach(function (c) {
      url += sep + "items=" + encodeURIComponent(c.value);
      sep = "&";
    });
    htmx.ajax("GET", url, { source: btn, target: "#modal-root", swap: "innerHTML" });
  }

  // ---------- modals ----------
  var modalRoot = function () { return document.getElementById("modal-root"); };

  function revealPending() {
    var ack = document.querySelector("[data-reveal] [data-ack]");
    return ack && !ack.checked;
  }

  function closeModal() {
    if (revealPending()) return;
    var r = modalRoot();
    if (r) r.innerHTML = "";
  }

  // Focus goes to the first field the viewer can edit; a dialog without one gets its
  // action button.
  function focusModal() {
    var r = modalRoot();
    var target = r && r.querySelector("input:not([disabled]):not([readonly]):not([type=hidden]),textarea:not([disabled]):not([readonly]),select:not([disabled]),[data-toggle],button.primary,button.danger");
    if (target) target.focus();
  }

  // Confirm stays disabled until the typed token matches and a required reason is given.
  function gate(form) {
    var go = form.querySelector(".go");
    if (!go) return;
    var ok = true;
    var typed = form.querySelector("[data-confirm-type]");
    if (typed && typed.value !== typed.dataset.confirmType) ok = false;
    var reason = form.querySelector("[data-reason-required]");
    if (reason && reason.value.trim() === "") ok = false;
    go.disabled = !ok;
  }

  function setToggle(t, on) {
    t.classList.toggle("on", on);
    t.setAttribute("aria-checked", on ? "true" : "false");
    var hidden = t.nextElementSibling;
    if (hidden && hidden.type === "hidden") hidden.value = on ? "true" : "false";
  }

  function flipToggle(t) {
    setToggle(t, !t.classList.contains("on"));
  }

  // A form reset leaves a toggle's hidden input alone (setting a hidden input's value
  // rewrites its default), so each toggle goes back to its rendered `data-default`.
  function resetToggles(form) {
    form.querySelectorAll("[data-toggle]").forEach(function (t) {
      setToggle(t, t.dataset.default === "true");
    });
  }

  // A form's modes (`FormSpec.modes`): picking a segment sets the posted `_mode` and the
  // submit button's label on the client, with no request.
  function pickMode(btn) {
    var form = btn.closest("form");
    if (!form || btn.disabled) return;
    btn.parentNode.querySelectorAll("[data-mode]").forEach(function (b) {
      b.classList.toggle("on", b === btn);
    });
    var mode = form.querySelector("input[name=_mode]");
    if (mode) mode.value = btn.dataset.mode;
    var submit = form.querySelector("button[type=submit]");
    if (submit) submit.textContent = btn.dataset.submitLabel;
  }

  // A form reset leaves the hidden `_mode` alone too, so the rendered mode is picked again.
  function resetModes(form) {
    form.querySelectorAll(".seg [data-mode-default]").forEach(pickMode);
  }

  // ---------- panels ----------
  // Marks the button and refetches its slot. A swap replaces the button; a failed
  // request swaps nothing, and `resetRetries` restores the marked button then.
  function retry(btn) {
    var slot = btn.closest(".slot");
    if (!slot || !slot.dataset.panelUrl || !window.htmx) return;
    var label = btn.querySelector("span");
    btn.disabled = true;
    btn.dataset.retrying = "";
    if (label) {
      btn.dataset.label = label.textContent;
      label.textContent = "Retrying…";
    }
    // Synced on its own slot, as in refreshPanels, so retries of other panels never wait
    // in one queue.
    htmx.ajax("GET", slot.dataset.panelUrl, { source: slot, target: slot, swap: "outerHTML" });
  }

  // On `htmx:sendError`, `htmx:timeout` or `htmx:sendAbort` (a request that got no
  // response, fired on the element that issued it, here the slot), every button inside
  // that element still marked by `retry` is enabled again with its label restored. This
  // covers whichever request on the slot fails, a retry or one it was queued behind.
  function resetRetries(ev) {
    var el = ev.target;
    if (!el || !el.querySelectorAll) return;
    el.querySelectorAll("[data-retrying]").forEach(function (btn) {
      if (!btn.isConnected) return;
      btn.disabled = false;
      var label = btn.querySelector("span");
      if (label && "label" in btn.dataset) label.textContent = btn.dataset.label;
      delete btn.dataset.retrying;
      delete btn.dataset.label;
    });
  }

  // Refetches every loaded panel on the page. A slot still loading has no
  // `data-panel-url`; a slot inside another is replaced with its outer one. Each request
  // has its slot as `source`: without one htmx syncs every request on `document.body`,
  // where only the first and the last of one refresh would run.
  function refreshPanels() {
    if (!window.htmx) return;
    document.querySelectorAll(".page .slot[data-panel-url]").forEach(function (slot) {
      if (slot.parentElement.closest(".slot[data-panel-url]")) return;
      htmx.ajax("GET", slot.dataset.panelUrl, { source: slot, target: slot, swap: "outerHTML" });
    });
  }

  // The attention host's meta: the loaded rows and the modules that sent them, without
  // the rows of modules that did not answer.
  function countAttention() {
    document.querySelectorAll("[data-attention-meta]").forEach(function (meta) {
      var host = meta.closest(".panel");
      var rows = 0, modules = {};
      host.querySelectorAll(".slot[data-module]").forEach(function (slot) {
        var n = slot.querySelectorAll(".pop-row:not([data-attention-error])").length;
        if (n) {
          rows += n;
          modules[slot.dataset.module] = true;
        }
      });
      var m = Object.keys(modules).length;
      meta.textContent = rows
        ? rows + (rows === 1 ? " item" : " items") + " from " + m + (m === 1 ? " module" : " modules")
        : "";
    });
  }

  // ---------- toasts ----------
  function armToasts(scope) {
    (scope || document).querySelectorAll("[data-toast]:not([data-armed])").forEach(function (t) {
      t.dataset.armed = "";
      setTimeout(function () { t.remove(); }, 2600);
    });
  }

  // ---------- command palette (registry.js openSearch) ----------
  var palette = { timer: 0, scope: "", seq: 0 };

  function paletteEl() { return document.querySelector("[data-palette]"); }

  function openPalette() {
    closeModal();
    closePop();
    var p = paletteEl();
    if (!p) return;
    p.hidden = false;
    var input = p.querySelector("[data-palette-input]");
    input.focus();
    input.select();
  }

  function closePalette() {
    var p = paletteEl();
    if (p) p.hidden = true;
  }

  function runSearch() {
    var p = paletteEl();
    if (!p) return;
    var q = p.querySelector("[data-palette-input]").value.trim();
    var list = p.querySelector("[data-palette-list]");
    var seq = ++palette.seq;
    if (!q) {
      list.innerHTML = "";
      return;
    }
    var url = "/admin/_search?q=" + encodeURIComponent(q) + "&kind=" + encodeURIComponent(palette.scope);
    fetch(url, { headers: { "HX-Request": "true" }, credentials: "same-origin" })
      .then(function (res) {
        if (res.redirected) {
          location.href = res.url;
          return "";
        }
        return res.text();
      })
      .then(function (html) {
        if (seq === palette.seq) list.innerHTML = html;
      });
  }

  function scheduleSearch() {
    clearTimeout(palette.timer);
    palette.timer = setTimeout(runSearch, 150);
  }

  function setScope(chip) {
    var chips = chip.parentNode.querySelectorAll("[data-scope]");
    chips.forEach(function (c) {
      c.style.background = "";
      c.style.color = "";
    });
    chip.style.background = "var(--selected)";
    chip.style.color = "var(--accent-fg)";
    palette.scope = chip.dataset.scope;
    runSearch();
  }

  function moveHighlight(step) {
    var items = Array.prototype.slice.call(document.querySelectorAll("[data-palette-list] a.palette-item"));
    if (!items.length) return;
    var at = items.findIndex(function (i) { return i.classList.contains("hl"); });
    items.forEach(function (i) { i.classList.remove("hl"); });
    var next = items[(at + step + items.length) % items.length];
    next.classList.add("hl");
    next.scrollIntoView({ block: "nearest" });
  }

  // ---------- Ref combobox ----------
  // Without this script a Ref field is a text box named by its key. On first focus the
  // empty-query search says whether the kind is searchable; if so the name moves to a
  // hidden input carrying the picked id and the visible box submits nothing.
  var ref = { timer: 0, seq: 0, lists: 0 };

  function refBox(t) { return t && t.matches && t.matches("input[data-ref-search]") ? t : null; }
  function refList(box) { return box.parentNode.querySelector("[data-ref-list]"); }
  function refId(box) { return box.parentNode.querySelector("input[data-ref-id]"); }

  // The server refused the box's value on a 422 re-render, so it is no pick.
  function refRefused(box) { return box.classList.contains("invalid"); }

  function refClose(box) {
    var l = refList(box);
    if (l) {
      l.hidden = true;
      l.textContent = "";
    }
    box.setAttribute("aria-expanded", "false");
    box.removeAttribute("aria-activedescendant");
  }

  // Resolves the answer object, or null for any non-200, a redirect or a body that is not JSON.
  function refFetch(box, q) {
    return fetch(box.dataset.refSearch + "&q=" + encodeURIComponent(q), { headers: { "HX-Request": "true" }, credentials: "same-origin" })
      .then(function (res) { return res.ok && !res.redirected ? res.json() : null; })
      .catch(function () { return null; });
  }

  function refEnhance(box) {
    if (box.dataset.refState) return;
    box.dataset.refState = "pending";
    refFetch(box, "").then(function (ans) {
      if (!ans || !ans.searchable) {
        box.dataset.refState = "plain";
        return;
      }
      var hidden = document.createElement("input");
      hidden.type = "hidden";
      hidden.name = box.name;
      // Text typed while the first search was in flight is not a pick, nor is a value the server
      // refused (a 422 re-render draws the box invalid): no id until one is chosen.
      var typed = box.value !== box.defaultValue;
      var unpicked = typed || refRefused(box);
      hidden.value = unpicked ? "" : box.value;
      hidden.setAttribute("data-ref-id", "");
      var list = document.createElement("div");
      list.className = "ref-list";
      list.hidden = true;
      list.setAttribute("role", "listbox");
      list.setAttribute("data-ref-list", "");
      list.id = "ref-list-" + ++ref.lists;
      box.setAttribute("aria-controls", list.id);
      box.removeAttribute("name");
      box.parentNode.appendChild(hidden);
      box.parentNode.appendChild(list);
      box.dataset.refState = "on";
      if (unpicked) box.setCustomValidity(box.value.trim() ? "Pick a result from the list" : "");
      if (typed) refRun(box);
    });
  }

  function refRender(box, hits) {
    var list = refList(box);
    list.textContent = "";
    box.removeAttribute("aria-activedescendant");
    if (!hits.length) {
      refClose(box);
      return;
    }
    hits.forEach(function (h) {
      var item = document.createElement("div");
      item.className = "palette-item";
      item.setAttribute("role", "option");
      item.id = list.id + "-" + list.children.length;
      item.dataset.id = h.id;
      item.dataset.label = h.label;
      item.appendChild(document.createTextNode(h.label));
      if (h.detail) {
        var sub = document.createElement("span");
        sub.className = "sub";
        sub.textContent = h.detail;
        item.appendChild(sub);
      }
      list.appendChild(item);
    });
    list.hidden = false;
    box.setAttribute("aria-expanded", "true");
  }

  function refRun(box) {
    var q = box.value.trim();
    var seq = ++ref.seq;
    if (!q) {
      refClose(box);
      return;
    }
    refFetch(box, q).then(function (ans) {
      if (seq !== ref.seq || box.dataset.refState !== "on") return;
      refRender(box, ans && ans.hits ? ans.hits : []);
    });
  }

  function refPick(box, item) {
    clearTimeout(ref.timer);
    ref.seq++;
    refId(box).value = item.dataset.id;
    box.value = item.dataset.label;
    box.setCustomValidity("");
    refClose(box);
  }

  function refHighlight(box, step) {
    var list = refList(box);
    var items = Array.prototype.slice.call(list.querySelectorAll(".palette-item"));
    if (!items.length) return;
    var at = items.findIndex(function (i) { return i.classList.contains("hl"); });
    items.forEach(function (i) { i.classList.remove("hl"); });
    var next = items[(at + step + items.length) % items.length];
    next.classList.add("hl");
    box.setAttribute("aria-activedescendant", next.id);
    next.scrollIntoView({ block: "nearest" });
  }

  // ---------- delegation ----------
  document.addEventListener("click", function (ev) {
    var t = ev.target;
    var el;
    if ((el = t.closest("[data-action=nav-toggle]"))) {
      document.body.classList.toggle("nav-open");
      return;
    }
    if (document.body.classList.contains("nav-open") && !t.closest(".sidebar")) {
      document.body.classList.remove("nav-open");
    }
    if ((el = t.closest("[data-action=palette]"))) {
      openPalette();
      return;
    }
    if ((el = t.closest(".width-switch button"))) {
      setWidth(el.dataset.w);
      return;
    }
    if ((el = t.closest("[data-action=theme]"))) {
      toggleTheme();
      return;
    }
    if ((el = t.closest("[data-action=refresh]"))) {
      refreshPanels();
      return;
    }
    if ((el = t.closest("[data-popover]"))) {
      togglePopover(el);
      return;
    }
    if ((el = t.closest("[data-menu-url]"))) {
      openMenu(el);
      return;
    }
    if ((el = t.closest("[data-bulk-url]"))) {
      openBulk(el);
      return;
    }
    if ((el = t.closest("[data-scope]"))) {
      setScope(el);
      return;
    }
    if ((el = t.closest("[data-palette-retry]"))) {
      runSearch();
      return;
    }
    if ((el = t.closest("[data-panel-retry]"))) {
      retry(el);
      return;
    }
    if ((el = t.closest("[data-copy]"))) {
      // One rail: data-copy names a [data-copy-source] block inside the closest scope, the
      // secret-reveal's .secret-value or a panel action's (Then::Copy) .panel-body; no request.
      // Only a button that draws data-copy-idle/data-copy-done flips to Copied.
      var name = el.getAttribute("data-copy");
      var scope = el.closest(".secret-value, .panel-body");
      var source = scope && scope.querySelector('[data-copy-source="' + name + '"]');
      if (navigator.clipboard && source) {
        navigator.clipboard.writeText(source.textContent).then(function () {
          var idle = el.querySelector("[data-copy-idle]");
          var done = el.querySelector("[data-copy-done]");
          if (idle && done) {
            idle.hidden = true;
            done.hidden = false;
          }
        });
      }
      return;
    }
    if ((el = t.closest("[data-toggle]"))) {
      flipToggle(el);
      return;
    }
    if ((el = t.closest(".seg [data-mode]"))) {
      pickMode(el);
      return;
    }
    if ((el = t.closest("[data-modal-close]"))) {
      if (el.hasAttribute("data-ack-done")) {
        var r = modalRoot();
        if (r) r.innerHTML = "";
      } else {
        closeModal();
      }
      return;
    }
    if (t.matches("[data-palette]")) {
      closePalette();
      return;
    }
    if (t.matches("[data-scrim]")) {
      closeModal();
      return;
    }
    if ((el = t.closest("[data-href]")) && !t.closest("a,button:not([data-href]),input,select,textarea,label")) {
      location.href = el.dataset.href;
      return;
    }
    // An item's htmx request is in flight; hide its menu now, remove it after the swap.
    if ((el = t.closest(".menu[data-menu-popup] .menu-item:not(.disabled)"))) {
      el.closest(".menu").hidden = true;
      return;
    }
    if (!t.closest(".menu,.popover")) closePop();
  });

  document.addEventListener("input", function (ev) {
    var t = ev.target;
    if (t.matches("[data-palette-input]")) {
      scheduleSearch();
      return;
    }
    var box = refBox(t);
    if (box && box.dataset.refState === "on") {
      refId(box).value = "";
      box.setCustomValidity(box.value.trim() ? "Pick a result from the list" : "");
      clearTimeout(ref.timer);
      ref.timer = setTimeout(function () { refRun(box); }, 150);
    }
    var form = t.closest("form[data-gate]");
    if (form) gate(form);
  });

  document.addEventListener("focusin", function (ev) {
    var box = refBox(ev.target);
    if (box) refEnhance(box);
  });

  document.addEventListener("focusout", function (ev) {
    var box = refBox(ev.target);
    if (box && box.dataset.refState === "on") refClose(box);
  });

  // mousedown, so the box keeps focus and its blur does not close the list first.
  document.addEventListener("mousedown", function (ev) {
    var item = ev.target.closest && ev.target.closest("[data-ref-list] .palette-item");
    if (!item) return;
    ev.preventDefault();
    refPick(item.closest(".input-icon").querySelector("input[data-ref-search]"), item);
  });

  document.addEventListener("change", function (ev) {
    var t = ev.target;
    if (t.matches("[data-ack]")) {
      var done = t.closest(".modal").querySelector("[data-ack-done]");
      if (done) done.disabled = !t.checked;
      return;
    }
    if (t.matches("[data-select]")) {
      var wrap = t.closest(".tbl-wrap");
      if (t.dataset.select === "all") {
        wrap.querySelectorAll("[data-select=row]").forEach(function (c) { c.checked = t.checked; });
      }
      syncSelection(wrap);
    }
  });

  document.addEventListener("reset", function (ev) {
    resetToggles(ev.target);
    resetModes(ev.target);
    var rform = ev.target;
    if (rform.querySelectorAll) {
      // The browser applies the reset after this event, so read defaultValue once it has.
      setTimeout(function () {
        rform.querySelectorAll("input[data-ref-search]").forEach(function (box) {
          if (box.dataset.refState !== "on") return;
          clearTimeout(ref.timer);
          ref.seq++;
          var refused = refRefused(box);
          refId(box).value = refused ? "" : box.defaultValue;
          box.setCustomValidity(refused && box.value.trim() ? "Pick a result from the list" : "");
          refClose(box);
        });
      }, 0);
    }
  });

  document.addEventListener("keydown", function (ev) {
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k") {
      ev.preventDefault();
      openPalette();
      return;
    }
    var rbox = refBox(ev.target);
    if (rbox && rbox.dataset.refState === "on") {
      var rl = refList(rbox);
      if (!rl.hidden) {
        if (ev.key === "Escape") {
          ev.preventDefault();
          refClose(rbox);
          return;
        }
        if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
          ev.preventDefault();
          refHighlight(rbox, ev.key === "ArrowDown" ? 1 : -1);
          return;
        }
        var rhl = rl.querySelector(".palette-item.hl");
        if (ev.key === "Enter" && rhl) {
          ev.preventDefault();
          refPick(rbox, rhl);
          return;
        }
      }
    }
    var p = paletteEl();
    var paletteOpen = p && !p.hidden;
    if (ev.key === "Escape") {
      if (paletteOpen) closePalette();
      else closeModal();
      closePop();
      return;
    }
    if (paletteOpen) {
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
        ev.preventDefault();
        moveHighlight(ev.key === "ArrowDown" ? 1 : -1);
      } else if (ev.key === "Enter") {
        var hl = p.querySelector("a.palette-item.hl");
        if (hl) {
          ev.preventDefault();
          location.href = hl.getAttribute("href");
        }
      } else if (ev.key === "Tab") {
        ev.preventDefault();
        var chips = Array.prototype.slice.call(p.querySelectorAll("[data-scope]"));
        var at = chips.findIndex(function (c) { return c.dataset.scope === palette.scope; });
        setScope(chips[(at + (ev.shiftKey ? -1 : 1) + chips.length) % chips.length]);
      }
      return;
    }
    if ((ev.key === "Enter" || ev.key === " ") && ev.target.matches("[data-toggle]")) {
      ev.preventDefault();
      flipToggle(ev.target);
    }
  });

  // Every portal POST carries the page to return to, minus a spent `reveal` token.
  document.addEventListener("htmx:configRequest", function (ev) {
    if (ev.detail.verb !== "post" || ev.detail.parameters._return) return;
    var url = new URL(location.href);
    url.searchParams.delete("reveal");
    ev.detail.parameters._return = url.pathname + url.search;
  });

  document.addEventListener("htmx:afterSwap", function (ev) {
    armToasts(ev.detail.target.parentNode || document);
    if (ev.detail.target.id === "modal-root") {
      closePop();
      focusModal();
    }
  });

  ["htmx:sendError", "htmx:timeout", "htmx:sendAbort"].forEach(function (name) {
    document.addEventListener(name, resetRetries);
  });

  document.addEventListener("htmx:afterSettle", countAttention);

  document.addEventListener("DOMContentLoaded", function () {
    paintWidth();
    armToasts(document);
    focusModal();
    countAttention();
  });

  // An HX-Redirect keeps htmx's indicators for the navigation, so its hx-disabled-elt
  // elements stay disabled and its indicators keep the request class, and a page restored
  // from the back/forward cache keeps both until reload. The cleanup matches htmx's own
  // history-snapshot cleanup, plus htmx's per-element request count: left above 0 (2 for
  // hx-disabled-elt="this", where the element is both indicator and disabled elt), the next
  // request would not decrement it to 0 and the element would stay disabled.
  window.addEventListener("pageshow", function (ev) {
    if (!ev.persisted) return;
    var requestClass = (window.htmx && htmx.config && htmx.config.requestClass) || "htmx-request";
    document.querySelectorAll("[data-disabled-by-htmx], ." + requestClass).forEach(function (el) {
      if (el.hasAttribute("data-disabled-by-htmx")) {
        el.removeAttribute("disabled");
        el.removeAttribute("data-disabled-by-htmx");
      }
      el.classList.remove(requestClass);
      var data = el["htmx-internal-data"];
      if (data) data.requestCount = 0;
    });
  });
})();
