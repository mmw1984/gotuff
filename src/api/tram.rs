//! HK Tramways public website endpoints (checked November 2026):
//! https://www.hktramways.com/js/googleMap.js?v=1 contains stopsArrayEB/WB:
//! JavaScript arrays [code, English, traditional Chinese, simplified Chinese, lat, lon].
//! https://www.hktramways.com/nextTram/geteat.php?stop_code=70W returns XML.
//! Its consumer https://www.hktramways.com/js/nextTram.js reads metadata attributes
//! arrive_in_second, is_arrived, dest_stop_code, tram_dest_en and tram_dest_tc.
//! Browser-like User-Agent and Referer headers avoid observed HTTP 403 responses.
//! Valid stops 70W, 27E, 01E and SKT returned only <root/> (HTTP 200); no non-empty
//! live ETA response was observed. The non-empty fixture is explicitly synthetic,
//! derived from the site's client JS. Empty XML means no predictions, not a timetable.
//! https://hkt.transport.gov.hk/ failed DNS resolution; the guessed endpoint
//! https://rt.data.gov.hk/v1/transport/hkt/eta returned HTTP 404.
//! No scheduled GTFS fallback is used. Stop metadata is cached for this process;
//! live ETAs are always fetched afresh. Both east/west lists share some stop codes.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use futures::lock::Mutex;
use serde::{Deserialize, Serialize};

const SITE: &str = "https://www.hktramways.com/";
static STOPS: Mutex<Option<Arc<Vec<Stop>>>> = Mutex::new(None);

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Stop {
    pub code: String,
    pub name_en: String,
    pub name_tc: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Departure {
    pub destination_code: String,
    pub destination_en: String,
    pub destination_tc: String,
    pub minutes_until: i64,
}

pub async fn stops() -> Result<Arc<Vec<Stop>>, String> {
    let mut cache = STOPS.lock().await;
    if let Some(stops) = &*cache {
        return Ok(Arc::clone(stops));
    }
    let text = super::get_text(&format!("{SITE}js/googleMap.js?v=1"), SITE).await?;
    let stops = Arc::new(parse_stops(&text)?);
    *cache = Some(Arc::clone(&stops));
    Ok(stops)
}

pub async fn upcoming_departures(stop_code: &str) -> Result<Vec<Departure>, String> {
    if !stops().await?.iter().any(|stop| stop.code == stop_code) {
        return Err(format!("找不到電車站：{stop_code}"));
    }
    let xml = super::get_text(
        &format!(
            "{SITE}nextTram/geteat.php?stop_code={}",
            urlencoding::encode(stop_code)
        ),
        SITE,
    )
    .await?;
    parse_departures(&xml)
}

fn parse_stops(js: &str) -> Result<Vec<Stop>, String> {
    let mut stops = Vec::new();
    for name in ["stopsArrayEB", "stopsArrayWB"] {
        let section = js
            .split_once(&format!("var {name} = ["))
            .and_then(|(_, tail)| tail.split_once("];"))
            .map(|(array, _)| array)
            .ok_or("找不到電車站列表")?;
        for line in section
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('['))
        {
            let line = line.trim_end_matches(',').replace("\\'", "'");
            let (code, name_en, name_tc, _name_sc, lat, lon): (
                String,
                String,
                String,
                String,
                f64,
                f64,
            ) = serde_json::from_str(&line).map_err(|error| error.to_string())?;
            if code.is_empty()
                || !lat.is_finite()
                || !lon.is_finite()
                || !(-90.0..=90.0).contains(&lat)
                || !(-180.0..=180.0).contains(&lon)
            {
                return Err("電車站座標或代碼錯誤".to_owned());
            }
            if !stops.iter().any(|stop: &Stop| stop.code == code) {
                stops.push(Stop {
                    code,
                    name_en,
                    name_tc,
                    lat,
                    lon,
                });
            }
        }
    }
    if stops.is_empty() {
        return Err("電車站列表為空".to_owned());
    }
    Ok(stops)
}

fn decode_xml(value: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut rest = value;
    while let Some((prefix, tail)) = rest.split_once('&') {
        output.push_str(prefix);
        let (entity, tail) = tail.split_once(';').ok_or("XML entity 缺少結尾")?;
        let character = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            other => {
                let number = if let Some(hex) = other.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    other
                        .strip_prefix('#')
                        .and_then(|number| number.parse().ok())
                };
                number.and_then(char::from_u32).ok_or("無效 XML entity")?
            }
        };
        output.push(character);
        rest = tail;
    }
    output.push_str(rest);
    Ok(output)
}

