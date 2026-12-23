// WebKitGTK occasionally drops vertical wheel chaining in Viola's nested scroll
// containers because the site installs a permanent non-passive horizontal listener.
// Let the site's handlers and native scrolling run first; only repair an unhandled,
// stationary vertical scroll. Never override cancelled gestures, zoom or horizontal scroll.
(() => {
  if (location.origin !== 'https://workspace.violakrd.com') return;
  window.addEventListener('wheel', event => {
    if (event.ctrlKey || event.shiftKey || Math.abs(event.deltaX) >= Math.abs(event.deltaY)) return;
    const candidates = [];
    for (let el of event.composedPath()) {
      if (!(el instanceof HTMLElement)) continue;
      const style = getComputedStyle(el);
      if (/(auto|scroll)/.test(style.overflowY) && el.scrollHeight > el.clientHeight + 2) {
        candidates.push([el, el.scrollTop]);
        if (style.overscrollBehaviorY !== 'auto') break;
      }
    }
    const root = document.scrollingElement;
    if (root && !candidates.some(([el]) => el === root) && root.scrollHeight > root.clientHeight + 2 && !/hidden|clip/.test(getComputedStyle(root).overflowY)) {
      candidates.push([root, root.scrollTop]);
    }
    if (!candidates.length) return;
    requestAnimationFrame(() => {
      if (event.defaultPrevented || candidates.some(([el, top]) => el.scrollTop !== top)) return;
      const delta = event.deltaY * (event.deltaMode === 1 ? 33 : event.deltaMode === 2 ? innerHeight : 1);
      for (const [el, top] of candidates) {
        if (delta > 0 ? top < el.scrollHeight - el.clientHeight - 1 : top > 0) {
          el.scrollTop += delta;
          break;
        }
      }
    });
  }, {passive:true});
})();
