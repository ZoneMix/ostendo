// Just enough of a browser for tests to run the served pages' own scripts.
class El {
  constructor(tag) {
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.text = "";
    this.options = [];
    this.style = { setProperty() {} };
    this.classList = { add() {}, remove() {}, toggle() {} };
  }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  set textContent(value) { this.children = []; this.text = String(value); }
  appendChild(child) { this.children.push(child); return child; }
  closest(tag) { return this.tagName === tag.toUpperCase() ? this : null; }
  focus() { document.activeElement = this; }
  blur() { document.activeElement = document.body; }
}
const ids = {}, listeners = {}, stored = {}, sent = [];
const body = new El("body");
globalThis.document = {
  body,
  activeElement: body,
  documentElement: new El("html"),
  createElement: (tag) => new El(tag),
  createTextNode: (text) => Object.assign(new El("#text"), { text }),
  getElementById: (id) => (ids[id] ??= new El("div")),
  querySelector: () => null,
  addEventListener: (type, listener) => (listeners[type] ??= []).push(listener),
};
globalThis.window = globalThis;
globalThis.location = { host: "test", hash: "" };
Object.defineProperty(globalThis, "localStorage", {
  value: { getItem: (k) => stored[k] ?? null, setItem: (k, v) => { stored[k] = v; } },
});
let socket;
globalThis.WebSocket = class {
  constructor() { socket = this; this.readyState = 1; }
  send(text) { sent.push(JSON.parse(text)); }
};
const receive = (message) => socket.onmessage({ data: JSON.stringify(message) });
const fire = (type, event) => (listeners[type] ?? []).forEach((l) =>
  l({ target: document.activeElement, preventDefault() {}, ...event }));
const check = (ok, what) => { if (!ok) { console.log("failed: " + what); process.exitCode = 1; } };
