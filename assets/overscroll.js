(() => {
  if (window.hkOverscroll) return;
  window.hkOverscroll = true;
  const vertical = '.nearby-list, .search-results, .favourites-list, .mtr-directions, .lrt-platform-list';
  const horizontal = '.mode-chips, .route-eta-row, .keypad-letters';
  const selector = `${vertical}, ${horizontal}`;
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
  let gesture;
  let blocked;

  function fade(el) {
    if (el.matches?.(vertical)) el.classList.toggle('scroll-top-fade', el.scrollTop > 1);
  }
  document.addEventListener('scroll', event => fade(event.target), true);
  function reset() {
    if (!gesture) return;
    const { el, pulled } = gesture;
    if (pulled) {
      blocked = { el, until: Date.now() + 400 };
      el.classList.add('edge-return');
      el.style.setProperty('--edge-x', '0px');
      el.style.setProperty('--edge-y', '0px');
      setTimeout(() => {
        el.classList.remove('edge-return');
        el.style.removeProperty('--edge-x');
        el.style.removeProperty('--edge-y');
      }, 360);
    }
    gesture = undefined;
  }
  document.addEventListener('touchstart', event => {
    reset();
    if (reduced.matches || event.touches.length !== 1) return;
    const el = event.target.closest?.(selector);
    if (!el || el.classList.contains('edge-return')) return;
    const touch = event.touches[0];
    gesture = { el, x: touch.clientX, y: touch.clientY, horizontal: el.matches(horizontal) };
  }, { passive: true });
  document.addEventListener('touchmove', event => {
    if (!gesture) return;
    if (event.touches.length !== 1 || reduced.matches) { reset(); return; }
    const g = gesture;
    const touch = event.touches[0];
    const dx = touch.clientX - g.x;
    const dy = touch.clientY - g.y;
    if (!g.axis) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < 8) return;
      g.axis = Math.abs(dx) > Math.abs(dy) ? 'x' : 'y';
      if ((g.axis === 'x') !== g.horizontal) { gesture = undefined; return; }
    }
    const delta = g.horizontal ? dx : dy;
    const position = g.horizontal ? g.el.scrollLeft : g.el.scrollTop;
    const extent = g.horizontal ? g.el.scrollWidth - g.el.clientWidth : g.el.scrollHeight - g.el.clientHeight;
    if (extent <= 0 && !g.horizontal) { gesture = undefined; return; }
    const edge = (position <= 1 && delta > 0) || (position >= extent - 1 && delta < 0);
    if (!edge && !g.pulled) {
      g.x = touch.clientX;
      g.y = touch.clientY;
      return;
    }
    if (!event.cancelable) return;
    event.preventDefault();
    g.pulled = true;
    const offset = 48 * Math.tanh(delta / 160);
    g.el.style.setProperty(g.horizontal ? '--edge-x' : '--edge-y', `${offset}px`);
  }, { passive: false });
  document.addEventListener('touchend', reset, { passive: true });
  document.addEventListener('touchcancel', reset, { passive: true });
  document.addEventListener('click', event => {
    if (blocked && Date.now() < blocked.until && blocked.el.contains(event.target)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }, true);
})();
