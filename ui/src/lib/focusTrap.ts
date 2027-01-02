// What takes focus by itself, unless taken out of the Tab order.
const STOPS = ["a[href]", "button", "input", "select", "textarea", "summary", "audio[controls]", "video[controls]", "[contenteditable]:not([contenteditable='false'])", "[tabindex]"]
  .map((s) => `${s}:not([tabindex='-1'])`)
  .join(", ");

/**
 * Keeps Tab inside a modal dialog: `{@attach focusTrap}` on its element.
 *
 * It moves focus itself on every Tab rather than only at the first and last
 * control. WebKit leaves buttons out of its own Tab order (unless the Mac's
 * keyboard navigation setting is on), so what it would go to next can be
 * past the dialog's end while focus is in its middle.
 *
 * With another modal open over it, the dialog is inert and leaves Tab alone.
 */
export function focusTrap(dialog: HTMLElement) {
  function onKey(e: KeyboardEvent) {
    // One inside this one has it for itself.
    if (e.key !== "Tab" || e.defaultPrevented || dialog.closest("[inert]") || dialog.querySelector("[aria-modal]")) return;
    e.preventDefault();
    const stops = [...dialog.querySelectorAll<HTMLElement>(STOPS)].filter((el) => !el.matches(":disabled") && el.getClientRects().length > 0);
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const to = at < 0 ? (e.shiftKey ? stops.length - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + stops.length) % stops.length;
    (stops[to] ?? dialog).focus();
  }
  window.addEventListener("keydown", onKey);
  return () => window.removeEventListener("keydown", onKey);
}

// Track whether the currently focused element was reached via keyboard
// navigation (Tab / arrow keys / Home / End) or restored to one that was,
// versus focused by a pointer press.
let keyboardEl: EventTarget | null = null;
let pointerEl: EventTarget | null = null;
let movingByKey = false;
let pressingPointer = false;
let lastInputPointer = false;

const FOCUS_KEYS = new Set(["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"]);

export function noteKeyDown(e: KeyboardEvent) {
  movingByKey = FOCUS_KEYS.has(e.key);
  pressingPointer = false;
  lastInputPointer = false;
}

export function notePointerDown() {
  movingByKey = false;
  pressingPointer = true;
  lastInputPointer = true;
}

export function notePointerUp() {
  pressingPointer = false;
}

export function noteFocusIn(e: FocusEvent) {
  keyboardEl = movingByKey ? e.target : null;
  pointerEl = pressingPointer ? e.target : null;
}

export function isKeyboardFocus(target: EventTarget | null): boolean {
  return target !== null && target === keyboardEl;
}

export function isLastInputPointer(): boolean {
  return lastInputPointer;
}

export function blurActiveElement() {
  if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body) {
    document.activeElement.blur();
  }
}

/** Focuses `el` as if the keyboard went there: Space and Return press it. */
export function focusByKey(el: HTMLElement, options?: FocusOptions) {
  const before = [movingByKey, pressingPointer] as const;
  [movingByKey, pressingPointer] = [true, false];
  try {
    el.focus(options);
  } finally {
    [movingByKey, pressingPointer] = before;
  }
}

/**
 * Captures the currently focused element before a menu, panel or dialog takes
 * focus, and returns a function that restores it on close (skipping elements
 * that were only pointer-focused, and preserving keyboard-focus state).
 */
export function rememberFocus() {
  const active = document.activeElement as HTMLElement | null;
  const before = active && active !== document.body && active !== pointerEl ? active : null;
  const wasKeyboard = before !== null && before === keyboardEl;
  return (canRestore: () => boolean = () => true) => {
    if (!before?.isConnected || !canRestore()) return;
    const prevMoving = movingByKey;
    const prevPressing = pressingPointer;
    movingByKey = wasKeyboard;
    pressingPointer = false;
    try {
      before.focus({ preventScroll: true });
    } finally {
      movingByKey = prevMoving;
      pressingPointer = prevPressing;
    }
  };
}

/**
 * Moves focus into a dialog as it opens, and back where it was after:
 * `{@attach focusFirst}` on its element. It goes to the first control there
 * is a use for, or the dialog itself. Buttons that only close it, or that
 * undo something at a stray key press, are marked `data-not-first`.
 */
export function focusFirst(dialog: HTMLElement) {
  const restore = rememberFocus();
  // Else a field of its own already took it.
  if (!dialog.contains(document.activeElement)) {
    const first = [...dialog.querySelectorAll<HTMLElement>(STOPS)].find((el) => !el.matches(":disabled, [data-not-first]") && el.getClientRects().length > 0);
    // In a row of choices, the one that's chosen.
    const chosen = first?.closest("[role=radiogroup], [role=tablist], nav")?.querySelector<HTMLElement>("[aria-checked=true], [aria-selected=true], [aria-current=true]");
    if (!dialog.hasAttribute("tabindex")) dialog.tabIndex = -1;
    (chosen ?? first ?? dialog).focus({ preventScroll: true });
  }
  return () => {
    restore(() => {
      const now = document.activeElement;
      // Unless something else has it by now.
      return !now || now === document.body || dialog.contains(now);
    });
  };
}
