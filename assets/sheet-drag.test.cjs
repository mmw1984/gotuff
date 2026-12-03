const assert = require("node:assert/strict");
const fs = require("node:fs");
const test = require("node:test");
const vm = require("node:vm");

const script = fs.readFileSync(require.resolve("./sheet-drag.js"), "utf8");

function setup(kind, { scrollHeight = 2000, clientHeight = 1000, scrollTop = 0, nearbyTop = 0, searchAnim = "b", searchUnder = false, searchResults = null } = {}) {
    const listeners = new Map();
    const frames = new Map();
    let frameId = 0;
    const observers = new Map();
    const pendingTimeouts = [];
    const style = new Map();
    const rootStyle = new Map();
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
        dispatchEvent(event) { this.lastEvent = event.type; },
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
    root.getBoundingClientRect = () => ({ left: 0, top: 10, right: 400, bottom: 810 });
    let freshSearch = null;
    let prewarmSearch = null;
    const nearbyStyle = { transform: "" };
    nearbyStyle.setProperty = (name, value) => {
        nearbyStyle[name.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase())] = value;
    };
    nearbyStyle.removeProperty = (name) => {
        delete nearbyStyle[name.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase())];
    };
    const nearbySheet = {
        isConnected: true,
        style: nearbyStyle,
        addEventListener: () => {},
        getBoundingClientRect: () => ({ top: nearbyTop, height: 4610 }),
    };
    const bodyClassAdds = [];
    root.querySelector = (selector) => selector === ".nearby-sheet"
        ? nearbySheet
        : selector === ":scope > .search-screen.search-fresh" ? freshSearch
        : selector === ":scope > .search-prewarm" ? prewarmSearch
        : selector === ".search-screen.search-under .search-results" ? searchResults
        : selector === ":scope > .search-screen:not(.search-under)" && kind === "search" && !searchUnder ? sheet : null;
    const windowMock = {
        innerHeight: 1000,
        addEventListener: (type, callback) => listeners.set("window:" + type, callback),
        matchMedia: () => ({ matches: false }),
        setTimeout: (fn, ms = 0) => {
            if (ms >= 100) {
                pendingTimeouts.push(fn);
                return pendingTimeouts.length;
            }
            fn();
            return 0;
        },
    };
    vm.runInNewContext(script, {
        document: {
            documentElement: { dataset: { searchAnim }, style: { setProperty: rootStyle.set.bind(rootStyle) } },
            addEventListener: (type, fn) => listeners.set("document:" + type, fn),
            body: { classList: { add: (name) => bodyClassAdds.push(name), remove() {}, contains: () => false } },
            createElement: () => ({
                className: "",
                style: {},
                classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
                remove() {},
            }),
            querySelector: (selector) =>
                selector === ".app-shell" ? root
                : selector === ".nearby-sheet" ? nearbySheet
                : selector.includes("map-tool.close") ? closeButton : null,
        },
        CSS: { escape: (key) => key },
        matchMedia: () => ({ matches: false }),
        setTimeout: (fn, ms = 0) => {
            if (ms >= 100) {
                pendingTimeouts.push(fn);
                return pendingTimeouts.length;
            }
            fn();
            return 0;
        },
        clearTimeout: () => {},
        requestAnimationFrame: (fn) => {
            frames.set(++frameId, fn);
            return frameId;
        },
        cancelAnimationFrame: (id) => frames.delete(id),
        getComputedStyle: () => ({ getPropertyValue: (name) => rootStyle.get(name) || "" }),
        performance: { now: () => 0 },
        MutationObserver: class {
            constructor(callback) { this.callback = callback; }
            observe(node) {
                if (!observers.has(node)) observers.set(node, []);
                observers.get(node).push(this.callback);
            }
            disconnect() {}
        },
        window: windowMock,
        Event: class {
            constructor(type) { this.type = type; }
        },
    });
    sheet.panel = panel;
    return { action, sheet, panel, style, attributes, closeButton, rootStyle, bodyClassAdds, window: windowMock, nearbySheet, emitWindow(type) {
        listeners.get("window:" + type)?.();
    }, runTimeouts() {
        for (const callback of pendingTimeouts.splice(0)) callback();
    }, emit(type, payload) {
        listeners.get(type)({ type, isPrimary: true, button: 0, pointerId: 1, clientX: 0, clientY: 0, target, ...payload });
    }, clickSearchPill() {
        const pill = { getBoundingClientRect: () => ({ left: 80, top: 700, width: 240, height: 60 }) };
        listeners.get("document:click")({
            target: { closest: (selector) => selector === ".search-pill" ? pill : null },
        });
    }, mountFreshSearch() {
        freshSearch = Object.assign(sheet, { matches: (selector) => selector === ".search-fresh" });
        for (const callback of observers.get(root)) callback();
    }, mountPrewarmSearch() {
        prewarmSearch = sheet;
        for (const callback of observers.get(root)) callback();
    }, showPrewarmSearch() {
        freshSearch = Object.assign(prewarmSearch, { matches: (selector) => selector === ".search-fresh" });
        prewarmSearch = null;
        for (const callback of observers.get(sheet)) callback();
    }, nextFrame() {
        this.runFrame();
    }, runFrame(time) {
        const pending = [...frames.values()];
        frames.clear();
        for (const callback of pending) callback(time);
    }, emitScroll() {
        listeners.get("scroll:capture")({ target: sheet });
    }, emitTouch(type, y) {
        listeners.get(type)({ type, target, touches: [{ clientY: y }] });
    } };
}

