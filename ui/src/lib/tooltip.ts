// Hints for elements with data-tip, drawn like the app's menus. The
// webview's own, from title=, are Windows tooltips in system colours that
// can outlive the pointer.

/** How long the pointer rests before the first hint shows. */
const DELAY = 600;
/** Within this long of one hiding, the next shows at once, as native ones do. */
const WARM = 400;
const GAP = 6;
/** Keys that move focus. */
const MOVE_KEYS = new Set(["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"]);

export function installTooltips() {
  const tip = document.createElement("div");
  tip.className = "tip";
  tip.setAttribute("role", "tooltip");
  document.body.append(tip);

  let target: HTMLElement | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let hiddenAt = 0;
  // A hint can change while it shows, like a download's progress.
  const watch = new MutationObserver(() => {
    if (target?.dataset.tip) place(target);
    else hide();
  });

  function place(el: HTMLElement) {
    tip.textContent = el.dataset.tip ?? "";
    tip.classList.add("on");
    const r = el.getBoundingClientRect();
    const { offsetWidth: w, offsetHeight: h } = tip;
    // Below the element, or above it near the bottom of the window.
    let top = r.bottom + GAP;
    if (top + h > innerHeight - GAP) top = r.top - h - GAP;
    const left = Math.max(GAP, Math.min(r.left + r.width / 2 - w / 2, innerWidth - w - GAP));
    tip.style.left = `${left}px`;
    tip.style.top = `${Math.max(GAP, top)}px`;
  }

  function show(el: HTMLElement) {
    clearTimeout(timer);
    target = el;
    const go = () => {
      if (target !== el || !el.isConnected || !el.dataset.tip) return;
      // Not over the menu a button has open.
      if (el.getAttribute("aria-expanded") === "true") return;
      // A name that is its own hint only needs one when it's cut off.
      if (el.dataset.tip === el.textContent?.trim() && el.scrollWidth <= el.clientWidth) return;
      place(el);
      watch.observe(el, { attributes: true, attributeFilter: ["data-tip"] });
    };
    if (performance.now() - hiddenAt < WARM) go();
    else timer = setTimeout(go, DELAY);
  }

  function hide() {
    clearTimeout(timer);
    watch.disconnect();
    if (tip.classList.contains("on")) hiddenAt = performance.now();
    tip.classList.remove("on");
    target = null;
  }

  document.addEventListener("pointerover", (e) => {
    const el = (e.target as Element).closest<HTMLElement>("[data-tip]");
    if (el === target) return;
    hide();
    if (el) show(el);
  });
  // Leaving the window.
  document.addEventListener("pointerout", (e) => {
    if (!e.relatedTarget) hide();
  });
  // Only focus the keyboard moved shows a hint: not a dialog focusing its
  // first button as it opens (from a shortcut, which counts as keyboard).
  let keyMoved = false;
  document.addEventListener("focusin", (e) => {
    const el = (e.target as Element).closest<HTMLElement>("[data-tip]");
    if (keyMoved && el?.matches(":focus-visible")) show(el);
  });
  document.addEventListener("focusout", hide);
  document.addEventListener("pointerdown", () => {
    keyMoved = false;
    hide();
  }, true);
  document.addEventListener("keydown", (e) => {
    keyMoved = MOVE_KEYS.has(e.key);
    hide();
  }, true);
  document.addEventListener("scroll", hide, true);
  window.addEventListener("blur", hide);
}
