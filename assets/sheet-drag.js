(() => {
    const root = document.querySelector(".app-shell");
    if (!root) return;

    const activationDistance = 8;
    const snapDistance = 48;
    let drag;
    let closing;

    root.addEventListener("pointerdown", (event) => {
        if (!event.isPrimary || event.button !== 0 || drag?.sheet.isConnected) return;
        if (event.target.closest?.("button")) return;
        const grip = event.target.closest?.("[data-sheet-grip]");
        const sheet = grip?.closest("[data-draggable-sheet]");
        if (!sheet || sheet === closing) return;
        const action = sheet.querySelector("[data-sheet-action]");
        if (!action) return;

        const favourites = sheet.dataset.draggableSheet === "favourites";
        const expanded = action.getAttribute("aria-expanded") === "true";
        grip.setPointerCapture(event.pointerId);
        drag = {
            sheet, action, favourites, expanded,
            pointerId: event.pointerId, x: event.clientX, y: event.clientY,
        };
    });

    function move(event) {
        const dx = event.clientX - drag.x;
        const dy = event.clientY - drag.y;
        if (drag.vertical === undefined && Math.max(Math.abs(dx), Math.abs(dy)) >= activationDistance) {
            drag.vertical = Math.abs(dy) > Math.abs(dx);
        }
        if (!drag.vertical) return 0;
        const delta = drag.favourites ? Math.max(0, dy) : dy;
        drag.sheet.setAttribute("data-sheet-dragging", "");
        drag.sheet.style.setProperty("--sheet-delta", `${delta}px`);
        return delta;
    }

    root.addEventListener("pointermove", (event) => {
        if (drag?.pointerId === event.pointerId) move(event);
    });

    function finish(event) {
        if (drag?.pointerId !== event.pointerId) return;
        const delta = event.type === "pointerup" ? move(event) : 0;
        const { sheet, action, favourites, expanded } = drag;
        drag = undefined;
        const dismiss = favourites && delta >= snapDistance;
        if (dismiss) {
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
        sheet.removeAttribute("data-sheet-dragging");
        sheet.style.removeProperty("--sheet-delta");
        if (!favourites && (expanded ? delta >= snapDistance : delta <= -snapDistance)) {
            action.click();
        }
    }

    for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) {
        root.addEventListener(event, finish);
    }
})();
