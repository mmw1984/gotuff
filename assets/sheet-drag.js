(() => {
    const root = document.querySelector(".app-shell");
    if (!root) return;
    if (window.__hkSheetDragInstalled) return;
    window.__hkSheetDragInstalled = true;

    const snapDistance = 48;
    let drag;
    let closing;

    // --- "From-where to-where" morph anchors -------------------------------
    // Same contract as the search pill morph, generalized: the tap's element
    // rect is captured before Dioxus re-renders, the pushed page grows out of
    // that rect, and Back shrinks the page into the rect the element occupies
    // in the layer it returns to. `__hkMorphPending` is consumed by the next
    // push; `__hkMorphStack[depth]` is consumed by the matching Back.
    const morphRadius = (rect) => (rect.height <= 44 ? rect.height / 2 : 14);
    window.__hkMorphVars = (prefix, rect, radius, boundsRect) => {
        const shell =
            document.querySelector(".app-shell") || document.documentElement;
        const sr = boundsRect || shell.getBoundingClientRect();
        const s = document.documentElement.style;
        s.setProperty(prefix + "-shell-width", sr.right - sr.left + "px");
        s.setProperty(prefix + "-top", rect.top - sr.top + "px");
        s.setProperty(
            prefix + "-right",
            sr.right - rect.left - rect.width + "px",
        );
        s.setProperty(
            prefix + "-bottom",
            sr.bottom - rect.top - rect.height + "px",
        );
        s.setProperty(prefix + "-left", rect.left - sr.left + "px");
        s.setProperty(prefix + "-radius", radius + "px");
        // Pivot of the flip: the source rect's centre in shell coords, so the
        // page swings around the card's own axis instead of the screen's.
        s.setProperty(
            prefix + "-cx",
            rect.left - sr.left + rect.width / 2 + "px",
        );
        s.setProperty(
            prefix + "-cy",
            rect.top - sr.top + rect.height / 2 + "px",
        );
    };
    const clampProgress = (value) => Math.max(0, Math.min(1, value));
    const cubicBezier = (x1, y1, x2, y2) => {
        const cx = 3 * x1;
        const bx = 3 * (x2 - x1) - cx;
        const ax = 1 - cx - bx;
        const cy = 3 * y1;
        const by = 3 * (y2 - y1) - cy;
        const ay = 1 - cy - by;
        const xAt = (t) => ((ax * t + bx) * t + cx) * t;
        const yAt = (t) => ((ay * t + by) * t + cy) * t;
        const xDerivativeAt = (t) => (3 * ax * t + 2 * bx) * t + cx;
        return (value) => {
            const x = clampProgress(value);
            if (x === 0 || x === 1) return x;
            let t = x;
            for (let iteration = 0; iteration < 7; iteration += 1) {
                const error = xAt(t) - x;
                if (Math.abs(error) < 0.0001) return yAt(t);
                const derivative = xDerivativeAt(t);
                if (Math.abs(derivative) < 0.0001) break;
                t -= error / derivative;
            }
            let low = 0;
            let high = 1;
            t = x;
            while (high - low > 0.0001) {
                if (xAt(t) < x) low = t;
                else high = t;
                t = (low + high) / 2;
            }
            return yAt(t);
        };
    };
    const morphCloseEase = cubicBezier(0.4, 0, 0.7, 0.3);
    // Dioxus' delegated animationend path can send each completion back into
    // Rust as a WebView IPC task in the middle of a page transition. Handle
    // the route-entry morph bookkeeping locally, then stop entry/decorative
    // completions at window capture; the visual animation itself is unchanged.
    const completeMorphAnimation = (event) => {
        const el = event.target;
        const target = el.matches?.(".route-detail")
            ? "route"
            : el.matches?.(".journey-screen.detail-screen")
              ? "detail"
              : el.matches?.(".journey-screen")
                ? "journey"
                : el.matches?.(".destination-picker")
                  ? "picker"
                  : el.matches?.(".amenity-spot")
                    ? "amenity"
                    : el.matches?.(".station-sheet")
                      ? "station"
                      : document.documentElement.dataset.morphActive || "";
        document.documentElement.dataset.morphDone = target;
        document.documentElement.dataset.morphActive = "";
    };
    window.addEventListener(
        "animationend",
        (event) => {
            const routeEntry = event.target?.matches?.(".route-detail") &&
                ["morph-open", "route-column-in", "screen-push-in"].includes(event.animationName) &&
                !event.target.hasAttribute("data-dismissed") &&
                !event.target.hasAttribute("data-closing");
            if (routeEntry) {
                completeMorphAnimation(event);
                event.stopPropagation();
                return;
            }
            if (event.target?.matches?.(".eta-digit, .map-pin-pop, .wrc-card, .live-source-chip, .route-map-label, .route-map-tools, .map-tool.close")) {
                event.stopPropagation();
            }
        },
        true,
    );
    // WebKit composites CSS clip-path keyframes and drops interpolated
    // corners/frames on iOS. Drive the short close morph with discrete rAF
    // style writes instead: the same geometry, but painted by the main thread.
    window.__hkMorphCloseMainThread = (el, duration = 240, gestureRect = null) => {
        if (!el || matchMedia("(prefers-reduced-motion: reduce)").matches) return false;
        const rootStyles = getComputedStyle(document.documentElement);
        const cssNumber = (name, fallback) => {
            const value = parseFloat(rootStyles.getPropertyValue(name));
            return Number.isFinite(value) ? value : fallback;
        };
        const shellEnd = {
            top: cssNumber("--morph-to-top", window.innerHeight * 0.4),
            right: cssNumber("--morph-to-right", 0),
            bottom: cssNumber("--morph-to-bottom", window.innerHeight * 0.4),
            left: cssNumber("--morph-to-left", 0),
            radius: cssNumber("--morph-to-radius", 14),
        };
        // The stored target is shell-relative, while clip-path insets are
        // element-local. They only coincide on full-screen compact pages;
        // regular-width floating panels need the conversion.
        const shell = document.querySelector(".app-shell") || document.documentElement;
        const shellRect = shell.getBoundingClientRect();
        const box = el.getBoundingClientRect();
        const targetLeft = shellRect.left + shellEnd.left;
        const targetTop = shellRect.top + shellEnd.top;
        const shellWidth = shellRect.width ?? shellRect.right - shellRect.left;
        const shellHeight = shellRect.height ?? shellRect.bottom - shellRect.top;
        const targetWidth = shellWidth - shellEnd.left - shellEnd.right;
        const targetHeight = shellHeight - shellEnd.top - shellEnd.bottom;
        const end = {
            top: targetTop - box.top,
            right: box.right - targetLeft - targetWidth,
            bottom: box.bottom - targetTop - targetHeight,
            left: targetLeft - box.left,
            radius: shellEnd.radius,
        };
        if (el.__hkMorphCloseFrame) cancelAnimationFrame(el.__hkMorphCloseFrame);
        el.style.animation = "none";
        el.style.transition = "none";
        const startX = gestureRect ? gestureRect.left - box.left : 0;
        const startY = gestureRect ? gestureRect.top - box.top : 0;
        const handoff = (t) => {
            if (gestureRect) el.style.translate = `${startX * (1 - t)}px ${startY * (1 - t)}px`;
        };
        handoff(0);
        const started = performance.now();
        const writeFrame = (now) => {
            if (!el.isConnected) {
                el.__hkMorphCloseFrame = null;
                return;
            }
            const raw = duration > 0 ? clampProgress((now - started) / duration) : 1;
            const progress = morphCloseEase(raw);
            handoff(progress);
            const lerp = (target) => target * progress;
            const radius = end.radius * progress;
            el.style.clipPath = `inset(${lerp(end.top)}px ${lerp(end.right)}px ${lerp(end.bottom)}px ${lerp(end.left)}px round ${radius}px)`;
            el.style.opacity = raw < 0.78 ? "1" : String(1 - 0.8 * morphCloseEase((raw - 0.78) / 0.22));
            if (raw < 1) {
                el.__hkMorphCloseFrame = requestAnimationFrame(writeFrame);
            } else {
                el.__hkMorphCloseFrame = null;
                el.dispatchEvent(new Event("hk-morph-close-done"));
            }
        };
        el.__hkMorphCloseFrame = requestAnimationFrame(writeFrame);
        return true;
    };
    window.__hkMorphRecord = (rect, key, target, preview = false) => {
        if (!preview) document.documentElement.dataset.morphDone = "";
        window.__hkMorphPending = {
            top: rect.top,
            left: rect.left,
            width: rect.width,
            height: rect.height,
            key: key || "",
            target: target || "",
            when: Date.now(),
        };
        if (preview) return;
        window.__hkMorphVars("--morph-from", rect, morphRadius(rect));
        // No auto-clear timer: `data-morph-active` gates the morph-open
        // animation — clearing it mid-mount lets the page's base entry
        // animation replay from the start (a visible "open again"). It is
        // cleared instead by promote_morph on an unanchored push and by the
        // back-flip cleanup.
        document.documentElement.dataset.morphActive = target || "";
        document.documentElement.dataset.morphOriginKey = key || "";
    };
    // When an open morph lands, lock the page's animations: morphActive
    // lingering (or a remount/recompute) must not replay morph-open or let
    // the base push-in run again — either reads as the page vanishing then
    // popping back. `data-morph-done` marks it until the next record/back.
    document.addEventListener?.(
        "animationend",
        (event) => {
            if (
                event.animationName !== "morph-open" &&
                event.animationName !== "morph-open-flip" &&
                event.animationName !== "route-column-in" &&
                !(
                    event.animationName === "screen-push-in" &&
                    event.target.matches?.(".route-detail")
                )
            )
                return;
            completeMorphAnimation(event);
        },
        true,
    );
    // --- Home sheet return -------------------------------------------------
    //
    // On close the sheet starts returning while the closing page is still
    // sliding away. Holding it parked until the flip left a visible dead
    // beat; a short hold only avoids the first-frame pop, then the sheet
    // rises underneath the exiting page so Back feels immediate.
    // handle_navigation_back calls this twice on an animated exit landing on
    // a home-family screen: "hold" when the exit starts, then the bare call
    // after the flip (usually a no-op because the timed release already ran).
    // Non-morph paths (immediate flip, a tap that led nowhere) call it bare
    // once and slide up right away.
    //
    // The home overlay unmounts ~450ms after the push (keep_home_under), so
    // the parked element is usually detached by the time Back runs: both
    // phases re-anchor to the `.nearby-sheet` the overlay remounts, which may
    // land a few frames after each call. The spring-back reveal is suppressed
    // on the sheet while the slide owns its transform.
    const liveSheet = (f) =>
        f.sheet && f.sheet.isConnected
            ? f.sheet
            : document.querySelector(".nearby-sheet");
    // The sheet element is as tall as its whole scrollable list, often several
    // thousand pixels. Only its visible part has to leave the shell; using the
    // full height keeps the return off-screen for almost the whole animation
    // and makes the sheet pop in at the last frame.
    const sheetExitDistance = (sheet) => {
        const rect = sheet.getBoundingClientRect();
        const shellRect = root.getBoundingClientRect();
        const bottom = rect.bottom ?? rect.top + rect.height;
        const visible = Math.min(bottom, shellRect.bottom) - Math.max(rect.top, shellRect.top);
        return Math.max(0, visible) + 32;
    };
    // The mode pills sit on the sheet's top edge — they belong to it, so
    // every park/slide moves them as one piece.
    const liveParts = (f) => {
        const parts = [];
        const sheet = liveSheet(f);
        if (sheet) {
            parts.push(sheet);
            f.sheet = sheet;
        }
        const chips =
            f.chips && f.chips.isConnected
                ? f.chips
                : document.querySelector(".mode-chips");
        if (chips) {
            parts.push(chips);
            f.chips = chips;
        }
        // The bottom navigation and its white wash belong to the same home
        // sheet region. Leaving them behind until the keep-alive overlay
        // unmounts reads as a hard flash during route open.
        parts.push(...(document.querySelectorAll?.(".home-actions, .home-bottom-glass") || []));
        return parts;
    };
    const moveParts = (f, off) => {
        for (const el of liveParts(f)) {
            el.style.visibility = "visible";
            el.style.willChange = "transform";
            el.style.transform = `translateY(${off}px)`;
        }
    };
    const cancelMotion = (f) => {
        f.motionToken = (f.motionToken || 0) + 1;
        f.motionActive = false;
    };
    const transformY = (transform) => {
        if (!transform || transform === "none") return NaN;
        const values = transform.match(/matrix3d?\(([^)]+)\)/)?.[1].split(",");
        if (!values) return NaN;
        const index = values.length === 16 ? 13 : 5;
        const y = Number.parseFloat(values[index]);
        return Number.isFinite(y) ? y : NaN;
    };
    // rAF-driven sheet motion is main-thread bound: when Dioxus is busy the
    // route's compositor transform finishes while the home sheet is still
    // parked, exposing a bare-map flash. Sheet motion therefore uses a CSS
    // transform transition committed in the same style pass as the route exit;
    // while it is active, computed style is the authoritative reversal point.
    const currentSheetOffset = (f) => {
        const inlineOffset = (sheet) => {
            const match = sheet?.style.transform.match(/translateY\((-?[\d.]+)px\)/);
            return match ? Number.parseFloat(match[1]) : NaN;
        };
        const sheet = f.sheet?.isConnected ? f.sheet : liveSheet(f);
        if (f.motionActive && sheet) {
            const computed = transformY(getComputedStyle(sheet).transform);
            if (Number.isFinite(computed)) return computed;
        }
        const painted = inlineOffset(f.sheet);
        if (Number.isFinite(painted)) return painted;
        const remount = inlineOffset(sheet);
        return Number.isFinite(remount) ? remount : f.offset || 0;
    };
    const easeOutCubic = "cubic-bezier(0.215, 0.61, 0.355, 1)";
    const animateFadeParts = (f, from, to, duration) => {
        const els = [...(document.querySelectorAll?.(".home-locate, .home-map-watermark") || [])];
        if (!els.length) return;
        for (const el of els) {
            el.style.setProperty("transition", "none", "important");
            el.style.opacity = String(from);
        }
        void els[0].offsetWidth;
        for (const el of els) {
            el.style.setProperty("transition", `opacity ${duration}ms ease-out`, "important");
            el.style.opacity = String(to);
        }
    };
    // `.morph-under` disables ordinary transitions with !important, so the
    // motion transition must be inline-important to win that cascade. Keeping
    // it a transition (rather than rAF/WAAPI) makes it start in the same style
    // commit as `.route-detail[data-dismissed]` instead of waiting for the
    // blocked main thread to produce another frame.
    const animateParts = (f, from, to, duration, done) => {
        cancelMotion(f);
        const parts = liveParts(f);
        for (const el of parts) {
            el.style.visibility = "visible";
            el.style.willChange = "transform";
            el.style.setProperty("transition", "none", "important");
            el.style.transform = `translateY(${from}px)`;
        }
        if (!parts.length) {
            done();
            return;
        }
        void parts[0].offsetWidth;
        const token = (f.motionToken = (f.motionToken || 0) + 1);
        f.motionActive = true;
        let remaining = parts.length;
        const complete = () => {
            if (f.motionToken !== token || !f.motionActive) return;
            f.motionActive = false;
            for (const el of liveParts(f)) {
                el.style.transition = "";
                el.style.transform = `translateY(${to}px)`;
            }
            done();
        };
        for (const el of parts) {
            el.addEventListener(
                "transitionend",
                (event) => {
                    if (event.propertyName !== "transform") return;
                    remaining -= 1;
                    if (remaining <= 0) complete();
                },
                { once: true },
            );
            el.style.setProperty(
                "transition",
                `transform ${duration}ms ${easeOutCubic}`,
                "important",
            );
            el.style.transform = `translateY(${to}px)`;
        }
        // Fallback only: when the main thread is blocked the transition may
        // not have started by duration+100ms, so premature cleanup would turn
        // the synchronized motion into a jump. transitionend is the real end.
        setTimeout(complete, duration + 700);
    };
    const clearParts = (f) => {
        for (const el of liveParts(f)) {
            // Keep the inline visibility state. `.home-returning` hides these
            // elements again if the inline `visible` is removed before Rust
            // flips Home back in, recreating the bare-map flash after the
            // return transition has already finished.
            el.style.willChange = "";
            el.style.transition = "";
            el.style.transform = "";
        }
        for (const el of document.querySelectorAll?.(".home-locate, .home-map-watermark") || []) {
            el.style.transition = "";
            el.style.opacity = "";
        }
    };
    window.__hkMorphFlipCancel = (mode) => {
        const f = window.__hkMorphFlip;
        if (mode === "hold") {
            // Keep every remount of the sheet parked only for the first beat
            // of the exit, then release it underneath the closing page. The
            // old full-exit hold made Back feel unresponsive: the map was
            // visible but the sheet/chrome arrived a moment later. Arms for
            // ANY home-family landing (station/journey returns use the same
            // reveal), with or without a parked record. Safety: release on
            // its own even if the flip follow-up never arrives.
            const rec =
                f || (window.__hkMorphFlip = { sheet: null, offset: 0 });
            rec.holding = true;
            const alreadyParked = liveSheet(rec);
            const parkedOffset = currentSheetOffset(rec);
            if (alreadyParked && parkedOffset > 0) {
                // Home now stays mounted under a direct Home→Route drill-in, so
                // there is no remount to wait for. Release in the same beat as
                // Back instead of spending two rAF ticks (often 100ms+ in a
                // WebView) parked off-screen while the route is already leaving.
                moveParts(rec, parkedOffset);
                rec.offset = parkedOffset;
                rec.holding = false;
                window.__hkMorphFlipCancel();
                return;
            }
            const t0 = performance.now();
            let parkedFrame = false;
            const park = (now) => {
                if (!rec.holding) return;
                const sheet = liveSheet(rec);
                if (sheet) {
                    if (!rec.offset) {
                        rec.offset = sheetExitDistance(sheet);
                    }
                    moveParts(rec, rec.offset);
                    // Home often remounts after the back handler starts. Keep
                    // watching until the sheet has painted one parked frame,
                    // then release immediately — a fixed 60ms hold either
                    // missed that remount (visible pop) or sat parked as a
                    // dead beat under the closing page.
                    if (parkedFrame) {
                        window.__hkMorphFlipCancel();
                        return;
                    }
                    parkedFrame = true;
                }
                if (now - t0 < 280) {
                    requestAnimationFrame(park);
                } else {
                    window.__hkMorphFlipCancel();
                }
            };
            requestAnimationFrame(park);
            return;
        }
        if (!f) return;
        const from = currentSheetOffset(f);
        if (from <= 0) {
            window.__hkMorphFlip = null;
            f.dead = true;
            f.holding = false;
            clearParts(f);
            return;
        }
        window.__hkMorphFlip = null;
        f.dead = true;
        f.holding = false;
        // The flip's spring-back reveal would restart the remounted sheet at
        // 140px mid-return — hold it off while this return runs. The ticket
        // keeps an earlier return's timeout from clearing a later return's
        // suppression when two returns land inside one window.
        const ticket = (window.__hkMorphSheetReturnN =
            (window.__hkMorphSheetReturnN || 0) + 1);
        document.body.classList.add("morph-sheet-return");
        setTimeout(() => {
            if (window.__hkMorphSheetReturnN === ticket) {
                document.body.classList.remove("morph-sheet-return");
            }
        }, 900);
        const sheet = liveSheet(f);
        if (!sheet) {
            clearParts(f);
            return;
        }
        f.sheet = sheet;
        animateFadeParts(f, 0, 1, 260);
        animateParts(f, from, 0, 260, () => {
            f.offset = 0;
            clearParts(f);
        });
    };
    let routeTap;
    let routePreview;
    let routeEntry;
    let replayedRoute;
    let suppressedClick;
    const searchRoute = (event) => event.target.closest?.(
        ".search-results button.route-result[data-morph-key^='search-']:not([data-morph-key^='search-nearby-'])",
    );
    const canPreviewRoute = (row) => row && !row.disabled &&
        !row.closest("[inert], .search-closing, .search-prewarm") &&
        !window.matchMedia("(min-width: 600px) and (min-height: 480px), (prefers-reduced-motion: reduce)").matches &&
        !["low", "critical"].includes(document.documentElement.dataset.perf);
    const stopRoutePreview = () => {
        if (!routePreview) return;
        const { row, surface, animation, timeout } = routePreview;
        routePreview = null;
        clearTimeout(timeout);
        row.removeAttribute("data-route-opening");
        surface.remove();
        animation.cancel();
    };
    const startRoutePreview = (row, rect, shell) => {
        const surface = document.createElement("div");
        surface.className = "route-entry-preview";
        surface.setAttribute("aria-hidden", "true");
        if (!surface.animate) return null;
        const label = document.createElement("div");
        label.className = "route-entry-preview-label";
        label.style.background = row.style.getPropertyValue("--route-color");
        for (const selector of [".result-number", ".result-detail"]) {
            const span = document.createElement("span");
            if (selector === ".result-detail") {
                // The transition should promise that the route is loading,
                // not keep the old search row's destination text on screen.
                span.className = "route-entry-preview-loading";
            } else {
                span.textContent = row.querySelector(selector)?.textContent ?? "";
            }
            label.append(span);
        }
        surface.append(label);
        const dx = rect.left + rect.width / 2 - (shell.left + shell.right) / 2;
        const dy = rect.top + rect.height / 2 - (shell.top + (shell.bottom - shell.top) * 0.57);
        const keyframes = [
            { transform: `translate(${dx}px, ${dy}px) scale(0.94)`, opacity: 0.72 },
            { transform: "translate(0px, 0px) scale(1)", opacity: 1 },
        ];
        const timing = { duration: 260, easing: "cubic-bezier(0.3, 0.8, 0.3, 1)", fill: "both" };
        row.setAttribute("data-route-opening", "");
        root.append(surface);
        const started = performance.now();
        const animation = surface.animate(keyframes, timing);
        const timeout = setTimeout(() => {
            if (routePreview?.surface === surface) stopRoutePreview();
        }, 1400);
        return (routePreview = { row, rect, surface, animation, keyframes, timing, timeout, started });
    };
    const settleRouteEntry = (entry) => {
        if (routeEntry !== entry) return;
        routeEntry = null;
        clearTimeout(entry.timeout);
        const state = document.documentElement.dataset;
        if (state.morphOriginKey === entry.key) {
            state.morphDone = "route";
            state.morphActive = "";
        }
        entry.animation.cancel();
        entry.route.removeAttribute("data-route-entry-adopted");
    };
    const adoptRoutePreview = () => {
        const preview = routePreview;
        if (!preview?.dispatched) return;
        const route = root.querySelector(":scope > .route-detail[data-return-to-search]");
        if (!route) return;
        const key = preview.row.getAttribute("data-morph-key");
        const state = document.documentElement.dataset;
        const elapsed = Math.max(preview.animation.currentTime ?? 0, performance.now() - preview.started);
        state.morphOriginKey = key;
        if (elapsed >= preview.timing.duration) {
            state.morphDone = "route";
            state.morphActive = "";
            stopRoutePreview();
            return;
        }
        state.morphDone = "";
        state.morphActive = "route";
        route.setAttribute("data-route-entry-adopted", "");
        const animation = route.animate(preview.keyframes, preview.timing);
        animation.id = "route-entry-adopted";
        animation.currentTime = elapsed;
        const entry = (routeEntry = { animation, key, route });
        // WebView compositor jank can leave a WAAPI finished promise unsettled
        // even after the visual entrance has landed. Never keep morph-active
        // latched on that promise: while latched, Search stays painted under
        // Route and the transparent map area reads as a blank white pane.
        entry.timeout = setTimeout(
            () => settleRouteEntry(entry),
            Math.max(120, preview.timing.duration - elapsed + 160),
        );
        animation.finished.then(() => settleRouteEntry(entry), () => settleRouteEntry(entry));
        stopRoutePreview();
    };
    document.addEventListener?.("pointerdown", (event) => {
        if (!event.isPrimary) {
            routeTap = null;
            stopRoutePreview();
            return;
        }
        suppressedClick = null;
        const row = searchRoute(event);
        routeTap = event.pointerType === "touch" && event.button === 0 && !routePreview && canPreviewRoute(row)
            ? { row, id: event.pointerId, x: event.clientX, y: event.clientY,
                rect: row.getBoundingClientRect(), shell: root.getBoundingClientRect() }
            : null;
        if (routeTap) event.stopPropagation();
    }, true);
    document.addEventListener?.("pointermove", (event) => {
        if (routeTap?.id === event.pointerId &&
            Math.hypot(event.clientX - routeTap.x, event.clientY - routeTap.y) > 8) {
            suppressedClick = routeTap.row;
            routeTap = null;
        }
    }, true);
    document.addEventListener?.("pointercancel", (event) => {
        if (routeTap?.id !== event.pointerId) return;
        suppressedClick = routeTap.row;
        routeTap = null;
    }, true);
    document.addEventListener?.("pointerup", (event) => {
        const tap = routeTap;
        routeTap = null;
        if (!tap || tap.id !== event.pointerId) return;
        if (tap.row !== searchRoute(event) || Math.hypot(event.clientX - tap.x, event.clientY - tap.y) > 8) {
            suppressedClick = tap.row;
        } else if (canPreviewRoute(tap.row) && startRoutePreview(tap.row, tap.rect, tap.shell)) {
            // Result rows only use click. Keep Dioxus's delegated native
            // touch and compatibility-mouse events off the paint path.
            event.stopPropagation();
        }
    }, true);
    for (const eventName of ["mousedown", "mouseup"]) {
        document.addEventListener?.(eventName, (event) => {
            if (routePreview && routePreview.row === searchRoute(event)) event.stopPropagation();
        }, true);
    }
    const cancelRouteNavigation = () => {
        routeTap = null;
        if (routePreview) suppressedClick = routePreview.row;
        stopRoutePreview();
        if (routeEntry) settleRouteEntry(routeEntry);
    };
    // The first Back cancels the visual preview if the navigation was not
    // dispatched yet; after dispatch it must go to the normal route Back.
    window.__hkCancelSearchRoutePreview = () => {
        const consume = !!routePreview && !routePreview.dispatched;
        cancelRouteNavigation();
        return consume;
    };
    window.addEventListener("popstate", cancelRouteNavigation, true);

    // Optional-call: the JS unit tests mock `document` without listeners.
    document.addEventListener?.(
        "click",
        (event) => {
            if (openAmenityPhoto(event)) return;
            const row = searchRoute(event);
            if (row && row === replayedRoute) {
                window.__hkMorphRecord(routePreview.rect, row.getAttribute("data-morph-key"), "route", true);
                return;
            }
            if (row && row === suppressedClick && event.detail !== 0) {
                suppressedClick = null;
                event.stopImmediatePropagation();
                return;
            }
            if (canPreviewRoute(row)) {
                const preview = routePreview ?? startRoutePreview(row, row.getBoundingClientRect(), root.getBoundingClientRect());
                if (preview) {
                    event.stopImmediatePropagation();
                    if (preview.row !== row || preview.queued) return;
                    preview.queued = true;
                    requestAnimationFrame(() => requestAnimationFrame(() => {
                        if (routePreview !== preview || !row.isConnected || !canPreviewRoute(row)) return;
                        preview.dispatched = true;
                        replayedRoute = row;
                        try { row.click(); } finally { replayedRoute = null; }
                    }));
                    return;
                }
            }
            const pill = event.target.closest?.(".search-pill");
            if (pill) {
                if (document.documentElement.dataset.searchAnim !== "b") {
                    const rect = pill.getBoundingClientRect();
                    const searchEl = root.querySelector(":scope > .search-screen");
                    const searchRect = searchEl?.getBoundingClientRect?.();
                    const shellRect = root.getBoundingClientRect();
                    const barRect = (pill.offsetParent || pill.parentElement)?.getBoundingClientRect?.();
                    const bounds = searchRect && searchRect.width > 0
                        ? searchRect
                        : barRect && barRect.width > 0
                            ? { top: shellRect.top, bottom: shellRect.bottom, left: barRect.left, right: barRect.right }
                            : shellRect;
                    window.__hkMorphVars("--search-from", rect, rect.height / 2, bounds);
                }
                const sheet = root.querySelector(".nearby-sheet");
                if (sheet) {
                    const top = sheet.getBoundingClientRect().top - root.getBoundingClientRect().top;
                    document.documentElement.style.setProperty("--search-home-top", `${Math.max(0, top)}px`);
                }
            }
            const src = event.target.closest?.("[data-morph-src]");
            if (!src) return;
            const target = src.getAttribute("data-morph-src");
            const key = src.getAttribute("data-morph-key");
            window.__hkMorphRecord(
                src.getBoundingClientRect(),
                key,
                target,
            );
            if (target === "route") {
                src.setAttribute("data-route-opening", "");
                clearTimeout(src.__hkRouteOpeningTimer);
                src.__hkRouteOpeningTimer = setTimeout(() => {
                    src.removeAttribute("data-route-opening");
                }, 800);
                if (src.closest(".nearby-sheet")) {
                    window.hkMap?.captureHomeCamera?.();
                }
            }
        },
        true,
    );
    document.addEventListener?.("keydown", (event) => {
        if ((event.key === "Enter" || event.key === " ") && event.target.closest?.("[data-photo-src]")) {
            openAmenityPhoto(event);
        }
    });

    let stagedSearch;
    const armSearch = () => {
        if (document.documentElement.dataset.searchAnim === "b") return;
        const screen = root.querySelector(":scope > .search-screen.search-fresh")
            || root.querySelector(":scope > .search-prewarm");
        if (!screen || screen.hasAttribute("data-search-morph-ready")) return;
        if (stagedSearch === screen) return;
        stagedSearch = screen;
        requestAnimationFrame(() => requestAnimationFrame(() => {
            if (screen.isConnected && (screen.matches(".search-fresh") || screen.matches(".search-prewarm"))) {
                screen.setAttribute("data-search-morph-ready", "");
            }
        }));
    };
    const warmSearch = new MutationObserver(armSearch);
    new MutationObserver(() => {
        adoptRoutePreview();
        const screen = root.querySelector(":scope > .search-prewarm");
        warmSearch.disconnect();
        if (screen) warmSearch.observe(screen, { attributes: true, attributeFilter: ["class"] });
        armSearch();
    }).observe(root, { childList: true });

    // --- Route sheet: Wheels-style scroll-driven sheet ---------------------
    // `.route-detail` and `.journey-screen` are full-viewport scroll
    // containers; `.route-sheet`/`.journey-sheet` sit `100vh - compact` below
    // the fold inside them, so ordinary page scroll both raises the sheet
    // over the map and scrolls the timeline — no nested scrollers, no drag
    // math, identical to Wheels' SheetBase.
    // Selectors stay single and `||`-joined because the tests mock
    // `classList.contains` and exact-match `querySelector`/`closest`.

    // Keep the Rust `expanded` signal roughly in step with scroll position
    // (it only feeds aria state now — the visual is the scroll offset).
    root.addEventListener(
        "scroll",
        (event) => {
            const scroller = event.target;
            if (scroller.classList?.contains("search-results")) {
                const pending = routeTap ?? (routePreview?.dispatched ? null : routePreview);
                if (pending) {
                    suppressedClick = pending.row;
                    routeTap = null;
                    stopRoutePreview();
                }
            }
            if (
                scroller.classList?.contains("route-detail") ||
                scroller.classList?.contains("journey-screen")
            ) {
                const panel =
                    scroller.querySelector(".route-sheet") ||
                    scroller.querySelector(".journey-sheet");
                const action = scroller.querySelector("[data-sheet-action]");
                if (!panel || !action) return;
                const max = scroller.scrollHeight - scroller.clientHeight;
                if (max <= 0) return;
                const expand = scroller.scrollTop > Math.min(120, max * 0.5);
                const isExpanded = panel.classList.contains("timeline-expanded");
                const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
                const label = scroller.querySelector(".route-map-label");
                if (label) {
                    // Follow the sheet only through its own travel. Once the
                    // sheet is fully raised, extra scroll is timeline scrolling;
                    // continuing to subtract it here is what made the label fly
                    // far above (or off) the sheet on long routes/font sizes.
                    const cs = getComputedStyle(scroller);
                    const compact = parseFloat(cs.getPropertyValue("--route-sheet-compact")) || 43;
                    const expanded = parseFloat(cs.getPropertyValue("--route-sheet-expanded")) || 92;
                    const travel = Math.max(0, (expanded - compact) / 100) * window.innerHeight;
                    const shift = wide ? 0 : -Math.min(scroller.scrollTop, travel);
                    label.style.top = "";
                    label.style.bottom = "";
                    label.style.setProperty("--route-label-scroll", `${shift}px`);
                }
                window.hkMap?.syncRoutePadding?.();
                if (expand !== isExpanded) action.click();
                return;
            }
            if (scroller.classList?.contains("nearby-sheet")) {
                // Regular width: the overlay can't scroll and the sheet is
                // the side column's own scroller — flag it once it leaves
                // the top so Back-to-Top is reachable in this layout too.
                const scrolled = scroller.scrollTop > 40;
                if (scrolled === scroller.classList.contains("expanded")) return;
                scroller.classList.toggle("expanded", scrolled);
                scroller.closest(".home-overlay")?.classList.toggle("sheet-expanded", scrolled);
                window.dispatchEvent(
                    new CustomEvent("hk-home-sheet-change", { detail: { expanded: scrolled } }),
                );
                return;
            }
            if (!scroller.classList?.contains("home-overlay")) return;
            const sheet = scroller.querySelector(".nearby-sheet");
            if (!sheet) return;
            const expanded = scroller.scrollTop >= sheet.offsetTop - window.innerHeight * 0.17 - 1;
            if (expanded === sheet.classList.contains("expanded")) return;
            scroller.classList.toggle("sheet-expanded", expanded);
            sheet.classList.toggle("expanded", expanded);
            window.dispatchEvent(
                new CustomEvent("hk-home-sheet-change", { detail: { expanded } }),
            );
        },
        true,
    );

    // Overscroll dismiss: dragging down past ~90px while the scroller is
    // already at the top slides the sheet away and closes the page,
    // matching Wheels' SheetBase onOvershootBack behaviour. The sheet
    // follows the finger while pulling so the page slides down naturally.
    let overscroll;
    const springEasing =
        "linear(0,0.036 4%,0.127 7%,0.253 11%,0.395 15%,0.54 18%,0.676 22%,0.797 25%,0.898 29%,0.979 33%,1.039 36%,1.08 40%,1.104 44%,1.115 47%,1.115 51%,1.107 55%,1.094 58%,1.078 62%,1.061 65%,1.045 69%,1.03 73%,1.017 76%,1.007 80%,0.998 84%,0.993 87%,0.989 91%,0.987 95%,0.987 98%)";
    const releaseOverscroll = (scroller) => {
        if (!scroller?.isConnected) return;
        scroller.style.transition = `transform 380ms ${springEasing}`;
        scroller.style.transform = "";
        window.setTimeout(() => {
            scroller.style.transition = "";
        }, 400);
    };
    root.addEventListener(
        "touchstart",
        (event) => {
            const panel =
                event.target.closest?.(".route-sheet") ||
                event.target.closest?.(".journey-sheet");
            const scroller =
                event.target.closest?.(".route-detail") ||
                event.target.closest?.(".journey-screen");
            if (!panel || !scroller) return;
            overscroll = {
                scroller,
                y: event.touches[0].clientY,
                exceeded: false,
            };
        },
        { passive: true },
    );
    let pullDim;
    let pullClose;
    const clearPullFx = () => {
        if (pullDim) {
            const dim = pullDim;
            dim.style.opacity = "0";
            setTimeout(() => dim.remove(), 160);
            pullDim = undefined;
        }
        pullClose?.classList.remove("back-armed");
        pullClose = undefined;
        document
            .querySelector(".route-detail.back-dragging")
            ?.classList.remove("back-dragging");
        document
            .querySelector(".journey-screen.back-dragging")
            ?.classList.remove("back-dragging");
    };
    root.addEventListener(
        "touchmove",
        (event) => {
            if (!overscroll?.scroller.isConnected) return;
            const { scroller } = overscroll;
            if (scroller.scrollTop <= 0) {
                const pull = Math.max(0, event.touches[0].clientY - overscroll.y);
                overscroll.exceeded = pull > 90;
                scroller.style.transition = "none";
                scroller.style.transform = pull > 0 ? `translateY(${pull}px)` : "";
                if (pull > 0 && !pullDim) {
                    pullDim = document.createElement("div");
                    pullDim.className = "back-dim";
                    scroller.parentElement?.insertBefore(pullDim, scroller);
                    pullClose =
                        scroller.parentElement?.querySelector(".map-tool.close") ||
                        scroller.parentElement?.querySelector(
                            ".journey-header:not(.nav-under) .map-tool.journey-back",
                        );
                    scroller.classList.add("back-dragging");
                }
                if (pullDim) {
                    pullDim.style.opacity = String(Math.min(1, pull / 140));
                    pullClose?.classList.toggle("back-armed", pull > 40);
                }
            } else {
                overscroll.exceeded = false;
                if (scroller.style.transform) {
                    scroller.style.transition = "none";
                    scroller.style.transform = "";
                }
                clearPullFx();
            }
        },
        { passive: true },
    );
    // Reveal bounce: when a route page leaves via pull-down or the close
    // button, the home content underneath springs back up into place.
    let springTimer;
    const springBack = () => {
        clearTimeout(springTimer);
        document.body.classList.add("spring-back");
        springTimer = setTimeout(
            () => document.body.classList.remove("spring-back"),
            640,
        );
    };
    // Rust-driven back flips (button/Android Back) fire this once the page
    // below remounts — same reveal bounce as a pull-dismiss.
    window.addEventListener("hk-spring-back", springBack);
    // Entrance: the first time the home screen is *visible* play the same
    // staggered spring-in used on route dismiss. Needs BOTH the overlay
    // mounted AND the first real frame drawn — on Android the window splash
    // covers the WebView long after Dioxus mounts, so firing on mount plays
    // the whole animation behind the black splash. The native side
    // dispatches `hk-first-draw` on the WebView's first OnDraw; the timeout
    // is a fallback for non-Android shells.
    let entranceFired = false;
    let firstDraw = false;
    const maybeEntrance = () => {
        if (entranceFired || !firstDraw) return;
        if (!document.querySelector(".home-overlay")) return;
        entranceFired = true;
        entrance.disconnect();
        // Same task: `entrance-done` retires the CSS pre-state exactly as the
        // animation takes over — no settled-layout flash between the two.
        requestAnimationFrame(() => {
            document.body.classList.add("entrance-done");
            springBack();
        });
    };
    const entrance = new MutationObserver(maybeEntrance);
    entrance.observe(document.documentElement, {
        childList: true,
        subtree: true,
    });
    window.addEventListener("hk-first-draw", () => {
        firstDraw = true;
        maybeEntrance();
    });
    // In-page paint signal — no native round-trip, so it lands within a frame
    // of the first visible paint instead of ~800ms late like the
    // evaluateJavascript dispatch. `buffered` picks up an FCP that already
    // ran before this script evaluated.
    try {
        new PerformanceObserver((list) => {
            if (list.getEntries().some((e) => e.name === "first-contentful-paint")) {
                firstDraw = true;
                maybeEntrance();
            }
        }).observe({ type: "paint", buffered: true });
    } catch {}
    setTimeout(() => {
        firstDraw = true;
        maybeEntrance();
    }, 1400);
    const endOverscroll = () => {
        if (!overscroll) return;
        const { scroller, exceeded } = overscroll;
        overscroll = undefined;
        if (!exceeded || !scroller.isConnected) {
            clearPullFx();
            releaseOverscroll(scroller);
            return;
        }
        if (scroller.hasAttribute("data-dismissed")) return;
        if (scroller.hasAttribute("data-return-to-search")) {
            clearPullFx();
            root.querySelector(".map-tool.close")?.click();
            return;
        }
        if (!scroller.classList.contains("route-detail")) springBack();
        clearPullFx();
        scroller.setAttribute("data-dismissed", "");
        window.setTimeout(() => {
            (
                document.querySelector(".map-tool.close") ||
                document.querySelector(
                    ".journey-header:not(.nav-under) .map-tool.journey-back",
                )
            )?.click();
        }, 210);
    };
    root.addEventListener("touchend", endOverscroll, { passive: true });
    root.addEventListener("touchcancel", endOverscroll, { passive: true });

    // --- Favourites / generic sheets: drag-to-dismiss via pointer -----------
    root.addEventListener("pointerdown", (event) => {
        if (!event.isPrimary || event.button !== 0 || drag?.sheet.isConnected) return;
        if (event.target.closest?.("button, select, input, a")) return;
        // Route sheets are scroll-driven now — pointer drags belong to the
        // browser, which chains them into the container's own scrolling.
        if (event.target.closest?.('[data-draggable-sheet="route"]')) return;
        const grip = event.target.closest?.("[data-sheet-grip]");
        const sheet = (grip || event.target).closest?.("[data-draggable-sheet]");
        if (!sheet || sheet === closing) return;
        const panel = sheet.querySelector?.(".route-sheet") || sheet;
        const action = sheet.querySelector("[data-sheet-action]");
        if (!action) return;

        const favourites = sheet.dataset.draggableSheet === "favourites" ||
            sheet.dataset.draggableSheet === "settings";
        const search = sheet.dataset.draggableSheet === "search";
        // The search sheet only drags back into the home card in variant B.
        if (search && document.documentElement.dataset.searchAnim !== "b") return;
        if (!favourites && !grip) return;
        (grip || panel).setPointerCapture?.(event.pointerId);
        drag = {
            sheet, action, favourites, search,
            pointerId: event.pointerId, x: event.clientX, y: event.clientY,
        };
    });

    function move(event) {
        const dy = event.clientY - drag.y;
        if (drag.vertical === undefined && Math.abs(dy) >= 8) {
            drag.vertical = true;
        }
        if (!drag.vertical) return 0;
        drag.sheet.setAttribute("data-sheet-dragging", "");
        if (drag.favourites) {
            const delta = Math.max(0, dy);
            drag.sheet.style.setProperty("--sheet-delta", `${delta}px`);
            return delta;
        }
        if (drag.search) {
            const delta = Math.max(0, dy);
            // Live-follow the finger; --search-drag-delta also seeds the
            // closing keyframes so a release slides on from the dragged spot.
            drag.sheet.style.transform = `translateY(${delta}px)`;
            drag.sheet.style.setProperty("--search-drag-delta", `${delta}px`);
            return delta;
        }
        return 0;
    }

    root.addEventListener("pointermove", (event) => {
        if (drag?.pointerId !== event.pointerId) return;
        move(event);
    });

    function finish(event) {
        if (drag?.pointerId !== event.pointerId) return;
        const delta = event.type === "pointerup" ? move(event) : 0;
        const { sheet, action, favourites, search } = drag;
        drag = undefined;
        sheet.removeAttribute("data-sheet-dragging");
        if (search) {
            if (delta < snapDistance) {
                // Snap back: removing the inline transform lets the
                // :not([data-sheet-dragging]) transition ease it home.
                sheet.style.removeProperty("transform");
                sheet.style.removeProperty("--search-drag-delta");
                return;
            }
            // Hand off to the real close path (the back button). The
            // inline transform stays until the search-closing animation —
            // which resumes from --search-drag-delta — overrides it, so
            // there is no jump back to the top in between.
            closing = sheet;
            action.click();
            setTimeout(() => {
                if (closing === sheet) closing = undefined;
            }, 400);
            return;
        }
        if (!favourites) return;
        sheet.style.removeProperty("--sheet-delta");
        if (delta < snapDistance) return;
        closing = sheet;
        action.disabled = true;
        const height = sheet.offsetHeight;
        const duration = matchMedia("(prefers-reduced-motion: reduce)").matches ? 0 : 180;
        const animation = sheet.animate(
            [{ translate: `0 ${delta}px` }, { translate: `0 ${Math.max(height, delta)}px` }],
            { duration, easing: "ease-out", fill: "forwards" },
        );
        animation.finished.then(() => {
            if (!sheet.isConnected) return;
            action.disabled = false;
            action.click();
        }).catch(() => {
            action.disabled = false;
        }).finally(() => { closing = undefined; });
    }

    for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) {
        root.addEventListener(event, finish);
    }

    let photoSession;
    window.__hkPhotoClose = () => {
        if (!photoSession) return false;
        photoSession.requestClose();
        return true;
    };
    window.__hkPhotoPopstate = (state) => {
        if (state?.hkAmenityPhoto) {
            const photo = [...root.querySelectorAll("[data-photo-src]")]
                .find((node) => node.getAttribute("data-photo-src") === state.hkAmenityPhoto);
            if (photo && !photoSession) showAmenityPhoto(photo, true);
            return true;
        } else if (photoSession?.inHistory) {
            photoSession.inHistory = false;
            photoSession.requestClose();
            return true;
        }
        return false;
    };

    function openAmenityPhoto(event) {
        const photo = event.target.closest?.("[data-photo-src]");
        if (!photo) return false;
        event.preventDefault();
        event.stopPropagation();
        return showAmenityPhoto(photo);
    }

    function showAmenityPhoto(photo, fromHistory = false) {
        if (photoSession) return true;
        const src = photo.getAttribute("data-photo-src") || photo.currentSrc || photo.src;
        if (!src) return false;

        const viewer = document.createElement("div");
        viewer.className = "amenity-photo-viewer";
        viewer.setAttribute("role", "dialog");
        viewer.setAttribute("aria-modal", "true");
        viewer.setAttribute("aria-label", photo.alt || "Photo");
        const stage = document.createElement("div");
        stage.className = "amenity-photo-stage";
        const image = document.createElement("img");
        image.src = src;
        image.alt = "";
        image.draggable = false;
        const close = document.createElement("button");
        close.type = "button";
        close.className = "amenity-photo-close";
        close.setAttribute("aria-label", "Close");
        close.textContent = "×";
        const zoomOut = document.createElement("button");
        zoomOut.type = "button";
        zoomOut.className = "amenity-photo-zoom out";
        zoomOut.setAttribute("aria-label", "Zoom out");
        zoomOut.textContent = "−";
        const zoomIn = document.createElement("button");
        zoomIn.type = "button";
        zoomIn.className = "amenity-photo-zoom in";
        zoomIn.setAttribute("aria-label", "Zoom in");
        zoomIn.textContent = "+";
        stage.append(image);
        viewer.append(stage, close, zoomOut, zoomIn);
        document.body.append(viewer);
        close.focus();
        requestAnimationFrame(() => {
            if (!viewer.classList.contains("closing")) viewer.classList.add("open");
        });

        const session = { inHistory: true, requestClose };
        photoSession = session;
        if (!fromHistory) window.history.pushState({ hkAmenityPhoto: src }, "", window.location.href);

        let scale = 1;
        let tx = 0;
        let ty = 0;
        let pan;
        let mousePan;
        let pinch;
        let tap;
        let touchZoomAt = 0;
        const clampPan = () => {
            const width = image.clientWidth * scale;
            const height = image.clientHeight * scale;
            const maxX = Math.max(0, (width - window.innerWidth) / 2);
            const maxY = Math.max(0, (height - window.innerHeight) / 2);
            tx = Math.min(maxX, Math.max(-maxX, tx));
            ty = Math.min(maxY, Math.max(-maxY, ty));
        };
        const apply = () => {
            clampPan();
            image.style.transform = `translate3d(${tx}px, ${ty}px, 0) scale(${scale})`;
        };
        const setScale = (next) => {
            const before = scale;
            scale = Math.min(5, Math.max(1, next));
            if (scale === 1 && before !== 1) {
                tx = 0;
                ty = 0;
            }
            apply();
        };
        let exitFinished = false;
        let closing = false;
        function finish() {
            if (!exitFinished || session.inHistory) return;
            viewer.remove();
            photoSession = undefined;
            if (photo.isConnected) photo.focus({ preventScroll: true });
        }
        function requestClose() {
            if (closing) {
                finish();
                return;
            }
            closing = true;
            viewer.classList.add("closing");
            viewer.classList.remove("open");
            if (session.inHistory) window.history.back();
            const animations = viewer.getAnimations?.() || [];
            const exit = animations.length
                ? Promise.allSettled(animations.map((animation) => animation.finished))
                : Promise.resolve();
            exit.then(() => {
                exitFinished = true;
                finish();
            });
        }
        const controls = [close, zoomOut, zoomIn];
        viewer.addEventListener("keydown", (key) => {
            if (key.key === "Escape") {
                key.preventDefault();
                requestClose();
                return;
            }
            if (key.key !== "Tab") return;
            key.preventDefault();
            const current = controls.indexOf(document.activeElement);
            const next = current === -1
                ? (key.shiftKey ? controls.length - 1 : 0)
                : (current + (key.shiftKey ? -1 : 1) + controls.length) % controls.length;
            controls[next].focus();
        });
        close.addEventListener("click", requestClose);
        viewer.addEventListener("click", (click) => {
            if (click.target !== stage) return;
            const rect = image.getBoundingClientRect();
            if (click.clientX < rect.left || click.clientX > rect.right ||
                click.clientY < rect.top || click.clientY > rect.bottom) requestClose();
        });
        zoomIn.addEventListener("click", () => setScale(scale + 0.75));
        zoomOut.addEventListener("click", () => setScale(scale - 0.75));
        viewer.addEventListener("dblclick", (dblclick) => {
            dblclick.preventDefault();
            if (Date.now() - touchZoomAt < 500) return;
            setScale(scale > 1 ? 1 : 2.5);
        });
        viewer.addEventListener("mousedown", (mouse) => {
            if (mouse.button !== 0 || scale <= 1 || mouse.target.closest?.("button")) return;
            mousePan = { x: mouse.clientX, y: mouse.clientY, tx, ty };
            mouse.preventDefault();
        });
        viewer.addEventListener("mousemove", (mouse) => {
            if (!mousePan) return;
            tx = mousePan.tx + mouse.clientX - mousePan.x;
            ty = mousePan.ty + mouse.clientY - mousePan.y;
            apply();
        });
        const endMousePan = () => {
            mousePan = undefined;
        };
        viewer.addEventListener("mouseup", endMousePan);
        viewer.addEventListener("mouseleave", endMousePan);

        const midpoint = (a, b) => ({
            x: (a.clientX + b.clientX) / 2,
            y: (a.clientY + b.clientY) / 2,
        });
        const distance = (a, b) => Math.hypot(
            a.clientX - b.clientX,
            a.clientY - b.clientY,
        );
        viewer.addEventListener(
            "touchstart",
            (touch) => {
                if (touch.touches.length === 2) {
                    const [a, b] = touch.touches;
                    const mid = midpoint(a, b);
                    pinch = {
                        distance: distance(a, b),
                        scale,
                        x: mid.x,
                        y: mid.y,
                        tx,
                        ty,
                    };
                    pan = undefined;
                    tap = undefined;
                } else if (touch.touches.length === 1) {
                    const point = touch.touches[0];
                    pan = scale > 1
                        ? { x: point.clientX, y: point.clientY, tx, ty }
                        : undefined;
                    tap = {
                        x: point.clientX,
                        y: point.clientY,
                        when: Date.now(),
                    };
                }
            },
            { passive: true },
        );
        viewer.addEventListener(
            "touchmove",
            (touch) => {
                if (pinch && touch.touches.length === 2) {
                    touch.preventDefault();
                    const [a, b] = touch.touches;
                    const mid = midpoint(a, b);
                    scale = Math.min(
                        5,
                        Math.max(1, pinch.scale * distance(a, b) / Math.max(1, pinch.distance)),
                    );
                    tx = pinch.tx + mid.x - pinch.x;
                    ty = pinch.ty + mid.y - pinch.y;
                    apply();
                } else if (pan && touch.touches.length === 1) {
                    touch.preventDefault();
                    const point = touch.touches[0];
                    tx = pan.tx + point.clientX - pan.x;
                    ty = pan.ty + point.clientY - pan.y;
                    apply();
                }
                tap = undefined;
            },
            { passive: false },
        );
        viewer.addEventListener(
            "touchend",
            (touch) => {
                if (touch.touches.length < 2) pinch = undefined;
                if (touch.touches.length === 0) {
                    pan = undefined;
                    if (scale === 1) {
                        tx = 0;
                        ty = 0;
                        apply();
                    }
                    if (
                        tap &&
                        Date.now() - tap.when < 260 &&
                        Date.now() - (viewer.__lastTap || 0) < 320
                    ) {
                        touchZoomAt = Date.now();
                        setScale(scale > 1 ? 1 : 2.5);
                        viewer.__lastTap = 0;
                    } else if (tap) {
                        viewer.__lastTap = Date.now();
                    }
                    tap = undefined;
                }
            },
            { passive: true },
        );
        return true;
    }
})();
