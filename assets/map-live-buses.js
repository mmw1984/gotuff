(function () {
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
    const meanLatitude = ((first[1] + second[1]) / 2) * (Math.PI / 180);
    const longitudeDelta = (second[0] - first[0]) * Math.cos(meanLatitude);
    const latitudeDelta = second[1] - first[1];
    return Math.hypot(longitudeDelta, latitudeDelta);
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
    return nearestDistance <= 0.000001 ? nearest : -1;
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

  function interpolatePosition(bus, stops, routeCoordinates) {
    const lastStop = findStop(bus.last_stop_id, stops);
    const nextStop = findStop(bus.next_stop_id, stops);
    const start = coordinateOf(lastStop);
    const end = coordinateOf(nextStop);
    if (!start || !end) return null;

    const progress = clampProgress(bus.progress);
    const route = routeSegment(start, end, routeCoordinates);
    return interpolatePolyline(route || [start, end], progress);
  }

  window.hkMapLiveBuses = { interpolatePosition };
})();
