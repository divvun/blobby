// Fixed Dioxus web/desktop modal host. This file is packaged as an asset and
// loaded through document::Script; no runtime source text is evaluated.
// [spec:nd:sem:target.overlay.modality]
(() => {
  const runtimeKey = Symbol.for("ndesign.modal.runtime");
  if (globalThis[runtimeKey]) return;
  globalThis[runtimeKey] = true;

  const selector = "dialog[data-nd-modal]";
  const focusableSelector = [
    "a[href]",
    "button:not([disabled])",
    "input:not([disabled])",
    "select:not([disabled])",
    "textarea:not([disabled])",
    "[contenteditable]:not([contenteditable='false'])",
    "[tabindex]:not([tabindex='-1'])",
  ].join(",");
  const states = new WeakMap();
  const stack = [];
  let bodyOverflow = "";

  const top = () => stack[stack.length - 1];

  function isAvailable(element) {
    return !element.closest("[hidden], [inert], [aria-hidden='true']");
  }

  function focusable(dialog) {
    return Array.from(dialog.querySelectorAll(focusableSelector)).filter(
      (element) => element instanceof HTMLElement && isAvailable(element),
    );
  }

  function focusInitial(dialog) {
    const requested = dialog.querySelector("[autofocus]");
    if (requested instanceof HTMLElement && isAvailable(requested)) {
      requested.focus();
      return;
    }
    (focusable(dialog)[0] ?? dialog).focus();
  }

  function activate(dialog) {
    if (states.has(dialog) || !dialog.isConnected) return;

    const previousFocus = document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
    const onCancel = (event) => event.preventDefault();
    const onKeyDown = (event) => {
      if (top() !== dialog || event.key !== "Tab") return;
      const items = focusable(dialog);
      if (items.length === 0) {
        event.preventDefault();
        dialog.focus();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (event.shiftKey && (active === first || active === dialog)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && active === last) {
        event.preventDefault();
        first.focus();
      }
    };

    states.set(dialog, { previousFocus, onCancel, onKeyDown });
    if (stack.length === 0) {
      bodyOverflow = document.body.style.overflow;
      document.body.style.overflow = "hidden";
    }
    stack.push(dialog);
    dialog.addEventListener("cancel", onCancel);
    dialog.addEventListener("keydown", onKeyDown);

    // `open` is emitted as the SSR/no-runtime floor. Upgrade that ordinary
    // open dialog into the native top layer once the fixed host is available.
    if (dialog.open) dialog.close();
    dialog.showModal();
    focusInitial(dialog);
  }

  function deactivate(dialog) {
    const state = states.get(dialog);
    if (!state) return;
    const index = stack.indexOf(dialog);
    const wasTop = index === stack.length - 1;

    // If a consumer removes a parent before its nested modal, preserve the
    // parent's restoration destination for the remaining top layer.
    for (let i = index + 1; i < stack.length; i += 1) {
      const above = states.get(stack[i]);
      if (above?.previousFocus && dialog.contains(above.previousFocus)) {
        above.previousFocus = state.previousFocus;
      }
    }
    if (index >= 0) stack.splice(index, 1);

    dialog.removeEventListener("cancel", state.onCancel);
    dialog.removeEventListener("keydown", state.onKeyDown);
    states.delete(dialog);
    if (dialog.open) dialog.close();

    if (stack.length === 0) {
      document.body.style.overflow = bodyOverflow;
    }
    if (wasTop) {
      if (state.previousFocus?.isConnected) {
        state.previousFocus.focus();
      } else if (top()) {
        focusInitial(top());
      }
    }
  }

  function visit(node, callback) {
    if (node instanceof HTMLDialogElement && node.matches(selector)) {
      callback(node);
    }
    if (node instanceof Element || node instanceof DocumentFragment) {
      node.querySelectorAll(selector).forEach(callback);
    }
  }

  document.addEventListener(
    "focusin",
    (event) => {
      const dialog = top();
      if (
        dialog &&
        event.target instanceof Node &&
        !dialog.contains(event.target)
      ) {
        focusInitial(dialog);
      }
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

  document.querySelectorAll(selector).forEach(activate);
})();
