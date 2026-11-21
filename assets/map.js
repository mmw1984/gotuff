(function () {
  const STYLE_URL = "https://tiles.openfreemap.org/styles/liberty";
  const EMPTY = { type: "FeatureCollection", features: [] };
  let map = null;
  let initializing = false;
  let loaded = false;
  let markerIcons = {};
  let pins = EMPTY;
  let stops = EMPTY;
  let route = EMPTY;
  let routeColour = "#0053B9";
  let selectedStop = null;
  let pendingFit = null;
  let pendingFocus = null;
  let focusGuardUntil = 0;
  let pinMarkers = [];
  let selectedMarker = null;
  let userMarker = null;
  let routeLineMarker = null;
  let userLocation = [114.1722, 22.2976];
  const WALK_MAX_METRES = 3000;
  let userLocationAvailable = false;
  let liveConfig = null;
  let liveSockets = new Map();
  let liveBuses = new Map();
  let liveMarkers = new Map();
  let liveRetries = new Map();
  let liveRetryTimers = new Map();
  let liveAnimationFrame = null;

  function resetCameraPadding() {
    map.stop();
    map.setPadding({ top: 0, bottom: 0, left: 0, right: 0 });
  }

  function homePadding() {
    if (!document.querySelector(".home-page .home-overlay")) return {};
    const bounds = map.getContainer().getBoundingClientRect();
    const height = bounds.height;
    let top = Math.min(48, height * 0.15);
    let bottom = 0;
    for (const selector of [".search-header", ".mode-chips", ".nearby-sheet"]) {
      const rect = document.querySelector(selector)?.getBoundingClientRect();
      if (!rect || rect.height <= 0) {
        if (selector === ".nearby-sheet") bottom = Math.max(bottom, height * 0.35);
        continue;
      }
      if (rect.top >= bounds.bottom || rect.bottom <= bounds.top) continue;
      if (selector !== ".search-header") {
        bottom = Math.max(bottom, bounds.bottom - Math.max(bounds.top, rect.top));
      } else {
        top = Math.max(top, Math.min(bounds.bottom, rect.bottom) - bounds.top);
      }
    }
    if (height - top - bottom < 120) {
      return { padding: { top: 0, bottom: 0, left: 0, right: 0 }, retainPadding: false };
    }
    return { padding: { top, bottom, left: 0, right: 0 }, retainPadding: false };
  }

  let backTarget = null;
  let backStyle = null;
  let backTimer = null;
  function clearBack() {
    clearTimeout(backTimer);
    if (backTarget) {
      if (backStyle === null) backTarget.removeAttribute("style");
      else backTarget.setAttribute("style", backStyle);
    }
    backTarget = null;
  }
  window.addEventListener("hk-back-progress", ({ detail }) => {
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    if (!detail || !Number.isFinite(detail.progress)) return;
    if (!backTarget) {
      backTarget = document.querySelector(".favourites-sheet, .station-sheet, .search-screen, .route-detail, .nearby-sheet.expanded");
      if (!backTarget) return;
      backStyle = backTarget.getAttribute("style");
    }
    clearTimeout(backTimer);
    const progress = Math.max(0, Math.min(1, detail.progress));
    const direction = detail.edge === "right" ? -1 : 1;
    Object.assign(backTarget.style, {
      animation: "none", transition: "none", overflow: "hidden",
      transformOrigin: "center",
      transform: `translateX(${direction * progress * 8}vw) scale(${1 - progress * 0.1})`,
      borderRadius: `${28 * progress}px`,
    });
  });
  window.addEventListener("hk-back-cancel", () => {
    if (!backTarget) return;
    Object.assign(backTarget.style, {
      transition: "transform 200ms cubic-bezier(.2,1.4,.4,1), border-radius 200ms ease-out",
      transform: "translateX(0) scale(1)", borderRadius: "0px",
    });
    backTimer = setTimeout(clearBack, 210);
  });
  window.addEventListener("hk-back", clearBack);
  window.addEventListener("popstate", clearBack);

  let wasHome = false;
  new MutationObserver(() => {
    const home = !!document.querySelector(".home-page .home-overlay");
    if (!home && wasHome && loaded) resetCameraPadding();
    if (home && !wasHome && loaded) {
      requestAnimationFrame(() => {
        map.resize();
        window.hkMap.recenter();
      });
    }
    wasHome = home;
  }).observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });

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

  function pinElement(properties) {
    const element = document.createElement("div");
    element.style.width = properties.kind === "lrt" ? "30px" : "22px";
    element.style.height = properties.kind === "lrt" ? "30px" : "22px";
    element.style.cursor = "pointer";
    if (properties.kind === "lrt") {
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
    pinMarkers.forEach((marker) => marker.remove());
    pinMarkers = [];
    if (!loaded) return;
    pins.features.forEach((feature) => {
      const marker = new maplibregl.Marker({
        element: pinElement(feature.properties),
        anchor: "center",
      })
        .setLngLat(feature.geometry.coordinates)
        .addTo(map);
      pinMarkers.push(marker);
    });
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
    const element = document.createElement("div");
    element.style.width = "24px";
    element.style.height = "36px";
    element.style.cursor = "pointer";
    element.style.color = routeColour;
    const sign = document.createElement("div");
    sign.className = "map-pin-pop";
    sign.style.height = "36px";
    sign.style.transformOrigin = "bottom center";
    sign.innerHTML =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 36" width="24" height="36" aria-hidden="true">' +
      '<path d="M12 18V36" stroke="white" stroke-width="5"/>' +
      '<path d="M12 18V36" stroke="currentColor" stroke-width="3"/>' +
      '<rect x="1" y="1" width="22" height="23" rx="4" fill="currentColor" stroke="white" stroke-width="2"/>' +
      '<rect x="6" y="5" width="12" height="14" rx="2" fill="white"/>' +
      '<path d="M8 8H16V13H8Z" fill="currentColor"/>' +
      '<path d="M8 18V21M16 18V21" stroke="white" stroke-width="2"/>' +
      '<path d="M8 16H10M14 16H16" stroke="currentColor" stroke-width="2"/>' +
      '</svg>';
    element.appendChild(sign);
    selectedMarker = new maplibregl.Marker({
      element,
      anchor: "bottom",
      offset: [0, 0],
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
    if (!loaded || !userLocationAvailable) return;
    const element = document.createElement("div");
    element.style.width = "32px";
    element.style.height = "32px";
    element.style.pointerEvents = "none";
    const image = document.createElement("img");
    image.src = markerIcons.userLocation;
    image.alt = "";
    image.width = 32;
    image.height = 32;
    element.appendChild(image);
    userMarker = new maplibregl.Marker({
      element,
      anchor: "center",
    })
      .setLngLat(userLocation)
      .addTo(map);
  }

  function routeLineMidpoint(coordinates) {
    if (!coordinates.length) return null;
    if (coordinates.length === 1) return coordinates[0];
    const lengths = [];
    let totalLength = 0;
    for (let index = 1; index < coordinates.length; index += 1) {
      const first = coordinates[index - 1];
      const second = coordinates[index];
      const latitude = ((first[1] + second[1]) * Math.PI) / 360;
      const longitudeDelta = (second[0] - first[0]) * Math.cos(latitude);
      const latitudeDelta = second[1] - first[1];
      const length = Math.hypot(longitudeDelta, latitudeDelta);
      lengths.push(length);
      totalLength += length;
    }
    if (totalLength === 0) return coordinates[0];
    let remaining = totalLength / 2;
    for (let index = 0; index < lengths.length; index += 1) {
      const length = lengths[index];
      if (remaining <= length || index === lengths.length - 1) {
        const fraction = length === 0 ? 0 : remaining / length;
        const first = coordinates[index];
        const second = coordinates[index + 1];
        return [
          first[0] + (second[0] - first[0]) * fraction,
          first[1] + (second[1] - first[1]) * fraction,
        ];
      }
      remaining -= length;
    }
    return coordinates[coordinates.length - 1];
  }

  function renderRouteLineBubble() {
    if (routeLineMarker) {
      routeLineMarker.remove();
      routeLineMarker = null;
    }
    if (!loaded) return;
    const coordinates = route.features[0]?.geometry?.coordinates || [];
    const routeName = document
      .querySelector?.(".route-map-label strong")
      ?.textContent?.trim();
    const midpoint = routeLineMidpoint(coordinates);
    if (!routeName || !midpoint) return;
    const element = document.createElement("div");
    element.className = "route-line-bubble";
    element.style.borderColor = routeColour;
    element.style.color = routeColour;
    element.textContent = routeName;
    routeLineMarker = new maplibregl.Marker({
      element,
      anchor: "center",
    })
      .setLngLat(midpoint)
      .addTo(map);
    routeLineMarker.getElement().style.zIndex = "12";
  }

  function removeLiveMarker(key) {
    const liveMarker = liveMarkers.get(key);
    if (!liveMarker) return;
    liveMarker.marker.remove();
    liveMarkers.delete(key);
  }

  function addLiveMarker(key, agency, coordinates, routeNumber) {
    const element = document.createElement("div");
    element.className = "live-bus-marker";
    if (agency === "gmb") {
      element.className += " live-bus-estimated";
    }
    const colour = agency === "gmb" ? "#34C759" : agency === "ctb" ? "#0053B9" : "#EF4444";
    element.style.setProperty("--live-bus-color", colour);
    element.style.zIndex = "15";
    const pulse = document.createElement("span");
    pulse.className = "live-bus-pulse";
    const badge = document.createElement("span");
    badge.className = "live-bus-badge";
    badge.style.backgroundColor = colour;
    if (routeNumber) {
      badge.textContent = routeNumber;
    } else {
      const image = document.createElement("img");
      image.src = markerIcons.liveBus;
      image.alt = "";
      image.width = 18;
      image.height = 18;
      badge.appendChild(image);
    }
    if (agency !== "gmb") element.appendChild(pulse);
    element.appendChild(badge);
    if (agency === "gmb") {
      badge.style.opacity = "0.6";
      const label = document.createElement("span");
      label.className = "live-bus-estimated-label";
      label.textContent = "預計";
      label.style.opacity = "0.6";
      element.appendChild(label);
    }
    const marker = new maplibregl.Marker({
      element,
      anchor: "center",
      offset: [0, 0],
    })
      .setLngLat(coordinates)
      .addTo(map);
    liveMarkers.set(key, { marker, element });
  }

  function updateLiveBusPositions() {
    liveAnimationFrame = null;
    if (!liveConfig || !loaded) {
      liveAnimationFrame = null;
      return;
    }
    const now = Date.now() / 1000;
    const routeCoordinates =
      route.features[0]?.geometry?.coordinates || [];
    for (const [key, bus] of liveBuses) {
      const lastSeen = Number(bus.last_seen_timestamp);
      if (!Number.isFinite(lastSeen) || now - lastSeen > 180) {
        liveBuses.delete(key);
        removeLiveMarker(key);
        continue;
      }
      const position = window.hkMapLiveBuses?.interpolatePosition(
        bus,
        liveConfig.stops,
        routeCoordinates,
      );
      if (!position) {
        removeLiveMarker(key);
        continue;
      }
      const current = liveMarkers.get(key);
      if (current) current.marker.setLngLat(position);
      else addLiveMarker(key, bus._agency, position, liveConfig.route);
    }
    scheduleLiveAnimation();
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
    for (const bus of message.active_buses) {
      if (agency !== "gmb" && (
        String(bus.route || "").toUpperCase() !== liveConfig.route ||
        String(bus.bound || "").toUpperCase() !== liveConfig.direction
      )) {
        continue;
      }
      const lastSeen = Number(bus.last_seen_timestamp);
      if (!Number.isFinite(lastSeen) || now - lastSeen > 180) continue;
      const key = `${agency}:${String(bus.id || "")}`;
      seen.add(key);
      const previous = liveBuses.get(key);
      if (
        agency === "gmb" && previous &&
        previous.last_stop_id === bus.last_stop_id &&
        previous.next_stop_id === bus.next_stop_id &&
        now < Number(previous.predicted_arrival_at_next_stop) &&
        window.hkMapLiveBuses.advancedProgress(previous, now) < 0.99 &&
        Number(bus.predicted_arrival_at_next_stop) <=
          Number(previous.predicted_arrival_at_next_stop) + 90
      ) {
        bus.progress = Math.max(
          Number(bus.progress) || 0,
          window.hkMapLiveBuses.advancedProgress(previous, now),
        );
      }
      liveBuses.set(key, {
        ...bus,
        _agency: agency,
        _received_at: now,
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
    if (!liveConfig || !liveConfig.agencies.includes(agency)) return;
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

  function clearLiveBuses() {
    liveConfig = null;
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
      ? [...new Set(config.agencies.filter((agency) => agency === "kmb" || agency === "ctb"))]
      : [];
    const next = {
      route: String(config?.route || "").toUpperCase(),
      direction: String(config?.direction || "").toUpperCase(),
      agencies,
      stops: Array.isArray(config?.stops) ? config.stops : [],
    };
    if (!next.route || !["I", "O"].includes(next.direction) || !agencies.length) {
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
      liveConfig = next;
      scheduleLiveAnimation();
      return;
    }
    clearLiveBuses();
    liveConfig = next;
    for (const agency of agencies) {
      connectLiveSocket(agency);
    }
    scheduleLiveAnimation();
  }

  function addLayers() {
    map.addSource("hk-stops", { type: "geojson", data: stops });
    map.addSource("hk-route", { type: "geojson", data: route });
    map.addSource("hk-walk", { type: "geojson", data: walkFeatures() });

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
      id: "hk-stop-circles",
      type: "circle",
      source: "hk-stops",
      paint: {
        "circle-radius": [
          "case",
          ["==", ["get", "id"], selectedStop || ""],
          7,
          5,
        ],
        "circle-color": routeColour,
        "circle-stroke-color": "#ffffff",
        "circle-stroke-width": 2,
      },
    });
    map.addLayer({
      id: "hk-pin-circles",
      type: "circle",
      source: "hk-pins",
      paint: {
        "circle-radius": 8,
        "circle-color": ["get", "colour"],
        "circle-stroke-color": "#ffffff",
        "circle-stroke-width": 3,
      },
    });

    map.on("click", "hk-stop-circles", (event) =>
      emit(event.features && event.features[0], "stop"),
    );
    map.on("mouseenter", "hk-stop-circles", () => {
      map.getCanvas().style.cursor = "pointer";
    });
    map.on("mouseleave", "hk-stop-circles", () => {
      map.getCanvas().style.cursor = "";
    });
  }

  function fitCoordinates(coordinates, focus) {
    if (!loaded || !coordinates || coordinates.length === 0) return;
    resetCameraPadding();
    if (focus) {
      map.easeTo({ center: focus, zoom: 16, offset: [0, -80], duration: 500 });
      return;
    }
    if (coordinates.length === 1) {
      map.easeTo({ center: coordinates[0], zoom: Math.max(map.getZoom(), 14) });
      return;
    }
    const bounds = new maplibregl.LngLatBounds();
    coordinates.forEach((coordinate) => bounds.extend(coordinate));
    map.fitBounds(bounds, {
      padding: { top: 90, right: 48, bottom: 180, left: 48 },
      maxZoom: 15,
      duration: 500,
    });
  }

  function signalMapReady() {
    const notify = () =>
      window.dispatchEvent(new CustomEvent("hk-map-ready"));
    if (window.__hkMainCssReady) {
      notify();
      return;
    }
    window.addEventListener("hk-main-css-ready", notify, { once: true });
  }

  window.hkMap = {
    async init(elementId, icons) {
      if (icons) markerIcons = icons;
      if (map || initializing) return;
      if (!window.maplibregl || !window.hkMapStyle) {
        window.setTimeout(
          () => window.hkMap.init(elementId, markerIcons),
          50,
        );
        return;
      }
      initializing = true;
      try {
        const response = await fetch(STYLE_URL);
        if (!response.ok) throw new Error(`Map style request failed: ${response.status}`);
        const baseStyle = await response.json();
        const style = window.hkMapStyle(baseStyle);
        map = new maplibregl.Map({
          container: elementId,
          style,
          center: userLocation,
          zoom: 15.5,
          attributionControl: false,
        });
        if (maplibregl.AttributionControl) {
          map.addControl(new maplibregl.AttributionControl({
            compact: false,
            customAttribution: '<a href="https://maplibre.org/" target="_blank">MapLibre</a>',
          }), "top-left");
        }
        map.on("moveend", () => {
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
        });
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
          renderRouteLineBubble();
          renderPinMarkers();
          renderSelectedMarker();
          renderUserMarker();
          if (document.querySelector(".home-page")) {
            map.jumpTo({ center: userLocation, ...homePadding() });
          }
          if (pendingFit) fitCoordinates(pendingFit, pendingFocus);
          if (selectedStop !== null) window.hkMap.selectStop(selectedStop, !pendingFit);
          scheduleLiveAnimation();
          signalMapReady();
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
    setRoute(coordinates, colour) {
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
        map.setPaintProperty("hk-stop-circles", "circle-color", routeColour);
        renderRouteLineBubble();
        renderSelectedMarker();
      }
    },
    setStops(features) {
      stops = featureCollection(features || []);
      if (loaded) {
        map.getSource("hk-stops").setData(stops);
        renderSelectedMarker();
      }
    },
    setLiveBuses(config) {
      setLiveBuses(config);
    },
    setGmbVehicles(config) {
      if (liveConfig?.agencies.join(",") !== "gmb") {
        clearLiveBuses();
      }
      liveConfig = { agencies: ["gmb"], stops: config.stops || [] };
      handleLiveMessage("gmb", {
        data: JSON.stringify({ active_buses: config.vehicles || [] }),
      });
    },
    selectStop(id, center = true) {
      selectedStop = id === null || id === undefined ? null : String(id);
      if (loaded) {
        map.setPaintProperty("hk-stop-circles", "circle-radius", [
          "case",
          ["==", ["get", "id"], selectedStop || ""],
          7,
          5,
        ]);
        renderSelectedMarker();
        const selected = stops.features.find(
          (feature) => feature.properties.id === selectedStop,
        );
        if (selected && center && Date.now() > focusGuardUntil) {
          if (!document.querySelector(".home-page")) resetCameraPadding();
          map.easeTo({
            center: selected.geometry.coordinates,
            offset: [0, -80],
            duration: 400,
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
      if (loaded && center) {
        map.easeTo({ center: userLocation, zoom: 15.5, duration: 500 });
      }
    },
    setFallbackLocation(lat, lon, center) {
      userLocation = [Number(lon), Number(lat)];
      userLocationAvailable = false;
      renderUserMarker();
      renderWalkLine();
      if (loaded && center) {
        map.easeTo({ center: userLocation, zoom: 15.5, duration: 500, ...homePadding() });
      }
    },
    clear() {
      clearLiveBuses();
      pins = EMPTY;
      stops = EMPTY;
      route = EMPTY;
      selectedStop = null;
      pinMarkers.forEach((marker) => marker.remove());
      pinMarkers = [];
      if (selectedMarker) {
        selectedMarker.remove();
        selectedMarker = null;
      }
      if (routeLineMarker) {
        routeLineMarker.remove();
        routeLineMarker = null;
      }
      if (loaded) {
        map.getSource("hk-stops").setData(stops);
        map.getSource("hk-route").setData(route);
        renderWalkLine();
      }
    },
    fit(coordinates, focus = null) {
      pendingFit = coordinates;
      pendingFocus = focus;
      focusGuardUntil = focus ? Date.now() + 1500 : 0;
      if (loaded) fitCoordinates(coordinates, focus);
    },
    recenter() {
      if (loaded) {
        map.easeTo({ center: userLocation, zoom: 15.5, duration: 450, ...homePadding() });
      }
    },
  };

  if (Array.isArray(window.__hkMapCommandQueue)) {
    window.__hkMapCommandQueue
      .splice(0)
      .forEach((command) => command(window.hkMap));
  }
})();
