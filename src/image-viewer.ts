type Point = { x: number; y: number };
type Box = { width: number; height: number };
type View = Point & { scale: number };

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function place(offset: number, size: number, frame: number): number {
  return size <= frame ? (frame - size) / 2 : clamp(offset, frame - size, 0);
}

export function imageLayout(frame: Box, image: Box) {
  const widthScale = Math.min(1, frame.width / image.width);
  const fit = Math.min(widthScale, frame.height / image.height);
  const initial = image.height >= image.width * 2 ? widthScale : fit;
  const max = Math.max(1, widthScale * 6);
  function view(scale: number, x: number, y: number): View {
    return { scale, x: place(x, image.width * scale, frame.width), y: place(y, image.height * scale, frame.height) };
  }
  function move(previous: View, scale: number, from: Point, to: Point = from): View {
    // A +/− cycle can land one floating-point step above fit, keeping
    // zoom-out enabled and treating an unzoomed image as pannable.
    const next = scale <= fit * (1 + Number.EPSILON) ? fit : clamp(scale, fit, max);
    const ratio = next / previous.scale;
    // The image coordinate under the old midpoint follows the new midpoint.
    return view(next, to.x - (from.x - previous.x) * ratio, to.y - (from.y - previous.y) * ratio);
  }
  return { fit, widthScale, initial, max, view, move };
}

const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);

export function mountImageViewer(dialog: HTMLDialogElement, body: HTMLElement, image: HTMLImageElement): () => void {
  dialog.classList.add('image-viewer');
  const viewport = document.createElement('div');
  viewport.className = 'image-viewport';
  image.draggable = false;
  image.classList.add('reader-image');
  viewport.append(image);
  const controls = document.createElement('div');
  controls.className = 'image-zoom';
  controls.innerHTML = '<button type="button" class="quiet" aria-label="缩小图片">−</button><output aria-label="缩放比例"></output><button type="button" class="quiet" aria-label="放大图片">＋</button><button type="button" class="quiet">适应</button><button type="button" class="quiet">适宽</button>';
  const [minus, plus, fit, width] = controls.querySelectorAll('button');
  const label = controls.querySelector('output')!;
  controls.hidden = true;
  body.replaceChildren(viewport, controls);
  let layout: ReturnType<typeof imageLayout>;
  let view: View;
  let center: Point;
  const points = new Map<number, Point>();
  type Tap = Point & { time: number };
  let down: Tap | null = null;
  let tap: Tap | null = null;

  function draw(next: View): void {
    view = next;
    image.style.transform = `translate3d(${view.x}px,${view.y}px,0) scale(${view.scale})`;
    label.textContent = Math.round(view.scale * 100) + '%';
    minus.disabled = view.scale <= layout.fit;
    plus.disabled = view.scale >= layout.max;
    width.hidden = layout.widthScale === layout.fit;
  }
  function measure(reset = false): void {
    const frame = { width: viewport.clientWidth, height: viewport.clientHeight };
    if (!image.naturalWidth || !frame.width || !frame.height || !viewport.isConnected) return;
    const next = imageLayout(frame, { width: image.naturalWidth, height: image.naturalHeight });
    const midpoint = { x: frame.width / 2, y: frame.height / 2 };
    const old = layout;
    layout = next;
    if (reset || !old || view.scale === old.fit) {
      draw(next.view(reset || !old ? next.initial : next.fit, 0, 0));
    } else {
      draw(next.move(view, view.scale * next.widthScale / old.widthScale, center, midpoint));
    }
    center = midpoint;
  }
  function loaded(): void {
    controls.hidden = false;
    measure(true);
  }
  const observer = new ResizeObserver(() => measure());
  observer.observe(viewport);
  image.addEventListener('load', loaded);
  image.addEventListener('error', () => { controls.hidden = true; });
  if (image.complete && image.naturalWidth) loaded();
  minus.onclick = () => draw(layout.move(view, view.scale / 1.5, center));
  plus.onclick = () => draw(layout.move(view, view.scale * 1.5, center));
  fit.onclick = () => draw(layout.view(layout.fit, 0, 0));
  width.onclick = () => draw(layout.view(layout.widthScale, 0, 0));

  function point(event: PointerEvent): Point {
    const rect = viewport.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  }
  function gesture() {
    const [a, b] = points.values();
    return b ? { at: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }, distance: distance(a, b) }
      : { at: a, distance: 1 };
  }
  viewport.addEventListener('pointerdown', event => {
    if (!layout || event.button !== 0 || points.size >= 2) return;
    viewport.setPointerCapture(event.pointerId);
    const p = point(event);
    points.set(event.pointerId, p);
    down = points.size === 1 ? { ...p, time: event.timeStamp } : null;
    if (!down) tap = null;
  });
  viewport.addEventListener('pointermove', event => {
    if (!points.has(event.pointerId)) return;
    const p = point(event);
    if (down && distance(down, p) < 5) return;
    down = tap = null;
    const previous = gesture();
    points.set(event.pointerId, p);
    const current = gesture();
    if (previous.distance > 0) draw(layout.move(view, view.scale * current.distance / previous.distance, previous.at, current.at));
  });
  function release(event: PointerEvent): void {
    if (!points.delete(event.pointerId)) return;
    const p = point(event);
    if (event.type === 'pointerup' && down && event.timeStamp - down.time < 300 && distance(down, p) < 8) {
      if (tap && event.timeStamp - tap.time < 320 && distance(tap, p) < 30) {
        const scale = view.scale > layout.initial ? layout.initial : layout.initial * 2.5;
        draw(layout.move(view, scale, p));
        tap = null;
      } else tap = { ...p, time: event.timeStamp };
    }
    down = null;
  }
  viewport.addEventListener('pointerup', release);
  viewport.addEventListener('pointercancel', release);
  viewport.addEventListener('lostpointercapture', release);
  const dispose = () => {
    observer.disconnect();
    image.removeEventListener('load', loaded);
    dialog.removeEventListener('close', dispose);
    dialog.classList.remove('image-viewer');
  };
  dialog.addEventListener('close', dispose);
  return dispose;
}
