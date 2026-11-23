(() => {
    const root = document.querySelector(".app-shell");
    if (!root) return;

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
    window.__hkMorphVars = (prefix, rect, radius) => {
        const shell =
            document.querySelector(".app-shell") || document.documentElement;
        const sr = shell.getBoundingClientRect();
        const s = document.documentElement.style;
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
    window.__hkMorphRecord = (rect, key, target) => {
        // A new open morph resets the done-lock so it plays for real.
        document.documentElement.dataset.morphDone = "";
        window.__hkMorphPending = {
            top: rect.top,
            left: rect.left,
            width: rect.width,
            height: rect.height,
            key: key || "",
            target: target || "",
            when: Date.now(),
        };
        window.__hkMorphVars("--morph-from", rect, morphRadius(rect));
        // No auto-clear timer: `data-morph-active` gates the morph-open
        // animation — clearing it mid-mount lets the page's base entry
        // animation replay from the start (a visible "open again"). It is
        // cleared instead by promote_morph on an unanchored push and by the
        // back-flip cleanup.
        document.documentElement.dataset.morphActive = target || "";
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
                event.animationName !== "morph-open-flip"
            )
                return;
            const el = event.target;
            const target = el.matches?.(".route-detail")
                ? "route"
                : el.matches?.(".journey-screen.detail-screen")
                  ? "detail"
                  : el.matches?.(".journey-screen")
                    ? "journey"
                    : el.matches?.(".destination-picker")
                      ? "picker"
                      : el.matches?.(".walk-nav")
                        ? "walknav"
                        : el.matches?.(".station-sheet")
                          ? "station"
                          : document.documentElement.dataset.morphActive || "";
            document.documentElement.dataset.morphDone = target;
            document.documentElement.dataset.morphActive = "";
        },
        true,
    );
    // --- Whole-sheet flip ---------------------------------------------------
    // Tapping a route row flips the entire bottom-sheet card it lives in: the
    // card slides to the route sheet's resting height while turning over
    // front-to-back, its back face reading as the route detail sheet, and the
    // pushed page mounts underneath. rAF-driven so height + rotation move as
    // ONE spring motion, and so `.morph-under`'s `animation: none !important`
    // cannot freeze it (it only kills CSS animations).
    window.__hkMorphFlipCancel = () => {
        const f = window.__hkMorphFlip;
        window.__hkMorphFlip = null;
        if (!f) return;
        f.dead = true;
        f.wrap?.remove();
        if (f.sheet) f.sheet.style.visibility = "";
    };
    const springCurve = (t) => 1 - Math.exp(-6.2 * t) * Math.cos(8.5 * t);
    const flipRouteCard = (src) => {
        window.__hkMorphFlipCancel();
        if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
        const sheet = src.closest(".nearby-sheet");
        if (!sheet) return; // non-sheet morph sources: page morph alone
        const rec = window.__hkMorphPending;
        const shell = document.querySelector(".app-shell") || document.body;
        const sr = shell.getBoundingClientRect();
        const r0 = sheet.getBoundingClientRect();

        // Sample the tapped row's colour and labels so the back face reads as
        // that route's detail sheet.
        const numEl =
            src.querySelector(".nearby-route-number") ||
            src.querySelector(".nearby-line-pill");
        const colour = numEl ? getComputedStyle(numEl).color : "#888";
        const label = numEl?.textContent?.trim() || "";
        const dest =
            src.querySelector(".nearby-destination-text")?.textContent?.trim() ||
            "";

        const wrap = document.createElement("div");
        wrap.className = "morph-flip-ghost";
        const x0 = r0.left - sr.left;
        const y0 = r0.top - sr.top;
        wrap.style.cssText = `left:${x0}px;top:${y0}px;width:${r0.width}px;height:${r0.height}px;`;
        const front = document.createElement("div");
        front.className = "front";
        const frontClone = sheet.cloneNode(true);
        // Inside the ghost the sheet's --home-sheet-top anchor doesn't apply —
        // it must sit flush at the face's top edge.
        frontClone.style.top = "0";
        front.appendChild(frontClone);
        const back = document.createElement("div");
        back.className = "back";
        const mini = document.createElement("div");
        mini.className = "mini";
        mini.style.background = colour;
        const b = document.createElement("b");
        b.textContent = label;
        const sm = document.createElement("small");
        sm.textContent = dest;
        mini.append(b, sm);
        const lines = document.createElement("div");
        lines.className = "lines";
        for (let i = 0; i < 4; i++) lines.appendChild(document.createElement("i"));
        back.append(mini, lines);
        wrap.append(front, back);
        shell.appendChild(wrap);
        sheet.style.visibility = "hidden";

        const f = { sheet, wrap, dead: false };
        window.__hkMorphFlip = f;
        // The route sheet rests at top: calc(100vh - --route-sheet-compact),
        // compact = 43vh — the card slides to that height, not fullscreen.
        const ty = sr.height * 0.57;
        const t0 = performance.now();
        const DUR = 660;
        const step = (now) => {
            if (f.dead) return;
            const t = Math.min(1, (now - t0) / DUR);
            const p = springCurve(t);
            wrap.style.left = x0 * (1 - p) + "px";
            wrap.style.top = y0 + (ty - y0) * p + "px";
            wrap.style.width = r0.width + (sr.width - r0.width) * p + "px";
            wrap.style.height =
                r0.height + (sr.height - ty - r0.height) * p + "px";
            wrap.style.transform = `perspective(1200px) rotateY(${-180 * p}deg)`;
            if (t < 1) {
                requestAnimationFrame(step);
                return;
            }
            // Drop the ghost only once the pushed page has actually mounted —
            // removing it early would flash the hidden sheet's slot.
            const dropWhenReady = () => {
                if (f.dead) return;
                if (document.querySelector(".route-detail")) {
                    requestAnimationFrame(() => requestAnimationFrame(drop));
                } else {
                    setTimeout(dropWhenReady, 60);
                }
            };
            const drop = () => {
                if (!f.dead) wrap.remove();
            };
            dropWhenReady();
            // A tap that led nowhere (record never promoted): put the sheet
            // back instead of leaving it hidden behind a finished ghost.
            setTimeout(() => {
                if (
                    window.__hkMorphFlip === f &&
                    window.__hkMorphPending === rec
                ) {
                    window.__hkMorphFlipCancel();
                }
            }, 450);
        };
        requestAnimationFrame(step);
    };

    // Optional-call: the JS unit tests mock `document` without listeners.
    document.addEventListener?.(
        "click",
        (event) => {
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
                flipRouteCard(src);
            }
        },
        true,
    );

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
                if (expand !== isExpanded) action.click();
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
    root.addEventListener(
        "click",
        (event) => {
            if (event.target.closest?.(".map-tool.close")) springBack();
        },
        true,
    );
    window.addEventListener("hk-back", springBack);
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
        springBack();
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

        const favourites = sheet.dataset.draggableSheet === "favourites";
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
                sheet.style.removeProperty("transform");
                sheet.style.removeProperty("--search-drag-delta");
                closing = undefined;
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
})();
