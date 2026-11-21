/* OpenFreeMap Liberty → quiet, bilingual transit basemap. */
window.hkMapStyle = function (baseStyleJson) {
  const style = JSON.parse(JSON.stringify(baseStyleJson));
  const english = ['coalesce', ['get', 'name:en'], ['get', 'name_en'], ['get', 'name:latin'], ''];
  const chinese = ['coalesce', ['get', 'name:zh'], ['get', 'name:nonlatin'], ['get', 'name'], ''];
  for (const layer of style.layers) {
    const id = layer.id;
    const source = layer['source-layer'];
    const paint = layer.paint || (layer.paint = {});
    const layout = layer.layout || (layer.layout = {});
    if (layer.type === 'background') paint['background-color'] = '#e9e5e1';
    if (layer.type === 'raster' || layer.type === 'fill-extrusion') layout.visibility = 'none';
    if (layer.type === 'fill') {
      delete paint['fill-pattern'];
      paint['fill-color'] = '#e9e5e1';
      if (/park|grass|cemetery|pitch/.test(id)) paint['fill-color'] = '#9ad09a';
      if (/wood/.test(id)) paint['fill-color'] = '#d0e7c9';
      if (id === 'landuse_residential') paint['fill-color'] = '#e6e1de';
      if (source === 'water') paint['fill-color'] = '#90cdf3';
      if (source === 'transportation') paint['fill-color'] = '#fafafa';
      if (source === 'building') {
        delete layer.maxzoom;
        paint['fill-color'] = '#ded4d4';
        paint['fill-outline-color'] = '#d7cdcd';
      }
    }
    if (layer.type === 'line') {
      if (source === 'transportation') {
        const major = /motorway|trunk|primary|secondary|tertiary/.test(id);
        paint['line-color'] = /rail/.test(id) ? '#b0b0b5' : /casing/.test(id) ? (major ? '#adb3c6' : '#d5d1d2') : major ? '#bdc2d6' : '#fafafa';
      } else if (source === 'waterway') paint['line-color'] = '#90cdf3';
      else if (source === 'park') paint['line-color'] = '#9ac798';
      else paint['line-color'] = '#c8c8cc';
    }
    if (layer.type === 'symbol') {
      const uppercase = source === 'transportation_name' || source === 'place';
      if (layout['text-field']) {
        const en = uppercase ? ['upcase', english] : english;
        layout['text-field'] = ['case', ['==', english, ''], chinese, ['==', english, chinese], en, ['concat', en, '\n', chinese]];
        layout['text-font'] = ['Noto Sans Regular'];
        layout['text-transform'] = 'none';
        layout['text-letter-spacing'] = uppercase ? 0.08 : 0;
        paint['text-color'] = '#6b6b6b';
        paint['text-halo-color'] = '#ffffff';
        paint['text-halo-width'] = 1.2;
        paint['text-halo-blur'] = 0.5;
      }
      delete layout['icon-image'];
      if (!layout['text-field'] || /shield|airport/.test(id)) layout.visibility = 'none';
      if (source === 'poi') {
        if (id === 'poi_transit') layout.visibility = 'none';
        else {
          layer.filter = ['all', layer.filter || true, ['any', ['in', ['get', 'class'], ['literal', ['school', 'college', 'park']]], ['in', ['get', 'subclass'], ['literal', ['school', 'university', 'park']]]]];
          layout['text-size'] = 10;
          layout['text-offset'] = [0, 0];
        }
      }
    }
  }
  return style;
};
