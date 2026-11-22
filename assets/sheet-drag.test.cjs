const assert = require("node:assert/strict");
const fs = require("node:fs");
const test = require("node:test");
const vm = require("node:vm");

const script = fs.readFileSync(require.resolve("./sheet-drag.js"), "utf8");

function setup(kind, { scrollHeight = 2000, clientHeight = 1000, scrollTop = 0 } = {}) {
    const listeners = new Map();
    const style = new Map();
    const attributes = new Map();
    const closeButton = { clicks: 0, click() { this.clicks += 1; } };
    const action = {
        getAttribute: () => "false",
        click() { this.clicks += 1; },
        clicks: 0,
        closest: (selector) => selector === "[data-draggable-sheet]" ? sheet : null,
    };
    const panel = {
        classList: { contains: (name) => panel.classes.has(name), add: (n) => panel.classes.add(n) },
        classes: new Set(),
        querySelector: (selector) =>
            selector === "[data-sheet-action]" ? action : null,
    };
    const sheet = {
        dataset: { draggableSheet: kind },
        isConnected: true,
        scrollTop,
        scrollHeight,
        clientHeight,
        querySelector: (selector) =>
            selector === "[data-sheet-action]" ? action
            : selector === ".route-sheet" ? panel : null,
        setAttribute: (name, value) => attributes.set(name, value),
        hasAttribute: (name) => attributes.has(name),
        removeAttribute: (name) => attributes.delete(name),
        style: { setProperty: style.set.bind(style), removeProperty: style.delete.bind(style) },
        get offsetHeight() {
            return 600;
        },
        animate: (frames) => {
            sheet.exit = frames.at(-1).translate;
            return { finished: Promise.resolve() };
        },
    };
    sheet.classList = { contains: (name) => name === "route-detail", add() {}, remove() {} };
    const grip = {
        closest: () => sheet,
        setPointerCapture: (id) => { sheet.captured = id; },
    };
    const target = { closest: (selector) => {
        if (selector === "[data-sheet-grip]") return grip;
        if (selector === ".route-sheet") return panel;
        if (selector === ".route-detail") return sheet;
        if (selector === '[data-draggable-sheet="route"]')
            return kind === "route" ? sheet : null;
        return null;
    } };

    const root = { addEventListener: (type, fn, opts) => listeners.set(type + (opts === true ? ":capture" : ""), fn) };
    vm.runInNewContext(script, {
        document: {
            documentElement: {},
            body: { classList: { add() {}, remove() {}, contains: () => false } },
            createElement: () => ({
                className: "",
                style: {},
                classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
                remove() {},
            }),
            querySelector: (selector) =>
                selector === ".app-shell" ? root
                : selector.includes("map-tool.close") ? closeButton : null,
        },
        matchMedia: () => ({ matches: false }),
        setTimeout: (fn) => { fn(); return 0; },
        clearTimeout: () => {},
        MutationObserver: class {
            observe() {}
            disconnect() {}
        },
        window: {
            innerHeight: 1000,
            addEventListener: () => {},
            setTimeout: (fn) => { fn(); return 0; },
        },
    });
    sheet.panel = panel;
    return { action, sheet, panel, style, attributes, closeButton, emit(type, payload) {
        listeners.get(type)({ type, isPrimary: true, button: 0, pointerId: 1, clientX: 0, clientY: 0, target, ...payload });
    }, emitScroll() {
        listeners.get("scroll:capture")({ target: sheet });
    }, emitTouch(type, y) {
        listeners.get(type)({ type, target, touches: [{ clientY: y }] });
    } };
}

test("a bookmark pull follows the pointer and dismisses only beyond the snap distance", async () => {
    const { action, sheet, style, attributes, emit } = setup("favourites");
    emit("pointerdown", { clientY: 50 });
    assert.equal(sheet.captured, 1);
    emit("pointermove", { clientY: 82 });
    assert.equal(style.get("--sheet-delta"), "32px");
    emit("pointerup", { clientY: 82 });
    assert.equal(action.clicks, 0);
    assert.equal(style.size, 0);
    assert.equal(attributes.size, 0);

    emit("pointerdown", { clientY: 50 });
    emit("pointerup", { clientY: 110 });
    assert.equal(sheet.exit, "0 600px");
    assert.equal(action.clicks, 0);
    await Promise.resolve();
    assert.equal(action.clicks, 1);
});

test("route sheet expands when the container scrolls past the halfway threshold", () => {
    const { action, sheet, emitScroll } = setup("route");
    // max scroll = 1000; threshold = min(120, 500) = 120.
    sheet.scrollTop = 60;
    emitScroll();
    assert.equal(action.clicks, 0);
    sheet.scrollTop = 200;
    emitScroll();
    assert.equal(action.clicks, 1);
    sheet.panel.classes.add("timeline-expanded");
    emitScroll();
    assert.equal(action.clicks, 1); // already expanded — no extra click
    sheet.scrollTop = 10;
    emitScroll();
    assert.equal(action.clicks, 2); // collapse back
});

test("pulling down past 90px at the top dismisses the sheet", () => {
    const { sheet, attributes, closeButton, emitTouch } = setup("route", { scrollTop: 0 });
    emitTouch("touchstart", 300);
    emitTouch("touchmove", 395);
    emitTouch("touchend", 395);
    assert.equal(attributes.get("data-dismissed"), "");
    assert.equal(closeButton.clicks, 1);
});

test("a shorter pull or a pull while scrolled leaves the sheet open", () => {
    const { sheet, attributes, closeButton, emitTouch } = setup("route", { scrollTop: 0 });
    emitTouch("touchstart", 300);
    emitTouch("touchmove", 360);
    emitTouch("touchend", 360);
    assert.equal(attributes.has("data-dismissed"), false);
    assert.equal(closeButton.clicks, 0);

    sheet.scrollTop = 400;
    emitTouch("touchstart", 300);
    emitTouch("touchmove", 420);
    emitTouch("touchend", 420);
    assert.equal(attributes.has("data-dismissed"), false);
    assert.equal(closeButton.clicks, 0);
});

test("cancelled, horizontal and off-grip gestures leave the card open", () => {
    const { action, style, emit } = setup("favourites");
    for (const type of ["pointercancel", "lostpointercapture"]) {
        emit("pointerdown", { clientY: 50 });
        emit("pointermove", { clientY: 120 });
        emit(type, { clientY: 120 });
        assert.equal(style.size, 0);
    }

    emit("pointerdown", { clientY: 50 });
    emit("pointerup", { clientY: 120 });
    // Second pull without reaching the snap distance never dismisses.
    assert.equal(style.size, 0);
    assert.equal(action.clicks, 0);
});
