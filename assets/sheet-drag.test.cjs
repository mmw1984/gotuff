const assert = require("node:assert/strict");
const fs = require("node:fs");
const test = require("node:test");
const vm = require("node:vm");

const script = fs.readFileSync(require.resolve("./sheet-drag.js"), "utf8");

function setup(kind, expanded = false) {
    const listeners = new Map();
    const style = new Map();
    const attributes = new Map();
    const action = {
        getAttribute: () => String(expanded),
        click() { this.clicks += 1; },
        clicks: 0,
    };
    const sheet = {
        dataset: { draggableSheet: kind },
        isConnected: true,
        querySelector: () => action,
        setAttribute: (name, value) => attributes.set(name, value),
        removeAttribute: (name) => attributes.delete(name),
        style: { setProperty: style.set.bind(style), removeProperty: style.delete.bind(style) },
        offsetHeight: 600,
        animate: (frames) => {
            sheet.exit = frames.at(-1).translate;
            return { finished: Promise.resolve() };
        },
    };
    const grip = {
        closest: () => sheet,
        setPointerCapture: (id) => { sheet.captured = id; },
    };
    const target = { closest: (selector) => selector === "[data-sheet-grip]" ? grip : null };

    vm.runInNewContext(script, {
        document: { querySelector: () => ({ addEventListener: listeners.set.bind(listeners) }) },
        matchMedia: () => ({ matches: false }),
    });
    return { action, sheet, style, attributes, emit(type, y, options = {}) {
        listeners.get(type)({
            type, isPrimary: true, button: 0, pointerId: 1, clientX: 0, clientY: y, target, ...options,
        });
    } };
}

test("a bookmark pull follows the pointer and dismisses only beyond the snap distance", async () => {
    const { action, sheet, style, attributes, emit } = setup("favourites");
    emit("pointerdown", 50);
    assert.equal(sheet.captured, 1);
    emit("pointermove", 82);
    assert.equal(style.get("--sheet-delta"), "32px");
    emit("pointerup", 82);
    assert.equal(action.clicks, 0);
    assert.equal(style.size, 0);
    assert.equal(attributes.size, 0);

    emit("pointerdown", 50);
    emit("pointerup", 110);
    assert.equal(sheet.exit, "0 600px");
    assert.equal(action.clicks, 0);
    await Promise.resolve();
    assert.equal(action.clicks, 1);
});

test("route drags expand upward and collapse downward without dismissing", () => {
    for (const expanded of [false, true]) {
        const { action, style, emit } = setup("route", expanded);
        const dy = expanded ? 80 : -80;
        emit("pointerdown", 200);
        emit("pointerup", 200 - dy);
        assert.equal(action.clicks, 0);

        emit("pointerdown", 200);
        emit("pointermove", 200 + dy);
        assert.equal(style.get("--sheet-delta"), `${dy}px`);
        emit("pointerup", 200 + dy);
        assert.equal(action.clicks, 1);
        assert.equal(style.size, 0);
    }
});

test("cancelled, horizontal and off-grip gestures leave the card open", () => {
    const { action, style, emit } = setup("favourites");
    for (const type of ["pointercancel", "lostpointercapture"]) {
        emit("pointerdown", 50);
        emit("pointermove", 120);
        emit(type, 120);
        assert.equal(style.size, 0);
    }

    emit("pointerdown", 50);
    emit("pointermove", 60, { clientX: 70 });
    emit("pointerup", 120);
    assert.equal(style.size, 0);

    emit("pointerdown", 50, { target: { closest: () => null } });
    emit("pointermove", 120);
    emit("pointerup", 120);
    assert.equal(action.clicks, 0);
});
