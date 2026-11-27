//! Rank substituted proxy IPs by TLS speed and keep a short fallback list.
//!
//! Certificate and HTTP checks run when the user enables the bypass.
//! No scheduled rescans or model-response measurements.

use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::net::hosts::write_entries as write_hosts_entries;
use crate::net::provider::{GEOHIDE_EU_DOH, GEOHIDE_PROXY_V4, NRPT_AGENT, PRIMARY_CLOUD_CODE};
use crate::net::relay;
use crate::net::resolver_pool::{self, Provider, Transport};
use crate::net::resolvers;
use crate::net::routes;

const MAX_FALLBACKS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedHost {
    pub host: String,
    pub ips: Vec<(Ipv4Addr, u128)>,
}

/// The furthest stage reached by any candidate of a host that failed
/// verification. Declaration order is the order of the stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FailureStage {
    NoAddresses,
    Tcp,
    Tls,
    Certificate,
    Http,
}

impl FailureStage {
    fn classify(error: &str) -> Self {
        if let Some(detail) = error.strip_prefix("TLS/certificate:") {
            let detail = detail.to_lowercase();
            let certificate = [
                "certif",
                "trust",
                "verify",
                "issuer",
                "self signed",
                "self-signed",
                "сертифик",
                "довер",
            ]
            .iter()
            .any(|word| detail.contains(word));
            if certificate {
                Self::Certificate
            } else {
                Self::Tls
            }
        } else if error.starts_with("TLS") {
            Self::Tls
        } else if error.starts_with("HTTP") {
            Self::Http
        } else {
            Self::Tcp
        }
    }

    fn furthest(errors: &[String]) -> Self {
        errors
            .iter()
            .map(|error| Self::classify(error))
            .max()
            .unwrap_or(Self::NoAddresses)
    }

    fn label(self) -> &'static str {
        match self {
            Self::NoAddresses => "DNS не вернул адресов",
            Self::Tcp => "нет TCP-подключения",
            Self::Tls => "обрыв TLS",
            Self::Certificate => "сертификат не прошёл проверку",
            Self::Http => "сервер отвечает ошибкой HTTP 5xx",
        }
    }

    fn advice(self) -> &'static str {
        match self {
            Self::NoAddresses => {
                "Проверьте подключение к интернету и повторите. Если не поможет, добавьте другой DNS-провайдер в network.json"
            }
            Self::Tcp => {
                "Проверьте, не блокируют ли подключение файрвол, антивирус или VPN с Kill Switch, и повторите через несколько минут"
            }
            Self::Tls => {
                "Похоже на блокировку по имени сайта у интернет-провайдера. Повторите позже, попробуйте другую сеть (например, мобильный интернет) или VPN с обфускацией трафика"
            }
            Self::Certificate => {
                "Если антивирус проверяет HTTPS-трафик, отключите эту проверку или добавьте исключение для *.googleapis.com"
            }
            Self::Http => "Релей временно перегружен. Повторите через несколько минут",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HostFailure {
    pub host: String,
    pub attempted: usize,
    pub stage: FailureStage,
}

pub(super) struct Discovery {
    pub ranked: Vec<RankedHost>,
    pub failures: Vec<HostFailure>,
}

pub fn rank_path() -> PathBuf {
    relay::log_dir().join("proxy_rank.conf")
}

/// The fastest verified address of every ranked host (the same leader that
/// `apply_hosts` pins), for the relay to answer with.
pub(super) fn leader_addresses() -> Vec<(String, Ipv4Addr)> {
    load()
        .into_iter()
        .filter_map(|entry| entry.ips.first().map(|&(ip, _)| (entry.host, ip)))
        .collect()
}

#[cfg(windows)]
pub(super) fn saved_addresses(host: &str) -> Vec<Ipv4Addr> {
    load()
        .into_iter()
        .find(|entry| entry.host == host)
        .map(|entry| entry.ips.into_iter().map(|(address, _)| address).collect())
        .unwrap_or_default()
}

pub(super) fn geohide_proxy_seeds(pool: &[Provider]) -> &'static [&'static str] {
    if pool.iter().any(
        |provider| matches!(&provider.transport, Transport::Doh(doh) if doh.url == GEOHIDE_EU_DOH),
    ) {
        GEOHIDE_PROXY_V4
    } else {
        &[]
    }
}

/// A direct Google IP is only a usable bypass candidate when its route
/// actually traverses a VPN tunnel (full or split-tunnel). Without a VPN,
/// direct Google IPs answer `HEAD /` quickly with HTTP 404 and would outrank
/// proxies while failing regional checks.
fn address_allowed_for_ranking(address: IpAddr, is_vpn_route: impl Fn(Ipv4Addr) -> bool) -> bool {
    match address {
        IpAddr::V4(ip) => !resolvers::looks_google(&address) || is_vpn_route(ip),
        IpAddr::V6(_) => false,
    }
}

