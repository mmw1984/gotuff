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
  let pinMarkers = [];
  let selectedMarker = null;
  let userMarker = null;
  let userLocation = [114.1722, 22.2976];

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
      element.innerHTML =
        '<svg viewBox="0 0 30 30" width="30" height="30" aria-hidden="true">' +
        '<rect x="2" y="2" width="26" height="26" rx="4" fill="#008f54" stroke="#fff" stroke-width="2"/>' +
        '<text x="15" y="21" text-anchor="middle" font-family="sans-serif" font-size="15" font-weight="700" fill="#fff">出</text>' +
        "</svg>";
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
    element.className = "map-pin-pop";
    element.style.backgroundColor = routeColour;
    element.style.webkitMask =
      `url("${markerIcons.busStop}") center / contain no-repeat`;
    element.style.mask =
      `url("${markerIcons.busStop}") center / contain no-repeat`;
    selectedMarker = new maplibregl.Marker({
      element,
      anchor: "bottom",
      offset: [0, 1],
    })
      .setLngLat(feature.geometry.coordinates)
      .addTo(map);
  }

  function renderUserMarker() {
    if (userMarker) {
      userMarker.remove();
      userMarker = null;
    }
    if (!loaded) return;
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

  function addLayers() {
    map.addSource("hk-stops", { type: "geojson", data: stops });
    map.addSource("hk-route", { type: "geojson", data: route });

    map.addLayer({
      id: "hk-route-outline",
      type: "line",
      source: "hk-route",
      layout: { "line-cap": "round", "line-join": "round" },
      paint: {
        "line-color": "#ffffff",
        "line-width": 11,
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
        "line-width": 6,
        "line-opacity": 0.9,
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

  function fitCoordinates(coordinates) {
    if (!loaded || !coordinates || coordinates.length === 0) return;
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
          attributionControl: true,
        });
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
          if (Math.hypot(center.x - location.x, center.y - location.y) <= 25) {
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
          renderPinMarkers();
          renderSelectedMarker();
          renderUserMarker();
          if (pendingFit) fitCoordinates(pendingFit);
          if (selectedStop !== null) window.hkMap.selectStop(selectedStop);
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
    selectStop(id) {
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
        if (selected) {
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
      renderUserMarker();
      if (loaded && center) {
        map.easeTo({ center: userLocation, zoom: 15.5, duration: 500 });
      }
    },
    clear() {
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
      if (loaded) {
        map.getSource("hk-stops").setData(stops);
        map.getSource("hk-route").setData(route);
      }
    },
    fit(coordinates) {
      pendingFit = coordinates;
      if (loaded) fitCoordinates(coordinates);
    },
    recenter() {
      if (loaded) {
        map.easeTo({ center: userLocation, zoom: 15.5, duration: 450 });
      }
    },
  };

  if (Array.isArray(window.__hkMapCommandQueue)) {
    window.__hkMapCommandQueue
      .splice(0)
      .forEach((command) => command(window.hkMap));
  }
})();
