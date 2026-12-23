// Minimal DOM shim for the dashboard tests (no jsdom). innerHTML & friends throw on purpose.
export class FText {
  constructor(t) { this.data = String(t); this.parentNode = null; }
  get textContent() { return this.data; }
  set textContent(v) { this.data = String(v); }
}

const banned = (name) => ({ get() { throw new Error(`${name} must not be used`); }, set() { throw new Error(`${name} must not be used`); } });

export class FElement {
  constructor(tag, ns = null) {
    this.tagName = tag.toUpperCase(); this.localName = tag; this.namespaceURI = ns;
    this.children = []; this.parentNode = null; this.attrs = new Map(); this.listeners = new Map();
    this.hidden = false; this.disabled = false; this.value = ''; this.focused = false;
    const style = {}; style.setProperty = (k, v) => { style[k] = v; }; this.style = style;
    const self = this;
    this.classList = {
      contains: (c) => (self.attrs.get('class') ?? '').split(/\s+/).includes(c),
      toggle: (c, on) => {
        const s = new Set((self.attrs.get('class') ?? '').split(/\s+/).filter(Boolean));
        if (on) s.add(c); else s.delete(c);
        self.attrs.set('class', [...s].join(' '));
      },
    };
  }
  get className() { return this.attrs.get('class') ?? ''; }
  get textContent() { return this.children.map((c) => c.textContent).join(''); }
  set textContent(v) { this.#drop(); if (v !== '') this.append(new FText(v)); }
  #drop() { for (const c of this.children) c.parentNode = null; this.children = []; }
  append(...nodes) { for (const n of nodes) { const node = typeof n === 'string' ? new FText(n) : n; node.parentNode = this; this.children.push(node); } }
  appendChild(n) { this.append(n); return n; }
  replaceChildren(...nodes) { this.#drop(); this.append(...nodes); }
  remove() { if (this.parentNode) { this.parentNode.children = this.parentNode.children.filter((c) => c !== this); this.parentNode = null; } }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  addEventListener(t, fn) { if (!this.listeners.has(t)) this.listeners.set(t, []); this.listeners.get(t).push(fn); }
  dispatch(type, extra = {}) {
    const ev = { type, target: this, preventDefault() { this.defaultPrevented = true; }, ...extra };
    for (const fn of this.listeners.get(type) ?? []) fn(ev);
    return ev;
  }
  focus() { this.focused = true; if (this.ownerDocument) this.ownerDocument.activeElement = this; }
  select() {}
  walk(pred, out = []) {
    for (const c of this.children) if (c instanceof FElement) { if (pred(c)) out.push(c); c.walk(pred, out); }
    return out;
  }
  find(pred) { return this.walk(pred)[0] ?? null; }
}
for (const n of ['innerHTML', 'outerHTML']) Object.defineProperty(FElement.prototype, n, banned(n));
FElement.prototype.insertAdjacentHTML = () => { throw new Error('insertAdjacentHTML must not be used'); };

export function makeDoc(htmlSource) {
  const body = new FElement('body');
  const byId = new Map();
  const docListeners = new Map();
  const doc = {
    body, hidden: false, activeElement: null,
    createElement: (t) => { const e = new FElement(t); e.ownerDocument = doc; return e; },
    createElementNS: (ns, t) => { const e = new FElement(t, ns); e.ownerDocument = doc; return e; },
    createTextNode: (t) => new FText(t),
    getElementById: (id) => byId.get(id) ?? null,
    addEventListener: (t, fn) => { if (!docListeners.has(t)) docListeners.set(t, []); docListeners.get(t).push(fn); },
    fire: (t, ev = {}) => { for (const fn of docListeners.get(t) ?? []) fn({ type: t, ...ev }); },
    execCommand: () => true,
  };
  for (const m of htmlSource.matchAll(/<(\w+)([^>]*?)\bid="([^"]+)"([^>]*)>/g)) {
    const e = doc.createElement(m[1]);
    e.setAttribute('id', m[3]);
    if (/\bhidden\b/.test(m[2] + m[4])) e.hidden = true;
    byId.set(m[3], e); body.append(e);
  }
  return doc;
}

export const textOf = (e) => e.textContent;
export const findByText = (root, text, tag) => root.find((e) => (!tag || e.localName === tag) && e.textContent === text);
export const allTags = (root, tag) => root.walk((e) => e.localName === tag);