test("native Back leaves the Home animation alone when Search owns the close", () => {
    for (const searchAnim of ["a", "b"]) {
        const search = setup("search", { searchAnim });
        search.emitWindow("hk-back");
        assert.ok(!search.bodyClassAdds.includes("spring-back"));
    }

    const under = setup("search", { searchUnder: true });
    under.emitWindow("hk-back");
    assert.ok(!under.bodyClassAdds.includes("spring-back"));
    under.emitWindow("hk-spring-back");
    assert.ok(under.bodyClassAdds.includes("spring-back"));
});

test("the search pill tap anchors the transition to the visible nearby sheet", () => {
    const scrolled = setup("search", { nearbyTop: 235 });
    scrolled.clickSearchPill();
    assert.equal(scrolled.rootStyle.get("--search-home-top"), "225px");

    const full = setup("search", { nearbyTop: -30 });
    full.clickSearchPill();
    assert.equal(full.rootStyle.get("--search-home-top"), "0px");
});

test("route return targets the home sheet visible height, not its full content height", () => {
    const env = setup("route", { nearbyTop: 553.6 });
    env.window.__hkMorphFlipCancel("hold");
    env.runFrame(160);

    const offset = Number(env.nearbySheet.style.transform.match(/translateY\(([\d.]+)px\)/)?.[1]);
    const visibleDistance = 810 - 553.6 + 32;
    assert.ok(Math.abs(offset - visibleDistance) < 0.01, `offset ${offset} should target the visible sheet height`);
    assert.ok(offset < 300, `offset ${offset} must not use the multi-screen content height`);
});

test("A starts at the tapped pill rect and arms the morph after a paint opportunity", () => {
    const a = setup("search", { searchAnim: "a" });
    a.clickSearchPill();
    assert.equal(a.rootStyle.get("--search-from-top"), "690px");
    assert.equal(a.rootStyle.get("--search-from-right"), "80px");
    assert.equal(a.rootStyle.get("--search-from-bottom"), "50px");
    assert.equal(a.rootStyle.get("--search-from-radius"), "30px");
    a.mountFreshSearch();
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), false);
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), true);
});

test("A does not arm a search screen dismissed before the paint", () => {
    const a = setup("search", { searchAnim: "a" });
    a.mountFreshSearch();
    a.nextFrame();
    a.sheet.isConnected = false;
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), false);
});

test("A arms a prewarmed search when its class changes without remounting", () => {
    const a = setup("search", { searchAnim: "a" });
    a.mountPrewarmSearch();
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), false);
    a.showPrewarmSearch();
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), false);
    a.nextFrame();
    assert.equal(a.attributes.has("data-search-morph-ready"), true);
});