fn address_routed_via_vpn(ip: Ipv4Addr) -> bool {
    #[cfg(windows)]
    {
        super::egress::windows_route_is_vpn(ip)
    }
    #[cfg(not(windows))]
    {
        let _ = ip;
        false
    }
}

pub(super) fn discover_agent(
    if_index: u32,
    policy: routes::RoutePolicy,
    prepare_routes: &mut dyn FnMut(&[Ipv4Addr]) -> Result<(), String>,
    progress: &mut dyn FnMut(super::SetupProgress<'_>),
) -> Result<Discovery, String> {
    use super::SetupProgress::{Detail, Working};
    let previous = load();
    let geohide_seeds = geohide_proxy_seeds(&resolver_pool::load()?);
    let mut host_candidates = Vec::new();
    let mut addresses = std::collections::BTreeSet::new();
    let mut any_provider_answered = false;
    for (index, name) in NRPT_AGENT.iter().enumerate() {
        let host = name.trim_start_matches('.').to_string();
        progress(Working(&format!(
            "ищем адреса {}/{}: {}",
            index + 1,
            NRPT_AGENT.len(),
            super::server_label(&host)
        )));
        let (mut candidates, answered) = resolvers::candidate_addrs_report(&host, if_index)?;
        any_provider_answered |= answered;
        let current = candidates.clone();
        add_previous(&mut candidates, &host, &previous);
        for seed in geohide_seeds {
            if let Ok(v4) = seed.parse::<Ipv4Addr>() {
                let a = IpAddr::V4(v4);
                if !candidates.contains(&a) {
                    candidates.push(a);
                }
            }
        }
        // Test the same physical path that will be used after pinning. Custom
        // DoH answers can introduce proxy IPs absent from the built-in routes.
        // Never allow non-VPN direct Google IPs (including stale ones from an
        // old rank file) to outrank real proxies.
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|ip| address_allowed_for_ranking(*ip, address_routed_via_vpn))
            .take(32)
            .collect();
        addresses.extend(candidates.iter().filter_map(|ip| match ip {
            IpAddr::V4(ip) => Some(*ip),
            _ => None,
        }));
        host_candidates.push((host, candidates, current));
    }

    // The same relay often serves several names. Inspect its OS route once
    // before probing TLS separately with each host's SNI.
    progress(Working("проверяем путь до найденных адресов"));
    prepare_routes(&addresses.into_iter().collect::<Vec<_>>())?;
    let mut ranked = Vec::new();
    let mut failures = Vec::new();
    let mut tried = std::collections::HashMap::new();
    for (index, (host, candidates, current)) in host_candidates.into_iter().enumerate() {
        progress(Working(&format!(
            "проверяем связь {}/{}: {}",
            index + 1,
            NRPT_AGENT.len(),
            super::server_label(&host)
        )));
        match verify_host(&host, &candidates, &current, policy, progress) {
            Ok(row) => ranked.push(row),
            Err(failure) => failures.push(failure),
        }
        tried.insert(host, (candidates, current));
    }

    // DoH answers and relays occasionally fail for a moment. Give each failed
    // host one more attempt with a fresh DNS answer before rejecting setup.
    if !failures.is_empty() {
        progress(Working(&format!(
            "повторим проверку через {} с",
            RETRY_DELAY.as_secs()
        )));
    }
    let (recovered, failures) = retry_failed(
        failures,
        || std::thread::sleep(RETRY_DELAY),
        |failure| {
            let host = &failure.host;
            progress(Working(&format!(
                "повторно ищем адреса: {}",
                super::server_label(host)
            )));
            let (known, current): (Vec<_>, Vec<_>) = tried.remove(host).unwrap_or_default();
            let fresh: Vec<_> = resolvers::candidate_addrs(host, if_index)
                .unwrap_or_default()
                .into_iter()
                .filter(|ip| {
                    address_allowed_for_ranking(*ip, address_routed_via_vpn) && !known.contains(ip)
                })
                .collect();
            let new_routes: Vec<_> = fresh
                .iter()
                .filter_map(|ip| match ip {
                    IpAddr::V4(ip) => Some(*ip),
                    _ => None,
                })
                .collect();
            if !new_routes.is_empty() {
                if let Err(error) = prepare_routes(&new_routes) {
                    progress(Detail(&format!("– {host} · маршруты для повтора: {error}")));
                    return Err(failure);
                }
            }
            let candidates: Vec<_> = known.into_iter().chain(fresh).take(32).collect();
            progress(Working(&format!(
                "повторно проверяем связь: {}",
                super::server_label(host)
            )));
            verify_host(host, &candidates, &current, policy, progress)
        },
    );
    ranked.extend(recovered);
    providers_silent_error(any_provider_answered, &failures)?;
    Ok(Discovery { ranked, failures })
}

