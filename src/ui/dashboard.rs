use crate::core::detector::get_quick_status;
use crate::core::patcher::BinaryState;
use crate::ui::style::{self, Tone, paint};

/// One status: what it means and what it says.
type Status = (Tone, &'static str);

pub fn banner() {
    println!();
    println!(
        "{}{}  {}",
        style::INDENT,
        style::bold(&paint(Tone::Accent, "ULTIMATE ANTIGRAVITY PATCHER")),
        paint(Tone::Muted, concat!("v", env!("CARGO_PKG_VERSION")))
    );
    println!(
        "{}{}\n",
        style::INDENT,
        paint(
            Tone::Muted,
            "Открытая утилита обхода блокировок с чистым откатом"
        )
    );
}

pub fn print_dashboard() {
    let (rules, _, _) = crate::net::nrpt::get_nrpt_status_info();
    let running = crate::system::service::running_state();
    let hosts_count = crate::net::hosts::owned_entries()
        .ok()
        .map(|entries| required_agent_pins(entries.iter().map(|(host, _)| host.as_str())));
    let status = get_quick_status();
    let cli = if status.cli_status.is_none() && !status.cli_launchers.is_empty() {
        (Tone::Warn, "Нужна проверка")
    } else {
        component_status(status.cli_status)
    };
    let model = crate::model_status::snapshot();
    let model_tone = if model.warning() {
        Tone::Warn
    } else {
        Tone::Muted
    };
    let network = network_status(rules, running.as_ref().ok().copied(), hosts_count);
    let matches_current = if matches!(running, Ok(true)) {
        crate::system::service::installed_matches_current()
    } else {
        None
    };
    let service = service_status(
        running.ok(),
        matches_current,
        network.0 != Tone::Muted,
        crate::net::relay::read_stats(),
        crate::net::web_rules_status(),
        crate::net::route_health::now_ms(),
    );
    let rows = [
        row("Обход", network),
        format!(
            "{:<17} {}",
            "Фоновая служба",
            style::status(service.0, &service.1)
        ),
        row("Antigravity", component_status(status.core_status)),
        row("Antigravity IDE", ide_display_status(&status)),
        row("Antigravity CLI", cli),
        row("Pi-режим агента", pi_mode_display(status.pi_mode_status)),
        row("Модель (журнал)", (model_tone, model.label())),
    ];
    style::panel("Текущий статус", &rows);
    println!();
}

/// Whether the service runs, how many queries it answered and when it last
/// followed a VPN change.
fn service_status(
    running: Option<bool>,
    matches_current: Option<bool>,
    bypass_on: bool,
    stats: Option<crate::net::relay::ServiceStats>,
    web: Option<(bool, Option<u64>)>,
    now_ms: u64,
) -> (Tone, String) {
    match running {
        None => (Tone::Warn, "Не удалось проверить".into()),
        Some(false) if bypass_on => (Tone::Warn, "Не запущена — выберите пункт 1".into()),
        Some(false) => (Tone::Muted, "Выключена".into()),
        Some(true) if matches_current == Some(false) => {
            (Tone::Warn, "Работает (устаревшая версия — пункт 1)".into())
        }
        Some(true) => {
            let mut parts = vec!["Работает".to_owned()];
            if let Some(stats) = stats {
                let forms = ["ответ", "ответа", "ответов"];
                parts.push(format!(
                    "{} {}",
                    stats.answered,
                    style::plural(stats.answered, forms)
                ));
            }
            if let Some((_, Some(switched))) = web {
                let seconds = now_ms.saturating_sub(switched) / 1000;
                parts.push(format!("VPN переключён {}", style::ago(seconds)));
            }
            (Tone::Ok, parts.join(" · "))
        }
    }
}

fn row(label: &str, (tone, text): Status) -> String {
    format!("{label:<17} {}", style::status(tone, text))
}

/// How many mandatory Agent names are pinned. The optional bare
/// `cloudcode-pa` alias must not stand in for a missing required host.
fn required_agent_pins<'a>(hosts: impl Iterator<Item = &'a str>) -> usize {
    hosts
        .filter(|host| {
            crate::net::provider::NRPT_AGENT.iter().any(|name| {
                !crate::net::provider::NRPT_AGENT_OPTIONAL.contains(name)
                    && name.eq_ignore_ascii_case(host)
            })
        })
        .count()
}