fn attributes(mut text: &str) -> Result<HashMap<String, String>, String> {
    let mut result = HashMap::new();
    while !text.trim().is_empty() {
        text = text.trim_start();
        let end = text
            .find(|c: char| c == '=' || c.is_whitespace())
            .ok_or("XML attribute 缺少值")?;
        let name = &text[..end];
        text = text[end..]
            .trim_start()
            .strip_prefix('=')
            .ok_or("XML attribute 缺少等號")?
            .trim_start();
        let quote = text.chars().next().ok_or("XML attribute 缺少引號")?;
        if quote != '\'' && quote != '"' {
            return Err("XML attribute 缺少引號".to_owned());
        }
        text = &text[1..];
        let end = text.find(quote).ok_or("XML attribute 缺少結尾引號")?;
        if name.is_empty()
            || result
                .insert(name.to_owned(), decode_xml(&text[..end])?)
                .is_some()
        {
            return Err("無效或重複 XML attribute".to_owned());
        }
        text = &text[end + 1..];
    }
    Ok(result)
}

fn parse_departures(xml: &str) -> Result<Vec<Departure>, String> {
    let mut xml = xml.trim().trim_start_matches('\u{feff}');
    if xml.starts_with("<?xml ") {
        xml = xml.split_once("?>").ok_or("XML declaration 錯誤")?.1.trim();
    }
    if xml == "<root/>" || xml == "<root />" {
        return Ok(Vec::new());
    }
    let mut body = xml
        .strip_prefix("<root>")
        .and_then(|s| s.strip_suffix("</root>"))
        .ok_or("無效電車 XML root")?
        .trim();
    let mut departures = Vec::new();
    while !body.is_empty() {
        let tail = body
            .strip_prefix("<metadata")
            .ok_or("無效電車 XML metadata")?;
        if !tail.starts_with(char::is_whitespace) {
            return Err("無效電車 XML metadata".to_owned());
        }
        let mut quote = None;
        let end = tail
            .char_indices()
            .find_map(|(index, c)| {
                if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c == '>' {
                    return Some(index);
                }
                None
            })
            .ok_or("XML metadata 缺少結尾")?;
        let tag = tail[..end].trim_end();
        let attrs = attributes(tag.trim_end_matches('/'))?;
        body = tail[end + 1..].trim_start();
        if !tag.ends_with('/') {
            body = body
                .strip_prefix("</metadata>")
                .ok_or("XML metadata 缺少 closing tag")?
                .trim_start();
        }
        let get = |name: &str| {
            attrs
                .get(name)
                .cloned()
                .ok_or_else(|| format!("XML 缺少 {name}"))
        };
        let seconds: i64 = get("arrive_in_second")?
            .parse()
            .map_err(|_| "無效電車到站秒數")?;
        let arrived = get("is_arrived")?;
        if arrived != "0" && arrived != "1" {
            return Err("無效電車到站狀態".to_owned());
        }
        departures.push(Departure {
            destination_code: get("dest_stop_code")?,
            destination_en: get("tram_dest_en")?,
            destination_tc: get("tram_dest_tc")?,
            minutes_until: if arrived == "1" {
                0
            } else {
                (seconds / 60).max(1)
            },
        });
    }
    Ok(departures)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_stops_and_empty_predictions() {
        let stops = parse_stops(include_str!("fixtures/tram_stops_sample.js")).unwrap();
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[0].code, "SKT");
        assert_eq!(stops[0].lat, 22.277781);
        assert!(
            parse_departures(include_str!("fixtures/tram_eta_real_empty.xml"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_synthetic_client_schema() {
        let rows = parse_departures(include_str!(
            "fixtures/tram_eta_synthetic_from_client_js.xml"
        ))
        .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].minutes_until, 2);
        assert_eq!(rows[0].destination_en, "Western Market & Terminus");
        assert_eq!(rows[1].minutes_until, 0);
        assert_eq!(rows[2].minutes_until, 1);
    }

    #[test]
    fn rejects_bad_payloads() {
        for xml in [
            "",
            "<html>403</html>",
            "<root><metadata /></root>",
            "<root><metadata arrive_in_second='oops'/></root>",
            "<root><metadata x='1></root>",
        ] {
            assert!(parse_departures(xml).is_err(), "{xml}");
        }
        assert!(parse_stops("").is_err());
        assert!(parse_stops("var stopsArrayEB = [];var stopsArrayWB = [];").is_err());
        assert_eq!(
            decode_xml("&#x9999;&#28207;&apos;&quot;").unwrap(),
            "香港'\""
        );
        assert!(decode_xml("&unknown;").is_err());
    }

    #[test]
    #[ignore = "requires HK_TRAM_STOPS pointing to the downloaded googleMap.js"]
    fn parses_full_downloaded_stop_list() -> Result<(), String> {
        let path = std::env::var("HK_TRAM_STOPS").map_err(|error| error.to_string())?;
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let stops = parse_stops(&text)?;
        assert!(stops.len() > 100);
        assert!(stops.iter().any(|stop| stop.code == "70W"));
        println!("Full real tram list: {} stops", stops.len());
        Ok(())
    }
}