test("close morphs write discrete element-local clip paths", () => {
    const env = setup("route");
    env.rootStyle.set("--morph-to-top", "690px");
    env.rootStyle.set("--morph-to-right", "80px");
    env.rootStyle.set("--morph-to-bottom", "50px");
    env.rootStyle.set("--morph-to-left", "80px");
    env.rootStyle.set("--morph-to-radius", "30px");
    env.sheet.getBoundingClientRect = () => ({ left: 0, top: 10, right: 400, bottom: 810 });

    env.window.__hkMorphCloseMainThread(env.sheet, 240);
    env.runFrame(0);
    assert.match(env.sheet.style.clipPath, /^inset\(0px 0px 0px 0px round 0px\)$/);

    env.runFrame(120);
    const mid = env.sheet.style.clipPath.match(/inset\(([\d.]+)px ([\d.]+)px ([\d.]+)px ([\d.]+)px round ([\d.]+)px\)/);
    assert.ok(mid, env.sheet.style.clipPath);
    assert.ok(Number(mid[1]) > 0 && Number(mid[1]) < 690);
    assert.ok(Number(mid[5]) > 0 && Number(mid[5]) < 30);

    env.runFrame(240);
    const end = env.sheet.style.clipPath.match(/inset\(([\d.]+)px ([\d.]+)px ([\d.]+)px ([\d.]+)px round ([\d.]+)px\)/);
    assert.ok(end, env.sheet.style.clipPath);
    for (const [actual, expected] of [[end[1], 690], [end[2], 80], [end[3], 50], [end[4], 80], [end[5], 30]]) {
        assert.ok(Math.abs(Number(actual) - expected) < 0.5, `${actual} != ${expected}`);
    }
    assert.ok(Math.abs(Number(env.sheet.style.opacity) - 0.2) < 0.01);
    assert.equal(env.sheet.lastEvent, "hk-morph-close-done");
});

test("close morph starts at the committed gesture position", () => {
    const env = setup("route");
    env.sheet.getBoundingClientRect = () => ({ left: 0, top: 10, right: 400, bottom: 810 });

    env.window.__hkMorphCloseMainThread(env.sheet, 240, { left: 0, top: 69.48 });
    assert.equal(env.sheet.style.translate, "0px 59.480000000000004px");
    env.runFrame(-16);
    assert.equal(env.sheet.style.translate, "0px 59.480000000000004px");
    assert.equal(env.sheet.style.clipPath, "inset(0px 0px 0px 0px round 0px)");
    env.runFrame(120);
    assert.ok(parseFloat(env.sheet.style.translate.split(" ")[1]) < 59.48);
    env.runFrame(240);
    assert.equal(env.sheet.style.translate, "0px 0px");
});

test("Search route close measures only the visible part of the original result", () => {
    let top = 70;
    const results = {
        getBoundingClientRect: () => ({ left: 0, top: 100, right: 400, bottom: 500 }),
        querySelector: (selector) => selector === '[data-morph-key="search-1"]'
            ? { getBoundingClientRect: () => ({ top, bottom: top + 60, left: 15, right: 385, height: 60 }) }
            : null,
    };
    const env = setup("route", { searchResults: results });
    const anchor = env.window.__hkSearchRouteAnchor("search-1");
    assert.equal(anchor.top, 100);
    assert.equal(anchor.height, 30);
    assert.equal(anchor.width, 370);
    top = 510;
    assert.equal(env.window.__hkSearchRouteAnchor("search-1"), null);
    assert.equal(env.window.__hkSearchRouteAnchor("search-missing"), null);
});

test("restarting close cancels stale frames and a removed target cannot report done", () => {
    const env = setup("route");
    env.sheet.getBoundingClientRect = () => ({ left: 0, top: 10, right: 400, bottom: 810 });
    env.window.__hkMorphCloseMainThread(env.sheet, 60);
    env.window.__hkMorphCloseMainThread(env.sheet, 240);
    env.runFrame(120);
    assert.equal(env.sheet.lastEvent, undefined);
    const mid = env.sheet.style.clipPath;
    env.sheet.isConnected = false;
    env.runFrame(240);
    assert.equal(env.sheet.style.clipPath, mid);
    assert.equal(env.sheet.lastEvent, undefined);
});

test("the search sheet keeps the drag offset for the closing animation", () => {
    const { action, emit, style } = setup("search");
    emit("pointerdown", { clientY: 50 });
    emit("pointerup", { clientY: 82 });
    assert.equal(action.clicks, 0);
    assert.equal(style.has("--search-drag-delta"), false);

    emit("pointerdown", { clientY: 50 });
    emit("pointerup", { clientY: 125 });
    assert.equal(action.clicks, 1);
    assert.equal(style.get("--search-drag-delta"), "75px");
});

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
    const { sheet, attributes, closeButton, emitTouch, runTimeouts } = setup("route", { scrollTop: 0 });
    emitTouch("touchstart", 300);
    emitTouch("touchmove", 395);
    emitTouch("touchend", 395);
    runTimeouts();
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
