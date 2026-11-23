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
    // --- Tapped-card flip --------------------------------------------------
    // The card the user touched lifts and turns edge-on in place while the
    // pushed page keeps the same rotation going (rotateY 88→0) and grows out
    // of the card's rect — what visibly flips is the tapped card, not an
    // anonymous page swinging in. WAAPI, not CSS: `.home-overlay.morph-under`
    // suppresses CSS animations/transitions but cannot cancel WAAPI ones.
    window.__hkMorphFlipCancel = () => {
        const f = window.__hkMorphFlip;
        window.__hkMorphFlip = null;
        if (f) f.anim.cancel();
    };
    window.__hkMorphFlipBack = (el) => {
        const f = window.__hkMorphFlip;
        if (!f || (el && f.el !== el)) return;
        window.__hkMorphFlip = null;
        if (!f.el.isConnected) return;
        // Reverse replays lift + flip backwards: the card swings back down
        // into its slot while the page shrinks onto it.
        f.reversed = true;
        f.anim.reverse();
        f.anim.finished.then(() => f.anim.cancel()).catch(() => {});
    };
    const flipFrames = [
        {
            transform:
                "perspective(1100px) translateY(0px) rotateY(0deg) scale(1)",
            boxShadow: "0 0 0 rgba(19, 33, 35, 0)",
            offset: 0,
        },
        {
            transform:
                "perspective(1100px) translateY(-8px) rotateY(-30deg) scale(1.03)",
            boxShadow: "0 14px 32px rgba(19, 33, 35, 0.22)",
            offset: 0.45,
        },
        {
            transform:
                "perspective(1100px) translateY(-16px) rotateY(-88deg) scale(1.05)",
            boxShadow: "0 24px 48px rgba(19, 33, 35, 0.3)",
            offset: 1,
        },
    ];
    const flipRouteCard = (src) => {
        window.__hkMorphFlipCancel();
        if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
        const rec = window.__hkMorphPending;
        const f = { el: src, reversed: false, anim: null };
        try {
            // Apple's non-linear spring — the same linear() curve the sheet
            // uses for its reveal bounce.
            f.anim = src.animate(flipFrames, {
                duration: 340,
                easing: springEasing,
                fill: "forwards",
            });
        } catch {
            f.anim = src.animate(flipFrames, {
                duration: 300,
                easing: "cubic-bezier(0.3, 0.7, 0.3, 1)",
                fill: "forwards",
            });
        }
        window.__hkMorphFlip = f;
        f.anim.finished
            .then(() => {
                // The record was never promoted (tap that led nowhere, or a
                // push older than the 800ms window): settle the card back
                // instead of leaving it edge-on forever.
                setTimeout(() => {
                    if (
                        window.__hkMorphFlip === f &&
                        window.__hkMorphPending === rec
                    ) {
                        window.__hkMorphFlipBack();
                    }
                }, 400);
            })
            .catch(() => {});
    };

    // Mid-list cards scroll up to the anchor first, THEN flip: the tap is
    // swallowed, the scroller springs the card to its top inset, and only
    // then is the morph recorded at the settled rect, the card flipped and
    // the click replayed so the route page opens from there.
    const springCurve = (t) => 1 - Math.exp(-6.2 * t) * Math.cos(8.5 * t);
    const scrollParent = (el) => {
        for (let p = el.parentElement; p; p = p.parentElement) {
            if (p.scrollHeight > p.clientHeight + 2) {
                const s = getComputedStyle(p);
                if (s.overflowY === "auto" || s.overflowY === "scroll") {
                    return p;
                }
            }
        }
        return null;
    };
    const springScrollTo = (sc, target, done) => {
        const start = sc.scrollTop;
        const dist = target - start;
        if (
            Math.abs(dist) < 4 ||
            matchMedia("(prefers-reduced-motion: reduce)").matches
        ) {
            sc.scrollTop = target;
            done();
            return;
        }
        const t0 = performance.now();
        const dur = Math.min(480, 260 + Math.abs(dist) * 0.3);
        const step = (now) => {
            const t = Math.min(1, (now - t0) / dur);
            sc.scrollTop = start + dist * springCurve(t);
            if (t < 1) {
                requestAnimationFrame(step);
            } else {
                sc.scrollTop = target;
                done();
            }
        };
        requestAnimationFrame(step);
    };
    let suppressMorph = false;
    // Optional-call: the JS unit tests mock `document` without listeners.
    document.addEventListener?.(
        "click",
        (event) => {
            const src = event.target.closest?.("[data-morph-src]");
            if (!src || suppressMorph) return;
            const target = src.getAttribute("data-morph-src");
            const key = src.getAttribute("data-morph-key");
            if (
                target === "route" &&
                !matchMedia("(prefers-reduced-motion: reduce)").matches
            ) {
                const sc = scrollParent(src);
                if (sc) {
                    const r = src.getBoundingClientRect();
                    const sr = sc.getBoundingClientRect();
                    const delta = r.top - sr.top - 12;
                    if (Math.abs(delta) > 10) {
                        // Hold the tap: Dioxus and the other listeners only
                        // see the replayed click once the card has landed.
                        event.preventDefault();
                        event.stopImmediatePropagation();
                        springScrollTo(sc, sc.scrollTop + delta, () => {
                            if (!src.isConnected) return;
                            suppressMorph = true;
                            try {
                                window.__hkMorphRecord(
                                    src.getBoundingClientRect(),
                                    key,
                                    target,
                                );
                                flipRouteCard(src);
                                src.dispatchEvent(
                                    new MouseEvent("click", { bubbles: true }),
                                );
                            } finally {
                                suppressMorph = false;
                            }
                        });
                        return;
                    }
                }
            }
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
        if (!favourites && !grip) return;
        (grip || panel).setPointerCapture?.(event.pointerId);
        drag = {
            sheet, action, favourites,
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
        return 0;
    }

    root.addEventListener("pointermove", (event) => {
        if (drag?.pointerId !== event.pointerId) return;
        move(event);
    });

    function finish(event) {
        if (drag?.pointerId !== event.pointerId) return;
        const delta = event.type === "pointerup" ? move(event) : 0;
        const { sheet, action, favourites } = drag;
        drag = undefined;
        sheet.removeAttribute("data-sheet-dragging");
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
