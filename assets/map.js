(function () {
  const PMTILES_KEY = "hong-kong";
  const EMPTY = { type: "FeatureCollection", features: [] };
  let map = null;
  let initializing = false;
  let loaded = false;
  let doveHome = false;
  let markerIcons = {};
  let pins = EMPTY;
  let stops = EMPTY;
  let rawStops = EMPTY;
  let route = EMPTY;
  // Home's tram overlay owns separate sources/layers. It previously reused
  // the route-detail hk-route/hk-stops sockets, so hiding Home could erase a
  // route line that detail had already drawn when eval ordering raced.
  let homeTrack = EMPTY;
  let homeStops = EMPTY;
  let rawHomeStops = EMPTY;
  let homeTrackColour = "#005a33";
  // Journey-planner geometry: rides carry per-leg colours, walks render
  // dashed. Kept in dedicated sources so a journey never fights the
  // single-colour route/track display.
  let journeyRide = EMPTY;
  let journeyWalk = EMPTY;
  let routeColour = "#0053B9";
  let routeGeometryStateToken = 0;
  function publishRouteGeometryState(state) {
    const dataset = document.documentElement?.dataset;
    if (!dataset) return;
    routeGeometryStateToken += 1;
    if (state) dataset.routeGeometryState = state;
    else delete dataset.routeGeometryState;
    if (state !== "loading") return;
    // A stop-to-stop fallback can be the final geometry when neither the
    // bundled pack nor the operator API has a road-following shape. Do not
    // leave the loading affordance spinning forever in that case.
    const token = routeGeometryStateToken;
    setTimeout(() => {
      if (token === routeGeometryStateToken && dataset.routeGeometryState === "loading") {
        delete dataset.routeGeometryState;
      }
    }, 4000);
  }
  // True while `route` still holds the straight stop-to-stop placeholder
  // drawn before the real road-following shape arrives — live markers stay
  // hidden in that window so they can never appear off the route line.
  let routeProvisional = false;
  let selectedStop = null;
  let pendingFit = null;
  let lastFitCoordinates = null;
  let lastFitFocus = null;
  let resizeFitTimer = 0;
  let focusGuardUntil = 0;
  // Camera the user left behind when a Home row drilled into Route. Route
  // fits replace it temporarily; restoring this exact state at Back start
  // makes the map participate in the return motion instead of drifting only
  // after Home has already landed.
  let homeCameraBeforeRoute = null;
  let homeCameraReturn = null;
  let homeCameraPaddingTicket = 0;
  // A fresh fix that beat the map load: consumed by the load handler, which
  // jumps the camera onto it before the splash lifts.
  let pendingLaunchFix = null;
  // True while the user is dragging, pinching, rotating or pitching the
  // map. Programmatic camera moves (easeTo, fitBounds, setPadding) cancel
  // in-progress gestures in MapLibre, so they are deferred until the
  // gesture ends instead of fighting it.
  let userCameraGesture = false;
  const cameraIntent = { view: null, owner: null, revision: 0 };

  function cameraView() {
    return document.querySelector(".walk-nav, .destination-picker, .route-detail, .journey-screen:not(.nav-under), .amenity-spot, .amenity-screen:not(.under-spot)") ||
      document.querySelector(".search-screen:not(.search-prewarm):not(.search-under)") ||
      document.querySelector(".home-overlay");
  }

  function claimCamera(owner) {
    cameraIntent.view = cameraView();
    cameraIntent.owner = owner;
    cameraIntent.revision += 1;
  }

  function gestureOwnsCamera(view = cameraView()) {
    return userCameraGesture || (cameraIntent.view === view && cameraIntent.owner === "gesture");
  }

  function passiveCameraBlocked(view = cameraView()) {
    return gestureOwnsCamera(view) || (cameraIntent.view === view && cameraIntent.owner === "selection");
  }

  function cameraDuration(duration) {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches ? 0 : duration;
  }
  let pinMarkers = [];
  let pinRenderToken = 0;
  let selectedMarker = null;
  let userMarker = null;
  let userLocation = [114.1722, 22.2976];
  const WALK_MAX_METRES = 3000;
  let userLocationAvailable = false;
  let liveConfig = null;
  let liveSource = "wheels";
  // Walking navigation: tilted follow camera, a ground-aligned arrow and the
  // walked/remaining halves of the walk polyline.
  let navActive = false;
  let navFollow = false;
  let navMarker = null;
  let navBearing = 0;
  let navPosition = null;
  let navDone = EMPTY;
  let navTodo = EMPTY;
  let navDestMarker = null;
  // 3D buildings fade with pitch and zoom — tracked so redundant paint
  // writes (every camera frame) are skipped.
  let threeDOpacity = -1;
  // A start request that beat the style load — the nav sources do not exist
  // yet, so the load handler replays it.
  let pendingNav = null;

  function emitMapCenter() {
    if (!map) return;
    const center = map.getCenter();
    window.dispatchEvent(
      new CustomEvent("hk-map-event", {
        detail: {
          id: "",
          kind: "map-center",
          lat: center.lat,
          lon: center.lng,
        },
      }),
    );
  }

  function reportLiveSource(trackedCount, inferredCount) {
    // No socket agencies configured means this route can only ever be
    // predicted (GMB); a route with tracker sockets but nothing on the map
    // yet still counts as live tracking.
    const canTrack = (liveConfig?.agencies || []).length > 0;
    const next =
      trackedCount > 0
        ? "wheels"
        : inferredCount > 0 || !canTrack
          ? "eta"
          : "wheels";
    if (next === liveSource) return;
    liveSource = next;
    window.dispatchEvent(
      new CustomEvent("hk-map-event", {
        detail: { id: next, kind: "live-source" },
      }),
    );
  }
  let liveSockets = new Map();
  let liveBuses = new Map();
  let liveMarkers = new Map();
  let liveRetries = new Map();
  let liveRetryTimers = new Map();
  let liveAnimationFrame = null;
  let liveAnimationFrameTime = 0;
  let etaVehicleSignature = "";
  let liveSuspended = false;
  let liveTransitionSuspended = false;
  let liveTransitionTimer = 0;

  let perfTierCache = null;
  let perfTierCheckedAt = 0;
  function perfTier() {
    // Keep the JNI bridge out of the per-frame path, but refresh the decision
    // occasionally because thermal throttling comes and goes while the app runs.
    const now = Date.now();
    const configuredTier = Number(document.documentElement?.dataset?.perfTier);
    if (Number.isInteger(configuredTier) && configuredTier >= 0 && configuredTier <= 3) {
      return configuredTier;
    }
    if (perfTierCache !== null && now - perfTierCheckedAt < 5000) {
      return perfTierCache;
    }
    if (typeof navigator === "undefined") return 0;
    const nativeMemory = Number(window.HkAndroid?.deviceMemoryGb?.() || 0);
    const memory = nativeMemory || navigator.deviceMemory || 8;
    const cores = navigator.hardwareConcurrency || 8;
    const thermal = Number(window.HkAndroid?.thermalStatus?.() || 0);
    const rawHeadroom = Number(window.HkAndroid?.thermalHeadroom?.() ?? -1);
    const headroomAvailable = Number.isFinite(rawHeadroom) && rawHeadroom >= 0;
    let thermalTier = 0;
    if (thermal >= 3 || (headroomAvailable && rawHeadroom >= 0.85)) {
      thermalTier = 3;
    } else if (thermal >= 2 || (headroomAvailable && rawHeadroom >= 0.65)) {
      thermalTier = 2;
    } else if (thermal >= 1 || (headroomAvailable && rawHeadroom >= 0.45)) {
      thermalTier = 1;
    }
    const hardwareTier =
      memory <= 3 || cores <= 2 ? 2 :
      memory <= 6 || cores <= 4 || navigator.connection?.saveData === true ? 1 :
      0;
    perfTierCache = Math.max(hardwareTier, thermalTier);
    perfTierCheckedAt = now;
    return perfTierCache;
  }

  function liveFrameInterval() {
    const tier = perfTier();
    if (tier >= 2) return 66;
    return 33;
  }

  function resetCameraPadding() {
    // Do not stop() here: shell mutations and stop selection apply this while a
    // route fit is already animating, and cancelling that camera leaves the
    // route zoomed in/off-screen. Starting a new easeTo/fitBounds already
    // interrupts any older camera move that truly conflicts with it.
    map.setPadding({ top: 0, bottom: 0, left: 0, right: 0 });
  }

  function captureHomeCamera() {
    if (!loaded) return;
    clearHomeCamera();
    homeCameraBeforeRoute = {
      center: map.getCenter(),
      zoom: map.getZoom(),
      pitch: map.getPitch(),
      bearing: map.getBearing(),
      padding: map.getPadding ? map.getPadding() : { top: 0, bottom: 0, left: 0, right: 0 },
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      wide: window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches,
    };
  }

  function restoreHomeCamera() {
    if (!loaded || !homeCameraBeforeRoute) return false;
    const camera = homeCameraBeforeRoute;
    homeCameraBeforeRoute = null;
    claimCamera("restore");
    const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
    const layoutChanged =
      camera.viewportWidth !== window.innerWidth ||
      camera.viewportHeight !== window.innerHeight ||
      camera.wide !== wide;
    homeCameraReturn = { layoutChanged };
    // While Home is sliding back in, its sheet still carries the temporary
    // translateY, so measuring it here would produce the same wrong padding
    // as restoring stale wide-layout insets after a resize. Keep the exact
    // snapshot when the layout is unchanged; otherwise start neutral and
    // re-measure once the sheet transform has cleared.
    const padding = layoutChanged
      ? { top: 0, bottom: 0, left: 0, right: 0 }
      : camera.padding;
    map.easeTo({
      center: camera.center,
      zoom: camera.zoom,
      pitch: camera.pitch,
      bearing: camera.bearing,
      padding,
      duration: cameraDuration(340),
    });
    return true;
  }

  function refreshHomeCameraPadding(home, ticket, attempt = 0) {
    if (ticket !== homeCameraPaddingTicket || cameraIntent.owner !== "restore" ||
        userCameraGesture || navActive ||
        document.querySelector(".home-page .home-overlay") !== home) return;
    if (map.isEasing()) {
      window.setTimeout(() => refreshHomeCameraPadding(home, ticket, attempt), 80);
      return;
    }
    const sheet = document.querySelector(".nearby-sheet");
    if (sheet?.style.transform && attempt < 10) {
      window.setTimeout(() => refreshHomeCameraPadding(home, ticket, attempt + 1), 80);
      return;
    }
    const padding = homePadding().padding;
    if (padding) {
      map.easeTo({ padding, duration: cameraDuration(120) });
    }
  }

  function clearHomeCamera() {
    homeCameraPaddingTicket += 1;
    homeCameraBeforeRoute = null;
    homeCameraReturn = null;
  }

  function homePadding() {
    if (!document.querySelector(".home-page .home-overlay")) return {};
    const bounds = map.getContainer().getBoundingClientRect();
    const height = bounds.height;
    const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
    let top = Math.min(48, height * 0.15);
    let bottom = 0;
    let left = 0;
    let right = 0;
    const searchHeader = ".search-screen:not(.search-prewarm) .search-header";
    for (const selector of [searchHeader, ".mode-chips", ".nearby-sheet"]) {
      const rect = document.querySelector(selector)?.getBoundingClientRect();
      if (!rect || rect.height <= 0) {
        if (selector === ".nearby-sheet" && !wide) bottom = Math.max(bottom, height * 0.35);
        continue;
      }
      if (rect.top >= bounds.bottom || rect.bottom <= bounds.top) continue;
      if (selector === searchHeader) {
        top = Math.max(top, Math.min(bounds.bottom, rect.bottom) - bounds.top);
      } else if (wide) {
        // Regular width panels can live on either edge (tablet: trailing,
        // desktop navigation: leading). Pad whichever edge the measured
        // panel actually occupies instead of assuming every wide layout is
        // the old trailing column.
        const rectLeft = Number.isFinite(rect.left) ? rect.left : bounds.left;
        const rectRight = Number.isFinite(rect.right)
          ? rect.right
          : Number.isFinite(rect.width)
            ? rectLeft + rect.width
            : bounds.right;
        if (rectRight <= bounds.left || rectLeft >= bounds.right) continue;
        const panelCenter = (rectLeft + rectRight) / 2;
        const mapCenter = (bounds.left + bounds.right) / 2;
        if (panelCenter < mapCenter) {
          left = Math.max(left, Math.min(bounds.right, rectRight) - bounds.left);
        } else {
          right = Math.max(right, bounds.right - Math.max(bounds.left, rectLeft));
        }
      } else {
        bottom = Math.max(bottom, bounds.bottom - Math.max(bounds.top, rect.top));
      }
    }
    if (height - top - bottom < 120 || bounds.width - left - right < 160) {
      return { padding: { top: 0, bottom: 0, left: 0, right: 0 }, retainPadding: false };
    }
    return { padding: { top, bottom, left, right }, retainPadding: false };
  }

  let backTarget = null;
  let backStyle = null;
  let backTimer = null;
  let backDim = null;
  let backPanel = null;
  let backClose = null;
  let nativeDetailBack = false;
  let backExitObserver = null;
  let stepStopBack = false;
  let backSearchShell = null;
  function routeSearchShell(panel) {
    if (!panel?.hasAttribute("data-return-to-search") ||
        window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches) return null;
    const shell = panel.parentElement;
    return shell?.querySelector(".search-screen.search-under") ? shell : null;
  }
  function setRouteSearchProgress(shell, progress) {
    shell.style.setProperty("--route-search-progress", progress);
  }
  window.__hkPrepareRouteSearchReturn = (panel) => {
    const shell = routeSearchShell(panel);
    if (!shell) return;
    window.__hkCancelSearchRoutePreview?.();
    clearTimeout(backTimer);
    backPanel = panel;
    backSearchShell = shell;
    if (!shell.classList.contains("route-search-return")) {
      shell.classList.add("route-search-return", "route-search-scrubbing");
      setRouteSearchProgress(shell, 0);
    }
    void panel.offsetWidth;
    shell.classList.remove("route-search-scrubbing");
    // Drive the commit with ordinary transform/opacity transitions as well as
    // the progress custom property. WebView compositor races can occasionally
    // drop the var()-dependent transition; the direct important inline values
    // give Back a real motion curve instead of an instant screen flip.
    const shellStyle = typeof getComputedStyle === "function" ? getComputedStyle(shell) : null;
    const compact = panel.offsetHeight * 0.43 || 320;
    const duration = shellStyle?.getPropertyValue("--route-search-duration").trim() || "260ms";
    const ease = shellStyle?.getPropertyValue("--route-search-ease").trim() || "cubic-bezier(0.215, 0.61, 0.355, 1)";
    panel.style.setProperty("transition", `transform ${duration} ${ease}, opacity ${duration} ${ease}`, "important");
    panel.style.setProperty("transform", `translateY(${compact * 0.55}px)`, "important");
    panel.style.setProperty("opacity", "0", "important");
    setRouteSearchProgress(shell, 1);
    backExitObserver?.disconnect();
    backExitObserver = new MutationObserver(() => {
      if (!panel.isConnected) clearBack();
    });
    backExitObserver.observe(shell, { childList: true });
    return true;
  };
  function clearBack() {
    clearTimeout(backTimer);
    backExitObserver?.disconnect();
    backExitObserver = null;
    nativeDetailBack = false;
    if (backSearchShell) {
      backSearchShell.classList.remove("route-search-return", "route-search-scrubbing");
      backSearchShell.style.removeProperty("--route-search-progress");
      backSearchShell = null;
    }
    if (backPanel) {
      backPanel.style.transition = "";
      backPanel.style.transform = "";
      backPanel.style.animation = "";
      backPanel.style.opacity = "";
      backPanel.classList.remove("back-dragging");
      backPanel = null;
    }
    if (backClose) {
      backClose.classList.remove("back-armed");
      backClose = null;
    }
    if (backDim) {
      const dim = backDim;
      dim.style.opacity = "0";
      setTimeout(() => dim.remove(), 160);
      backDim = null;
    }
    if (backTarget) {
      if (backStyle === null) backTarget.removeAttribute("style");
      else backTarget.setAttribute("style", backStyle);
    }
    backTarget = null;
  }
  window.addEventListener("hk-back-progress", ({ detail }) => {
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    if (!detail || !Number.isFinite(detail.progress)) return;
    const progress = Math.max(0, Math.min(1, detail.progress));
    // Android can emit a zero-progress started event even for the back
    // button. Do not arm drag state for that alone; committing still has to
    // behave like the close button, not like a cancelled drag.
    if (progress <= 0 && !backSearchShell) return;
    if (document.querySelector(".live-source-menu, .amenity-photo-viewer")) return;
    if (stepStopBack) return;
    // Wheels model: the sheet panel slides down translateY(p·10vh), a dim
    // overlay fades in over the map, and the close button arms red — the
    // rest of the page does not move.
    // The journey screens are scroll-driven sheets too, so predictive back
    // must slide them exactly like a route page.
    const detailPage =
      document.querySelector(".route-detail") ||
      document.querySelector(".journey-screen:not(.nav-under)");
    if (!backPanel && detailPage?.hasAttribute("data-back-step")) {
      stepStopBack = true;
      return;
    }
    if (detailPage) {
      if (detailPage.hasAttribute("data-route-entry-adopted")) window.__hkCancelSearchRoutePreview?.();
      const searchShell = routeSearchShell(detailPage);
      if (searchShell) {
        if (document.documentElement.dataset?.perf === "critical" ||
            detailPage.hasAttribute("data-dismissed")) return;
        clearTimeout(backTimer);
        backPanel = detailPage;
        backSearchShell = searchShell;
        searchShell.classList.add("route-search-return", "route-search-scrubbing");
        setRouteSearchProgress(searchShell, progress);
        return;
      }
      if (!backPanel) {
        backPanel = detailPage;
        backPanel.style.transition = "none";
        backPanel.style.animation = "none";
      }
      backPanel.classList.add("back-dragging");
      backPanel.style.transform = `translateY(${progress * 10}vh)`;
      if (!backDim) {
        backDim = document.createElement("div");
        backDim.className = "back-dim";
        detailPage.parentElement?.insertBefore(backDim, detailPage);
      }
      backDim.style.opacity = String(Math.min(1, progress * 10));
      backClose =
        backClose ||
        detailPage.parentElement?.querySelector(".map-tool.close") ||
        detailPage.parentElement?.querySelector(".map-tool.journey-back");
      backClose?.classList.toggle("back-armed", progress > 0);
      return;
    }
    // The search sheet dismisses straight down into the Home pill in variant
    // B, so its preview tracks the same vertical axis — the generic sideways
    // shrink below would fight the release animation. --search-drag-delta
    // seeds search-b-shell-out exactly like a finger drag on the grip does.
    const searchScreen =
      document.querySelector(".search-screen:not(.search-under):not(.search-prewarm)");
    if (searchScreen && document.documentElement.dataset.searchAnim === "b") {
      clearTimeout(backTimer);
      if (!backPanel) {
        backPanel = searchScreen;
        backPanel.style.transition = "none";
        backPanel.style.animation = "none";
      }
      backPanel.classList.add("back-dragging");
      const delta = progress * window.innerHeight * 0.1;
      backPanel.style.transform = `translateY(${delta}px)`;
      backPanel.style.setProperty("--search-drag-delta", `${delta}px`);
      if (!backDim) {
        backDim = document.createElement("div");
        backDim.className = "back-dim";
        searchScreen.parentElement?.insertBefore(backDim, searchScreen);
      }
      backDim.style.opacity = String(Math.min(1, progress * 10));
      return;
    }
    if (!backTarget) {
      if (document.querySelector(".walk-nav, .destination-picker")) return;
      backTarget = document.querySelector(".amenity-spot:not(.nav-under), .amenity-screen:not(.under-spot), .favourites-sheet, .station-sheet, .search-screen:not(.search-under):not(.search-prewarm), .route-detail, .nearby-sheet.expanded");
      if (!backTarget) return;
      backStyle = backTarget.getAttribute("style");
    }
    clearTimeout(backTimer);
    const direction = detail.edge === "right" ? -1 : 1;
    Object.assign(backTarget.style, {
      animation: "none", transition: "none", overflow: "hidden",
      transformOrigin: "center",
      transform: `translateX(${direction * progress * 8}vw) scale(${1 - progress * 0.1})`,
      borderRadius: `${28 * progress}px`,
    });
  });
  // Back can mean two things: leaving the route (the sheet unmounts anyway)
  // or stepping the selected stop back (the sheet must stay). Dismissing the
  // panel here would strand an empty map behind a still-open route screen, so
  // back always springs the panel home — the leaving case unmounts it a frame
  // later regardless.
  const restoreBack = () => {
    stepStopBack = false;
    if (backSearchShell) {
      if (backPanel?.hasAttribute("data-dismissed")) return;
      backSearchShell.classList.remove("route-search-scrubbing");
      setRouteSearchProgress(backSearchShell, 0);
      backTimer = setTimeout(clearBack, 260);
      return;
    }
    if (backPanel) {
      backPanel.style.transition = "transform 200ms cubic-bezier(.2,1.4,.4,1)";
      backPanel.style.transform = "translateY(0)";
      if (backPanel.classList?.contains("search-screen")) {
        // Springing home also drops the seeded offset, or the next close
        // would resume from the cancelled drag's position.
        backPanel.style.removeProperty("--search-drag-delta");
      }
      if (backDim) backDim.style.opacity = "0";
      backClose?.classList.remove("back-armed");
      backTimer = setTimeout(clearBack, 210);
      return;
    }
    if (!backTarget) return;
    if (backTarget.classList?.contains("search-screen")) {
      Object.assign(backTarget.style, {
        animation: "", overflow: "", borderRadius: "",
        transition: "transform 200ms cubic-bezier(.2,1.4,.4,1)",
        transform: "translateX(0) scale(1)",
      });
      backTimer = setTimeout(clearBack, 210);
      return;
    }
    Object.assign(backTarget.style, {
      transition: "transform 200ms cubic-bezier(.2,1.4,.4,1), border-radius 200ms ease-out",
      transform: "translateX(0) scale(1)", borderRadius: "0px",
    });
    backTimer = setTimeout(clearBack, 210);
  };
  // On commit the search sheet keeps its dragged offset: search-closing's
  // transform reset plus the seeded --search-drag-delta hand the sheet to
  // search-b-shell-out without snapping back to the top first. A cancel or
  // any other panel still springs home through restoreBack.
  const commitBack = () => {
    if (backPanel?.classList?.contains("search-screen")) {
      if (backDim) backDim.style.opacity = "0";
      backTimer = setTimeout(clearBack, 210);
      return;
    }
    restoreBack();
  };
  const commitNativeBack = () => {
    if (stepStopBack) {
      stepStopBack = false;
      return;
    }
    if (backPanel?.classList?.contains("search-screen")) {
      if (backDim) backDim.style.opacity = "0";
      backTimer = setTimeout(clearBack, 210);
      return;
    }
    // A committed predictive gesture on a route/journey page is handed to
    // the real exit animation. Do not spring it back toward zero first: if
    // Rust steps through a selected stop instead, pop_route_stop emits
    // hk-back-stepped and restores the panel explicitly.
    if (
      backPanel?.classList?.contains("route-detail") ||
      backPanel?.classList?.contains("journey-screen")
    ) {
      nativeDetailBack = true;
      if (backDim) backDim.style.opacity = "0";
      backClose?.classList.remove("back-armed");
      // Keep the panel's current drag transform as the starting point for
      // the real data-dismissed exit. Cleanup happens after the exit has
      // landed; crucially, the silent popstate that synchronizes browser
      // history must not spring the panel back up in between.
      const exitingPanel = backPanel;
      backExitObserver?.disconnect();
      backExitObserver = new MutationObserver(() => {
        if (!exitingPanel.isConnected) clearBack();
      });
      backExitObserver.observe(document.documentElement, { childList: true, subtree: true });
      return;
    }
    commitBack();
  };
  window.addEventListener("hk-back-cancel", restoreBack);
  window.addEventListener("hk-back-stepped", restoreBack);
  window.addEventListener("hk-back", commitNativeBack);
  window.addEventListener("popstate", () => {
    if (!nativeDetailBack) commitBack();
  });

  let pendingRouteRepaint;
  let bypassedRouteEntrance;
  let repaintKickToken = 0;
  let repaintKickTimers = [];
  function scheduleShellRepaintKicks() {
    repaintKickToken += 1;
    const token = repaintKickToken;
    for (const timer of repaintKickTimers) window.clearTimeout?.(timer);
    repaintKickTimers = [40, 250, 900].map((delay) => window.setTimeout(() => {
      if (token === repaintKickToken) kickRepaint();
    }, delay));
  }
  function kickRepaint() {
    if (!loaded) return;
    const route = document.querySelector(".route-detail");
    const entrance = route && document.querySelector(".search-under") &&
      route.getAnimations?.().find(({ id, animationName, playState }) =>
        playState === "running" && (id === "route-entry-adopted" ||
          ["morph-open", "screen-push-in", "route-column-in"].includes(animationName))
      );
    if (entrance && entrance !== bypassedRouteEntrance) {
      if (pendingRouteRepaint !== entrance) {
        pendingRouteRepaint = entrance;
        const resume = (bypass) => {
          if (pendingRouteRepaint !== entrance) return;
          pendingRouteRepaint = undefined;
          if (bypass) bypassedRouteEntrance = entrance;
          if (route.isConnected) kickRepaint();
        };
        window.setTimeout(() => resume(true), 700);
        entrance.finished.then(() => resume(false), () => resume(false));
      }
      return;
    }
    const canvas = map.getCanvas?.();
    const container = map.getContainer?.();
    const sizeChanged =
      !canvas ||
      !container ||
      !canvas.clientWidth ||
      !container.clientWidth ||
      canvas.clientWidth !== container.clientWidth ||
      canvas.clientHeight !== container.clientHeight;
    try {
      if (sizeChanged) {
        map.resize();
      }
      // triggerRepaint only asks for a frame; on Android WebView the map can
      // have no frame scheduled after a page flip, leaving the grey canvas
      // backing visible. redraw() performs the render immediately without
      // toggling canvas opacity (which forced WebView layer re-compositing flashes).
      if (!map.isStyleLoaded || map.isStyleLoaded()) {
        map.redraw?.();
      }
      map.triggerRepaint?.();
    } catch {
      // Transient MapLibre style/layer state during rapid screen flips can
      // throw inside synchronous redraw(); the next frame or scheduled kick
      // will repaint cleanly once the style settles.
    }
  }

  let wasHome = false;
  let wasDetail = false;
  let shellObserverFrame = null;
  const shellStateClasses = {
    "shell-has-route": ":scope > .route-detail",
    "shell-has-active-route": ":scope > .route-detail:not([data-dismissed])",
    "shell-has-dismissed-route": ":scope > .route-detail[data-dismissed]",
    "shell-has-station": ":scope > .sheet-backdrop > .station-sheet",
    // The hidden prewarm is a full .search-screen so its subtree styles and
    // rasterizes ahead of the first open, but it must not count as an open
    // Search here — shell-has-search hides the Home pill that opens it.
    "shell-has-search": ":scope > .search-screen:not(.search-prewarm)",
    "shell-has-cover-page": ":scope > :is(.route-detail:not([data-return-home]), .destination-picker, .journey-screen)",
    "shell-has-closing-walk": ":scope > .walk-nav[data-closing]",
    "shell-has-open-walk": ":scope > .walk-nav:not([data-closing])",
    "shell-has-fresh-search": ":scope .search-screen.search-fresh",
    "shell-has-any-closing-search": ":scope .search-screen.search-closing",
    "shell-has-closing-search": ":scope > .search-screen.search-closing",
    "shell-has-closing-amenity-spot": ":scope > .amenity-spot[data-closing]",
    "shell-has-open-amenity-screen": ":scope > .amenity-screen:not([data-closing])",
    "shell-has-open-amenity-spot": ":scope > .amenity-spot:not([data-closing])",
  };
  const syncDirectStateClasses = (shell) => {
    if (!shell) return;
    for (const [className, selector] of Object.entries(shellStateClasses)) {
      shell.classList.toggle(className, !!shell.querySelector(selector));
    }
    shell.querySelectorAll(".search-screen").forEach((screen) => {
      screen.classList.toggle("search-has-letters", !!screen.querySelector(".keypad-letters"));
      screen.classList.toggle("search-has-keypad-clip", !!screen.querySelector(".search-keypad-clip"));
    });
    shell.querySelectorAll(".route-operator-logos").forEach((logos) => {
      logos.classList.toggle("multi", !!logos.querySelector(".route-operator-logo + .route-operator-logo"));
    });
  };
  const syncShellState = () => {
    shellObserverFrame = null;
    const shell = document.querySelector(".app-shell");
    syncDirectStateClasses(shell);
    const homeOverlay = document.querySelector(".home-page .home-overlay");
    const home = !!homeOverlay;
    const detail =
      !!document.querySelector(".route-detail") ||
      !!document.querySelector(".journey-screen");
    if (home === wasHome && detail === wasDetail) return;
    pauseLiveBusesForTransition();
    if (!home && wasHome && loaded && !detail) resetCameraPadding();
    if (home && !wasHome && loaded) {
      const restored = homeCameraReturn;
      homeCameraReturn = null;
      const ticket = homeCameraPaddingTicket;
      requestAnimationFrame(() => {
        if (document.querySelector(".home-page .home-overlay") !== homeOverlay) return;
        const canvas = map.getCanvas?.();
        const container = map.getContainer?.();
        if (
          !canvas ||
          !container ||
          canvas.clientWidth !== container.clientWidth ||
          canvas.clientHeight !== container.clientHeight
        ) {
          map.resize();
        }
        if (!restored) {
          window.hkMap.recenter(true);
        } else if (restored.layoutChanged) {
          refreshHomeCameraPadding(homeOverlay, ticket);
        }
      });
    }
    // The Rust clear/redraw commands are separate WebView evals and can land
    // just after the first shell-flip frame. Repaint non-destructively again
    // after those evals have had time to commit, without resizing the canvas
    // or toggling opacity.
    if (loaded) {
      scheduleShellRepaintKicks();
    }
    wasHome = home;
    wasDetail = detail;
  };
  const shellObserver = new MutationObserver(() => {
    syncDirectStateClasses(document.querySelector?.(".app-shell"));
    if (shellObserverFrame === null) {
      shellObserverFrame = requestAnimationFrame(syncShellState);
    }
  });
  const attachShellObserver = () => {
    const shell = document.querySelector?.(".app-shell");
    if (!shell) return;
    syncShellState();
    shellObserver.observe(shell, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["class", "data-closing", "data-dismissed", "data-presence-exit"],
    });
  };
  attachShellObserver();
  window.addEventListener?.("load", attachShellObserver, { once: true });

  function pointFeature(item) {
    return {
      type: "Feature",
      geometry: {
        type: "Point",
        coordinates: [Number(item.lon), Number(item.lat)],
      },
      properties: {
        id: String(item.id),
        kind: String(item.kind || "stop"),
        colour: String(item.colour || "#0053B9"),
        label: String(item.label || ""),
        name: String(item.name || ""),
        lines: Array.isArray(item.lines) ? item.lines.map(String) : [],
        distanceAlong:
          item.distance_along === null || item.distance_along === undefined
            ? null
            : Number(item.distance_along),
      },
    };
  }

  function featureCollection(items) {
    return {
      type: "FeatureCollection",
      features: items
        .filter(
          (item) =>
            Number.isFinite(Number(item.lon)) &&
            Number.isFinite(Number(item.lat)),
        )
        .map(pointFeature),
    };
  }

  const SNAP_MAX_METRES = 140;

  function routeLines() {
    const geometry = route && route.features[0] && route.features[0].geometry;
    if (!geometry) return [];
    if (geometry.type === "LineString") return [geometry.coordinates];
    if (geometry.type === "MultiLineString") return geometry.coordinates;
    return [];
  }

  function homeTrackLines() {
    const geometry = homeTrack && homeTrack.features[0] && homeTrack.features[0].geometry;
    if (!geometry) return [];
    if (geometry.type === "LineString") return [geometry.coordinates];
    if (geometry.type === "MultiLineString") return geometry.coordinates;
    return [];
  }

  function snapCoordToLines([px, py], lines, maxMetres = SNAP_MAX_METRES) {
    const metresX = 111320 * Math.cos((py * Math.PI) / 180);
    const metresY = 111320;
    let best = null;
    let bestDist = maxMetres;
    for (const line of lines) {
      for (let i = 0; i < line.length - 1; i++) {
        const ax = line[i][0];
        const ay = line[i][1];
        const dx = (line[i + 1][0] - ax) * metresX;
        const dy = (line[i + 1][1] - ay) * metresY;
        const lenSq = dx * dx + dy * dy;
        let t = 0;
        if (lenSq > 0) {
          t = ((px - ax) * metresX * dx + (py - ay) * metresY * dy) / lenSq;
          t = Math.max(0, Math.min(1, t));
        }
        const qx = ax + (line[i + 1][0] - ax) * t;
        const qy = ay + (line[i + 1][1] - ay) * t;
        const dist = Math.hypot((px - qx) * metresX, (py - qy) * metresY);
        if (dist < bestDist) {
          bestDist = dist;
          best = [qx, qy];
        }
      }
    }
    return best;
  }

  // Wheels paints stops already passed by the selected stop in the route
  // colour whitened by 50%, and upcoming stops in the full route colour.
  function mixColorWithWhite(colour, percent) {
    const match = /^#?([0-9a-f]{6})$/i.exec((colour || "").trim());
    if (!match) return colour;
    const value = parseInt(match[1], 16);
    const amount = Math.max(0, Math.min(100, percent)) / 100;
    const mix = (channel) => Math.round(channel + (255 - channel) * amount);
    const r = mix((value >> 16) & 0xff);
    const g = mix((value >> 8) & 0xff);
    const b = mix(value & 0xff);
    return `#${((r << 16) | (g << 8) | b).toString(16).padStart(6, "0")}`;
  }

  function stopSplit() {
    const index = stops.features.findIndex(
      (feature) => feature.properties.id === selectedStop,
    );
    return {
      past:
        index <= 0
          ? EMPTY
          : {
              type: "FeatureCollection",
              features: stops.features.slice(0, index),
            },
      future:
        index < 0
          ? stops
          : {
              type: "FeatureCollection",
              features: stops.features.slice(index),
            },
    };
  }

  function applyStopSplit() {
    if (!loaded) return;
    const split = stopSplit();
    map.getSource("hk-stops-past")?.setData(split.past);
    map.getSource("hk-stops-future")?.setData(split.future);
  }

  function snappedStops(sourceStops, lines) {
    if (!lines.length || !sourceStops.features.length) return sourceStops;
    // Stops decoded from route-geom.bin already carry pre-projected coordinates
    // and distanceAlong; skip redundant O(stops * vertices) JS snapping.
    if (
      sourceStops.features.every((feature) =>
        Number.isFinite(feature?.properties?.distanceAlong),
      )
    ) {
      return sourceStops;
    }
    return {
      type: "FeatureCollection",
      features: sourceStops.features.map((feature) => {
        const snapped = snapCoordToLines(
          feature.geometry.coordinates,
          lines,
        );
        return snapped
          ? {
              type: "Feature",
              geometry: { type: "Point", coordinates: snapped },
              properties: feature.properties,
            }
          : feature;
      }),
    };
  }

  function applyStops() {
    stops = snappedStops(rawStops, routeLines());
    if (loaded) {
      map.getSource("hk-stops").setData(stops);
      applyStopSplit();
      renderSelectedMarker();
    }
  }

  function applyHomeStops() {
    homeStops = snappedStops(rawHomeStops, homeTrackLines());
    if (loaded) {
      map.getSource("hk-home-stops")?.setData(homeStops);
    }
  }

  function emit(feature, fallbackKind) {
    const properties = feature && feature.properties;
    if (!properties || properties.id === undefined) return;
    window.dispatchEvent(
      new CustomEvent("hk-map-event", {
        detail: {
          id: String(properties.id),
          kind: String(properties.kind || fallbackKind),
        },
      }),
    );
  }

  // Overlay rings are snapped onto track geometry, so they sit up to ~300m
  // from the pin's raw coordinates — match the closest mtr pin within reach.
  function nearestMtrPin([lon, lat]) {
    const metresX = 111320 * Math.cos((lat * Math.PI) / 180);
    let best = null;
    let bestDist = 400;
    for (const feature of pins.features) {
      if (feature.properties?.kind !== "mtr") continue;
      const [px, py] = feature.geometry.coordinates;
      const dist = Math.hypot((px - lon) * metresX, (py - lat) * 111320);
      if (dist < bestDist) {
        bestDist = dist;
        best = feature;
      }
    }
    return best;
  }

  function pinElement(properties) {
    const element = document.createElement("div");
    // The invisible MTR tap target is wider than the drawn ring it sits on.
    const pinSize = properties.kind === "mtr" ? "44px" : properties.kind === "lrt" ? "30px" : "28px";
    element.style.width = pinSize;
    element.style.height = pinSize;
    element.style.cursor = "pointer";
    // The pushed page grows out of this pin on open and shrinks back into it
    // on Back — the same morph anchor list rows carry.
    element.dataset.morphSrc = properties.kind === "mtr" ? "route" : "station";
    element.dataset.morphKey =
      "pin:" + String(properties.kind) + ":" + String(properties.id);
    if (properties.kind === "toilet" || properties.kind === "water") {
      element.style.width = "26px";
      element.style.height = "26px";
      element.style.borderRadius = "50%";
      element.style.backgroundColor = properties.colour;
      element.style.boxShadow = "0 1px 4px rgba(0,0,0,0.35)";
      const icon = document.createElement("div");
      icon.style.width = "14px";
      icon.style.height = "14px";
      icon.style.margin = "6px";
      icon.style.backgroundColor = "#fff";
      const iconUrl =
        properties.kind === "toilet" ? markerIcons.toilet : markerIcons.droplet;
      icon.style.webkitMask =
        `url("${iconUrl}") center / contain no-repeat`;
      icon.style.mask = `url("${iconUrl}") center / contain no-repeat`;
      element.appendChild(icon);
      element.addEventListener("click", (event) => {
        event.stopPropagation();
        element.classList.remove("map-pin-pop");
        void element.offsetWidth;
        element.classList.add("map-pin-pop");
        emit({ properties }, properties.kind);
      });
      return element;
    }
    if (properties.kind === "mtr") {
      // MTR stations are drawn by the canvas overlay layers and the canvas
      // hit-test owns their taps — this div only keeps a morph anchor. Left
      // tappable, adjacent stations' boxes overlap and steal each other's
      // rings before the canvas test can run.
      element.style.pointerEvents = "none";
    } else if (properties.kind === "lrt") {
      const image = document.createElement("img");
      image.src = markerIcons.lrt;
      image.alt = "";
      image.width = 30;
      image.height = 30;
      element.appendChild(image);
    } else {
      element.style.backgroundColor = properties.colour;
      element.style.webkitMask =
        `url("${markerIcons.stopDot}") center / contain no-repeat`;
      element.style.mask =
        `url("${markerIcons.stopDot}") center / contain no-repeat`;
    }
    element.addEventListener("click", (event) => {
      event.stopPropagation();
      element.classList.remove("map-pin-pop");
      void element.offsetWidth;
      element.classList.add("map-pin-pop");
      emit({ properties }, properties.kind);
    });
    return element;
  }

  function renderPinMarkers() {
    pinRenderToken += 1;
    const token = pinRenderToken;
    pinMarkers.forEach((marker) => marker.remove());
    pinMarkers = [];
    if (!loaded) return;
    const index = mtrRoutes ? mtrLineIndex() : null;
    const features = pins.features;
    const addMarker = (feature) => {
      let coordinates = feature.geometry.coordinates;
      const lines = feature.properties?.lines;
      if (index && Array.isArray(lines) && lines.length) {
        const geometries = lines.flatMap(
          (name) => index.get(name)?.coords || [],
        );
        const snapped = geometries.length
          ? snapCoordToLines(coordinates, geometries, 300)
          : null;
        if (snapped) coordinates = snapped;
      }
      const marker = new maplibregl.Marker({
        element: pinElement(feature.properties),
        anchor: "center",
      })
        .setLngLat(coordinates)
        .addTo(map);
      pinMarkers.push(marker);
    };
    // Large amenity pin sets used to create up to 150 DOM markers in one
    // frame, freezing Back animations for hundreds of milliseconds. Build
    // them in small rAF batches; newer renders invalidate older batches.
    let cursor = 0;
    const renderBatch = () => {
      if (token !== pinRenderToken) return;
      const end = Math.min(cursor + 12, features.length);
      for (; cursor < end; cursor += 1) addMarker(features[cursor]);
      if (cursor < features.length) requestAnimationFrame(renderBatch);
    };
    renderBatch();
  }

  function renderSelectedMarker() {
    renderWalkLine();
    if (selectedMarker) {
      selectedMarker.remove();
      selectedMarker = null;
    }
    if (!loaded || selectedStop === null) return;
    const feature = stops.features.find(
      (item) => item.properties.id === selectedStop,
    );
    if (!feature) return;
    // Wheels' selected-stop lollipop: coloured pole + big coloured head
    // with a white halo ring and a white sign plate, 45×58, anchored with
    // a -25px upward offset.
    const element = document.createElement("div");
    element.style.width = "45px";
    element.style.height = "58px";
    element.style.cursor = "pointer";
    element.style.color = routeColour;
    const sign = document.createElement("div");
    sign.className = "map-pin-pop";
    sign.style.height = "58px";
    sign.style.transformOrigin = "bottom center";
    sign.innerHTML =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 900 1166" width="45" height="58" aria-hidden="true">' +
      '<defs><filter id="stop-d" x="-30%" y="-20%" width="160%" height="140%">' +
      '<feDropShadow dx="5" dy="5" stdDeviation="10" flood-opacity="0.25"/></filter></defs>' +
      '<g filter="url(#stop-d)">' +
      '<rect x="391" y="540" width="118" height="560" rx="32" fill="white"/>' +
      '<circle cx="450" cy="339" r="296" fill="white"/>' +
      '<rect x="413" y="562" width="74" height="520" rx="20" fill="currentColor"/>' +
      '<circle cx="450" cy="339" r="256" fill="currentColor"/>' +
      '<rect x="282" y="244" width="336" height="190" rx="10" fill="white"/>' +
      '</g>' +
      '</svg>';
    element.appendChild(sign);
    selectedMarker = new maplibregl.Marker({
      element,
      anchor: "center",
      offset: [0, -25],
    })
      .setLngLat(feature.geometry.coordinates)
      .addTo(map);
  }

  function distanceMetres([lon1, lat1], [lon2, lat2]) {
    const rad = Math.PI / 180;
    const dLat = (lat2 - lat1) * rad;
    const dLon = (lon2 - lon1) * rad;
    const a =
      Math.sin(dLat / 2) ** 2 +
      Math.cos(lat1 * rad) * Math.cos(lat2 * rad) * Math.sin(dLon / 2) ** 2;
    return 6371000 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
  }

  function walkFeatures() {
    if (!userLocationAvailable || selectedStop === null) return EMPTY;
    const feature = stops.features.find(
      (item) => item.properties.id === selectedStop,
    );
    if (!feature) return EMPTY;
    const target = feature.geometry.coordinates;
    if (distanceMetres(userLocation, target) > WALK_MAX_METRES) return EMPTY;
    return {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          geometry: { type: "LineString", coordinates: [userLocation, target] },
          properties: {},
        },
      ],
    };
  }

  function renderWalkLine() {
    if (!loaded) return;
    map.getSource("hk-walk")?.setData(walkFeatures());
  }

  function renderUserMarker() {
    if (userMarker) {
      userMarker.remove();
      userMarker = null;
    }
    // The navigation arrow stands in for the static dot — a second blue disc
    // would sit under a rotating, pitched marker.
    if (navActive) return;
    if (!loaded || !userLocationAvailable) return;
    const element = document.createElement("div");
    element.style.width = "24px";
    element.style.height = "24px";
    element.style.pointerEvents = "none";
    const image = document.createElement("img");
    image.src = markerIcons.userLocation;
    image.alt = "";
    image.width = 24;
    image.height = 24;
    element.appendChild(image);
    userMarker = new maplibregl.Marker({
      element,
      anchor: "center",
    })
      .setLngLat(userLocation)
      .addTo(map);
  }

  function removeLiveMarker(key) {
    const liveMarker = liveMarkers.get(key);
    if (!liveMarker) return;
    liveMarker.marker.remove();
    liveMarkers.delete(key);
  }

  // Wheels-style marker: 32px white disc ringed in the operator colour, the
  // route number in the same colour, a pulsing ring, and a conic progress
  // arc for the share of the segment travelled. ETA-inferred and tracked
  // buses look identical. Rail and tram vehicles instead drop the whole
  // badge: a bare front-view vehicle figure sits directly on the track.
  function addLiveMarker(key, agency, coordinates, routeNumber, progress) {
    const colour =
      agency === "kmb"
        ? "#EE171F"
        : agency === "ctb"
          ? "#0053B9"
          : (typeof liveConfig === "object" && liveConfig && liveConfig.colour) ||
            "#34C759";
    const element = document.createElement("div");
    element.style.zIndex = "15";
    const vehicleIcon =
      liveConfig?.kind === "tram"
        ? markerIcons.liveTram
        : liveConfig?.kind === "rail"
          ? markerIcons.liveTrain
          : null;
    if (vehicleIcon) {
      element.className = "live-vehicle-icon";
      const image = document.createElement("img");
      image.src = vehicleIcon;
      image.alt = "";
      image.width = 36;
      image.height = 36;
      element.appendChild(image);
      const marker = new maplibregl.Marker({
        element,
        anchor: "center",
        offset: [0, 0],
      })
        .setLngLat(coordinates)
        .addTo(map);
      liveMarkers.set(key, { marker, element, colour });
      return;
    }
    element.className = "live-bus-marker";
    element.style.setProperty("--live-bus-color", colour);
    const pulse = document.createElement("span");
    pulse.className = "live-bus-pulse";
    element.appendChild(pulse);
    const badge = document.createElement("span");
    badge.className = "live-bus-badge";
    if (routeNumber) {
      badge.textContent = routeNumber;
      badge.style.fontSize =
        routeNumber.length <= 2
          ? "14px"
          : routeNumber.length === 3
            ? "11px"
            : "9px";
    } else {
      const image = document.createElement("img");
      image.src = markerIcons.liveBus;
      image.alt = "";
      image.width = 18;
      image.height = 18;
      badge.appendChild(image);
    }
    element.appendChild(badge);
    const arc = document.createElement("div");
    arc.className = "live-bus-progress";
    element.appendChild(arc);
    updateLiveProgress(element, progress, colour);
    const marker = new maplibregl.Marker({
      element,
      anchor: "center",
      offset: [0, 0],
    })
      .setLngLat(coordinates)
      .addTo(map);
    liveMarkers.set(key, { marker, element, colour });
  }

  function updateLiveProgress(element, progress, colour) {
    const arc = element.querySelector(".live-bus-progress");
    if (!arc) return;
    const value = Number(progress);
    if (Number.isFinite(value) && value > 0) {
      // The conic-gradient string invalidates paint on every write. Integer
      // degrees are visually identical for these 32px badges and skip most
      // writes while a vehicle crawls along its segment.
      const degrees = Math.round(Math.min(1, value) * 360);
      if (element._liveArcDegrees !== degrees || element._liveArcHidden) {
        arc.style.background = `conic-gradient(${colour} 0deg ${degrees}deg, transparent ${degrees}deg 360deg)`;
        arc.style.display = "block";
        element._liveArcDegrees = degrees;
        element._liveArcHidden = false;
      }
    } else if (!element._liveArcHidden) {
      arc.style.display = "none";
      element._liveArcDegrees = null;
      element._liveArcHidden = true;
    }
  }

  // Mirrors `stitch_parts` in src/api/shape.rs: joins the parts of a
  // MultiLineString into one ordered polyline, reversing parts drawn
  // backwards and dropping repeated junction points, so Rust's
  // `distance_along` values land on the same positions here.
  function flattenRouteCoords(geometry) {
    if (!geometry) return [];
    const parts =
      geometry.type === "MultiLineString"
        ? geometry.coordinates
        : geometry.type === "LineString"
          ? [geometry.coordinates]
          : [];
    const points = [];
    const samePoint = (a, b) => a[0] === b[0] && a[1] === b[1];
    for (const part of parts) {
      let ordered = part;
      const tail = points[points.length - 1];
      if (
        tail &&
        part.length &&
        !samePoint(part[0], tail) &&
        samePoint(part[part.length - 1], tail)
      ) {
        ordered = [...part].reverse();
      }
      for (const point of ordered) {
        if (!points.length || !samePoint(points[points.length - 1], point)) {
          points.push(point);
        }
      }
    }
    return points;
  }

  // The flattened route only changes when a different geometry is loaded —
  // rebuilding the array every animation frame just re-does identical work.
  let liveRouteGeometry = null;
  let liveRouteCoordsCache = [];
  function liveRouteCoordinates() {
    const geometry = route.features[0]?.geometry;
    if (geometry !== liveRouteGeometry) {
      liveRouteGeometry = geometry;
      liveRouteCoordsCache = flattenRouteCoords(geometry);
    }
    return liveRouteCoordsCache;
  }

  // Fresh snapshots can disagree with the dead-reckoned position (the bus
  // ran late, an ETA slipped, a segment hop re-anchored the window). Rather
  // than teleporting, glide from where the marker is drawn to the new
  // position over this many seconds.
  const LIVE_BLEND_SECONDS = 0.7;

  function liveBusDisplayPosition(bus, routeCoordinates, now) {
    let position = window.hkMapLiveBuses?.interpolatePosition(
      bus,
      liveConfig?.stops || [],
      routeCoordinates,
    );
    if (position && bus._blend_from) {
      const t = (now - bus._blend_at) / LIVE_BLEND_SECONDS;
      if (t >= 1) {
        delete bus._blend_from;
      } else {
        const eased = 1 - (1 - t) * (1 - t);
        position = [
          bus._blend_from[0] + (position[0] - bus._blend_from[0]) * eased,
          bus._blend_from[1] + (position[1] - bus._blend_from[1]) * eased,
        ];
      }
    }
    return position;
  }

  function livePositionVisible(position) {
    if (!map?.getBounds) return true;
    const bounds = map.getBounds();
    if (!bounds) return true;
    const west = bounds.getWest();
    const east = bounds.getEast();
    const south = bounds.getSouth();
    const north = bounds.getNorth();
    const lonMargin = Math.max(0.002, (east - west) * 0.15);
    const latMargin = Math.max(0.002, (north - south) * 0.15);
    return position[0] >= west - lonMargin &&
      position[0] <= east + lonMargin &&
      position[1] >= south - latMargin &&
      position[1] <= north + latMargin;
  }

  function updateLiveBusPositions(frameTime) {
    liveAnimationFrame = null;
    if (!liveConfig || !loaded || liveSuspended || liveTransitionSuspended) {
      liveAnimationFrame = null;
      return;
    }
    // Marker interpolation does not need a 60/90/120Hz DOM write on devices
    // with little CPU headroom. The cap is stepped: balanced stays near 30fps,
    // while low/critical thermal pressure drops towards 15fps.
    const frameNow = typeof frameTime === "number" ? frameTime : Date.now();
    const frameInterval = liveFrameInterval();
    if (frameInterval > 0) {
      if (frameNow - liveAnimationFrameTime < frameInterval) {
        scheduleLiveAnimation();
        return;
      }
      liveAnimationFrameTime = frameNow;
    }
    const now = Date.now() / 1000;
    const routeCoordinates = liveRouteCoordinates();
    const positions = new Map();
    const shownProgress = new Map();
    let trackedCount = 0;
    let inferredCount = 0;
    for (const [key, bus] of liveBuses) {
      const lastSeen = Number(bus.last_seen_timestamp);
      if (!Number.isFinite(lastSeen) || now - lastSeen > 180) {
        liveBuses.delete(key);
        removeLiveMarker(key);
        continue;
      }
      const position = liveBusDisplayPosition(bus, routeCoordinates, now);
      if (bus._agency === "eta") {
        if (position) inferredCount += 1;
      } else {
        trackedCount += 1;
      }
      // With no route geometry the only position interpolatePosition can
      // offer is a straight stop-to-stop chord — a marker floating off the
      // map lines. No marker is strictly better than a wrong one.
      if (!position || routeProvisional || routeCoordinates.length < 2 || !livePositionVisible(position)) {
        removeLiveMarker(key);
        continue;
      }
      positions.set(key, position);
      shownProgress.set(
        key,
        window.hkMapLiveBuses?.advancedProgress(bus, now) ??
          (Number(bus.progress) || 0),
      );
    }
    reportLiveSource(trackedCount, inferredCount);
    for (const [key, bus] of liveBuses) {
      const position = positions.get(key);
      if (!position) continue;
      // Auto mode prefers real tracked positions — while any Wheels bus is
      // reporting, ETA-inferred markers stay hidden so the two feeds never
      // double-draw a vehicle. Inferred markers only appear when the tracker
      // feed is silent.
      if (bus._agency === "eta" && trackedCount > 0) {
        removeLiveMarker(key);
        continue;
      }
      const progress = shownProgress.get(key) ?? bus.progress;
      const current = liveMarkers.get(key);
      if (current) {
        current.marker.setLngLat(position);
        updateLiveProgress(current.element, progress, current.colour);
      } else addLiveMarker(key, bus._agency, position, liveConfig.route, progress);
    }
    scheduleLiveAnimation();
  }

  function pauseLiveBusesForTransition() {
    if (!liveBuses.size) return;
    liveTransitionSuspended = true;
    if (liveAnimationFrame !== null) {
      window.cancelAnimationFrame(liveAnimationFrame);
      liveAnimationFrame = null;
    }
    window.clearTimeout?.(liveTransitionTimer);
    liveTransitionTimer = window.setTimeout(() => {
      liveTransitionSuspended = false;
      liveAnimationFrameTime = 0;
      scheduleLiveAnimation();
    }, 850);
  }

  function scheduleLiveAnimation() {
    if (!loaded || !liveConfig || !liveBuses.size || liveAnimationFrame !== null) return;
    liveAnimationFrame = window.requestAnimationFrame(updateLiveBusPositions);
  }

  function scheduleLiveReconnect(agency) {
    if (
      !liveConfig ||
      !liveConfig.agencies.includes(agency) ||
      liveRetryTimers.has(agency)
    ) {
      return;
    }
    const retries = liveRetries.get(agency) || 0;
    if (retries >= 5) return;
    liveRetries.set(agency, retries + 1);
    const timer = window.setTimeout(() => {
      liveRetryTimers.delete(agency);
      connectLiveSocket(agency);
    }, 3000);
    liveRetryTimers.set(agency, timer);
  }

  function handleLiveMessage(agency, event) {
    if (!liveConfig) return;
    let message;
    try {
      message = JSON.parse(event.data);
    } catch {
      return;
    }
    if (!Array.isArray(message.active_buses)) return;
    const now = Date.now() / 1000;
    const seen = new Set();
    const routeCoordinates = liveRouteCoordinates();
    for (const bus of message.active_buses) {
      if (agency !== "gmb" && agency !== "eta") {
        const expected = liveConfig.bounds?.[agency] || liveConfig.direction;
        if (
          String(bus.route || "").toUpperCase() !== liveConfig.route ||
          String(bus.bound || "").toUpperCase() !== expected
        ) {
          continue;
        }
      }
      const lastSeen = Number(bus.last_seen_timestamp);
      if (!Number.isFinite(lastSeen) || now - lastSeen > 180) continue;
      const key = `${agency}:${String(bus.id || "")}`;
      seen.add(key);
      const previous = liveBuses.get(key);
      // Same stop pair: keep the marker's displayed progress (including
      // drift past the stop while its ETA is stale) so a refresh never
      // snaps it backwards — only a tracker-reported arrival (progress
      // exactly 1) or a fully stale snapshot resets to the new value.
      const previousProgress = previous
        ? window.hkMapLiveBuses.advancedProgress(previous, now)
        : null;
      if (
        agency === "eta" &&
        previous &&
        previous.last_stop_id === bus.last_stop_id &&
        previous.next_stop_id === bus.next_stop_id &&
        previousProgress !== null &&
        previousProgress < 1.15 &&
        Number(previous.progress) !== 1 &&
        Number(bus.predicted_arrival_at_next_stop) <=
          Number(previous.predicted_arrival_at_next_stop) + 90
      ) {
        bus.progress = Math.max(Number(bus.progress) || 0, previousProgress);
      }
      const blendFrom = previous
        ? liveBusDisplayPosition(previous, routeCoordinates, now)
        : null;
      liveBuses.set(key, {
        ...bus,
        _agency: agency,
        _received_at: now,
        ...(blendFrom ? { _blend_from: blendFrom, _blend_at: now } : {}),
      });
    }
    for (const [key, bus] of liveBuses) {
      if (bus._agency === agency && !seen.has(key)) {
        liveBuses.delete(key);
        removeLiveMarker(key);
      }
    }
    scheduleLiveAnimation();
  }

  function connectLiveSocket(agency) {
    if (liveSuspended || !liveConfig || !liveConfig.agencies.includes(agency)) return;
    let socket;
    try {
      socket = new WebSocket(
        `wss://kowloon.justusewheels.com/ws/route/${agency}/${encodeURIComponent(liveConfig.route)}`,
      );
    } catch {
      scheduleLiveReconnect(agency);
      return;
    }
    liveSockets.set(agency, socket);
    socket.onmessage = (event) => {
      if (liveSockets.get(agency) === socket) {
        handleLiveMessage(agency, event);
      }
    };
    socket.onclose = () => {
      if (liveSockets.get(agency) === socket) {
        liveSockets.delete(agency);
        scheduleLiveReconnect(agency);
      }
    };
    socket.onerror = () => socket.close();
  }

  function suspendLiveBuses() {
    if (liveSuspended) return;
    liveSuspended = true;
    if (liveAnimationFrame !== null) {
      window.cancelAnimationFrame(liveAnimationFrame);
      liveAnimationFrame = null;
    }
    for (const timer of liveRetryTimers.values()) window.clearTimeout(timer);
    liveRetryTimers.clear();
    for (const socket of liveSockets.values()) {
      socket.onclose = null;
      socket.onerror = null;
      try {
        socket.close();
      } catch {
        // Suspending the tracker must never interrupt navigation.
      }
    }
    liveSockets.clear();
    liveRetries.clear();
  }

  function resumeLiveBuses() {
    if (!liveSuspended) return;
    liveSuspended = false;
    if (!liveConfig) return;
    for (const agency of liveConfig.agencies) connectLiveSocket(agency);
    scheduleLiveAnimation();
  }

  window.addEventListener("hk-app-visibility", (event) => {
    if (event.detail?.foreground === false) suspendLiveBuses();
    else resumeLiveBuses();
  });
  document.addEventListener?.("visibilitychange", () => {
    if (document.visibilityState === "hidden") suspendLiveBuses();
    else resumeLiveBuses();
  });

  function clearLiveBuses() {
    liveConfig = null;
    etaVehicleSignature = "";
    liveSuspended = false;
    liveTransitionSuspended = false;
    window.clearTimeout?.(liveTransitionTimer);
    if (liveAnimationFrame !== null) {
      window.cancelAnimationFrame(liveAnimationFrame);
      liveAnimationFrame = null;
    }
    for (const timer of liveRetryTimers.values()) {
      window.clearTimeout(timer);
    }
    liveRetryTimers.clear();
    for (const socket of liveSockets.values()) {
      socket.onclose = null;
      socket.onerror = null;
      try {
        socket.close();
      } catch {
        // A failed tracker socket should never block route navigation.
      }
    }
    liveSockets.clear();
    liveBuses.clear();
    for (const key of liveMarkers.keys()) removeLiveMarker(key);
    liveRetries.clear();
  }

  function setLiveBuses(config) {
    const agencies = Array.isArray(config?.agencies)
      ? [...new Set(config.agencies.filter((agency) => agency === "kmb" || agency === "ctb" || agency === "gmb"))]
      : [];
    const next = {
      route: String(config?.route || "").toUpperCase(),
      direction: String(config?.direction || "").toUpperCase(),
      agencies,
      bounds:
        config?.bounds && typeof config.bounds === "object"
          ? config.bounds
          : {},
      stops: Array.isArray(config?.stops) ? config.stops : [],
      kind: String(config?.kind || ""),
    };
    // An empty route means "no live session" (leaving a route screen);
    // GMB routes pass their number with no socket agencies — they run on
    // ETA-inferred vehicles only and must not be treated as a clear.
    if (!next.route) {
      clearLiveBuses();
      return;
    }
    const sameStops =
      liveConfig &&
      JSON.stringify(liveConfig.stops.map((stop) => String(stop.id))) ===
        JSON.stringify(next.stops.map((stop) => String(stop.id)));
    const unchanged =
      liveConfig &&
      liveConfig.route === next.route &&
      liveConfig.direction === next.direction &&
      liveConfig.agencies.join(",") === next.agencies.join(",") &&
      sameStops;
    if (unchanged) {
      liveConfig = { ...next, colour: liveConfig?.colour || null };
      scheduleLiveAnimation();
      return;
    }
    // ETA-inferred vehicles arrive on the "eta" channel via setGmbVehicles;
    // keep them across same-route tracker reconfigures so a stop projection
    // refresh doesn't blank the prediction markers. A route change is a new
    // session and clears stale inferred markers.
    const sameRoute =
      liveConfig &&
      liveConfig.route === next.route &&
      liveConfig.direction === next.direction;
    const sameAgencies =
      sameRoute && liveConfig.agencies.join(",") === next.agencies.join(",");
    if (sameAgencies) {
      liveConfig = {
        ...next,
        colour: liveConfig?.colour || null,
      };
      for (const agency of agencies) {
        if (!liveSockets.has(agency)) {
          connectLiveSocket(agency);
        }
      }
      scheduleLiveAnimation();
      return;
    }
    const etaEntries = sameRoute
      ? [...liveBuses.entries()].filter(([key]) => key.startsWith("eta:"))
      : [];
    const previousColour = sameRoute ? liveConfig?.colour : null;
    clearLiveBuses();
    for (const [key, bus] of etaEntries) liveBuses.set(key, bus);
    liveConfig = {
      ...next,
      colour: previousColour || null,
    };
    reportLiveSource(0, liveBuses.size);
    for (const agency of agencies) {
      connectLiveSocket(agency);
    }
    scheduleLiveAnimation();
  }

  function addLayers() {
    map.addSource("hk-stops", { type: "geojson", data: stops });
    map.addSource("hk-stops-past", { type: "geojson", data: EMPTY });
    map.addSource("hk-stops-future", { type: "geojson", data: EMPTY });
    map.addSource("hk-route", {
      type: "geojson",
      data: route,
      buffer: 256,
      tolerance: 0.5,
      // geojson-vt otherwise tiles long route shapes through z18. z15 keeps
      // zoomed-out geometry intact while higher zooms cheaply overzoom these
      // tiles; the route fit already caps at z15.
      maxzoom: 15,
    });
    map.addSource("hk-home-track", {
      type: "geojson",
      data: homeTrack,
      buffer: 256,
      tolerance: 0.5,
      maxzoom: 15,
    });
    map.addSource("hk-home-stops", { type: "geojson", data: homeStops });
    map.addSource("hk-walk", { type: "geojson", data: walkFeatures() });
    map.addSource("hk-journey-ride", {
      type: "geojson",
      data: journeyRide,
      buffer: 256,
      tolerance: 0.5,
      maxzoom: 15,
    });
    map.addSource("hk-journey-walk", { type: "geojson", data: journeyWalk });
    // Registered here rather than on demand: setData on a missing source
    // throws, and navigation can start before the style reports loaded.
    map.addSource("hk-nav-done", { type: "geojson", data: navDone });
    map.addSource("hk-nav-todo", { type: "geojson", data: navTodo });
    map.addSource("hk-nav-accuracy", { type: "geojson", data: EMPTY });

    // 3D buildings: the protomaps tiles carry OSM `height`/`min_height`, so
    // extrusions come free. Drawn under the label layers like Google Maps;
    // sync3d() fades them in once the camera tilts.
    const firstSymbol = map
      .getStyle?.()
      .layers?.find((layer) => layer.type === "symbol")?.id;
    if (!map.getLayer?.("hk-buildings-3d")) {
      map.addLayer(
        {
          id: "hk-buildings-3d",
          type: "fill-extrusion",
          source: "protomaps",
          "source-layer": "buildings",
          filter: ["in", "kind", "building", "building_part"],
          paint: {
            "fill-extrusion-color": "#d9d0c7",
            // Buildings rise out of the flat footprint between z15 and
            // z15.05 — the same grow-in Google plays on tilt.
            "fill-extrusion-height": [
              "interpolate",
              ["linear"],
              ["zoom"],
              15,
              0,
              15.05,
              ["coalesce", ["get", "height"], 30],
            ],
            "fill-extrusion-base": ["coalesce", ["get", "min_height"], 0],
            "fill-extrusion-opacity": 0,
            "fill-extrusion-vertical-gradient": true,
          },
        },
        firstSymbol,
      );
    }
    // White direction chevrons repeated along the remaining walk — the
    // Google/Amap treatment for a navigated polyline. Drawn once onto a
    // canvas so no sprite file is needed.
    if (typeof map.addImage === "function" && !map.hasImage?.("hk-nav-chevron")) {
      const size = 28;
      const canvas = document.createElement("canvas");
      canvas.width = size;
      canvas.height = size;
      const ctx = canvas.getContext("2d");
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 5.5;
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      ctx.beginPath();
      ctx.moveTo(6.5, 20);
      ctx.lineTo(14, 8);
      ctx.lineTo(21.5, 20);
      ctx.stroke();
      map.addImage("hk-nav-chevron", ctx.getImageData(0, 0, size, size));
    }

    map.addLayer({
      id: "hk-home-track-outline",
      type: "line",
      source: "hk-home-track",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 9,
        "line-opacity": 0.95,
      },
    });
    map.addLayer({
      id: "hk-home-track-line",
      type: "line",
      source: "hk-home-track",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": homeTrackColour,
        "line-width": 5,
        "line-opacity": 0.9,
      },
    });
    map.addLayer({
      id: "hk-route-outline",
      type: "line",
      source: "hk-route",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 9,
        "line-opacity": 0.95,
      },
    });
    map.addLayer({
      id: "hk-route-line",
      type: "line",
      source: "hk-route",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": routeColour,
        "line-width": 5,
        "line-opacity": 0.9,
      },
    });
    map.addLayer({
      id: "hk-walk-line",
      type: "line",
      source: "hk-walk",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#1f2426",
        "line-width": 3,
        "line-dasharray": [1.4, 1.4],
      },
    });
    map.addLayer({
      id: "hk-journey-outline",
      type: "line",
      source: "hk-journey-ride",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 9,
        "line-opacity": 0.95,
      },
    });
    map.addLayer({
      id: "hk-journey-line",
      type: "line",
      source: "hk-journey-ride",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": ["get", "color"],
        "line-width": 5,
        "line-opacity": 0.9,
      },
    });
    map.addLayer({
      id: "hk-journey-walk-outline",
      type: "line",
      source: "hk-journey-walk",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 7,
        "line-opacity": 0.82,
      },
    });
    map.addLayer({
      id: "hk-journey-walk-line",
      type: "line",
      source: "hk-journey-walk",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": ["get", "color"],
        "line-width": 4,
        "line-opacity": ["case", ["get", "estimated"], 0.58, 1],
        "line-dasharray": [1.1, 1.45],
      },
    });
    const stopOuterRadius = [
      "interpolate",
      ["linear"],
      ["zoom"],
      8, 2, 10, 3.5, 14, 8, 18, 11, 24, 16,
    ];
    const stopInnerRadius = [
      "interpolate",
      ["linear"],
      ["zoom"],
      8, 1, 10, 1.75, 14, 4, 18, 5.5, 24, 8,
    ];
    map.addLayer({
      id: "hk-home-stops-outer",
      type: "circle",
      source: "hk-home-stops",
      paint: {
        "circle-radius": stopOuterRadius,
        "circle-color": homeTrackColour,
        "circle-opacity": 1,
      },
    });
    map.addLayer({
      id: "hk-home-stops-inner",
      type: "circle",
      source: "hk-home-stops",
      paint: {
        "circle-radius": stopInnerRadius,
        "circle-color": "#ffffff",
        "circle-opacity": 1,
      },
    });
    map.addLayer({
      id: "hk-stops-past-outer",
      type: "circle",
      source: "hk-stops-past",
      paint: {
        "circle-radius": stopOuterRadius,
        "circle-color": mixColorWithWhite(routeColour, 50),
        "circle-opacity": 1,
      },
    });
    map.addLayer({
      id: "hk-stops-past-inner",
      type: "circle",
      source: "hk-stops-past",
      paint: {
        "circle-radius": stopInnerRadius,
        "circle-color": "#ffffff",
        "circle-opacity": 1,
      },
    });
    map.addLayer({
      id: "hk-stops-future-outer",
      type: "circle",
      source: "hk-stops-future",
      paint: {
        "circle-radius": stopOuterRadius,
        "circle-color": routeColour,
        "circle-opacity": 1,
      },
    });
    map.addLayer({
      id: "hk-stops-future-inner",
      type: "circle",
      source: "hk-stops-future",
      paint: {
        "circle-radius": stopInnerRadius,
        "circle-color": "#ffffff",
        "circle-opacity": 1,
      },
    });
    // Canvas-drawn stops and MTR rings are only a few px painted — hit-test
    // them against a padded box so taps land, and anchor each sheet morph to
    // the projected feature point (canvas features have no DOM element).
    const TAP_PAD = 12;
    const tapLayerIds = [
      "hk-stops-past-outer",
      "hk-stops-future-outer",
      "hk-home-stops-outer",
      "mtr-stations-outer",
      "mtr-interchange-stations-outer",
    ];
    const activeTapLayers = () => tapLayerIds.filter((id) => map.getLayer(id));
    const tapFeatures = (point) => {
      const layers = activeTapLayers();
      if (!layers.length || !point) return [];
      return map
        .queryRenderedFeatures(
          [
            [point.x - TAP_PAD, point.y - TAP_PAD],
            [point.x + TAP_PAD, point.y + TAP_PAD],
          ],
          { layers },
        )
        .map((feature) => ({
          feature,
          dist: (() => {
            const p = map.project(feature.geometry.coordinates);
            return Math.hypot(p.x - point.x, p.y - point.y);
          })(),
        }))
        .sort((a, b) => a.dist - b.dist);
    };
    // An overlay ring only opens when its DOM pin exists (MTR mode); the
    // overlay is drawn in every mode, so in tram/bus modes a ring inside the
    // tap box must fall through to whatever else was hit.
    const resolveTap = (feature) => {
      if (!String(feature.layer?.id || "").startsWith("mtr-")) return feature;
      const pin = nearestMtrPin(feature.geometry.coordinates);
      return pin ? { feature, pin } : null;
    };
    map.on("click", (event) => {
      for (const { feature } of tapFeatures(event.point)) {
        const resolved = resolveTap(feature);
        if (!resolved) continue;
        const point = map.project(feature.geometry.coordinates);
        const cr = map.getCanvas().getBoundingClientRect();
        const rect = {
          top: cr.top + point.y - 14,
          left: cr.left + point.x - 14,
          width: 28,
          height: 28,
        };
        if (resolved.pin) {
          const key =
            "pin:" +
            String(resolved.pin.properties.kind) +
            ":" +
            String(resolved.pin.properties.id);
          window.__hkMorphRecord?.(rect, key, "route");
          const el = document.querySelector(
            '[data-morph-key="' + CSS.escape(key) + '"]',
          );
          if (el) {
            el.classList.remove("map-pin-pop");
            void el.offsetWidth;
            el.classList.add("map-pin-pop");
          }
          emit({ properties: resolved.pin.properties }, resolved.pin.properties.kind);
          return;
        }
        window.__hkMorphRecord?.(rect, "", "station");
        emit(feature, "stop");
        return;
      }
    });
    map.on("mousemove", (event) => {
      const hit = tapFeatures(event.point).some(({ feature }) => resolveTap(feature));
      map.getCanvas().style.cursor = hit ? "pointer" : "";
    });
    // Navigation geometry sits above everything: walked stretch in grey, the
    // road still to walk in Google-blue over a white casing. The accuracy
    // disc stays under the lines, like Google's uncertainty halo.
    map.addLayer({
      id: "hk-nav-accuracy",
      type: "fill",
      source: "hk-nav-accuracy",
      paint: {
        "fill-color": "#1a73e8",
        "fill-opacity": 0.14,
      },
    });
    map.addLayer({
      id: "hk-nav-accuracy-outline",
      type: "line",
      source: "hk-nav-accuracy",
      paint: {
        "line-color": "#1a73e8",
        "line-opacity": 0.3,
        "line-width": 1,
      },
    });
    map.addLayer({
      id: "hk-nav-done-line",
      type: "line",
      source: "hk-nav-done",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#9aa5a8",
        "line-width": 5,
        "line-opacity": 0.85,
      },
    });
    map.addLayer({
      id: "hk-nav-todo-outline",
      type: "line",
      source: "hk-nav-todo",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 9,
        "line-opacity": 0.95,
      },
    });
    map.addLayer({
      id: "hk-nav-todo-line",
      type: "line",
      source: "hk-nav-todo",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#1a73e8",
        "line-width": 6,
        "line-opacity": 0.98,
      },
    });
    // Direction chevrons ride the remaining line itself: line placement
    // rotates each arrow along the walking direction.
    if (map.hasImage?.("hk-nav-chevron")) {
    map.addLayer({
      id: "hk-nav-todo-arrows",
      type: "symbol",
      source: "hk-nav-todo",
      layout: {
        "symbol-placement": "line",
        "symbol-spacing": 85,
        "icon-image": "hk-nav-chevron",
        "icon-size": [
          "interpolate",
          ["linear"],
          ["zoom"],
          14,
          0.35,
          18.5,
          0.55,
          22,
          0.75,
        ],
        "icon-rotation-alignment": "map",
        "icon-pitch-alignment": "map",
        "icon-keep-upright": false,
        "icon-allow-overlap": true,
        "icon-ignore-placement": true,
      },
      paint: { "icon-opacity": 0.9 },
    });
    }
  }

  // Google/Amap behaviour: once the camera tilts, flat footprints swap for
  // extrusions (with a little hysteresis so a gentle pitch wobble does not
  // flicker). Called on every camera move; writes only on change.
  function sync3d() {
    if (
      !loaded ||
      !map.getLayer?.("hk-buildings-3d") ||
      typeof map.getPitch !== "function"
    ) {
      return;
    }
    const pitch = map.getPitch();
    const zoom = map.getZoom();
    const tilt = Math.max(0, Math.min(1, (pitch - 6) / 26));
    const zoomFade = Math.max(0, Math.min(1, (zoom - 14.2) / 1.4));
    const opacity = Math.round(tilt * zoomFade * 95) / 100;
    if (opacity === threeDOpacity) return;
    threeDOpacity = opacity;
    map.setPaintProperty("hk-buildings-3d", "fill-extrusion-opacity", opacity);
    if (map.getLayer("buildings")) {
      map.setLayoutProperty(
        "buildings",
        "visibility",
        opacity > 0.4 ? "none" : "visible",
      );
    }
  }

  // Google-style accuracy halo: a geodesic disc of `metres` radius around
  // the walker, drawn under the route lines.
  function accuracyCircle(center, metres) {
    if (!Array.isArray(center) || !Number.isFinite(metres) || metres <= 0) {
      return EMPTY;
    }
    const steps = 48;
    const rad = Math.PI / 180;
    const metresPerLon = 111320 * Math.cos(center[1] * rad);
    const ring = [];
    for (let i = 0; i <= steps; i++) {
      const angle = (i / steps) * Math.PI * 2;
      ring.push([
        center[0] + (Math.cos(angle) * metres) / metresPerLon,
        center[1] + (Math.sin(angle) * metres) / 111320,
      ]);
    }
    return {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          geometry: { type: "Polygon", coordinates: [ring] },
          properties: {},
        },
      ],
    };
  }

  function applyPendingFit() {
    if (!loaded || !pendingFit || navActive) return;
    const { coordinates, focus, view, owner, revision } = pendingFit;
    if (userCameraGesture && owner === "navigation") return;
    pendingFit = null;
    if (view !== cameraView() || revision !== cameraIntent.revision ||
        (owner === "layout" && passiveCameraBlocked(view))) return;
    claimCamera(owner);
    fitCoordinates(coordinates, focus);
  }

  function queueFit(coordinates, focus, owner, routeRefinement = false) {
    const view = cameraView();
    const revision = cameraIntent.revision;
    if (owner === "layout" && pendingFit?.owner === "navigation" &&
        pendingFit.view === view && pendingFit.revision === revision) {
      if (!loaded && routeRefinement) {
        pendingFit.coordinates = pendingFit.coordinates.concat(coordinates);
        pendingFit.focus = focus ?? pendingFit.focus;
      }
      return;
    }
    pendingFit = { coordinates, focus, owner, view, revision };
    applyPendingFit();
  }

  function fitCoordinates(coordinates, focus) {
    if (!loaded || !coordinates || coordinates.length === 0) return;
    resetCameraPadding();
    // Leaving walking navigation hands over a tilted camera; framing a route
    // or journey must always come back to a north-up, flat view.
    const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
    if (focus && !wide) {
      map.easeTo({
        center: focus,
        zoom: 16,
        offset: [0, -80],
        pitch: 0,
        bearing: 0,
        duration: cameraDuration(500),
      });
      return;
    }
    if (coordinates.length === 1) {
      map.easeTo({
        center: coordinates[0],
        zoom: Math.max(map.getZoom(), 14),
        pitch: 0,
        bearing: 0,
        duration: cameraDuration(500),
      });
      return;
    }
    const bounds = new maplibregl.LngLatBounds();
    coordinates.forEach((coordinate) => bounds.extend(coordinate));
    map.fitBounds(bounds, {
      padding: routePadding(),
      maxZoom: 15,
      pitch: 0,
      bearing: 0,
      duration: cameraDuration(500),
    });
  }

  // The route or journey sheet can cover nearly half the screen — a fixed
  // pad pushes the far end of the line (and any live markers on it) under
  // the sheet. Pad by the sheet's real extent so the whole route stays
  // visible: below the sheet on compact widths, beside it on regular.
  // During the container's own push-in/out transform, a sheet rect measured
  // with getBoundingClientRect is hundreds of pixels below its final layout
  // position. Fit padding must describe where the sheet is travelling to,
  // not the transient whole-screen transform; pull/overscroll transforms are
  // inline and still count as real user movement.
  function sheetLayoutRect(sheet) {
    const rect = sheet?.getBoundingClientRect();
    if (!sheet || !rect) return rect;
    const container = sheet.closest?.(".route-detail, .journey-screen");
    if (!container || container.style.transform) return rect;
    const style = getComputedStyle(container);
    const transform = style.transform;
    if (!transform || transform === "none") return rect;
    try {
      const matrix = new DOMMatrixReadOnly(transform);
      if (matrix.m11 !== 1 || matrix.m22 !== 1) {
        const box = container.getBoundingClientRect();
        const [originX, originY] = style.transformOrigin.split(" ").map(parseFloat);
        const left = box.left - matrix.m41 - originX * (1 - matrix.m11) +
          (rect.left - box.left) / matrix.m11;
        const top = box.top - matrix.m42 - originY * (1 - matrix.m22) +
          (rect.top - box.top) / matrix.m22;
        const width = rect.width / matrix.m11;
        const height = rect.height / matrix.m22;
        return { top, bottom: top + height, left, right: left + width, height, width };
      }
      return {
        top: rect.top - matrix.m42,
        bottom: rect.bottom - matrix.m42,
        left: rect.left - matrix.m41,
        right: rect.right - matrix.m41,
        height: rect.height,
        width: rect.width,
      };
    } catch {
      return rect;
    }
  }

  function routePadding() {
    const sheet =
      document.querySelector(".journey-sheet") ||
      document.querySelector(".route-sheet") ||
      document.querySelector(".amenity-sheet");
    const rect = sheetLayoutRect(sheet);
    const mapRect = map.getContainer().getBoundingClientRect();
    const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
    if (wide) {
      // Regular width: detail panels can sit on either edge. Measure the
      // panel's real side so desktop leading/trailing columns and foldable
      // hinge-safe layouts all frame the unobstructed part of the map.
      if (!rect || rect.height <= 0) {
        return { top: 90, right: 36, bottom: 48, left: 48 };
      }
      const sideInset = (panelRect) => {
        const panelLeft = Number.isFinite(panelRect.left) ? panelRect.left : mapRect.left;
        const panelRight = Number.isFinite(panelRect.right)
          ? panelRect.right
          : Number.isFinite(panelRect.width)
            ? panelLeft + panelRect.width
            : mapRect.right;
        const panelCenter = (panelLeft + panelRight) / 2;
        const mapCenter = (mapRect.left + mapRect.right) / 2;
        if (panelCenter < mapCenter) {
          const covered = Math.max(0, Math.min(panelRight, mapRect.right) - mapRect.left);
          return { left: Math.min(covered + 36, mapRect.width * 0.6), right: 0 };
        }
        const covered = Math.max(0, mapRect.right - Math.max(panelLeft, mapRect.left));
        return { left: 0, right: Math.min(covered + 36, mapRect.width * 0.6) };
      };
      const detailInset = sideInset(rect);
      const search = document.querySelector(".search-screen.search-under");
      const searchRect = search?.getBoundingClientRect();
      const searchVisible =
        searchRect &&
        searchRect.width > 0 &&
        (!window.getComputedStyle || window.getComputedStyle(search).visibility === "visible");
      const searchInset = searchVisible ? sideInset(searchRect) : { left: 0, right: 0 };
      return {
        top: 90,
        right: Math.max(48, detailInset.right, searchInset.right),
        bottom: 48,
        left: Math.max(48, detailInset.left, searchInset.left),
      };
    }
    if (!rect || rect.height <= 0) {
      return { top: 90, right: 48, bottom: 180, left: 48 };
    }
    const covered = Math.max(
      0,
      mapRect.bottom - Math.max(rect.top, mapRect.top),
    );
    return { top: 90, right: 48, bottom: Math.min(covered + 36, mapRect.height * 0.6), left: 48 };
  }

  // The sheet is scroll-driven: as the user drags it up or down, keep the
  // map's padded viewport in lockstep so the route visually travels with the
  // sheet instead of remaining pinned to its compact-sheet position.
  let routePaddingFrame = 0;
  function syncRoutePadding() {
    const view = cameraView();
    if (!loaded || navActive || gestureOwnsCamera(view) || routePaddingFrame) return;
    const revision = cameraIntent.revision;
    routePaddingFrame = window.requestAnimationFrame(() => {
      routePaddingFrame = 0;
      if (!loaded || navActive || gestureOwnsCamera(view) ||
          revision !== cameraIntent.revision || view !== cameraView()) return;
      if (!document.querySelector(".route-detail, .journey-screen, .amenity-sheet")) return;
      map.easeTo({ padding: routePadding(), duration: cameraDuration(140) });
    });
  }

  // Walking navigation camera: the arrow sits in the lower third, so the
  // instruction card at the top and the ETA card at the bottom never cover
  // the road ahead.
  function navPadding() {
    return {
      top: 116,
      bottom: Math.round(map.getContainer().clientHeight * 0.38),
      left: 0,
      right: 0,
    };
  }

  // Bearing of the walk's first real segment — duplicate vertices would
  // otherwise yield a meaningless 0°.
  function bearingAlong(coordinates) {
    if (!Array.isArray(coordinates) || coordinates.length < 2) return 0;
    const start = coordinates[0];
    const target = coordinates.find((point) => distanceMetres(start, point) > 1);
    if (!target) return 0;
    const rad = Math.PI / 180;
    const east = (target[0] - start[0]) * Math.cos(start[1] * rad);
    const north = target[1] - start[1];
    return (Math.atan2(east, north) / rad + 360) % 360;
  }

  function lineCollection(coordinates) {
    return {
      type: "FeatureCollection",
      features:
        Array.isArray(coordinates) && coordinates.length >= 2
          ? [
              {
                type: "Feature",
                geometry: { type: "LineString", coordinates },
                properties: {},
              },
            ]
          : [],
    };
  }

  function startNavigation(coordinates, heading) {
    const path = Array.isArray(coordinates) ? coordinates : [];
    if (path.length < 2) return;
    if (!loaded) {
      pendingNav = { coordinates: path, heading };
      return;
    }
    // Re-entering navigation (a reroute that restarts the camera) must not
    // leave a stale arrow behind.
    stopNavigation();
    claimCamera("navigation");
    navActive = true;
    navFollow = true;
    navPosition = path[0];
    navBearing = Number.isFinite(heading) ? heading : bearingAlong(path);
    renderUserMarker();
    const element = document.createElement("div");
    element.className = "walk-nav-arrow";
    const beam = document.createElement("div");
    beam.className = "walk-nav-beam";
    const disc = document.createElement("div");
    disc.className = "walk-nav-disc";
    element.appendChild(beam);
    element.appendChild(disc);
    navMarker = new maplibregl.Marker({
      element,
      anchor: "center",
      rotation: navBearing,
      rotationAlignment: "map",
      pitchAlignment: "map",
    })
      .setLngLat(navPosition)
      .addTo(map);
    // Amap/Google mark the destination with an upright flag pin so it stays
    // readable against the tilted skyline.
    const destElement = document.createElement("div");
    destElement.className = "walk-nav-dest";
    navDestMarker = new maplibregl.Marker({
      element: destElement,
      anchor: "bottom",
      pitchAlignment: "viewport",
      rotationAlignment: "viewport",
    })
      .setLngLat(path[path.length - 1])
      .addTo(map);
    navDone = EMPTY;
    navTodo = lineCollection(path);
    map.getSource("hk-nav-done")?.setData(navDone);
    map.getSource("hk-nav-todo")?.setData(navTodo);
    // Rotation gestures fight a heading-locked camera.
    map.dragRotate?.disable();
    map.touchZoomRotate?.disableRotation?.();
    // Padding has to ride the same call as the camera move: a setPadding()
    // after easeTo cancels the animation mid-flight.
    map.easeTo({
      center: navPosition,
      zoom: 19,
      pitch: 0,
      bearing: navBearing,
      padding: navPadding(),
      duration: cameraDuration(700),
    });
  }

  function updateNavigation(lat, lon, heading, accuracy) {
    if (!navActive || !Number.isFinite(lat) || !Number.isFinite(lon)) return;
    navPosition = [Number(lon), Number(lat)];
    if (Number.isFinite(heading)) {
      // Shortest-arc damping: a raw GNSS bearing jitters enough to spin the
      // arrow, so only 35% of the error is applied per fix.
      const delta = (((heading - navBearing) % 360) + 540) % 360 - 180;
      navBearing = (navBearing + delta * 0.35 + 360) % 360;
    }
    if (Number.isFinite(accuracy) && loaded) {
      map
        .getSource("hk-nav-accuracy")
        ?.setData(accuracyCircle(navPosition, Math.min(accuracy, 400)));
    }
    // The arrow always tracks the fix — panning ahead to look at the route
    // must never freeze the user's own position on screen.
    navMarker?.setLngLat(navPosition);
    navMarker?.setRotation(navBearing);
    if (navFollow && loaded) {
      // Re-assert the nav frame every fix: a center-only ease would cancel a
      // still-running intro zoom/pitch and leave the camera stranded flat.
      map.easeTo({
        center: navPosition,
        zoom: 19,
        pitch: 0,
        bearing: navBearing,
        padding: navPadding(),
        duration: cameraDuration(150),
        easing: (t) => t,
      });
    }
  }

  function resumeNavigation() {
    if (!navActive) return;
    navFollow = true;
    if (!navPosition || !loaded) return;
    claimCamera("navigation");
    map.easeTo({
      center: navPosition,
      zoom: 19,
      pitch: 0,
      bearing: navBearing,
      padding: navPadding(),
      duration: cameraDuration(350),
    });
  }

  function setNavigationProgress(done, todo) {
    navDone = lineCollection(done);
    navTodo = lineCollection(todo);
    if (!loaded) return;
    map.getSource("hk-nav-done")?.setData(navDone);
    map.getSource("hk-nav-todo")?.setData(navTodo);
  }

  function stopNavigation() {
    pendingNav = null;
    if (!navActive) return;
    navActive = false;
    navFollow = false;
    navPosition = null;
    if (navMarker) {
      navMarker.remove();
      navMarker = null;
    }
    navDone = EMPTY;
    navTodo = EMPTY;
    if (navDestMarker) {
      navDestMarker.remove();
      navDestMarker = null;
    }
    if (loaded) {
      map.getSource("hk-nav-done")?.setData(navDone);
      map.getSource("hk-nav-todo")?.setData(navTodo);
      map.getSource("hk-nav-accuracy")?.setData(EMPTY);
      map.dragRotate?.enable();
      map.touchZoomRotate?.enableRotation?.();
      // Reset synchronously: the detail screen's route fit lands on the next
      // frame and would cancel a 400ms ease mid-flight, stranding the map at
      // top-down with the sheet on top of it.
      map.stop();
      map.jumpTo({
        pitch: 0,
        bearing: 0,
        padding: { top: 0, bottom: 0, left: 0, right: 0 },
      });
      // A fit dropped while nav owned the camera (e.g. the journey fit that
      // raced the unmount) lands now, or the map stays zoomed on the walk.
      applyPendingFit();
    }
    renderUserMarker();
  }

  function signalMapReady() {
    const notify = () => {
      window.dispatchEvent(new CustomEvent("hk-map-ready"));
      // Native splash lifts on this — it is also hard-capped at 1.5s so a
      // slow load can never trap the user behind it.
      try {
        window.HkAndroid?.mapReady?.();
      } catch {}
    };
    if (window.__hkMainCssReady) {
      notify();
      return;
    }
    window.addEventListener("hk-main-css-ready", notify, { once: true });
  }

  function createNativeAssetRange(bridge) {
    let nativeRangeHttp = bridge?.hasNativeRangeHttp?.() === true;
    const nativeRangeSync = typeof bridge?.readAssetRange === "function";
    if (!nativeRangeHttp && !nativeRangeSync) return null;
    return async (url, offset, length) => {
      const name = String(url).split("?")[0].split("/").pop();
      if (nativeRangeHttp) {
        try {
          const response = await fetch(
            `https://hk-local.asset/${encodeURIComponent(name)}?o=${offset}&l=${length}`,
          );
          if (response.ok) return await response.arrayBuffer();
        } catch (_) {
          nativeRangeHttp = false;
        }
      }
      const b64 = nativeRangeSync && bridge.readAssetRange(name, offset, length);
      if (!b64) throw new Error(`Asset range failed: ${name}`);
      const bin = atob(b64);
      const u8 = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
      return u8.buffer;
    };
  }

  window.hkMap = {
    async init(elementId, icons) {
      const __mark = (n) => {
        try {
          (window.__mt = window.__mt || { e: [] }).e.push([
            n,
            Math.round(performance.now()),
          ]);
        } catch {}
      };
      __mark("init");
      if (icons) markerIcons = icons;
      if (map || initializing) return;
      if (!window.maplibregl || !window.pmtiles) {
        if (typeof window.setTimeout === "function") {
          window.setTimeout(
            () => window.hkMap.init(elementId, markerIcons),
            50,
          );
        }
        return;
      }
      initializing = true;
      try {
        const protocol = new pmtiles.Protocol();
        maplibregl.addProtocol("pmtiles", protocol.tile);
        const localAssets = markerIcons.localAssets || {};
        // Native byte-range reads from the (uncompressed) APK asset:
        // Prefer async HTTP 206 Partial Content via RangeAssetWebViewClient
        // (runs on WebView's IO thread pool, zero Base64, zero UI-thread stall),
        // with the synchronous JNI bridge retained as a safe fallback.
        const nativeRange = createNativeAssetRange(window.HkAndroid);
        let fontsPakPromise = null;
        const loadFontsPak = () =>
          (fontsPakPromise ??= Promise.all([
            window.__hkFontsIdxPreload ??
              fetch(markerIcons.fontsIdx).then((r) => r.json()),
            // With nativeRange the pak is sliced per-request — no preload.
            nativeRange
              ? Promise.resolve(null)
              : (window.__hkFontsPakPreload ??
                fetch(markerIcons.fontsPak).then((r) => r.arrayBuffer())),
          ]));
        // Boot the shared worker pool before the map exists so tile decode
        // runs in parallel with the pmtiles fetch instead of after it.
        // Default pool is 1 worker — z17 needs ~20 tiles parsed, so give it
        // more cores on real hardware.
        try {
          maplibregl.setWorkerCount?.(4);
          maplibregl.prewarm?.();
        } catch (_) {}
        maplibregl.addProtocol("localmap", async (params) => {
          const key = decodeURIComponent(
            params.url.replace(/^localmap:\/\//, ""),
          );
          if (key.startsWith("fonts/") && markerIcons.fontsPak) {
            (window.__glyphReqs = (window.__glyphReqs || 0) + 1);
            const [idx, pak] = await loadFontsPak();
            const span = idx[key];
            // A range the font simply doesn't cover (e.g. the private-use
            // block) must answer EMPTY, not throw — a throw surfaces as a
            // tile/source error and stalls the whole render at deep zooms.
            if (!span) return { data: new ArrayBuffer(0) };
            if (nativeRange) {
              return {
                data: await nativeRange(markerIcons.fontsPak, span[0], span[1]),
              };
            }
            return { data: pak.slice(span[0], span[0] + span[1]) };
          }
          const url = localAssets[key];
          if (!url) throw new Error(`Unbundled map asset: ${key}`);
          const response = await fetch(url);
          if (!response.ok) throw new Error(`Map asset ${key}: ${response.status}`);
          return {
            data:
              params.type === "json"
                ? await response.json()
                : await response.arrayBuffer(),
          };
        });
        // With nativeRange the archive never enters the JS heap — each
        // getBytes call lseeks the APK asset for its slice. The in-memory
        // path stays as a fallback for desktop/test environments.
        let tileBytesPromise = null;
        const tileBytes = () =>
          (tileBytesPromise ??=
            window.__hkPmtilesPreload ??
            fetch(markerIcons.pmtilesUrl).then((response) => {
              if (!response.ok)
                throw new Error(`PMTiles fetch failed: ${response.status}`);
              return response.arrayBuffer();
            }));
        const styleResponse = await fetch(markerIcons.styleUrl);
        if (!styleResponse.ok) throw new Error(`Map style request failed: ${styleResponse.status}`);
        if (!nativeRange) {
          const bytes = await tileBytes();
          const magicOk =
            bytes.byteLength === 0 ||
            (bytes.byteLength > 16 &&
              String.fromCharCode(...new Uint8Array(bytes.slice(0, 7))) ===
                "PMTiles");
          if (!magicOk) {
            throw new Error("PMTiles payload is not a pmtiles archive");
          }
        }
        __mark("fetch-done");
        const style = await styleResponse.json();
        style.glyphs = "localmap://fonts/{fontstack}/{range}.pbf";
        style.sprite = "localmap://sprites/light";
        // The archive only carries z0–15 — without maxzoom the renderer
        // requests z16+ tiles, misses every one, and shows a flat sea-blue
        // canvas. With it set, deeper zooms overzoom the z15 tiles instead.
        if (style.sources?.protomaps) {
          style.sources.protomaps.maxzoom = 15;
        }
        // Glyph ranges feed labels — fetch the pak eagerly so text lands
        // with the first tiles instead of trailing them.
        loadFontsPak().catch(() => {});
        const bufferSource = {
          getKey: () => PMTILES_KEY,
          getBytes: (offset, length) => {
            const t0 = performance.now();
            const stat = (data) => {
              const s = (window.__tileStats ??= { n: 0, ms: 0, bytes: 0 });
              s.n++;
              s.ms += performance.now() - t0;
              s.bytes += data.byteLength;
              return { data };
            };
            if (nativeRange) {
              return nativeRange(markerIcons.pmtilesUrl, offset, length)
                .then(stat)
                .catch(() =>
                  tileBytes().then((bytes) =>
                    stat(bytes.slice(offset, offset + length)),
                  ),
                );
            }
            return tileBytes().then((bytes) =>
              stat(bytes.slice(offset, offset + length)),
            );
          },
        };
        protocol.add(new pmtiles.PMTiles(bufferSource));
        // A fresh fix stashed by the MapView eval may already have beaten the
        // fetch — opening straight onto it means the first painted tiles are
        // the user's street instead of an overview that jumps away.
        const launchFix = window.__hkFreshFix;
        if (Array.isArray(launchFix)) {
          userLocation = launchFix;
          userLocationAvailable = true;
          pendingLaunchFix = launchFix;
        }
        const container = document.getElementById?.(elementId);
        const overviewCam = { center: [114.14, 22.355], zoom: 11 };
        // Straight to street zoom when the fix is known: high-zoom tiles are
        // each tiny (a few streets), so ~20 of them beat a couple of dense
        // district tiles — measured ~0.9s to load vs ~19s at z13.
        map = new maplibregl.Map({
          container: elementId,
          style,
          center: launchFix ? { lng: launchFix[0], lat: launchFix[1] } : overviewCam.center,
          zoom: launchFix ? 17 : overviewCam.zoom,
          attributionControl: false,
          validateStyle: false,
          crossSourceCollisions: false,
          refreshExpiredTiles: false,
          preserveDrawingBuffer: true,
        });
        __mark("map-created");
        window.__map = map;
        const applyMapPixelRatio = () => {
          const tier = perfTier();
          const target = Math.min(window.devicePixelRatio || 1, tier >= 3 ? 1 : tier >= 2 ? 1.5 : 2);
          if (Math.abs((map.getPixelRatio?.() ?? window.devicePixelRatio) - target) > 0.01) map.setPixelRatio?.(target);
        };
        applyMapPixelRatio();
        window.addEventListener("hk-perf-state", applyMapPixelRatio);
        // 3D buildings are navigation-only: the nav camera pitches to top-down
        // itself, so the two-finger tilt gesture stays off everywhere else.
        map.touchPitch?.disable();
        map.on("load", () => __mark("load"));
        map.on("idle", () => __mark("idle"));
        let sawTile = false;
        map.on("sourcedata", (e) => {
          if (!sawTile && e.sourceDataType === "content" && e.tile) {
            sawTile = true;
            __mark("first-tile");
          }
        });
        let sawFrame = false;
        map.on("render", () => {
          if (sawFrame) return;
          sawFrame = true;
          __mark("first-frame");
        });
        // The canvas can be created while the container is hidden behind
        // onboarding, leaving a narrow strip. Resize whenever it changes.
        if (window.ResizeObserver && container) {
          new ResizeObserver(() => {
            if (!map || container.clientWidth === 0) return;
            map.resize();
            map.triggerRepaint();
            // A fold/unfold or windowed resize flips the size class, but
            // camera padding persists — re-apply the home insets so stale
            // left/bottom padding can't clip the location dot.
            if (loaded && !navActive && !passiveCameraBlocked() &&
                document.querySelector(".home-page .home-overlay")) {
              const pad = homePadding();
              if (pad.padding) map.setPadding(pad.padding);
            }
            // Size-class changes alter both side panels. Padding alone does
            // not move an already-fitted route out from under them, so replay
            // the last route fit once the resize settles.
            if (
              loaded &&
              !navActive &&
              !passiveCameraBlocked() &&
              lastFitCoordinates &&
              document.querySelector(".route-detail, .journey-screen, .amenity-sheet")
            ) {
              window.clearTimeout(resizeFitTimer);
              const view = cameraView();
              const revision = cameraIntent.revision;
              resizeFitTimer = window.setTimeout(() => {
                resizeFitTimer = 0;
                if (!loaded || navActive || passiveCameraBlocked() ||
                    revision !== cameraIntent.revision || view !== cameraView()) return;
                queueFit(lastFitCoordinates, lastFitFocus, "layout");
              }, 180);
            }
          }).observe(container);
        }
        if (maplibregl.AttributionControl) {
          map.addControl(new maplibregl.AttributionControl({
            compact: true,
            customAttribution:
              '<a href="https://maplibre.org/" target="_blank">MapLibre</a> © OpenStreetMap',
          }), "bottom-left");
        }
        map.on("moveend", () => {
          userCameraGesture = false;
          applyPendingFit();
          emitMapCenter();
        });
        map.on("movestart", (event) => {
          // While the picker is up, a gesture invalidates the pinned centre
          // immediately so the reticle lifts and the CTA dims.
          if (document.querySelector(".destination-picker")) {
            window.dispatchEvent(
              new CustomEvent("hk-map-event", {
                detail: { id: "", kind: "map-center-moving" },
              }),
            );
          }
          // A real gesture (not our own easeTo) hands the camera back to the
          // user — navigation keeps moving the arrow but stops chasing it.
          if (event.originalEvent && navActive && navFollow) {
            navFollow = false;
            window.dispatchEvent(
              new CustomEvent("hk-map-event", {
                detail: { id: "", kind: "navigation-pan" },
              }),
            );
          }
        });
        for (const name of ["movestart", "zoomstart", "rotatestart", "pitchstart"]) {
          map.on(name, (event) => {
            if (event.originalEvent) {
              userCameraGesture = true;
              claimCamera("gesture");
            }
          });
        }
        map.on("idle", () => {
          userCameraGesture = false;
          applyPendingFit();
        });
        // Pitch/zoom moves drive the 3D building fade — including the nav
        // camera's tilt animation, which is itself a move.
        map.on("move", sync3d);
        map.on("dragend", () => {
          const center = map.project(map.getCenter());
          const location = map.project(userLocation);
          if (
            userLocationAvailable &&
            Math.hypot(center.x - location.x, center.y - location.y) <= 25
          ) {
            window.dispatchEvent(
              new CustomEvent("hk-map-event", {
                detail: { id: "", kind: "near-user" },
              }),
            );
          }
        });
        map.on("load", () => {
          loaded = true;
          addLayers();
          renderMtrOverlay();
          renderPinMarkers();
          renderSelectedMarker();
          renderUserMarker();
          // A fix that arrived before load (stashed from the eval's
          // hk-location stash or an early setUserLocation) lands the camera
          // straight on it — no animated dive, the splash hides the cut.
          if (
            pendingLaunchFix &&
            !doveHome &&
            !userCameraGesture &&
            document.querySelector(".home-page")
          ) {
            doveHome = true;
            map.jumpTo({ center: userLocation, zoom: 17, ...homePadding() });
          }
          pendingLaunchFix = null;
          // A picker mounted before the map finished loading gets its centre
          // without waiting for a gesture.
          if (document.querySelector(".destination-picker")) emitMapCenter();
          const hadFit = Boolean(pendingFit);
          applyPendingFit();
          if (selectedStop !== null) window.hkMap.selectStop(selectedStop, !hadFit);
          sync3d();
          // Navigation can be requested before the style is ready; its
          // sources only exist now.
          if (pendingNav) {
            const nav = pendingNav;
            pendingNav = null;
            startNavigation(nav.coordinates, nav.heading);
          }
          scheduleLiveAnimation();
          signalMapReady();
          // The WebView compositor can show a stale narrow strip after
          // onboarding; re-sizing and forcing a repaint restores the canvas.
          const refresh = () => {
            map.resize();
            map.triggerRepaint();
          };
          if (container) {
            [0, 300, 1200, 3000].forEach((delay) =>
              window.setTimeout(refresh, delay),
            );
          }
        });
      } catch (error) {
        initializing = false;
        console.error(error);
        window.setTimeout(
          () => window.hkMap.init(elementId, markerIcons),
          1000,
        );
      }
    },
    setRoute(coordinates, colour, provisional) {
      routeProvisional = !!provisional;
      publishRouteGeometryState(routeProvisional ? "loading" : "ready");
      routeColour = colour || "#0053B9";
      route = {
        type: "FeatureCollection",
        features:
          coordinates && coordinates.length > 1
            ? [
                {
                  type: "Feature",
                  geometry: { type: "LineString", coordinates },
                  properties: {},
                },
              ]
            : [],
      };
      if (loaded) {
        map.getSource("hk-route").setData(route);
        map.setPaintProperty("hk-route-line", "line-color", routeColour);
        map.setPaintProperty("hk-route-outline", "line-color", "#ffffff");
        map.setPaintProperty("hk-stops-future-outer", "circle-color", routeColour);
        map.setPaintProperty(
          "hk-stops-past-outer",
          "circle-color",
          mixColorWithWhite(routeColour, 50),
        );
        applyStops();
        renderSelectedMarker();
      }
    },
    setTrack(lines, colour) {
      routeProvisional = false;
      publishRouteGeometryState("ready");
      routeColour = colour || "#005a33";
      route = {
        type: "FeatureCollection",
        features:
          Array.isArray(lines) && lines.length
            ? [
                {
                  type: "Feature",
                  geometry: { type: "MultiLineString", coordinates: lines },
                  properties: {},
                },
              ]
            : [],
      };
      if (loaded) {
        map.getSource("hk-route").setData(route);
        map.setPaintProperty("hk-route-line", "line-color", routeColour);
        map.setPaintProperty("hk-route-outline", "line-color", "#ffffff");
        map.setPaintProperty("hk-stops-future-outer", "circle-color", routeColour);
        map.setPaintProperty(
          "hk-stops-past-outer",
          "circle-color",
          mixColorWithWhite(routeColour, 50),
        );
        applyStops();
        renderSelectedMarker();
      }
    },
    setHomeTrack(lines, colour) {
      homeTrackColour = colour || "#005a33";
      homeTrack = {
        type: "FeatureCollection",
        features:
          Array.isArray(lines) && lines.length
            ? [
                {
                  type: "Feature",
                  geometry: { type: "MultiLineString", coordinates: lines },
                  properties: {},
                },
              ]
            : [],
      };
      if (loaded) {
        map.getSource("hk-home-track")?.setData(homeTrack);
        map.setPaintProperty("hk-home-track-line", "line-color", homeTrackColour);
        map.setPaintProperty("hk-home-stops-outer", "circle-color", homeTrackColour);
      }
      applyHomeStops();
    },
    setHomeStops(features) {
      rawHomeStops = featureCollection(features || []);
      applyHomeStops();
    },
    setStops(features) {
      rawStops = featureCollection(features || []);
      applyStops();
    },
    // Route detail's real geometry arrives after the first provisional paint.
    // Replace line, snapped stops and camera request in one bridge call so the
    // map cannot show a frame where only one of the three has advanced.
    setRouteStopsFit(coordinates, colour, features, focus, provisional = false) {
      routeProvisional = provisional;
      publishRouteGeometryState(routeProvisional ? "loading" : "ready");
      routeColour = colour || "#0053B9";
      route = {
        type: "FeatureCollection",
        features:
          coordinates && coordinates.length > 1
            ? [
                {
                  type: "Feature",
                  geometry: { type: "LineString", coordinates },
                  properties: {},
                },
              ]
            : [],
      };
      rawStops = featureCollection(features || []);
      // Snap even before the style finishes loading: addLayers consumes the
      // `stops` collection directly, so deferring this until `loaded` would
      // publish the provisional stop coordinates with the final road line.
      applyStops();
      if (loaded) {
        map.getSource("hk-route").setData(route);
        map.setPaintProperty("hk-route-line", "line-color", routeColour);
        map.setPaintProperty("hk-route-outline", "line-color", "#ffffff");
        map.setPaintProperty("hk-stops-future-outer", "circle-color", routeColour);
        map.setPaintProperty(
          "hk-stops-past-outer",
          "circle-color",
          mixColorWithWhite(routeColour, 50),
        );
        renderSelectedMarker();
      }
      lastFitCoordinates = coordinates;
      lastFitFocus = focus;
      const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
      // On compact widths a user-selected boarding stop owns the camera when
      // there was no initial focus. Geometry arriving late must not zoom back
      // out to the whole route and undo that stop-centered view.
      if ((wide || focus || !selectedStop) && !passiveCameraBlocked()) {
        focusGuardUntil = focus || wide ? Date.now() + 1500 : 0;
        queueFit(coordinates, focus, "layout", true);
      }
    },
    // Journey planner: segments = [{coordinates: [[lon,lat],…], colour,
    // walk, estimated}]. Rides draw in each leg's operator colour, walks as a
    // dashed pedestrian line — `estimated` marks straight endpoint
    // fallbacks drawn lighter than verified street geometry.
    setJourney(segments) {
      const rides = [];
      const walks = [];
      for (const segment of Array.isArray(segments) ? segments : []) {
        const coordinates = segment.coordinates || [];
        if (coordinates.length < 2) continue;
        const feature = {
          type: "Feature",
          geometry: { type: "LineString", coordinates },
          properties: {
            color: segment.colour || "#0053B9",
            estimated: segment.estimated === true,
          },
        };
        (segment.walk ? walks : rides).push(feature);
      }
      journeyRide = { type: "FeatureCollection", features: rides };
      journeyWalk = { type: "FeatureCollection", features: walks };
      if (loaded) {
        map.getSource("hk-journey-ride").setData(journeyRide);
        map.getSource("hk-journey-walk").setData(journeyWalk);
      }
    },
    setLiveBuses(config) {
      setLiveBuses(config);
    },
    setLiveSource() {
      // Source is now derived automatically from whichever channel actually
      // has vehicles: tracked buses take the "wheels" label, ETA-inferred
      // vehicles fall back to "eta". Kept as a no-op for older callers.
    },
    setGmbVehicles(config) {
      // Inferred vehicles live in their own "eta" channel so they can
      // coexist with real socket-tracked buses and be told apart from them;
      // they must not add a socket agency — there is no gmb feed.
      // A live session must already exist (opened by setLiveBuses) and the
      // payload must belong to it: a stale inferred-arrivals push after the
      // map was cleared (or while another route is showing) must not
      // resurrect a config and draw markers against the wrong geometry.
      if (
        !liveConfig ||
        !liveConfig.route ||
        String(config?.route || "").toUpperCase() !== liveConfig.route ||
        // A stale push from a previous direction on the same route must not
        // inject vehicles whose stop pairs index the wrong direction's list.
        (config?.direction !== undefined &&
          String(config.direction).toUpperCase() !== liveConfig.direction)
      ) {
        return;
      }
      liveConfig = {
        route: config.route || liveConfig?.route || "",
        direction: liveConfig?.direction || "",
        agencies: liveConfig?.agencies || [],
        bounds: liveConfig?.bounds || {},
        stops: config.stops?.length ? config.stops : liveConfig?.stops || [],
        colour: config.colour || liveConfig?.colour || null,
        kind: liveConfig?.kind || "",
      };
      // The inference loop republishes every 30s even when the underlying ETA
      // set is unchanged. Avoid a WebView eval → JSON parse → marker blend
      // cycle for those no-op pushes; existing markers keep interpolating.
      const vehicles = Array.isArray(config.vehicles) ? config.vehicles : [];
      const signature = JSON.stringify([
        liveConfig.route,
        liveConfig.direction,
        liveConfig.colour,
        vehicles.map((vehicle) => [
          vehicle.id,
          vehicle.last_stop_id,
          vehicle.next_stop_id,
          Math.round(Number(vehicle.predicted_arrival_at_next_stop) || 0),
          Math.round((Number(vehicle.progress) || 0) * 1000),
        ]),
      ]);
      if (signature === etaVehicleSignature) {
        // The payload is unchanged, but its publication still proves the ETA
        // inference loop is alive. Refresh liveness without rebuilding the
        // marker state; otherwise an unchanged projection goes stale after
        // three minutes and can never come back while the signature matches.
        const now = Date.now() / 1000;
        for (const vehicle of vehicles) {
          const existing = liveBuses.get(`eta:${String(vehicle.id || "")}`);
          if (!existing) continue;
          const published = Number(vehicle.last_seen_timestamp);
          existing.last_seen_timestamp = Number.isFinite(published) ? published : now;
        }
        return;
      }
      etaVehicleSignature = signature;
      handleLiveMessage("eta", {
        data: JSON.stringify({ active_buses: vehicles }),
      });
    },
    selectStop(id, center = true) {
      selectedStop = id === null || id === undefined ? null : String(id);
      if (loaded) {
        applyStopSplit();
        renderSelectedMarker();
        const selected = stops.features.find(
          (feature) => feature.properties.id === selectedStop,
        );
        if (selected && center && Date.now() > focusGuardUntil && !userCameraGesture && !navActive) {
          claimCamera("selection");
          if (!document.querySelector(".home-page")) resetCameraPadding();
          map.easeTo({
            center: selected.geometry.coordinates,
            offset: [0, -80],
            duration: cameraDuration(400),
          });
        }
      }
    },
    setPins(features) {
      pins = featureCollection(features || []);
      renderPinMarkers();
    },
    setUserLocation(lat, lon, center) {
      userLocation = [Number(lon), Number(lat)];
      userLocationAvailable = true;
      renderUserMarker();
      renderWalkLine();
      if (center && !navActive && !passiveCameraBlocked()) {
        if (!loaded) {
          pendingLaunchFix = userLocation;
          return;
        }
        if (doveHome) {
          map.easeTo({ center: userLocation, zoom: 17, duration: cameraDuration(500), ...homePadding() });
        } else {
          doveHome = true;
          map.jumpTo({ center: userLocation, zoom: 17, ...homePadding() });
        }
      }
    },
    setFallbackLocation(lat, lon, center) {
      userLocation = [Number(lon), Number(lat)];
      userLocationAvailable = false;
      renderUserMarker();
      renderWalkLine();
      if (center && !navActive && !passiveCameraBlocked()) {
        if (!loaded) {
          pendingLaunchFix = userLocation;
          return;
        }
        if (doveHome) {
          map.easeTo({ center: userLocation, zoom: 17, duration: cameraDuration(500), ...homePadding() });
        } else {
          doveHome = true;
          map.jumpTo({ center: userLocation, zoom: 17, ...homePadding() });
        }
      }
    },
    clear() {
      pendingFit = null;
      lastFitCoordinates = null;
      lastFitFocus = null;
      cameraIntent.revision += 1;
      stopNavigation();
      clearLiveBuses();
      pins = EMPTY;
      stops = EMPTY;
      rawStops = EMPTY;
      route = EMPTY;
      rawHomeStops = EMPTY;
      homeStops = EMPTY;
      homeTrack = EMPTY;
      journeyRide = EMPTY;
      journeyWalk = EMPTY;
      // Until a non-provisional setRoute/setTrack lands there is no real
      // geometry on screen — live markers must stay suppressed, never
      // resurrected by a stale inferred-arrivals push.
      routeProvisional = true;
      publishRouteGeometryState(null);
      selectedStop = null;
      pinRenderToken += 1;
      pinMarkers.forEach((marker) => marker.remove());
      pinMarkers = [];
      if (selectedMarker) {
        selectedMarker.remove();
        selectedMarker = null;
      }
      if (loaded) {
        map.getSource("hk-stops").setData(stops);
        map.getSource("hk-stops-past")?.setData(EMPTY);
        map.getSource("hk-stops-future")?.setData(EMPTY);
        map.getSource("hk-route").setData(route);
        map.getSource("hk-home-track")?.setData(EMPTY);
        map.getSource("hk-home-stops")?.setData(EMPTY);
        map.getSource("hk-journey-ride")?.setData(EMPTY);
        map.getSource("hk-journey-walk")?.setData(EMPTY);
        renderWalkLine();
        // clear() itself runs inside a WebView eval that may be queued after
        // the shell-flip repaint. Render the emptied sources now instead of
        // leaving the old route texture visible until an unrelated frame.
        kickRepaint();
      }
    },
    syncRoutePadding() {
      syncRoutePadding();
    },
    fit(coordinates, focus = null, owner = "navigation") {
      if (owner === "layout" && passiveCameraBlocked()) return;
      lastFitCoordinates = coordinates;
      lastFitFocus = focus;
      const wide = window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches;
      focusGuardUntil = focus || wide ? Date.now() + 1500 : 0;
      queueFit(coordinates, focus, owner);
    },
    fitWide(coordinates) {
      // Geometry can finish loading while compact. Remember it for a later
      // fold/unfold refit without discarding the original boarding-stop focus.
      lastFitCoordinates = coordinates;
      if (!window.matchMedia("(min-width: 600px) and (min-height: 480px)").matches) return;
      if (passiveCameraBlocked()) return;
      focusGuardUntil = Date.now() + 1500;
      queueFit(coordinates, null, "layout", true);
    },
    reportCenter() {
      if (!map?.isMoving()) emitMapCenter();
    },
    captureHomeCamera() {
      captureHomeCamera();
    },
    restoreHomeCamera() {
      return restoreHomeCamera();
    },
    clearHomeCamera() {
      clearHomeCamera();
    },
    recenter(keepZoom = false) {
      if (loaded && !userCameraGesture && !navActive) {
        claimCamera("navigation");
        const options = { center: userLocation, duration: cameraDuration(450), ...homePadding() };
        if (!keepZoom) options.zoom = 15.5;
        map.easeTo(options);
      }
    },
    // Walking navigation. `stopNavigation` is idempotent so a gesture Back
    // (which never reaches the exit button) cannot leave a top-down camera or a
    // live arrow behind.
    startNavigation(coordinates, heading) {
      startNavigation(coordinates, heading);
    },
    updateNavigation(lat, lon, heading, accuracy) {
      updateNavigation(lat, lon, heading, accuracy);
    },
    setNavigationProgress(done, todo) {
      setNavigationProgress(done, todo);
    },
    resumeNavigation() {
      resumeNavigation();
    },
    stopNavigation() {
      stopNavigation();
    },
    setMtrOverlay(config) {
      mtrOverlay = config;
      if (config?.exitIconUrl) mtrExitIconUrl = config.exitIconUrl;
      if (!mtrOverlayLoaded && config && config.routesUrl) {
        mtrOverlayLoaded = true;
        fetch(config.routesUrl)
          .then((response) => (response.ok ? response.json() : null))
          .then((routes) => {
            mtrRoutes = routes;
            renderMtrOverlay();
            // Pins may already exist from raw coordinates — rebuild them so
            // the invisible MTR tap targets sit on the snapped positions.
            renderPinMarkers();
          })
          .catch(() => {});
      }
      if (!mtrExitsLoaded && config && config.exitsUrl) {
        mtrExitsLoaded = true;
        fetch(config.exitsUrl)
          .then((response) => (response.ok ? response.json() : null))
          .then((exits) => {
            if (Array.isArray(exits)) {
              mtrExits = exits.map((exit) => ({
                id: `${exit.name_en}-${exit.exit}`,
                name: `${exit.name_zh} ${exit.exit}出口`,
                lon: exit.lng,
                lat: exit.lat,
              }));
              mtrExitById = new Map(mtrExits.map((exit) => [exit.id, exit]));
            }
            renderMtrOverlay();
          })
          .catch(() => {});
      }
      renderMtrOverlay();
    },
  };

  let mtrOverlay = null;
  let mtrOverlayLoaded = false;
  let mtrRoutes = null;
  let mtrExits = null;
  let mtrExitsLoaded = false;
  let mtrExitIconUrl = null;
  let mtrExitById = new Map();
  let mtrExitHandlersAttached = false;
  const mtrExitMarkers = new Map();
  let mtrExitScheduled = false;
  let mtrExitLastRun = 0;

  const MTR_LAYER_IDS = [
    "mtr-routes-casing",
    "mtr-routes-line",
    "mtr-stations-outer",
    "mtr-stations-inner",
    "mtr-interchange-stations-outer",
    "mtr-interchange-stations-inner",
    "mtr-exits-circle",
  ];

  function mtrLineIndex() {
    const index = new Map();
    for (const feature of mtrRoutes?.features || []) {
      const name = feature?.properties?.line_name;
      if (!name) continue;
      let entry = index.get(name);
      if (!entry) {
        entry = { coords: [], color: feature?.properties?.color };
        index.set(name, entry);
      }
      const geometry = feature?.geometry;
      if (geometry?.type === "LineString") {
        entry.coords.push(geometry.coordinates);
      } else if (geometry?.type === "MultiLineString") {
        entry.coords.push(...geometry.coordinates);
      }
    }
    return index;
  }

  // Station coordinates come from a different dataset than the track lines,
  // so raw dots float off the track. Project every dot onto the geometry of
  // its own lines and adopt the drawn line colour so they always match.
  const mtrSnapCache = new WeakMap();
  function snappedMtrCollection(collection) {
    if (!collection || !mtrRoutes) return collection;
    const cached = mtrSnapCache.get(collection);
    if (cached) return cached;
    const index = mtrLineIndex();
    const snapped = {
      ...collection,
      features: (collection.features || []).map((feature) => {
        const codes = feature?.properties?.lines;
        const coord = feature?.geometry?.coordinates;
        if (!Array.isArray(codes) || !Array.isArray(coord)) return feature;
        const lines = [];
        let colour = null;
        for (const code of codes) {
          const entry = index.get(code);
          if (entry) {
            lines.push(...entry.coords);
            colour = colour || entry.color;
          }
        }
        const point = lines.length ? snapCoordToLines(coord, lines, 300) : null;
        return {
          ...feature,
          geometry: point
            ? { type: "Point", coordinates: point }
            : feature.geometry,
          properties: {
            ...feature.properties,
            color: colour || feature?.properties?.color,
          },
        };
      }),
    };
    mtrSnapCache.set(collection, snapped);
    return snapped;
  }

  function ensureMtrExitStyle() {
    if (document.getElementById("mtr-exit-marker-style")) return;
    const style = document.createElement("style");
    style.id = "mtr-exit-marker-style";
    style.textContent =
      "@keyframes exitMarkerIn{0%{transform:scale(.2);opacity:0}60%{transform:scale(1.15);opacity:1}80%{transform:scale(.94);opacity:1}100%{transform:scale(1);opacity:1}}@keyframes exitMarkerOut{0%{transform:scale(1);opacity:1}100%{transform:scale(.6);opacity:0}}@media (prefers-reduced-motion: reduce){.exit-marker-inner{animation:none !important}}";
    document.head.appendChild(style);
  }

  function mtrExitMarkerElement(exit) {
    ensureMtrExitStyle();
    const element = document.createElement("div");
    element.style.width = "23px";
    element.style.height = "23px";
    element.style.pointerEvents = "auto";
    element.title = exit.name || exit.id;
    const inner = document.createElement("div");
    inner.className = "exit-marker-inner";
    inner.style.width = "100%";
    inner.style.height = "100%";
    inner.style.opacity = "0";
    inner.style.willChange = "transform, opacity";
    const image = document.createElement("img");
    image.src = mtrExitIconUrl || "";
    image.alt = exit.name || "Exit";
    image.style.width = "23px";
    image.style.height = "23px";
    image.style.display = "block";
    image.draggable = false;
    inner.appendChild(image);
    element.appendChild(inner);
    requestAnimationFrame(() => {
      const finishIn = () => {
        if (inner.dataset.removing === "1" || !inner.isConnected) return;
        inner.style.animation = "";
        inner.style.opacity = "1";
        inner.style.willChange = "";
      };
      if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
        finishIn();
        return;
      }
      inner.style.animation =
        "exitMarkerIn 260ms cubic-bezier(.215,.61,.355,1) forwards";
      inner.addEventListener("animationend", finishIn, { once: true });
      setTimeout(finishIn, 420);
    });
    element.__inner = inner;
    return element;
  }

  function updateMtrExitMarkers() {
    mtrExitScheduled = false;
    if (!map || !loaded) return;
    const now = performance.now();
    if (map.getZoom() < 15 || !mtrOverlayEnabled() || !mtrExits) {
      mtrExitMarkers.forEach((marker) => marker.remove());
      mtrExitMarkers.clear();
      mtrExitLastRun = now;
      return;
    }
    if (now - mtrExitLastRun < 250) {
      scheduleMtrExitMarkers();
      return;
    }
    mtrExitLastRun = now;
    const bounds = map.getBounds();
    const wanted = new Set();
    for (const exit of mtrExits) {
      if (
        exit.lon >= bounds.getWest() &&
        exit.lon <= bounds.getEast() &&
        exit.lat >= bounds.getSouth() &&
        exit.lat <= bounds.getNorth()
      ) {
        wanted.add(exit.id);
      }
    }
    mtrExitMarkers.forEach((marker, id) => {
      if (wanted.has(id)) return;
      const inner = marker.getElement().__inner;
      if (!inner || inner.dataset.removing === "1") return;
      inner.dataset.removing = "1";
      inner.style.animation = "exitMarkerOut 140ms ease-out forwards";
      const done = () => {
        marker.remove();
        mtrExitMarkers.delete(id);
      };
      inner.addEventListener("animationend", done, { once: true });
      setTimeout(done, 200);
    });
    for (const id of wanted) {
      if (mtrExitMarkers.has(id)) continue;
      const exit = mtrExitById.get(id);
      if (!exit) continue;
      const element = mtrExitMarkerElement(exit);
      const marker = new maplibregl.Marker({
        element,
        anchor: "center",
      }).setLngLat([exit.lon, exit.lat]);
      marker.addTo(map);
      mtrExitMarkers.set(id, marker);
    }
  }

  function scheduleMtrExitMarkers() {
    if (mtrExitScheduled) return;
    mtrExitScheduled = true;
    requestAnimationFrame(updateMtrExitMarkers);
  }

  // The rail overlay is opt-in: it renders only when the caller passes
  // `enabled: true` or a non-empty `enabled` allowlist of rail categories.
  // `lines` only carries geometry data — it never switches the overlay on,
  // since the Rust side always sends the full rail dataset.
  function mtrOverlayEnabled() {
    if (!mtrOverlay) return false;
    const { enabled } = mtrOverlay;
    if (Array.isArray(enabled)) return enabled.length > 0;
    return enabled === true;
  }

  // Interchange stations are drawn by their own layers, so drop them from
  // the ordinary station source instead of drawing the same station twice.
  function dedupeMtrStations(stations, interchanges) {
    const stationFeatures = stations && stations.features;
    const interchangeFeatures = interchanges && interchanges.features;
    if (!Array.isArray(stationFeatures) || !Array.isArray(interchangeFeatures)) {
      return stations;
    }
    const keyOf = (feature) => feature?.geometry?.coordinates?.join(",");
    const interchangeKeys = new Set(
      interchangeFeatures.map(keyOf).filter(Boolean),
    );
    return {
      ...stations,
      features: stationFeatures.filter(
        (feature) => !keyOf(feature) || !interchangeKeys.has(keyOf(feature)),
      ),
    };
  }

  function mtrBeforeId() {
    return map.getLayer("hk-route-outline") ? "hk-route-outline" : undefined;
  }

  function renderMtrOverlay() {
    if (!loaded) return;
    // Attached here rather than when the exits finish downloading: that
    // fetch can settle before the map exists.
    if (mtrExits && !mtrExitHandlersAttached) {
      mtrExitHandlersAttached = true;
      map.on("move", scheduleMtrExitMarkers);
      map.on("zoom", scheduleMtrExitMarkers);
    }
    const hasOverlayLayers = MTR_LAYER_IDS.some((id) => map.getLayer?.(id));
    if (!mtrOverlay && !hasOverlayLayers) return;
    if (mtrRoutes) {
      const source = map.getSource("mtr-routes");
      if (source) source.setData(mtrRoutes);
      else
        map.addSource("mtr-routes", {
          type: "geojson",
          data: mtrRoutes,
          buffer: 256,
          tolerance: 0.25,
          maxzoom: 15,
        });
    }
    if (mtrOverlay?.stations) {
      const stations = snappedMtrCollection(
        dedupeMtrStations(mtrOverlay.stations, mtrOverlay.interchanges),
      );
      const source = map.getSource("mtr-stations");
      if (source) source.setData(stations);
      else map.addSource("mtr-stations", { type: "geojson", data: stations });
    }
    if (mtrOverlay?.interchanges) {
      const interchanges = snappedMtrCollection(mtrOverlay.interchanges);
      const source = map.getSource("mtr-interchange-stations");
      if (source) source.setData(interchanges);
      else
        map.addSource("mtr-interchange-stations", {
          type: "geojson",
          data: interchanges,
        });
    }
    if (mtrExits) {
      const exits = {
        type: "FeatureCollection",
        features: mtrExits.map((exit) => ({
          type: "Feature",
          geometry: { type: "Point", coordinates: [exit.lon, exit.lat] },
          properties: { id: exit.id, name: exit.name },
        })),
      };
      const source = map.getSource("mtr-exits");
      if (source) source.setData(exits);
      else map.addSource("mtr-exits", { type: "geojson", data: exits });
    }
    if (map.getSource("mtr-routes") && !map.getLayer?.("mtr-routes-casing")) {
      map.addLayer({
        id: "mtr-routes-casing",
        type: "line",
        source: "mtr-routes",
        paint: {
          "line-width": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            3.6,
            14,
            4.8,
            24,
            24,
          ],
          "line-color": "#fff",
          "line-opacity": 0.8,
        },
        layout: { "line-cap": "round", "line-join": "round" },
      }, mtrBeforeId());
      map.addLayer({
        id: "mtr-routes-line",
        type: "line",
        source: "mtr-routes",
        paint: {
          "line-width": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            1.2,
            14,
            2.4,
            24,
            9,
          ],
          "line-color": ["get", "color"],
          "line-opacity": 1,
        },
        layout: { "line-cap": "round", "line-join": "round" },
      }, mtrBeforeId());
    }
    if (map.getSource("mtr-stations") && !map.getLayer?.("mtr-stations-outer")) {
      map.addLayer({
        id: "mtr-stations-outer",
        type: "circle",
        source: "mtr-stations",
        paint: {
          "circle-radius": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            1.512,
            13,
            3.024,
            16,
            6.048,
            22,
            3.36,
          ],
          "circle-color": ["get", "color"],
        },
      }, mtrBeforeId());
      map.addLayer({
        id: "mtr-stations-inner",
        type: "circle",
        source: "mtr-stations",
        paint: {
          "circle-radius": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            0.756,
            13,
            1.512,
            16,
            3.024,
            22,
            1.68,
          ],
          "circle-color": "#fff",
        },
      }, mtrBeforeId());
    }
    if (
      map.getSource("mtr-interchange-stations") &&
      !map.getLayer?.("mtr-interchange-stations-outer")
    ) {
      map.addLayer({
        id: "mtr-interchange-stations-outer",
        type: "circle",
        source: "mtr-interchange-stations",
        paint: {
          "circle-radius": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            2.16,
            13,
            4.32,
            16,
            8.64,
            22,
            4.8,
          ],
          "circle-color": "#000",
        },
      }, mtrBeforeId());
      map.addLayer({
        id: "mtr-interchange-stations-inner",
        type: "circle",
        source: "mtr-interchange-stations",
        paint: {
          "circle-radius": [
            "interpolate",
            ["linear"],
            ["zoom"],
            10,
            1.296,
            13,
            2.592,
            16,
            5.184,
            22,
            2.88,
          ],
          "circle-color": "#fff",
        },
      }, mtrBeforeId());
    }
    if (map.getSource("mtr-exits") && !map.getLayer?.("mtr-exits-circle")) {
      map.addLayer(
        {
          id: "mtr-exits-circle",
          type: "circle",
          source: "mtr-exits",
          minzoom: 13.5,
          paint: {
            "circle-radius": 3,
            "circle-color": "#00944F",
            "circle-opacity": 0.9,
          },
        },
        mtrBeforeId(),
      );
    }
    const visibility = mtrOverlayEnabled() ? "visible" : "none";
    for (const id of MTR_LAYER_IDS) {
      if (map.getLayer?.(id)) {
        map.setLayoutProperty?.(id, "visibility", visibility);
      }
    }
    scheduleMtrExitMarkers();
  }

  if (Array.isArray(window.__hkMapCommandQueue)) {
    window.__hkMapCommandQueue
      .splice(0)
      .forEach((command) => command(window.hkMap));
  }
})();
