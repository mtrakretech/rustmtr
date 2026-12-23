// Viola's calendar is a same-origin iframe. WebKitGTK can drop wheel chaining,
// and its smooth-scroll CSS restarts an animation on each manual scrollTop write.
// Handle uncancelled vertical wheel events once, synchronously, with instant movement.
(() => {
  if (location.origin !== 'https://workspace.violakrd.com') return;
  function scroll(event) {
    if (event.defaultPrevented || !event.cancelable || event.ctrlKey || event.shiftKey || !event.deltaY || Math.abs(event.deltaX) >= Math.abs(event.deltaY)) return;
    const delta = event.deltaY * (event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? innerHeight : 1);
    const root = document.scrollingElement;
    const nodes = event.composedPath().filter(el => el instanceof HTMLElement);
    if (root && !nodes.includes(root)) nodes.push(root);
    for (const el of nodes) {
      const style = getComputedStyle(el);
      if (el !== root && !/^(auto|scroll|overlay)$/.test(style.overflowY)) continue;
      if (el === root && /hidden|clip/.test(style.overflowY)) continue;
      const max = el.scrollHeight - el.clientHeight;
      if (max <= 1) continue;
      const before = el.scrollTop;
      const next = Math.max(0, Math.min(max, before + delta));
      if (next !== before) {
        event.preventDefault();
        el.scrollTo({top:next,behavior:'instant'});
        return;
      }
      if (style.overscrollBehaviorY !== 'auto') return;
    }
  }
  // Register last, so controls with their own wheel handling get first refusal.
  const install = () => window.addEventListener('wheel', scroll, {passive:false});
  if (document.readyState === 'complete') install();
  else window.addEventListener('load', install, {once:true});
})();