/// A SmartDNS frontend answers for every agent host, so an address the previous
/// scan verified for one name is a legitimate candidate for the others. Each
/// address is still re-probed with the target host's SNI before it can be
/// pinned, so a frontend that does not serve this name is rejected anyway.
///
/// Without this, an address that only made it into the three older rankings
/// (because `aicode.googleapis.com` was added later) can never be tried for
/// `aicode`, and a provider outage at scan time leaves that name unroutable
/// even though a working frontend is sitting in the same file.
fn add_previous(candidates: &mut Vec<IpAddr>, host: &str, previous: &[RankedHost]) {
    let mut push = |ip: &Ipv4Addr| {
        let a = IpAddr::V4(*ip);
        if !candidates.contains(&a) {
            candidates.push(a);
        }
    };
    for row in previous.iter().filter(|row| row.host == host) {
        for (ip, _) in &row.ips {
            push(ip);
        }
    }
    for row in previous.iter().filter(|row| row.host != host) {
        for (ip, _) in &row.ips {
            push(ip);
        }
    }
}

/// No DNS provider answered for any Agent host and some hosts have no route:
/// say so explicitly instead of a generic route failure (#60).
fn providers_silent_error(any_answered: bool, failures: &[HostFailure]) -> Result<(), String> {
    if any_answered || failures.is_empty() {
        return Ok(());
    }
    Err(DOH_UNREACHABLE.into())
}

pub(crate) const DOH_UNREACHABLE: &str = "Ни один DNS-провайдер обхода (DoH) не ответил из этой сети, поэтому адреса серверов Google получить не удалось";

const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Pause once, then verify each failed host one more time. A host that fails
/// again keeps the result of its latest attempt.
fn retry_failed(
    failures: Vec<HostFailure>,
    pause: impl FnOnce(),
    mut attempt: impl FnMut(HostFailure) -> Result<RankedHost, HostFailure>,
) -> (Vec<RankedHost>, Vec<HostFailure>) {
    if failures.is_empty() {
        return (Vec::new(), failures);
    }
    pause();
    let mut recovered = Vec::new();
    let mut remaining = Vec::new();
    for failure in failures {
        match attempt(failure) {
            Ok(row) => recovered.push(row),
            Err(failure) => remaining.push(failure),
        }
    }
    (recovered, remaining)
}

