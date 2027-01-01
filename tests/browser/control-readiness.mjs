// Serialized into the fixture page by browser harnesses. Resolve readiness
// before performing one input or click; never retry the action itself.
export async function readyBrowserControl(resolve, description, timeoutMs = 5000) {
  const deadline = performance.now() + timeoutMs;
  let previous;
  let stable = 0;
  while (performance.now() < deadline) {
    const element = resolve();
    if (element?.getClientRects().length) {
      element.scrollIntoView({ block: 'center', inline: 'nearest' });
      let blocked = element.matches(':disabled') || element.getAttribute('aria-disabled') === 'true';
      for (let ancestor = element; ancestor && !blocked; ancestor = ancestor.parentElement) {
        const style = getComputedStyle(ancestor);
        blocked = ancestor.inert || ancestor.getAttribute('aria-hidden') === 'true'
          || style.visibility === 'hidden' || Number(style.opacity) === 0
          || ['data-enter', 'data-leave', 'data-transition', 'data-closed'].some(attribute => ancestor.hasAttribute(attribute))
          || (ancestor.getAnimations?.() || []).some(animation =>
            typeof CSSTransition !== 'undefined' && animation instanceof CSSTransition
            && (animation.pending || !['finished', 'idle'].includes(animation.playState)));
      }
      const rect = element.getBoundingClientRect();
      const point = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
      const hit = document.elementFromPoint(point.x, point.y);
      const ready = !blocked && hit && element.contains(hit);
      stable = ready && previous && Math.abs(previous.x - point.x) < .1 && Math.abs(previous.y - point.y) < .1 ? stable + 1 : 0;
      if (stable >= 2) return { element, point };
      previous = ready ? point : undefined;
    } else { previous = undefined; stable = 0; }
    await new Promise(resolveFrame => {
      const finish = () => { clearTimeout(timer); cancelAnimationFrame(frame); resolveFrame(); };
      const timer = setTimeout(finish, Math.max(1, deadline - performance.now()));
      const frame = requestAnimationFrame(finish);
    });
  }
  throw new Error('Control did not finish entering and become stable and clickable: ' + description);
}
