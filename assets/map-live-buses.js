(function () {
  const EARTH_RADIUS_M = 6371000;
  const routeDistances = new WeakMap();
  const routeSegments = new WeakMap();

  function clampProgress(value) {
    const progress = Number(value);
    if (!Number.isFinite(progress)) return 0;
    return Math.min(1, Math.max(0, progress));
  }

  function coordinateOf(stop) {
    if (!stop || stop.lat === null || stop.lat === undefined || stop.lon === null || stop.lon === undefined) {
      return null;
    }
    const coordinate = [Number(stop.lon), Number(stop.lat)];
    return coordinate.every(Number.isFinite) ? coordinate : null;
  }

  function findStop(stopId, stops) {
    const id = String(stopId || "");
    return (
      stops.find((stop) => String(stop.id) === id) ||
      stops.find((stop) => id.endsWith(`-${String(stop.id)}`))
    );
  }

  function distance(first, second) {
    const latitude1 = (first[1] * Math.PI) / 180;
    const latitude2 = (second[1] * Math.PI) / 180;
    const latitudeDelta = latitude2 - latitude1;
    const longitudeDelta = ((second[0] - first[0]) * Math.PI) / 180;
    const latitudeSin = Math.sin(latitudeDelta / 2);
    const longitudeSin = Math.sin(longitudeDelta / 2);
    const haversine =
      latitudeSin * latitudeSin +
      Math.cos(latitude1) * Math.cos(latitude2) * longitudeSin * longitudeSin;
    return (
      EARTH_RADIUS_M *
      2 *
      Math.atan2(Math.sqrt(haversine), Math.sqrt(Math.max(0, 1 - haversine)))
    );
  }

  function projectOntoRoute(coordinates, target, minAlong = -Infinity) {
    const cosLat = Math.cos((target[1] * Math.PI) / 180);
    const metresX = 111320 * cosLat;
    const metresY = 111320;
    let travelled = 0;
    let best = null;
    let ordered = null;
    for (let index = 0; index < coordinates.length - 1; index += 1) {
      const a = coordinates[index];
      const b = coordinates[index + 1];
      const segmentLength = distance(a, b);
      const dx = (b[0] - a[0]) * metresX;
      const dy = (b[1] - a[1]) * metresY;
      const lengthSquared = dx * dx + dy * dy;
      let t = 0;
      if (lengthSquared > 0) {
        t =
          (((target[0] - a[0]) * metresX) * dx +
            ((target[1] - a[1]) * metresY) * dy) /
          lengthSquared;
        t = Math.max(0, Math.min(1, t));
      }
      const qx = a[0] + (b[0] - a[0]) * t;
      const qy = a[1] + (b[1] - a[1]) * t;
      const off = Math.hypot(
        (target[0] - qx) * metresX,
        (target[1] - qy) * metresY,
      );
      const along = travelled + segmentLength * t;
      if (!best || off < best.off) {
        best = { along, off };
      }
      if (along >= minAlong) {
        if (!ordered || off < ordered.off) {
          ordered = { along, off };
        }
      } else if (travelled + segmentLength >= minAlong && segmentLength > 0) {
        // The perpendicular foot lands before `minAlong` on a segment that
        // spans it: measure the offset at `minAlong` so the projection can
        // still take the ordered position.
        const orderedT = (minAlong - travelled) / segmentLength;
        const orderedOff = Math.hypot(
          (target[0] - (a[0] + (b[0] - a[0]) * orderedT)) * metresX,
          (target[1] - (a[1] + (b[1] - a[1]) * orderedT)) * metresY,
        );
        if (!ordered || orderedOff < ordered.off) {
          ordered = { along: minAlong, off: orderedOff };
        }
      }
      travelled += segmentLength;
    }
    return ordered || best;
  }

  function routeSegment(start, end, routeCoordinates) {
    if (!Array.isArray(routeCoordinates) || routeCoordinates.length < 2) {
      return null;
    }
    let segments = routeSegments.get(routeCoordinates);
    if (!segments) {
      segments = new Map();
      routeSegments.set(routeCoordinates, segments);
    }
    const key = `${start[0]},${start[1]}:${end[0]},${end[1]}`;
    if (segments.has(key)) return segments.get(key);
    const distances = cumulativeDistances(routeCoordinates);
    const total = distances[distances.length - 1];
    const startProjection =
      total > 0 ? projectOntoRoute(routeCoordinates, start) : null;
    // Stops are in route order, so the end stop must land at or after the
    // start stop. Snapping each stop independently lets a folding route pull
    // the end stop back onto an earlier pass of the same road.
    const endProjection = startProjection
      ? projectOntoRoute(routeCoordinates, end, startProjection.along)
      : null;
    if (!startProjection || !endProjection) {
      segments.set(key, null);
      return null;
    }
    const sample = (along) =>
      pointAtDistance(routeCoordinates, distances, Math.min(total, Math.max(0, along)));
    const segment = {
      startAlong: startProjection.along,
      endAlong: endProjection.along,
      point: (progress) =>
        sample(startProjection.along + (endProjection.along - startProjection.along) * progress),
    };
    segments.set(key, segment);
    return segment;
  }

  function interpolatePolyline(coordinates, progress) {
    if (!coordinates.length) return null;
    if (coordinates.length === 1) return coordinates[0].slice();
    const distances = cumulativeDistances(coordinates);
    return pointAtDistance(coordinates, distances, distances[distances.length - 1] * progress);
  }

  function distanceAlong(stop) {
    const value = Number(stop && (stop.distance_along ?? stop.distanceAlong));
    return Number.isFinite(value) && value >= 0 ? value : null;
  }

  function cumulativeDistances(coordinates) {
    if (routeDistances.has(coordinates)) return routeDistances.get(coordinates);
    const distances = [0];
    for (let index = 1; index < coordinates.length; index += 1) {
      distances.push(
        distances[index - 1] + distance(coordinates[index - 1], coordinates[index]),
      );
    }
    routeDistances.set(coordinates, distances);
    return distances;
  }

  function pointAtDistance(coordinates, distances, target) {
    if (!coordinates.length) return null;
    if (coordinates.length === 1) return coordinates[0].slice();
    const total = distances[distances.length - 1] || 0;
    const along = Math.min(total, Math.max(0, Number(target) || 0));
    let end = distances.findIndex((value) => value >= along);
    if (end < 0) return coordinates[coordinates.length - 1].slice();
    if (end === 0) return coordinates[0].slice();
    const start = end - 1;
    const span = distances[end] - distances[start];
    if (span <= 0) return coordinates[end].slice();
    const fraction = (along - distances[start]) / span;
    return [
      coordinates[start][0] +
        (coordinates[end][0] - coordinates[start][0]) * fraction,
      coordinates[start][1] +
        (coordinates[end][1] - coordinates[start][1]) * fraction,
    ];
  }

  function sineEaseInOut(progress) {
    return (1 - Math.cos(Math.PI * progress)) / 2;
  }

  // How far past the next stop stale data may carry a marker: an ETA is a
  // prediction, so once it lapses the bus keeps going at its implied speed
  // instead of snapping to the next stop — but only this far before parking
  // while the feed catches up.
  const MAX_OVERSHOOT = 1.15;

  function advancedProgress(bus, nowSeconds = Date.now() / 1000) {
    const raw = Number(bus.progress) || 0;
    const receivedAt = Number(bus._received_at);
    const departure = Number(bus.departure_time_from_last_stop);
    const arrival = Number(bus.predicted_arrival_at_next_stop);
    if (raw === 1) return 1;
    if (!Number.isFinite(receivedAt) || !Number.isFinite(arrival)) {
      return clampProgress(raw);
    }
    // The tracker eases progress along an accelerate–cruise–brake curve —
    // sine ease-in-out fits its live feed with half the error of a linear
    // drift. Anchor on the reported point (inverted onto that curve), then
    // time-warp the rest of the curve across the seconds the prediction
    // itself leaves (`arrival - receivedAt`), so the marker brakes into
    // the stop exactly when the ETA says it arrives — never early. Once
    // the arrival lapses without fresh data the marker keeps moving at
    // that same implied speed past the stop: the prediction was only ever
    // an estimate and the bus is still on its way. A stored progress > 1
    // is our own preserved overshoot — it resumes drifting from there so
    // a refresh never drags the marker backwards.
    const speedFactor = Number(bus.speed_factor);
    const rate = Number.isFinite(speedFactor) && speedFactor > 0 ? speedFactor : 1;
    const remaining = arrival - receivedAt;
    const elapsed = Math.max(0, nowSeconds - receivedAt);
    const span = arrival - departure;
    const drift = span > 0 ? span : 120;
    let x;
    if (raw > 1) {
      x = raw + (elapsed * rate) / drift;
    } else {
      const progress = clampProgress(raw);
      const x0 = Math.acos(1 - 2 * progress) / Math.PI;
      x =
        remaining > 0
          ? x0 + ((1 - x0) * elapsed * rate) / remaining
          : x0 + (elapsed * rate) / drift;
    }
    x = Math.min(x, MAX_OVERSHOOT);
    return x <= 1 ? sineEaseInOut(x) : 1 + (x - 1);
  }

  function interpolatePosition(bus, stops, routeCoordinates) {
    const seq = Number(bus.next_stop_seq);
    const seqIndex = Number.isFinite(seq) && seq >= 1 ? seq - 1 : null;
    const lastStop =
      findStop(bus.last_stop_id, stops) ||
      (seqIndex !== null && seqIndex >= 1 ? stops[seqIndex - 1] : null);
    const nextStop =
      findStop(bus.next_stop_id, stops) ||
      (seqIndex !== null ? stops[seqIndex] : null);
    const start = coordinateOf(lastStop);
    const end = coordinateOf(nextStop);
    if (!start || !end) return null;

    const progress = advancedProgress(bus);
    const startAlong = distanceAlong(lastStop);
    const endAlong = distanceAlong(nextStop);
    if (
      Array.isArray(routeCoordinates) &&
      routeCoordinates.length >= 2 &&
      startAlong !== null &&
      endAlong !== null
    ) {
      const distances = cumulativeDistances(routeCoordinates);
      if (distances[distances.length - 1] > 0) {
        return pointAtDistance(
          routeCoordinates,
          distances,
          startAlong + (endAlong - startAlong) * progress,
        );
      }
    }
    const segment = routeSegment(start, end, routeCoordinates);
    return segment
      ? segment.point(progress)
      : interpolatePolyline([start, end], progress);
  }

  window.hkMapLiveBuses = { advancedProgress, interpolatePosition };
})();