/// Verify one host's candidates with its SNI and keep the fastest few.
fn verify_host(
    host: &str,
    candidates: &[IpAddr],
    current: &[IpAddr],
    policy: routes::RoutePolicy,
    progress: &mut dyn FnMut(super::SetupProgress<'_>),
) -> Result<RankedHost, HostFailure> {
    use super::SetupProgress::Detail;
    let attempted = candidates.len();
    #[allow(unused_mut)]
    let (mut ips, mut errors) = resolvers::rank_tls_v4_report(candidates, host);
    #[cfg(windows)]
    let attempted = if ips.is_empty() && policy == routes::RoutePolicy::System {
        use super::SetupProgress::Working;
        progress(Working(&format!(
            "спрашиваем адреса у Windows: {}",
            super::server_label(host)
        )));
        let native = system_addresses(host);
        progress(Working(&format!(
            "проверяем адреса Windows: {}",
            super::server_label(host)
        )));
        let (native_ips, native_errors) = resolvers::rank_tls_v4_report(&native, host);
        ips = native_ips;
        errors.extend(native_errors);
        attempted + native.len()
    } else {
        attempted
    };
    #[cfg(not(windows))]
    let _ = policy;
    let Some(&(_, fastest)) = ips.first() else {
        let stage = FailureStage::furthest(&errors);
        progress(Detail(&format!(
            "– {host} · проверено {attempted}, подходящих адресов нет ({})",
            stage.label()
        )));
        return Err(HostFailure {
            host: host.to_owned(),
            attempted,
            stage,
        });
    };
    progress(Detail(&format!(
        "✓ {host} · прошли {}/{} · лучший {} мс",
        ips.len(),
        attempted,
        fastest
    )));
    // The provider's current answers describe the route it means to offer, and
    // a relay exiting in a refused region cannot hide the user's region however
    // fast it is. Both stay as fallbacks; neither may lead the list.
    order_routes(&mut ips, current);
    ips.truncate(MAX_FALLBACKS);
    Ok(RankedHost {
        host: host.to_owned(),
        ips,
    })
}

#[cfg(windows)]
fn system_addresses(host: &str) -> Vec<IpAddr> {
    use std::net::ToSocketAddrs;

    (host, 443)
        .to_socket_addrs()
        .into_iter()
        .flatten()
        .map(|address| address.ip())
        .filter(|address| match address {
            IpAddr::V4(ip) => {
                resolvers::looks_google(address) && super::egress::windows_route_is_vpn(*ip)
            }
            IpAddr::V6(_) => false,
        })
        .take(MAX_FALLBACKS)
        .collect()
}

#[cfg(windows)]
pub(super) fn refresh_system_pins(still_current: impl FnOnce() -> bool) -> Result<bool, String> {
    let current = {
        let _configuration = super::configuration_lock()?;
        super::hosts::owned_entries()?
    };
    if current.is_empty() {
        return Ok(true);
    }

    let ranked = load();
    let updates = std::thread::scope(|scope| {
        let checks: Vec<_> = current
            .iter()
            .map(|(host, ip)| {
                let ranked = &ranked;
                scope.spawn(move || {
                    recover_pin(
                        *ip,
                        super::health::probe_ip((*ip, 443).into(), host).is_ok(),
                        || replacement_pin(host, *ip, ranked),
                    )
                })
            })
            .collect();
        checks
            .into_iter()
            .map(|check| check.join().unwrap_or(None))
            .collect::<Vec<_>>()
    });

    let all_reachable = updates.iter().all(Option::is_some);
    let next: Vec<_> = current
        .iter()
        .zip(updates)
        .map(|((host, ip), replacement)| (host.clone(), replacement.unwrap_or(*ip)))
        .collect();
    let _configuration = super::configuration_lock()?;
    if !still_current()
        || relay::load_route_policy()? != routes::RoutePolicy::System
        || super::hosts::owned_entries()? != current
    {
        return Ok(false);
    }
    if next != current {
        write_hosts_entries(&next)?;
        super::flush_dns_cache()?;
    }
    Ok(all_reachable)
}

#[cfg(windows)]
fn replacement_pin(host: &str, current: Ipv4Addr, ranked: &[RankedHost]) -> Option<Ipv4Addr> {
    let known = ranked
        .iter()
        .find(|entry| entry.host == host)
        .into_iter()
        .flat_map(|entry| entry.ips.iter().map(|&(ip, _)| IpAddr::V4(ip)));
    let fresh = resolvers::candidate_addrs(host, 0).unwrap_or_default();
    let mut seen = std::collections::HashSet::from([IpAddr::V4(current)]);
    let candidates: Vec<_> = known
        .chain(fresh)
        .filter(|ip| address_allowed_for_ranking(*ip, address_routed_via_vpn))
        .filter(|ip| seen.insert(*ip))
        .take(12)
        .collect();

    resolvers::rank_tls_v4(&candidates, host)
        .first()
        .map(|&(ip, _)| ip)
        .or_else(|| {
            let native: Vec<_> = system_addresses(host)
                .into_iter()
                .filter(|ip| seen.insert(*ip))
                .collect();
            resolvers::rank_tls_v4(&native, host)
                .first()
                .map(|&(ip, _)| ip)
        })
}

#[cfg(any(windows, test))]
fn recover_pin(
    current: Ipv4Addr,
    still_works: bool,
    verified_replacement: impl FnOnce() -> Option<Ipv4Addr>,
) -> Option<Ipv4Addr> {
    if still_works {
        Some(current)
    } else {
        verified_replacement()
    }
}

#[cfg(not(windows))]
pub(super) fn apply_ranked(
    ranked: &[RankedHost],
    skip_primary: bool,
    policy: routes::RoutePolicy,
) -> Result<(), String> {
    apply_complete_ranking(ranked, skip_primary, || {
        if policy == routes::RoutePolicy::Physical {
            routes::sync_physical_hosts(&ranked_ips(ranked))?;
        }
        save(ranked)?;
        apply_hosts(ranked)
    })
}

/// Persists routes and ranking without touching `hosts`, so callers can
/// evaluate whether NRPT + relay can safely absorb a `hosts` permission denial.
#[cfg(windows)]
pub(super) fn save_ranked_without_hosts(
    ranked: &[RankedHost],
    skip_primary: bool,
    policy: routes::RoutePolicy,
) -> Result<(), String> {
    apply_complete_ranking(ranked, skip_primary, || {
        if policy == routes::RoutePolicy::Physical {
            routes::sync_physical_hosts(&ranked_ips(ranked))?;
        }
        save(ranked)
    })
}

#[cfg(windows)]
pub(super) fn apply_ranked_hosts(ranked: &[RankedHost]) -> Result<(), String> {
    apply_hosts(ranked)
}

// An incomplete scan must never replace a previously working hosts block or
// ranking. In particular, a reachable native endpoint cannot stand in for the
// daily endpoint that is configured in the application.
//
// The regular Cloud Code endpoint may be missing when `primary_optional`: the
// caller switches every client that would use it to daily right after setup.
// Returns whether the regular endpoint is skipped.
pub(super) fn check_agent_routes(
    ranked: &[RankedHost],
    failures: &[HostFailure],
    primary_optional: bool,
) -> Result<bool, String> {
    let missing: Vec<_> = NRPT_AGENT
        .iter()
        .filter(|host| match route_state(ranked, host) {
            RouteState::Verified => false,
            // Two rows for one name would pin two leaders; never apply that.
            RouteState::Duplicated => true,
            RouteState::Absent | RouteState::Unrouted => true,
        })
        .copied()
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let only_primary_absent = missing == [PRIMARY_CLOUD_CODE]
        && !ranked
            .iter()
            .any(|row| super::route_health::host_name(&row.host) == PRIMARY_CLOUD_CODE);
    if only_primary_absent && primary_optional {
        return Ok(true);
    }
    let mut error = route_failure_message(&missing, failures);
    if only_primary_absent {
        error.push_str(
            ". Daily доступен, но найденные Antigravity App или CLI на этой системе не переключаются на него автоматически",
        );
    }
    error.push_str(". Прежние hosts и рейтинг сохранены");
    Err(error)
}

fn route_failure_message(missing: &[&str], failures: &[HostFailure]) -> String {
    let mut reasons = Vec::new();
    let mut advice: Vec<&str> = Vec::new();
    for host in missing {
        match failures.iter().find(|failure| failure.host == *host) {
            Some(failure) => {
                reasons.push(format!(
                    "{host} — {} (проверено адресов: {})",
                    failure.stage.label(),
                    failure.attempted
                ));
                if !advice.contains(&failure.stage.advice()) {
                    advice.push(failure.stage.advice());
                }
            }
            None => reasons.push(format!("{host} — нет однозначного проверенного маршрута")),
        }
    }
    let mut message = format!("Не удалось подобрать маршрут: {}", reasons.join("; "));
    for line in advice {
        message.push_str(". ");
        message.push_str(line);
    }
    message
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteState {
    Verified,
    Unrouted,
    Absent,
    Duplicated,
}

fn route_state(ranked: &[RankedHost], host: &str) -> RouteState {
    let mut rows = ranked
        .iter()
        .filter(|row| super::route_health::host_name(&row.host) == host);
    match (rows.next(), rows.next()) {
        (Some(row), None) if !row.ips.is_empty() => RouteState::Verified,
        (Some(_), None) => RouteState::Unrouted,
        (None, _) => RouteState::Absent,
        (Some(_), Some(_)) => RouteState::Duplicated,
    }
}

/// Optional Agent names without a verified address in this scan.
pub fn optional_unrouted(ranked: &[RankedHost]) -> Vec<&'static str> {
    super::provider::NRPT_AGENT_OPTIONAL
        .iter()
        .copied()
        .filter(|host| route_state(ranked, host) != RouteState::Verified)
        .collect()
}

fn apply_complete_ranking(
    ranked: &[RankedHost],
    skip_primary: bool,
    apply: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    check_agent_routes(ranked, &[], skip_primary)?;
    apply()
}

pub fn format_notes(ranked: &[RankedHost]) -> Vec<String> {
    ranked
        .iter()
        .map(|h| {
            let list = h
                .ips
                .iter()
                .map(|(ip, ms)| format!("{ip} {ms}мс"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{} → {}", h.host, list)
        })
        .collect()
}

fn ranked_ips(ranked: &[RankedHost]) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for h in ranked {
        for (ip, _) in &h.ips {
            if !out.contains(ip) {
                out.push(*ip);
            }
        }
    }
    out
}

/// Two facts outrank latency when the leader is pinned into the hosts file:
///
/// * The provider's current answer describes the route it means to offer. An
///   address carried over from an older scan may be a node that has since moved
///   to another region or lost its role, and it must not win merely by being
///   closer.
/// * A relay that exits in a refused region still passes the TLS/SNI probe, but
///   Google geolocates the request by that exit: the entitlement answer carries
///   no plan model, and generation fails with `User location is not supported`.
///
/// Both stay in the list as fallbacks; neither may lead it.
fn order_routes(ips: &mut [(Ipv4Addr, u128)], current: &[IpAddr]) {
    let addresses: Vec<_> = ips.iter().map(|(ip, _)| *ip).collect();
    let refused = super::geo::refused_exits(&addresses);
    order_candidates(ips, &refused, current);
}

fn order_candidates(ips: &mut [(Ipv4Addr, u128)], refused: &HashSet<Ipv4Addr>, current: &[IpAddr]) {
    // Stable sort: latency order is preserved inside each group.
    ips.sort_by_key(|(ip, _)| (refused.contains(ip), !current.contains(&IpAddr::V4(*ip))));
}

fn apply_hosts(ranked: &[RankedHost]) -> Result<(), String> {
    let mut entries: Vec<(String, Ipv4Addr)> = Vec::new();
    for h in ranked {
        // Pin ONLY the single fastest leader IP for each host into hosts file.
        // This prevents Windows getaddrinfo and Electron Happy Eyeballs from attempting
        // slower fallback IPs and causing 1-3s connection stalling.
        if let Some((best_ip, _)) = h.ips.first() {
            entries.push((h.host.clone(), *best_ip));
        }
    }
    if !entries.is_empty() {
        write_hosts_entries(&entries)?;
    }
    Ok(())
}

fn save(ranked: &[RankedHost]) -> Result<(), String> {
    let dir = relay::log_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut out = format!("# antigravity-proxy-rank 1\n# ts={ts}\n");
    for h in ranked {
        for (ip, ms) in &h.ips {
            out.push_str(&format!("{} {} {}\n", h.host, ip, ms));
        }
    }
    crate::system::fs_utils::robust_write_file(&rank_path(), out.as_bytes())
}

fn load() -> Vec<RankedHost> {
    let Ok(text) = fs::read_to_string(rank_path()) else {
        return Vec::new();
    };
    parse_ranked(&text, address_routed_via_vpn)
}

fn parse_ranked(text: &str, is_vpn_route: impl Fn(Ipv4Addr) -> bool) -> Vec<RankedHost> {
    let mut ranked: Vec<RankedHost> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(host) = parts.next() else { continue };
        let Some(ip) = parts.next().and_then(|s| s.parse::<Ipv4Addr>().ok()) else {
            continue;
        };
        if !address_allowed_for_ranking(IpAddr::V4(ip), &is_vpn_route) {
            continue;
        }
        let ms = parts
            .next()
            .and_then(|s| s.parse::<u128>().ok())
            .unwrap_or(0);
        if let Some(existing) = ranked.iter_mut().find(|h| h.host == host) {
            if !existing.ips.iter().any(|(x, _)| *x == ip) {
                existing.ips.push((ip, ms));
            }
        } else {
            ranked.push(RankedHost {
                host: host.to_string(),
                ips: vec![(ip, ms)],
            });
        }
    }
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_google_ips_are_rejected_without_vpn_route_and_allowed_through_split_tunnel() {
        let google: IpAddr = "172.217.114.4".parse().unwrap();
        let proxy: IpAddr = "45.131.64.204".parse().unwrap();
        let ipv6: IpAddr = "2001:4860:4860::8888".parse().unwrap();

        assert!(!address_allowed_for_ranking(google, |_| false));
        assert!(address_allowed_for_ranking(google, |ip| ip == Ipv4Addr::new(172, 217, 114, 4)));
        assert!(!address_allowed_for_ranking(google, |ip| ip == Ipv4Addr::new(1, 1, 1, 1)));
        assert!(address_allowed_for_ranking(proxy, |_| false));
        assert!(!address_allowed_for_ranking(ipv6, |_| true));

        let stale = "# antigravity-proxy-rank 1\ncloudcode-pa.googleapis.com 172.217.114.4 183\ncloudcode-pa.googleapis.com 45.131.64.204 220\n";
        let without_vpn = parse_ranked(stale, |_| false);
        assert_eq!(without_vpn.len(), 1);
        assert_eq!(
            without_vpn[0].ips,
            vec![(Ipv4Addr::new(45, 131, 64, 204), 220)]
        );
        let with_split_vpn = parse_ranked(stale, |ip| ip == Ipv4Addr::new(172, 217, 114, 4));
        assert_eq!(with_split_vpn[0].ips.len(), 2);
    }

    #[test]
    fn network_change_keeps_working_pins_and_only_accepts_verified_replacements() {
        let active = Ipv4Addr::new(192, 0, 2, 4);
        let alternate = Ipv4Addr::new(192, 0, 2, 5);
        assert_eq!(
            recover_pin(active, true, || panic!("working pin should be kept")),
            Some(active)
        );
        assert_eq!(
            recover_pin(active, false, || Some(alternate)),
            Some(alternate)
        );
        assert_eq!(
            recover_pin(active, false, || None).unwrap_or(active),
            active
        );
    }

    #[test]
    fn silent_dns_providers_are_reported_only_when_a_route_is_missing() {
        let failure = || HostFailure {
            host: PRIMARY_CLOUD_CODE.into(),
            attempted: 0,
            stage: FailureStage::NoAddresses,
        };
        assert_eq!(
            providers_silent_error(false, &[failure()]).unwrap_err(),
            DOH_UNREACHABLE
        );
        // Previous ranks or proxy seeds still verified every host: no error.
        assert!(providers_silent_error(false, &[]).is_ok());
        // A provider answered: the usual route failure explains the problem.
        assert!(providers_silent_error(true, &[failure()]).is_ok());
    }

    #[test]
    fn geohide_proxy_seeds_follow_its_doh_endpoint_independently_of_udp() {
        let mut config = super::super::config::Config::default();
        let pool = resolver_pool::from_config(&config).unwrap();
        assert!(
            pool.iter()
                .all(|provider| provider.udp_addresses().is_empty())
        );
        let seeds = geohide_proxy_seeds(&pool);
        assert!(seeds.contains(&"5.175.161.3"));
        assert!(seeds.contains(&"5.175.161.40"));
        config.disabled_providers.push("eu.geohide.ru".into());
        assert!(geohide_proxy_seeds(&resolver_pool::from_config(&config).unwrap()).is_empty());
    }

    fn complete_ranking() -> Vec<RankedHost> {
        NRPT_AGENT
            .iter()
            .enumerate()
            .map(|(index, host)| RankedHost {
                host: (*host).into(),
                ips: vec![(Ipv4Addr::new(192, 0, 2, index as u8 + 1), 10)],
            })
            .collect()
    }

    #[test]
    fn a_frontend_verified_for_another_agent_host_is_a_candidate() {
        let previous = vec![
            RankedHost {
                host: "daily-cloudcode-pa.googleapis.com".into(),
                ips: vec![(Ipv4Addr::new(31, 58, 216, 201), 100)],
            },
            RankedHost {
                host: "aicode.googleapis.com".into(),
                ips: vec![(Ipv4Addr::new(5, 175, 161, 3), 200)],
            },
        ];
        let mut candidates = Vec::new();
        add_previous(&mut candidates, "aicode.googleapis.com", &previous);
        // The name's own address stays first, so a still-working leader keeps
        // its place ahead of the borrowed fallbacks.
        assert_eq!(
            candidates,
            vec![
                IpAddr::V4(Ipv4Addr::new(5, 175, 161, 3)),
                IpAddr::V4(Ipv4Addr::new(31, 58, 216, 201)),
            ]
        );
        add_previous(&mut candidates, "aicode.googleapis.com", &previous);
        assert_eq!(candidates.len(), 2, "дубликаты не добавляются");
    }

    #[test]
    fn a_stale_or_refused_relay_never_outranks_the_provider_answer() {
        let nl = Ipv4Addr::new(31, 58, 216, 201);
        let ru = Ipv4Addr::new(31, 31, 207, 68);
        let mut ips = [
            (ru, 239),                           // carried over, refused region, fastest
            (nl, 331),                           // what the provider answers now
            (Ipv4Addr::new(5, 175, 161, 3), 90), // carried over, accepted region
        ];
        let refused = HashSet::from([ru]);
        let current = [IpAddr::V4(nl)];
        order_candidates(&mut ips, &refused, &current);
        assert_eq!(ips[0], (nl, 331));
        // A carried-over relay outside a refused region still beats a refused
        // one, so a dead provider answer does not promote a location refusal.
        assert_eq!(ips[1], (Ipv4Addr::new(5, 175, 161, 3), 90));
        assert_eq!(ips[2], (ru, 239));
        assert_eq!(ips.len(), 3, "ничего не выбрасывается");
    }

    #[test]
    fn incomplete_scan_preserves_previous_hosts_and_ranking_before_any_write() {
        let directory = tempfile::tempdir().unwrap();
        let hosts = directory.path().join("hosts");
        let rank = directory.path().join("proxy_rank.conf");
        fs::write(&hosts, b"previous working hosts").unwrap();
        fs::write(&rank, b"previous working ranking").unwrap();
        let required: Vec<_> = NRPT_AGENT
            .iter()
            .enumerate()
            .filter(|(_, host)| !super::super::provider::NRPT_AGENT_OPTIONAL.contains(*host))
            .collect();
        for (missing, host) in required {
            let mut ranked = complete_ranking();
            ranked.remove(missing);
            let error = apply_complete_ranking(&ranked, false, || {
                fs::write(&rank, b"replacement").unwrap();
                fs::write(&hosts, b"replacement").unwrap();
                Ok(())
            })
            .unwrap_err();
            assert!(error.contains(host), "{error}");
            assert_eq!(fs::read(&rank).unwrap(), b"previous working ranking");
            assert_eq!(fs::read(&hosts).unwrap(), b"previous working hosts");
        }
    }

    #[test]
    fn optional_agent_route_is_not_required_and_is_reported_as_skipped() {
        let index = NRPT_AGENT
            .iter()
            .position(|host| super::super::provider::NRPT_AGENT_OPTIONAL.contains(host))
            .expect("optional host is an agent name");
        let mut ranked = complete_ranking();
        ranked.remove(index);
        assert_eq!(optional_unrouted(&ranked), vec![NRPT_AGENT[index]]);
        let mut applied = false;
        apply_complete_ranking(&ranked, true, || {
            applied = true;
            Ok(())
        })
        .unwrap();
        assert!(applied);

        // An empty row is still an error: only an absent primary is covered by
        // the daily switch, and a stale empty row could hide a broken pin.
        let mut empty = ranked.clone();
        empty.push(RankedHost {
            host: NRPT_AGENT[index].into(),
            ips: Vec::new(),
        });
        assert_eq!(optional_unrouted(&empty), vec![NRPT_AGENT[index]]);
        assert!(check_agent_routes(&empty, &[], true).is_err());
        assert!(optional_unrouted(&complete_ranking()).is_empty());
    }

    #[test]
    fn every_agent_needs_one_nonempty_route_and_complete_scans_can_be_applied() {
        let ranked = complete_ranking();
        for index in 0..ranked.len() {
            let mut empty = ranked.clone();
            empty[index].ips.clear();
            assert!(check_agent_routes(&empty, &[], true).is_err());
            let mut duplicate = ranked.clone();
            duplicate.push(ranked[index].clone());
            assert!(check_agent_routes(&duplicate, &[], true).is_err());
        }
        assert!(check_agent_routes(&[], &[], true).is_err());
        let mut applied = false;
        apply_complete_ranking(&ranked, false, || {
            applied = true;
            Ok(())
        })
        .unwrap();
        assert!(applied);
    }

    #[test]
    fn missing_primary_route_is_skipped_only_when_clients_can_switch_to_daily() {
        let mut ranked = complete_ranking();
        ranked.retain(|row| row.host != PRIMARY_CLOUD_CODE);
        let error = check_agent_routes(&ranked, &[], false).unwrap_err();
        assert!(error.contains(PRIMARY_CLOUD_CODE), "{error}");
        assert!(error.contains("Daily доступен"), "{error}");
        let skip_primary = check_agent_routes(&ranked, &[], true).unwrap();
        assert!(skip_primary);
        let mut applied = false;
        apply_complete_ranking(&ranked, skip_primary, || {
            applied = true;
            Ok(())
        })
        .unwrap();
        assert!(applied);
    }

    #[test]
    fn failed_hosts_get_exactly_one_retry_after_a_single_pause() {
        let failure = |host: &str, stage| HostFailure {
            host: host.into(),
            attempted: 4,
            stage,
        };

        let mut paused = false;
        let (recovered, remaining) =
            retry_failed(Vec::new(), || paused = true, |_| panic!("nothing to retry"));
        assert!(!paused && recovered.is_empty() && remaining.is_empty());

        let mut pauses = 0;
        let mut attempts = Vec::new();
        let (recovered, remaining) = retry_failed(
            vec![
                failure("a.example", FailureStage::Tcp),
                failure("b.example", FailureStage::Tls),
            ],
            || pauses += 1,
            |failure| {
                attempts.push(failure.host.clone());
                if failure.host == "a.example" {
                    Ok(RankedHost {
                        host: failure.host,
                        ips: vec![(Ipv4Addr::new(192, 0, 2, 1), 30)],
                    })
                } else {
                    Err(HostFailure {
                        stage: FailureStage::Http,
                        ..failure
                    })
                }
            },
        );
        assert_eq!(pauses, 1);
        assert_eq!(attempts, ["a.example", "b.example"]);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].host, "a.example");
        assert_eq!(remaining, [failure("b.example", FailureStage::Http)]);
    }

    #[test]
    fn probe_errors_are_classified_by_the_furthest_stage_reached() {
        use FailureStage::*;
        for (error, stage) in [
            ("TCP: connection timed out", Tcp),
            ("TCP/TLS/HTTP: общий срок проверки истёк", Tcp),
            ("TLS: общий срок проверки истёк", Tls),
            (
                "TLS/certificate: connection reset by peer (os error 10054)",
                Tls,
            ),
            ("TLS/certificate: certificate verify failed", Certificate),
            (
                "TLS/certificate: Цепочка сертификатов выпущена центром, не имеющим доверия",
                Certificate,
            ),
            ("HTTP 502", Http),
            ("HTTP header: EOF", Http),
        ] {
            assert_eq!(FailureStage::classify(error), stage, "{error}");
        }
        assert_eq!(FailureStage::furthest(&[]), NoAddresses);
        let mixed = [
            "TCP: timed out".to_string(),
            "TLS: общий срок проверки истёк".into(),
        ];
        assert_eq!(FailureStage::furthest(&mixed), Tls);
    }

    #[test]
    fn route_errors_explain_each_failed_host_and_give_advice_once() {
        let mut ranked = complete_ranking();
        let daily = super::super::provider::DAILY_CLOUD_CODE;
        ranked.retain(|row| row.host != PRIMARY_CLOUD_CODE && row.host != daily);
        let failures = [
            HostFailure {
                host: PRIMARY_CLOUD_CODE.into(),
                attempted: 7,
                stage: FailureStage::Tls,
            },
            HostFailure {
                host: daily.into(),
                attempted: 5,
                stage: FailureStage::Tls,
            },
        ];
        let error = check_agent_routes(&ranked, &failures, true).unwrap_err();
        assert!(error.contains(&format!(
            "{PRIMARY_CLOUD_CODE} — обрыв TLS (проверено адресов: 7)"
        )));
        assert!(error.contains(&format!("{daily} — обрыв TLS (проверено адресов: 5)")));
        assert_eq!(
            error.matches(FailureStage::Tls.advice()).count(),
            1,
            "{error}"
        );
        assert!(!error.contains("Daily доступен"), "{error}");
        assert!(
            error.ends_with("Прежние hosts и рейтинг сохранены"),
            "{error}"
        );
    }

    #[test]
    fn missing_daily_route_never_changes_working_pins_even_when_daily_is_configured() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("hosts");
        let rank = dir.path().join("proxy_rank.conf");
        fs::write(&hosts, b"original hosts").unwrap();
        fs::write(&rank, b"original ranking").unwrap();
        let mut ranked = complete_ranking();
        let daily = super::super::provider::DAILY_CLOUD_CODE;
        ranked.retain(|row| row.host != daily);
        let error = apply_complete_ranking(&ranked, true, || {
            fs::write(&hosts, b"new hosts").unwrap();
            fs::write(&rank, b"new ranking").unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains(daily));
        assert_eq!(fs::read(hosts).unwrap(), b"original hosts");
        assert_eq!(fs::read(rank).unwrap(), b"original ranking");
    }
}
