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

/**
 * Moves focus into a dialog as it opens, and back where it was after:
 * `{@attach focusFirst}` on its element. It goes to the first control there
 * is a use for, or the dialog itself. Buttons that only close it, or that
 * undo something at a stray key press, are marked `data-not-first`.
 */
export function focusFirst(dialog: HTMLElement) {
  const before = document.activeElement as HTMLElement | null;
  // Else a field of its own already took it.
  if (!dialog.contains(before)) {
    const first = [...dialog.querySelectorAll<HTMLElement>(STOPS)].find((el) => !el.matches(":disabled, [data-not-first]") && el.getClientRects().length > 0);
    // In a row of choices, the one that's chosen.
    const chosen = first?.closest("[role=radiogroup], [role=tablist], nav")?.querySelector<HTMLElement>("[aria-checked=true], [aria-selected=true], [aria-current=true]");
    if (!dialog.hasAttribute("tabindex")) dialog.tabIndex = -1;
    (chosen ?? first ?? dialog).focus({ preventScroll: true });
  }
  return () => {
    const now = document.activeElement;
    // Unless something else has it by now.
    if (!now || now === document.body || dialog.contains(now)) before?.focus();
  };
}
