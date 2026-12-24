//! Read-only import of DZSA Launcher server history and favourites.
//!
//! DZSA's settings.json stores the most recently joined endpoints and each favourite's Workshop IDs.
//! dayz-servers.json is a server-list cache, not a visit history; it is only used to resolve those personal
//! endpoints to Zatlas' IP:game-port server IDs and to provide the corresponding current mod lists.
//! No DZSA file is ever written or deleted.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    /// Zatlas server ID: IPv4 address and game port (not DZSA's query port).
    pub id: String,
    pub name: String,
    /// Most recent DZSA join, as unix seconds; 0 when this is only a favourite.
    pub at: u64,
    pub mods: Vec<u64>,
    pub recent: bool,
    pub favorite: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub installed: bool,
    pub servers: Vec<Server>,
    pub recent_count: usize,
    pub favorite_count: usize,
}

#[derive(Clone, Debug)]
struct Endpoint {
    ip: String,
    query_port: u16,
}

fn endpoint(value: &Value) -> Option<Endpoint> {
    let ip = value.get("ip")?.as_str()?.to_string();
    let query_port = value.get("port")?.as_u64()?.try_into().ok()?;
    if ip.parse::<std::net::Ipv4Addr>().is_err() || query_port == 0 {
        return None;
    }
    Some(Endpoint { ip, query_port })
}

fn cached_server<'a>(servers: &'a [Value], endpoint: &Endpoint) -> Option<&'a Value> {
    servers.iter().find(|server| {
        server.get("endpoint").and_then(|v| v.get("ip")).and_then(Value::as_str) == Some(endpoint.ip.as_str())
            && server.get("endpoint").and_then(|v| v.get("port")).and_then(Value::as_u64)
                == Some(u64::from(endpoint.query_port))
            && server.get("gamePort").and_then(Value::as_u64).is_some_and(|p| p > 0 && p <= u64::from(u16::MAX))
    })
}

fn server_record(server: &Value) -> Option<(String, String, Vec<u64>)> {
    let ip = server.get("endpoint")?.get("ip")?.as_str()?;
    ip.parse::<std::net::Ipv4Addr>().ok()?;
    let game_port: u16 = server.get("gamePort")?.as_u64()?.try_into().ok()?;
    if game_port == 0 {
        return None;
    }
    let name = server.get("name")?.as_str()?.to_string();
    let mods = server.get("mods").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|m| m.get("steamWorkshopId").and_then(Value::as_u64))
        .filter(|id| *id > 0)
        .collect();
    Some((format!("{ip}:{game_port}"), name, mods))
}

fn favourite_mods(settings: &Value, endpoint: &Endpoint) -> Vec<u64> {
    let key = format!("{}:{}", endpoint.ip, endpoint.query_port);
    settings.get("favouritemods").and_then(|v| v.get(&key)).and_then(Value::as_array)
        .into_iter().flatten().filter_map(Value::as_u64).filter(|id| *id > 0).collect()
}

fn merge_server(
    out: &mut HashMap<String, Server>,
    cached: &Value,
    at: u64,
    recent: bool,
    favorite: bool,
    extra_mods: Vec<u64>,
) {
    let Some((id, name, mut mods)) = server_record(cached) else { return };
    mods.extend(extra_mods);
    let mods = mods.into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    let entry = out.entry(id.clone()).or_insert_with(|| Server {
        id,
        name,
        at: 0,
        mods: Vec::new(),
        recent: false,
        favorite: false,
    });
    entry.at = entry.at.max(at);
    entry.recent |= recent;
    entry.favorite |= favorite;
    let ids = entry.mods.iter().copied().chain(mods).collect::<BTreeSet<_>>();
    entry.mods = ids.into_iter().collect();
}

