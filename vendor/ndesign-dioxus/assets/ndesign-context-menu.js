// Fixed Dioxus web/desktop context-menu host. Rust owns the validated tree,
// controlled visibility, and typed action dispatch; this packaged webview
// capability owns only DOM focus, collision placement, and keyboard movement.
// It is loaded through document::Script, never evaluated from generated text.
(() => {
  const runtimeKey = Symbol.for("ndesign.context-menu.runtime");
  if (globalThis[runtimeKey]) return;
  globalThis[runtimeKey] = true;

  const rootSelector = "[data-nd-context-menu]";
  const itemSelector = [
    "[role='menuitem']",
    "[role='menuitemcheckbox']",
    "[role='menuitemradio']",
  ].join(",");
  const states = new WeakMap();

  function directMenu(element) {
    return Array.from(element.children).find(
      (child) => child.getAttribute("role") === "menu",
    ) ?? null;
  }

  function isVisibleItem(item, root) {
    if (
      item.hasAttribute("disabled") ||
      item.getAttribute("aria-disabled") === "true" ||
      item.closest("[hidden], [inert], [aria-hidden='true']")
    ) {
      return false;
    }
    for (
      let parent = item.parentElement;
      parent && parent !== root;
      parent = parent.parentElement
    ) {
      if (parent instanceof HTMLDetailsElement && !parent.open) {
        const summary = Array.from(parent.children).find(
          (child) => child.tagName === "SUMMARY",
        );
        if (summary !== item && !summary?.contains(item)) return false;
      }
    }
    return true;
  }

  function menuItems(menu, root) {
    if (!menu) return [];
    return Array.from(menu.querySelectorAll(itemSelector)).filter(
      (item) =>
        item.closest("[role='menu']") === menu && isVisibleItem(item, root),
    );
  }

  function focusItem(item) {
    if (item instanceof HTMLElement) item.focus();
  }

  function clamp(value, minimum, maximum) {
    return Math.min(Math.max(value, minimum), Math.max(minimum, maximum));
  }

  function placeRoot(root) {
    const rect = root.getBoundingClientRect();
    const inset = 8;
    const left = clamp(
      rect.left,
      inset,
      window.innerWidth - rect.width - inset,
    );
    const roomBelow = window.innerHeight - rect.top;
    const preferredTop = rect.height > roomBelow && rect.top >= rect.height
      ? rect.top - rect.height
      : rect.top;
    const top = clamp(
      preferredTop,
      inset,
      window.innerHeight - rect.height - inset,
    );
    root.style.left = `${left}px`;
    root.style.top = `${top}px`;
  }

  function placeSubmenu(details) {
    if (!details.open) return;
    const submenu = directMenu(details);
    if (!(submenu instanceof HTMLElement)) return;

    submenu.style.insetInlineStart = "100%";
    submenu.style.insetInlineEnd = "auto";
    submenu.style.top = "0px";
    const parentRect = details.getBoundingClientRect();
    const submenuRect = submenu.getBoundingClientRect();
    const rtl = getComputedStyle(details).direction === "rtl";
    const inset = 8;
    const overflows = rtl
      ? parentRect.left - submenuRect.width < inset
      : parentRect.right + submenuRect.width > window.innerWidth - inset;
    const oppositeFits = rtl
      ? parentRect.right + submenuRect.width <= window.innerWidth - inset
      : parentRect.left - submenuRect.width >= inset;
    if (overflows && oppositeFits) {
      submenu.style.insetInlineStart = "auto";
      submenu.style.insetInlineEnd = "100%";
    }

    const placed = submenu.getBoundingClientRect();
    let top = 0;
    if (placed.bottom > window.innerHeight - inset) {
      top -= placed.bottom - (window.innerHeight - inset);
    }
    if (placed.top + top < inset) top += inset - (placed.top + top);
    submenu.style.top = `${top}px`;
  }

  function activate(root) {
    if (states.has(root) || !root.isConnected) return;
    const previousFocus = document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
    states.set(root, { previousFocus, typeahead: "", timer: 0 });
    placeRoot(root);
    focusItem(menuItems(directMenu(root), root)[0]);
  }

  function deactivate(root) {
    const state = states.get(root);
    if (!state) return;
    clearTimeout(state.timer);
    states.delete(root);
    if (state.previousFocus?.isConnected) state.previousFocus.focus();
  }

  function visit(node, callback) {
    if (node instanceof Element && node.matches(rootSelector)) callback(node);
    if (node instanceof Element || node instanceof DocumentFragment) {
      node.querySelectorAll(rootSelector).forEach(callback);
    }
  }

  document.addEventListener(
    "toggle",
    (event) => {
      if (
        event.target instanceof HTMLDetailsElement &&
        event.target.closest(rootSelector)
      ) {
        placeSubmenu(event.target);
      }
    },
    true,
  );

  document.addEventListener(
    "keydown",
    (event) => {
      if (!(event.target instanceof Element)) return;
      const root = event.target.closest(rootSelector);
      if (!(root instanceof HTMLElement)) return;
      const state = states.get(root);
      if (!state || event.key === "Escape") return;

      const active = document.activeElement instanceof Element
        ? document.activeElement
        : event.target;
      if (
        event.key === "ArrowRight" &&
        active.tagName === "SUMMARY" &&
        active.parentElement instanceof HTMLDetailsElement
      ) {
        const details = active.parentElement;
        details.open = true;
        placeSubmenu(details);
        focusItem(menuItems(directMenu(details), root)[0]);
        event.preventDefault();
        return;
      }
      if (event.key === "ArrowLeft") {
        const details = active.closest("details");
        if (details instanceof HTMLDetailsElement && details.open) {
          details.open = false;
          focusItem(
            Array.from(details.children).find((child) =>
              child.tagName === "SUMMARY"
            ),
          );
          event.preventDefault();
          return;
        }
      }

      const activeMenu = active.closest("[role='menu']");
      const menu = activeMenu && root.contains(activeMenu)
        ? activeMenu
        : directMenu(root);
      const items = menuItems(menu, root);
      if (items.length === 0) return;
      let index = Math.max(0, items.indexOf(active));
      if (event.key === "ArrowDown") {
        index = (index + 1) % items.length;
      } else if (event.key === "ArrowUp") {
        index = (index + items.length - 1) % items.length;
      } else if (event.key === "Home") {
        index = 0;
      } else if (event.key === "End") {
        index = items.length - 1;
      } else if (
        event.key.length === 1 &&
        event.key.trim() &&
        !event.altKey &&
        !event.ctrlKey &&
        !event.metaKey
      ) {
        state.typeahead += event.key.toLocaleLowerCase();
        clearTimeout(state.timer);
        state.timer = setTimeout(() => {
          state.typeahead = "";
        }, 500);
        const found = items.findIndex((item) =>
          (item.getAttribute("aria-label") ?? item.textContent ?? "")
            .trim()
            .toLocaleLowerCase()
            .startsWith(state.typeahead)
        );
        if (found < 0) return;
        index = found;
      } else {
        return;
      }
      focusItem(items[index]);
      event.preventDefault();
    },
    true,
  );

  new MutationObserver((records) => {
    for (const record of records) {
      record.removedNodes.forEach((node) => visit(node, deactivate));
    }
    for (const record of records) {
      record.addedNodes.forEach((node) => visit(node, activate));
    }
  }).observe(document.documentElement, { childList: true, subtree: true });

  document.querySelectorAll(rootSelector).forEach(activate);
})();
