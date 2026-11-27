//! Exit country of a substitution relay.
//!
//! Providers answer with addresses of their own relays, and every one of them
//! can pass the TLS/SNI probe. Google however geolocates a request by the
//! address that actually reaches it: a relay in a region Google refuses to
//! serve answers the entitlement call without a plan model, and generation with
//! `User location is not supported`. Such a relay cannot hide the user's region
//! no matter how fast it is, so ranking keeps it only as a last resort.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(5 * 60);

/// Regions that Google answers with a location refusal. A relay there is
/// useless for hiding the user's region, whatever its latency.
const REFUSED: &[&str] = &["RU", "BY"];

/// Country lookups are cached for the whole process, so a scan that ranks four
/// hosts from the same provider asks once per address.
type Cache = Mutex<HashMap<Ipv4Addr, (Option<String>, Instant)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Addresses whose exit sits in a refused region, resolved in parallel.
/// Unknown countries stay out of the result: a failed lookup must not remove a
/// working route, it only loses the preference.
pub fn refused_exits(addrs: &[Ipv4Addr]) -> HashSet<Ipv4Addr> {
    let mut refused = HashSet::new();
    let mut pending: Vec<Ipv4Addr> = Vec::new();
    for ip in addrs.iter().copied() {
        if pending.contains(&ip) {
            continue;
        }
        match cached(ip) {
            Some(Some(country)) => {
                if is_refused(&country) {
                    refused.insert(ip);
                }
            }
            Some(None) => {}
            None => pending.push(ip),
        }
    }
    if pending.is_empty() {
        return refused;
    }
    let (tx, rx) = mpsc::channel();
    for ip in pending {
        let tx = tx.clone();
        thread::spawn(move || {
            let _ = tx.send((ip, lookup(ip)));
        });
    }
    drop(tx);
    while let Ok((ip, country)) = rx.recv() {
        store(ip, country.clone());
        if country.is_some_and(|c| is_refused(&c)) {
            refused.insert(ip);
        }
    }
    refused
}

fn is_refused(country: &str) -> bool {
    REFUSED.contains(&country)
}

fn cached(ip: Ipv4Addr) -> Option<Option<String>> {
    let mut cache = cache().lock().ok()?;
    let (country, at) = cache.get(&ip)?;
    let ttl = if country.is_some() {
        CACHE_TTL
    } else {
        FAILURE_TTL
    };
    if at.elapsed() >= ttl {
        cache.remove(&ip);
        return None;
    }
    Some(country.clone())
}

fn store(ip: Ipv4Addr, country: Option<String>) {
    if let Ok(mut cache) = cache().lock() {
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(ip, (country, Instant::now()));
    }
}

fn client() -> Option<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(LOOKUP_TIMEOUT)
                .timeout(LOOKUP_TIMEOUT)
                .build()
                .ok()
        })
        .as_ref()
}

fn lookup(ip: Ipv4Addr) -> Option<String> {
    let client = client()?;
    // Two operators: the first answers with full detail, the second is a
    // minimal fallback when the first is unreachable from the user's network.
    for url in [
        format!("https://ipinfo.io/{ip}/json"),
        format!("https://ipwho.is/{ip}?fields=country_code"),
    ] {
        let Ok(response) = client.get(url).send() else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(body) = response.text() else {
            continue;
        };
        if let Some(country) = parse_country(&body) {
            return Some(country);
        }
    }
    None
}

/// Accepts `country` (ipinfo.io, ipwho.is with full detail), `country_code`
/// and `countryCode`. A full name such as `Netherlands` is not a code.
fn parse_country(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    if value.get("success").and_then(Value::as_bool) == Some(false) || value.get("error").is_some()
    {
        return None;
    }
    let code = ["country_code", "countryCode", "country"]
        .iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))?;
    let code = code.trim().to_ascii_uppercase();
    (code.len() == 2 && code.chars().all(|c| c.is_ascii_alphabetic())).then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_codes_are_read_from_both_provider_shapes() {
        assert_eq!(
            parse_country(r#"{"ip":"31.31.207.68","country":"RU","org":"REG.RU"}"#).as_deref(),
            Some("RU")
        );
        assert_eq!(
            parse_country(r#"{"country_code":"NL","country":"Netherlands"}"#).as_deref(),
            Some("NL")
        );
        assert_eq!(
            parse_country(r#"{"countryCode":"by"}"#).as_deref(),
            Some("BY")
        );
    }

    #[test]
    fn a_failed_lookup_or_a_full_country_name_is_not_a_code() {
        assert_eq!(
            parse_country(r#"{"success":false,"message":"reserved range"}"#),
            None
        );
        assert_eq!(parse_country(r#"{"error":{"title":"Rate limited"}}"#), None);
        assert_eq!(parse_country(r#"{"country":"Netherlands"}"#), None);
        assert_eq!(parse_country("<html>blocked</html>"), None);
    }

    #[test]
    fn only_regions_google_refuses_are_marked() {
        assert!(is_refused("RU"));
        assert!(is_refused("BY"));
        assert!(!is_refused("NL"));
        assert!(!is_refused("DE"));
    }
}