fn parse_rfc3339(value: &str) -> Option<u64> {
    let (date, time_and_zone) = value.split_once('T')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if date.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let time = &time_and_zone.get(..8)?;
    let hour: i64 = time.get(0..2)?.parse().ok()?;
    let minute: i64 = time.get(3..5)?.parse().ok()?;
    let second: i64 = time.get(6..8)?.parse().ok()?;
    if time.get(2..3)? != ":" || time.get(5..6)? != ":" || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let tail = &time_and_zone[8..];
    let offset = if let Some(pos) = tail.find(|character| character == '+' || character == '-') {
        let sign = if tail.as_bytes()[pos] == b'+' { 1 } else { -1 };
        let zone = &tail[pos + 1..];
        let (hours, minutes) = zone.split_once(':')?;
        sign * (hours.parse::<i64>().ok()? * 3600 + minutes.get(..2)?.parse::<i64>().ok()? * 60)
    } else {
        0
    };

    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    u64::try_from(seconds).ok()
}

fn parse(settings: &Value, cached_servers: &[Value]) -> History {
    let mut out = HashMap::<String, Server>::new();

    for joined in settings.get("latestjoined").and_then(Value::as_array).into_iter().flatten() {
        let Some(endpoint) = joined.get("endpoint").and_then(endpoint) else { continue };
        let Some(cached) = cached_server(cached_servers, &endpoint) else { continue };
        let at = joined.get("joined").and_then(Value::as_str).and_then(parse_rfc3339).unwrap_or(0);
        merge_server(&mut out, cached, at, true, false, favourite_mods(settings, &endpoint));
    }

    for favourite in settings.get("favourites").and_then(Value::as_array).into_iter().flatten() {
        let Some(endpoint) = endpoint(favourite) else { continue };
        let Some(cached) = cached_server(cached_servers, &endpoint) else { continue };
        merge_server(&mut out, cached, 0, false, true, favourite_mods(settings, &endpoint));
    }

    let mut servers: Vec<Server> = out.into_values().collect();
    servers.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.name.cmp(&b.name)));
    let recent_count = servers.iter().filter(|s| s.recent).count();
    let favorite_count = servers.iter().filter(|s| s.favorite).count();
    History { installed: true, servers, recent_count, favorite_count }
}

/// Reads the user's DZSA data from %LOCALAPPDATA%\DZSALauncher\data.
/// Missing, malformed or not-yet-created files are treated as an empty import.
pub fn read() -> Result<History, String> {
    let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return Ok(History::default());
    };
    let data_dir = local_app_data.join("DZSALauncher").join("data");
    if !data_dir.is_dir() {
        return Ok(History::default());
    }

    let settings = fs::read_to_string(data_dir.join("settings.json"))
        .ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or(Value::Null);
    let servers = fs::read_to_string(data_dir.join("dayz-servers.json"))
        .ok().and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok()).unwrap_or_default();

    Ok(parse(&settings, &servers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_offsets() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("1970-01-01T03:00:00.123+03:00"), Some(0));
        assert_eq!(parse_rfc3339("not a date"), None);
    }

    #[test]
    fn imports_recent_and_favourite_server_mods_without_duplicates() {
        let settings: Value = serde_json::from_str(r#"{
            "latestjoined":[{"joined":"2026-12-24T23:27:54.811014+03:00","endpoint":{"ip":"195.60.166.234","port":27019}}],
            "favourites":[{"ip":"195.60.166.234","port":27019},{"ip":"10.0.0.1","port":27016}],
            "favouritemods":{"195.60.166.234:27019":[100,200,100]}
        }"#).unwrap();
        let servers: Vec<Value> = serde_json::from_str(r#"[
            {"name":"DOWNBAD","endpoint":{"ip":"195.60.166.234","port":27019},"gamePort":2602,
             "mods":[{"name":"CF","steamWorkshopId":100},{"name":"Extra","steamWorkshopId":300}]}
        ]"#).unwrap();

        let imported = parse(&settings, &servers);
        assert!(imported.installed);
        assert_eq!(imported.servers.len(), 1);
        let server = &imported.servers[0];
        assert_eq!(server.id, "195.60.166.234:2602");
        assert_eq!(server.name, "DOWNBAD");
        assert!(server.recent && server.favorite);
        assert_eq!(server.mods, vec![100, 200, 300]);
        assert_eq!(imported.recent_count, 1);
        assert_eq!(imported.favorite_count, 1);
    }
}
