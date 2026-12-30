/**
 * With a tab of a tab list, or a choice of a radio group, focused, the arrow
 * keys go to the one before or after it, and Home and End to the first or
 * last, and choose it. Says whether `e` was such a key.
 */
export function choiceKeys(e: KeyboardEvent): boolean {
  if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || !(e.target instanceof Element)) return false;
  const at = e.target.closest<HTMLElement>("[role=tab], [role=radio]");
  const group = at?.closest("[role=tablist], [role=radiogroup]");
  if (!at || !group) return false;
  const all = [...group.querySelectorAll<HTMLElement>("[role=tab], [role=radio]")].filter((x) => !x.matches(":disabled"));
  const i = all.indexOf(at);
  const to = { ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1 + all.length, ArrowUp: i - 1 + all.length, Home: 0, End: all.length - 1 }[e.key];
  if (to === undefined) return false;
  e.preventDefault();
  const next = all[to % all.length];
  next.focus();
  next.click();
  return true;
}