fn network_status(
    rules: usize,
    service_running: Option<bool>,
    hosts_count: Option<usize>,
) -> Status {
    match hosts_count {
        Some(count) if count >= crate::net::provider::required_agent_len() => {
            // Pins describe complete installed Agent coverage; no connection
            // probe ran here. A running process or a single DNS rule alone
            // cannot establish that the remaining domains were configured.
            // `cloudcode-pa` is optional: both clients are switched to daily,
            // so only the remaining Agent names must be pinned.
            return (Tone::Ok, "Включён");
        }
        Some(count) if count > 0 => return (Tone::Warn, "Включён не полностью"),
        None => return (Tone::Warn, "Не удалось проверить системный список адресов"),
        _ => {}
    }
    match (rules, service_running) {
        (_, None) => (Tone::Warn, "Не удалось проверить фоновую службу"),
        (count, _) if count > 0 => (Tone::Warn, "Нужна проверка"),
        (_, Some(true)) => (Tone::Warn, "Нужна проверка"),
        _ => (Tone::Muted, "Выключен"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::detector::SystemComponentsStatus;
    use crate::core::patcher::BinaryState;
    use std::path::PathBuf;

    #[test]
    fn pi_mode_labels_separate_partial_state_from_unknown() {
        use crate::core::harness::HarnessState as Hs;
        assert!(pi_mode_display(Some(Hs::On)).1.contains("Включён"));
        assert!(pi_mode_display(Some(Hs::Off)).1.contains("Выключен"));
        assert!(
            pi_mode_display(Some(Hs::PartlyOn))
                .1
                .contains("Частично включён")
        );
        assert!(
            pi_mode_display(Some(Hs::Unknown))
                .1
                .contains("Нужна проверка")
        );
        assert!(pi_mode_display(None).1.contains("Не найдено"));
    }

    #[test]
    fn ide_display_status_reflects_patch_state() {
        let mut status = SystemComponentsStatus::default();
        assert_eq!(ide_display_status(&status), (Tone::Muted, "Не найдена"));

        status.ide_installations.push(PathBuf::from("/ide"));
        assert_eq!(ide_display_status(&status), (Tone::Ok, "Установлена"));

        status.ide_status = Some(BinaryState::Stock);
        assert_eq!(ide_display_status(&status), (Tone::Warn, "Не настроено"));

        status.ide_status = Some(BinaryState::Patched);
        assert_eq!(ide_display_status(&status), (Tone::Ok, "Настроено"));

        status
            .incomplete_ide_installations
            .push(PathBuf::from("/ide"));
        assert_eq!(
            ide_display_status(&status),
            (Tone::Warn, "Переустановите Antigravity IDE")
        );
    }

    #[test]
    fn service_row_says_whether_it_runs_and_what_it_did() {
        use crate::net::relay::ServiceStats;
        let stats = Some(ServiceStats {
            started_ms: 0,
            answered: 128,
        });
        let now = 1_000_000;
        assert_eq!(
            service_status(
                Some(true),
                Some(true),
                true,
                stats.clone(),
                Some((true, Some(now - 300_000))),
                now
            ),
            (
                Tone::Ok,
                "Работает · 128 ответов · VPN переключён 5 мин назад".into()
            )
        );
        assert_eq!(
            service_status(Some(true), None, true, None, Some((false, None)), now),
            (Tone::Ok, "Работает".into())
        );
        assert_eq!(
            service_status(Some(true), Some(false), true, stats.clone(), None, now),
            (Tone::Warn, "Работает (устаревшая версия — пункт 1)".into())
        );
        assert_eq!(
            service_status(Some(false), None, true, stats.clone(), None, now).0,
            Tone::Warn
        );
        assert_eq!(
            service_status(Some(false), None, false, stats, None, now),
            (Tone::Muted, "Выключена".into())
        );
        assert_eq!(
            service_status(None, None, true, None, None, now).0,
            Tone::Warn
        );
    }

    #[test]
    fn hosts_configuration_does_not_require_a_relay_or_mask_partial_pins() {
        let required = crate::net::provider::required_agent_len();
        let all = crate::net::provider::NRPT_AGENT.len();
        assert!(required < all, "one Agent name is optional");
        for service in [Some(true), Some(false), None] {
            for rules in [0, 1, 30] {
                for count in [required, all] {
                    assert_eq!(
                        network_status(rules, service, Some(count)),
                        (Tone::Ok, "Включён")
                    );
                }
                assert_eq!(
                    network_status(rules, service, Some(required - 1)),
                    (Tone::Warn, "Включён не полностью")
                );
                assert_eq!(
                    network_status(rules, service, Some(1)),
                    (Tone::Warn, "Включён не полностью")
                );
                assert_eq!(
                    network_status(rules, service, None).1,
                    "Не удалось проверить системный список адресов"
                );
            }
        }
        assert_eq!(
            network_status(0, Some(false), Some(0)),
            (Tone::Muted, "Выключен")
        );
        for (rules, service) in [(1, Some(true)), (0, Some(true)), (1, Some(false))] {
            assert_eq!(
                network_status(rules, service, Some(0)),
                (Tone::Warn, "Нужна проверка")
            );
        }
        assert_eq!(
            network_status(1, None, Some(0)).1,
            "Не удалось проверить фоновую службу"
        );
    }

    #[test]
    fn the_optional_alias_does_not_complete_the_mandatory_pins() {
        let names: Vec<_> = crate::net::provider::NRPT_AGENT.to_vec();
        let optional = crate::net::provider::NRPT_AGENT_OPTIONAL[0];
        let one_mandatory_missing = names.iter().copied().filter(|name| *name != names[2]);
        assert_eq!(required_agent_pins(one_mandatory_missing), names.len() - 2);
        assert_eq!(
            network_status(
                4,
                Some(true),
                Some(required_agent_pins(std::iter::once(optional).chain(
                    names.iter().copied().filter(|name| *name != names[2])
                )))
            ),
            (Tone::Warn, "Включён не полностью")
        );
        assert_eq!(
            required_agent_pins(names.iter().copied()),
            crate::net::provider::required_agent_len()
        );
    }
}

fn ide_display_status(status: &crate::core::detector::SystemComponentsStatus) -> Status {
    if !status.incomplete_ide_installations.is_empty() {
        (Tone::Warn, "Переустановите Antigravity IDE")
    } else if let Some(state) = status.ide_status {
        component_status(Some(state))
    } else if !status.ide_installations.is_empty() {
        (Tone::Ok, "Установлена")
    } else {
        (Tone::Muted, "Не найдена")
    }
}

fn pi_mode_display(status: Option<crate::core::harness::HarnessState>) -> Status {
    use crate::core::harness::HarnessState as Hs;
    match status {
        Some(Hs::On) => (Tone::Ok, "Включён"),
        Some(Hs::Off) => (Tone::Muted, "Выключен"),
        Some(Hs::PartlyOn) => (Tone::Warn, "Частично включён"),
        Some(Hs::Unknown) => (Tone::Warn, "Нужна проверка"),
        None => (Tone::Muted, "Не найдено"),
    }
}

fn component_status(status: Option<BinaryState>) -> Status {
    match status {
        Some(BinaryState::Patched) => (Tone::Ok, "Настроено"),
        Some(BinaryState::Stock) => (Tone::Warn, "Не настроено"),
        Some(BinaryState::PartiallyPatched | BinaryState::Unknown) => {
            (Tone::Warn, "Нужна проверка")
        }
        None => (Tone::Muted, "Не найдено"),
    }
}
