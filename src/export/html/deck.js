const slides = [...document.querySelectorAll('.slide')];
const position = document.getElementById('position');
const fitted = new Set();
let current = 0;

// Shrinks slides taller than the stage. Each round writes every size and then
// reads every height, so it costs one layout however many slides there are.
function fit(list) {
  const fresh = list.filter(slide => !fitted.has(slide));
  fresh.forEach(slide => {
    fitted.add(slide);
    slide.classList.add('measuring');
  });
  let tall = fresh.map(slide => {
    const flow = slide.querySelector('.flow');
    // A column is a size container, so what sticks out of it does not count
    // toward the width of the flow.
    const boxes = [flow, ...flow.querySelectorAll('.columns > div')];
    const ratio = Math.min(flow.clientHeight / flow.scrollHeight,
      ...boxes.map(box => box.clientWidth / box.scrollWidth));
    // Sizes scale together and smaller text only wraps less, so this ratio
    // fits, less a little for rounding; the search looks for a larger one.
    return { slide, flow, boxes, ratio, low: 0.985 * ratio, high: 1 };
  }).filter(t => t.ratio < 1);
  for (let round = 0; round < 6; round++) {
    for (const t of tall) {
      t.size = (t.low + t.high) / 2;
      t.slide.style.setProperty('--fit', t.size);
    }
    const fits = tall.map(({ flow, boxes }) => flow.scrollHeight <= flow.clientHeight
      && boxes.every(box => box.scrollWidth <= box.clientWidth));
    tall = tall.map((t, i) => (fits[i] ? { ...t, low: t.size } : { ...t, high: t.size }));
  }
  tall.forEach(t => t.slide.style.setProperty('--fit', t.low));
  fresh.forEach(slide => slide.classList.remove('measuring'));
}

function show(n) {
  slides[current].classList.remove('active');
  current = Math.max(0, Math.min(n, slides.length - 1));
  const slide = slides[current];
  slide.classList.add('active');
  fit([slide]);
  position.style.cssText = slide.style.cssText; // the slide's own theme
  document.getElementById('progress').style.width = (100 * (current + 1) / slides.length) + '%';
  document.getElementById('counter').textContent = (current + 1) + ' / ' + slides.length;
  // Replaced, not pushed: Back leaves the deck instead of retracing it.
  if (linked() !== current) location.replace('#' + (current + 1));
}

// The slide the address names (`#12`), if any.
function linked() {
  const n = /^#(\d+)$/.exec(location.hash);
  return n ? n[1] - 1 : null;
}

const STEPS = {
  ArrowRight: 1, PageDown: 1, ' ': 1, l: 1,
  ArrowLeft: -1, PageUp: -1, Backspace: -1, h: -1,
};

addEventListener('keydown', e => {
  // Shift with a named key extends a text selection.
  if (e.ctrlKey || e.altKey || e.metaKey || (e.shiftKey && e.key.length > 1)) return;
  if (e.key in STEPS) show(current + STEPS[e.key]);
  else if (e.key === 'Home') show(0);
  else if (e.key === 'End') show(slides.length - 1);
  else if (e.key === 'n' || e.key === 'N') document.body.classList.toggle('show-notes');
  else return;
  e.preventDefault();
});

let touch = null;
addEventListener('touchstart', e => {
  const [t] = e.touches;
  touch = e.touches.length === 1 ? { x: t.clientX, y: t.clientY, at: e.timeStamp } : null;
}, { passive: true });
addEventListener('touchend', e => {
  const start = touch;
  touch = null;
  if (!start || e.target.closest('.notes') || !getSelection().isCollapsed) return;
  // Zoomed in, a finger pans.
  if (visualViewport.scale > 1.05) return;
  const [t] = e.changedTouches;
  const dx = t.clientX - start.x;
  const dy = t.clientY - start.y;
  let step;
  if (Math.abs(dx) > 40 && Math.abs(dx) > 2 * Math.abs(dy)) {
    step = dx < 0 ? 1 : -1;
  } else if (Math.hypot(dx, dy) < 10 && e.timeStamp - start.at < 400 && !e.target.closest('a')) {
    step = t.clientX < innerWidth / 3 ? -1 : 1;
  } else {
    return;
  }
  // Or the click that follows would land on a link of the slide now shown.
  e.preventDefault();
  show(current + step);
}, { passive: false });

addEventListener('hashchange', () => {
  const n = linked();
  if (n !== null && n !== current) show(n);
});
addEventListener('beforeprint', () => fit(slides));

show(linked() ?? 0);
