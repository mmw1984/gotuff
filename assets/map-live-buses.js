(function () {
  const EARTH_RADIUS_M = 6371000;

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

  function nearestCoordinateIndex(coordinates, target) {
    let nearest = -1;
    let nearestDistance = Infinity;
    coordinates.forEach((coordinate, index) => {
      const candidateDistance = distance(coordinate, target);
      if (candidateDistance < nearestDistance) {
        nearest = index;
        nearestDistance = candidateDistance;
      }
    });
    return nearestDistance <= 1 ? nearest : -1;
  }

  function routeSegment(start, end, routeCoordinates) {
    if (!Array.isArray(routeCoordinates) || routeCoordinates.length < 2) {
      return null;
    }
    const startIndex = nearestCoordinateIndex(routeCoordinates, start);
    const endIndex = nearestCoordinateIndex(routeCoordinates, end);
    if (startIndex < 0 || endIndex < 0 || startIndex === endIndex) {
      return null;
    }
    const coordinates = routeCoordinates.slice(
      Math.min(startIndex, endIndex),
      Math.max(startIndex, endIndex) + 1,
    );
    return startIndex < endIndex ? coordinates : coordinates.reverse();
  }

  function interpolatePolyline(coordinates, progress) {
    if (!coordinates.length) return null;
    if (coordinates.length === 1) return coordinates[0].slice();
    const lengths = [];
    let totalLength = 0;
    for (let index = 1; index < coordinates.length; index += 1) {
      const length = distance(coordinates[index - 1], coordinates[index]);
      lengths.push(length);
      totalLength += length;
    }
    if (totalLength === 0) return coordinates[0].slice();

    let remaining = totalLength * progress;
    for (let index = 0; index < lengths.length; index += 1) {
      const length = lengths[index];
      if (remaining <= length || index === lengths.length - 1) {
        const fraction = length === 0 ? 0 : Math.min(1, remaining / length);
        const start = coordinates[index];
        const end = coordinates[index + 1];
        return [
          start[0] + (end[0] - start[0]) * fraction,
          start[1] + (end[1] - start[1]) * fraction,
        ];
      }
      remaining -= length;
    }
    return coordinates[coordinates.length - 1].slice();
  }

  function distanceAlong(stop) {
    const value = Number(stop && (stop.distance_along ?? stop.distanceAlong));
    return Number.isFinite(value) && value >= 0 ? value : null;
  }

  function cumulativeDistances(coordinates) {
    const distances = [0];
    for (let index = 1; index < coordinates.length; index += 1) {
      distances.push(
        distances[index - 1] + distance(coordinates[index - 1], coordinates[index]),
      );
    }
    return distances;
  }

  function pointAtDistance(coordinates, distances, target) {
    if (!coordinates.length) return null;
    if (coordinates.length === 1) return coordinates[0].slice();
    const total = distances[distances.length - 1] || 0;
    const along = Math.min(total, Math.max(0, Number(target) || 0));
    let end = distances.findIndex((value) => value >= along);
    if (end <= 0) return coordinates[0].slice();
    if (end < 0) return coordinates[coordinates.length - 1].slice();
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

  function advancedProgress(bus, nowSeconds = Date.now() / 1000) {
    const progress = clampProgress(bus.progress);
    const receivedAt = Number(bus._received_at);
    const departure = Number(bus.departure_time_from_last_stop);
    const arrival = Number(bus.predicted_arrival_at_next_stop);
    const span = arrival - departure;
    if (
      !Number.isFinite(receivedAt) ||
      !Number.isFinite(span) ||
      span <= 0
    ) {
      return progress;
    }
    const elapsed = Math.max(0, nowSeconds - receivedAt);
    return clampProgress(progress + elapsed / span);
  }

  function interpolatePosition(bus, stops, routeCoordinates) {
    const lastStop = findStop(bus.last_stop_id, stops);
    const nextStop = findStop(bus.next_stop_id, stops);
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
    const route = routeSegment(start, end, routeCoordinates);
    return interpolatePolyline(route || [start, end], progress);
  }

  window.hkMapLiveBuses = { advancedProgress, interpolatePosition };
})();
