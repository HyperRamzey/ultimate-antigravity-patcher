use crate::core::clawgod;
use crate::core::detector::{
    FoundTarget, find_installation_targets, find_installations, find_targets_in_path,
    recover_installations, recover_targets_in_path,
};
use crate::core::harness::{self, HarnessState};
use crate::core::patcher::{PatchOutcome, patch_target, restore_target};
use crate::core::patchset;
use crate::core::promptmode::{self, PromptState};
use crate::core::v8_cache::clear_ide_v8_caches;
use crate::diagnostics::attempt::{AttemptOutcome, AttemptRecorder, Operation};
use crate::net::{NetworkSetup, SetupProgress, SetupStage, apply_dns_rules, remove_dns_rules};
use crate::system::env::{display_path, expand_env_vars};
use crate::ui::dashboard::{banner, print_dashboard};
use crate::ui::style::{self, Tone, mark, paint};
use crate::ui::terminal::{Progress, Steps, clear_screen, pause, prompt};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileSetupOutcome {
    // Cancellation, missing targets, or a failed application-close check.
    Stopped,
    // All targets were attempted; individual files may have failed.
    Completed(bool),
}

impl FileSetupOutcome {
    fn succeeded(self) -> bool {
        matches!(self, Self::Completed(true))
    }
}

fn continue_setup(outcome: FileSetupOutcome, next: impl FnOnce() -> bool) -> FileSetupOutcome {
    match outcome {
        FileSetupOutcome::Stopped => FileSetupOutcome::Stopped,
        FileSetupOutcome::Completed(ok) => {
            // Run the next stage even after partial failure, preserving that failure.
            FileSetupOutcome::Completed(next() && ok)
        }
    }
}

// A failed DNS/ranking update must leave the application's endpoint alone.
// Both full setup and DNS-only setup use this same ordering.
fn configure_connection_with<T>(
    network: impl FnOnce() -> Result<T, String>,
    endpoints: impl FnOnce() -> Result<(), String>,
) -> Result<T, String> {
    let setup = network()?;
    endpoints()?;
    Ok(setup)
}

#[cfg(test)]
mod setup_tests {
    use super::{FileSetupOutcome, configure_connection_with, continue_setup};

    #[test]
    fn cancelled_or_blocked_file_setup_skips_all_following_mutations() {
        let outcome = continue_setup(FileSetupOutcome::Stopped, || {
            panic!("Cancelled setup must not change endpoints")
        });
        let outcome = continue_setup(outcome, || {
            panic!("Cancelled setup must not configure DNS or install a service")
        });
        assert_eq!(outcome, FileSetupOutcome::Stopped);
        assert!(!outcome.succeeded());
    }

    #[test]
    fn partial_setup_runs_remaining_stages_in_order_and_keeps_every_failure() {
        for files_ok in [false, true] {
            for side_ok in [false, true] {
                for network_ok in [false, true] {
                    let stages = std::cell::RefCell::new(vec!["patch files and clear caches"]);
                    let outcome = continue_setup(FileSetupOutcome::Completed(files_ok), || {
                        configure_connection_with(
                            || {
                                stages.borrow_mut().push("configure DNS");
                                if network_ok {
                                    Ok(())
                                } else {
                                    Err("network".into())
                                }
                            },
                            || {
                                stages.borrow_mut().push("configure endpoints");
                                if side_ok {
                                    Ok(())
                                } else {
                                    Err("endpoint".into())
                                }
                            },
                        )
                        .is_ok()
                    });
                    let expected = if network_ok {
                        vec![
                            "patch files and clear caches",
                            "configure DNS",
                            "configure endpoints",
                        ]
                    } else {
                        vec!["patch files and clear caches", "configure DNS"]
                    };
                    assert_eq!(*stages.borrow(), expected);
                    assert_eq!(outcome.succeeded(), files_ok && side_ok && network_ok);
                }
            }
        }
    }

    #[test]
    fn missing_daily_route_keeps_endpoint_file_unchanged_and_creates_no_override() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        let cli_override = dir.path().join("cli_endpoint.json");
        let original = b"{\"jetski.cloudCodeUrl\":\"https://cloudcode-pa.googleapis.com\"}";
        std::fs::write(&settings, original).unwrap();
        let error = configure_connection_with(
            || {
                Err::<(), _>(
                    "Нет проверенного маршрута для daily-cloudcode-pa.googleapis.com".into(),
                )
            },
            || {
                std::fs::write(&settings, b"daily endpoint").unwrap();
                std::fs::write(&cli_override, b"new override").unwrap();
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.contains("daily-cloudcode"));
        assert_eq!(std::fs::read(settings).unwrap(), original);
        assert!(!cli_override.exists());
    }
}

fn print_error_details() {
    let log = crate::net::config::directory().join("network-events.log");
    println!(
        "  {}",
        paint(
            Tone::Muted,
            &format!("Журнал для поддержки: {}", log.display())
        )
    );
}

fn operation_error(message: &str, detail: &str) {
    print_problem(2, message, detail, None);
}

/// "✗ what failed", then the cause and what the user can do about it.
/// `advice: None` derives the advice from the cause.
fn print_problem(indent: usize, message: &str, cause: &str, advice: Option<&str>) {
    crate::net::relay::log_event(&format!("{message}: {cause}"));
    let pad = " ".repeat(indent);
    eprintln!("{pad}{} {message}", mark(Tone::Error));
    let readable = readable_cause(cause);
    if !readable.is_empty() {
        eprintln!("{pad}  {} {readable}", paint(Tone::Muted, "Причина:"));
    }
    #[cfg(target_os = "macos")]
    if cause.starts_with("Защита «Управление приложениями»") {
        print_app_management_hint();
        return;
    }
    if let Some(advice) = advice.or_else(|| advice_for(cause)) {
        eprintln!("{pad}  {} {advice}", paint(Tone::Accent, "Что сделать:"));
    }
}

/// The OS error text without its numeric code, which means nothing to users.
fn readable_cause(cause: &str) -> String {
    let mut text = cause.trim().to_owned();
    while let Some(start) = text.find(" (os error ") {
        let Some(length) = text[start..].find(')') else {
            break;
        };
        text.replace_range(start..start + length + 1, "");
    }
    text
}

const ADVICE_DIAGNOSTICS: &str =
    "сохраните диагностику (пункт 7) и приложите файл к обращению на GitHub.";

/// What to do about a failure, from its cause. `None` when the cause already
/// tells the user what to do.
#[cfg(windows)]
const HOSTS_DAMAGED_ADVICE: &str = "выберите пункт 1 ещё раз — повреждённый блок исправится автоматически. Если ошибка повторится, сделайте резервную копию C:\\Windows\\System32\\drivers\\etc\\hosts, откройте его в Блокноте от имени администратора, удалите строки с ANTIGRAVITY-BYPASS-RUSSIA и старые записи googleapis.com между ними, затем повторите.";
#[cfg(not(windows))]
const HOSTS_DAMAGED_ADVICE: &str = "выберите пункт 1 ещё раз — повреждённый блок исправится автоматически. Если ошибка повторится, сделайте резервную копию /etc/hosts, откройте его через sudo (например, sudo nano /etc/hosts), удалите строки с ANTIGRAVITY-BYPASS-RUSSIA и старые записи googleapis.com между ними, затем повторите.";

#[cfg(windows)]
const HOSTS_DENIED_ADVICE: &str = "файл C:\\Windows\\System32\\drivers\\etc\\hosts заблокирован защитой антивируса или атрибутом «только чтение». Отключите защиту файла hosts в антивирусе (или добавьте его в исключения) и повторите.";
#[cfg(not(windows))]
const HOSTS_DENIED_ADVICE: &str = "нет прав на запись в /etc/hosts. Запустите утилиту через sudo; если файл защищён (атрибут chattr +i или профиль безопасности), снимите защиту и повторите.";

fn advice_for(cause: &str) -> Option<&'static str> {
    let text = cause.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&[
        "закройте ",
        "укажите ",
        "проверьте ",
        "устраните ",
        "отключите ",
    ]) {
        return None;
    }
    Some(
        if has(&[
            "os error 32",
            "используется другим процессом",
            "being used by another process",
        ]) {
            "закройте Antigravity (приложение, IDE и CLI) и повторите."
        } else if has(&["повреждены границы блока hosts", "нет конца блока hosts"])
        {
            HOSTS_DAMAGED_ADVICE
        } else if has(&["hosts"])
            && (has(&[
                "os error 5)",
                "os error 13)",
                "отказано в доступе",
                "access is denied",
                "permission denied",
            ]))
        {
            HOSTS_DENIED_ADVICE
        } else if has(&[
            "os error 5)",
            "os error 13)",
            "отказано в доступе",
            "access is denied",
            "permission denied",
        ]) {
            "запустите утилиту от имени администратора. Если не помогло — изменения может блокировать антивирус: добавьте папку Antigravity в его исключения."
        } else if has(&["os error 123", "синтаксическая ошибка в имени"])
        {
            "путь указан с ошибкой. Скопируйте его из адресной строки Проводника и вставьте целиком."
        } else if has(&[
            "os error 2)",
            "os error 3)",
            "не удается найти",
            "no such file",
        ]) {
            "проверьте, что папка существует. Если Antigravity установлен в другом месте, укажите путь в пункте 4."
        } else if has(&["не поддерживается", "integrity"]) {
            "эта версия Antigravity пока не поддерживается. Скачайте свежую версию утилиты на странице релизов."
        } else if has(&["dns-провайдер обхода (doh) не ответил"]) {
            "DNS-провайдеры, через которые работает обход, недоступны из этой сети: обычно их блокирует интернет-провайдер, роутер или антивирус. Подключитесь к другой сети (например, к раздаче с телефона) или включите VPN и повторите."
        } else if has(&[
            "выход в интернет",
            "network is unreachable",
            "сеть недоступна",
        ]) {
            "проверьте подключение к интернету. Если включён VPN, временно отключите его и повторите."
        } else if has(&["порт 53"]) {
            "системный порт для адресов занят другой программой (VPN, AdGuard или DNS-фильтр). Закройте её и повторите."
        } else if has(&[
            "маршрут",
            "подходящих адресов",
            "timed out",
            "тайм-аут",
            "время ожидания",
        ]) {
            "серверы Google не ответили. Проверьте интернет, отключите VPN или прокси и повторите через минуту."
        } else {
            ADVICE_DIAGNOSTICS
        },
    )
}

#[cfg(test)]
mod problem_tests {
    use super::{ADVICE_DIAGNOSTICS, advice_for, readable_cause};

    #[test]
    fn os_codes_are_hidden_and_common_failures_get_advice() {
        assert_eq!(
            readable_cause("C:\\x: Отказано в доступе. (os error 5)"),
            "C:\\x: Отказано в доступе."
        );
        for (cause, expected) in [
            ("Отказано в доступе. (os error 5)", "администратора"),
            (
                "файл используется другим процессом (os error 32)",
                "закройте Antigravity",
            ),
            (
                "Синтаксическая ошибка в имени файла (os error 123)",
                "адресной строки",
            ),
            ("Не удается найти указанный файл. (os error 2)", "пункте 4"),
            (
                "Версия/сигнатура не поддерживается; файл не изменён",
                "свежую версию",
            ),
            ("Локальный UDP-порт 53 недоступен", "AdGuard"),
            (
                "Повреждены границы блока hosts; файл сохранён",
                "резервную копию",
            ),
            (
                "Атомарная замена hosts не удалась: Отказано в доступе.",
                if cfg!(windows) {
                    "drivers\\etc\\hosts"
                } else {
                    "/etc/hosts"
                },
            ),
            ("Нет проверенного маршрута для daily", "серверы Google"),
            (crate::net::rank::DOH_UNREACHABLE, "другой сети"),
        ] {
            assert!(advice_for(cause).unwrap().contains(expected), "{cause}");
        }
        // The cause already says what to do: no second instruction.
        assert_eq!(
            advice_for("Закройте Antigravity перед изменением файлов"),
            None
        );
        assert_eq!(advice_for("что-то неожиданное"), Some(ADVICE_DIAGNOSTICS));
    }
}

/// One line per file under its step. Files with nothing to change are not
/// listed: the user cannot act on them.
fn print_patch_result(
    t: &FoundTarget,
    result: Result<crate::core::patcher::PatchOutcome, String>,
) -> bool {
    use crate::core::patcher::PatchOutcome;
    let label = component_name(t.kind);
    match result {
        Ok(PatchOutcome::NotApplicable) => true,
        Ok(outcome) => {
            let status = match outcome {
                PatchOutcome::Restored | PatchOutcome::AlreadyStock => "возвращён к исходному",
                _ => "настроен",
            };
            println!(
                "      {} {label} {}",
                mark(Tone::Ok),
                paint(Tone::Muted, &format!("— {status}"))
            );
            true
        }
        Err(error) => {
            print_problem(
                6,
                &format!("{label}: файл не изменён"),
                &format!("{error} — {}", t.path.display()),
                None,
            );
            #[cfg(target_os = "macos")]
            if app_management_blocked(&t.path, &error)
                && !error.starts_with("Защита «Управление приложениями»")
            {
                print_app_management_hint();
            }
            false
        }
    }
}

/// macOS may refuse to open an app whose bundle files were changed. No trial
/// launch is made: the user decides and can undo the change with item 6.
#[cfg(target_os = "macos")]
fn app_bundle_changed(
    results: &[(
        FoundTarget,
        Result<crate::core::patcher::PatchOutcome, String>,
    )],
) -> bool {
    results.iter().any(|(target, result)| {
        matches!(result, Ok(crate::core::patcher::PatchOutcome::Changed(_)))
            && crate::system::macos_app::bundle(&target.path).is_some()
    })
}

/// Runs `action` on every file under one step and lists the results below it.
fn run_file_step(
    steps: &Steps,
    (running, done): (&str, &str),
    targets: Vec<FoundTarget>,
    action: fn(&FoundTarget) -> Result<crate::core::patcher::PatchOutcome, String>,
    mut attempt: Option<&mut AttemptRecorder>,
) -> bool {
    let progress = Progress::new();
    progress.stage(steps, running, done);
    let results: Vec<_> = targets
        .into_iter()
        .map(|target| {
            let result = action(&target);
            (target, result)
        })
        .collect();
    // Changed JS needs cache invalidation even when another file failed.
    let cache = clear_ide_v8_caches();
    progress.finish(results.iter().all(|(_, result)| result.is_ok()) && cache.is_ok());
    drop(progress);
    #[cfg(target_os = "macos")]
    let bundle_changed = app_bundle_changed(&results);
    let mut ok = true;
    for (target, result) in results {
        if let Err(error) = &result
            && let Some(recorder) = attempt.as_deref_mut()
        {
            recorder.record_error("patch_files", error, Some(target.kind), Some(&target.path));
        }
        ok &= print_patch_result(&target, result);
    }
    #[cfg(target_os = "macos")]
    if bundle_changed {
        println!(
            "      {}",
            paint(
                Tone::Muted,
                "Если macOS сообщит, что Antigravity «повреждено» и его нельзя открыть, выберите пункт 6 — исходные файлы вернутся."
            )
        );
    }
    if let Err(error) = cache {
        if let Some(recorder) = attempt {
            recorder.record_error("clear_cache", &error, None, None);
        }
        print_problem(6, "Не удалось очистить кэш Antigravity", &error, None);
        ok = false;
    }
    ok
}

#[cfg(target_os = "macos")]
fn print_app_management_hint() {
    let app = crate::system::macos_shutdown::launching_app_name().map_or_else(
        || "приложение, из которого запустили утилиту (Терминал, iTerm или другое)".into(),
        |name| format!("«{name}»"),
    );
    for line in [
        "Закройте Antigravity.",
        "Откройте Системные настройки → Конфиденциальность и безопасность → Управление приложениями.",
        &format!("Включите {app}, полностью закройте его (⌘Q) и запустите утилиту снова."),
    ] {
        eprintln!("        {}", paint(Tone::Warn, line));
    }
}

/// App Management denies writes inside signed bundles with EPERM, even to root;
/// a missing Unix permission is EACCES (os error 13) and needs no such hint.
#[cfg(any(target_os = "macos", test))]
fn app_management_blocked(path: &Path, error: &str) -> bool {
    error.contains("(os error 1)")
        && path
            .ancestors()
            .any(|dir| dir.extension().is_some_and(|ext| ext == "app"))
}

#[cfg(test)]
mod app_management_tests {
    use super::app_management_blocked;
    use std::path::Path;

    #[test]
    fn only_eperm_inside_an_app_bundle_explains_app_management() {
        let bundled =
            Path::new("/Applications/Antigravity.app/Contents/Resources/bin/language_server");
        let eperm = "Operation not permitted (os error 1) at path \"/Applications/Antigravity.app/Contents/Resources/bin/.tmpvbl0fy\"";
        assert!(app_management_blocked(bundled, eperm));
        assert!(!app_management_blocked(
            bundled,
            "Permission denied (os error 13)"
        ));
        assert!(!app_management_blocked(
            bundled,
            "Version not supported (os error 10)"
        ));
        assert!(!app_management_blocked(
            Path::new("/usr/local/bin/agy"),
            eperm
        ));
    }
}
fn patch_root(root: &Path, attempt: &mut AttemptRecorder) -> bool {
    if let Err(error) = recover_targets_in_path(root) {
        attempt.record_error("recover", &error, None, Some(root));
        operation_error("Не удалось восстановить прерванную запись", &error);
        return false;
    }
    let targets = find_targets_in_path(root);
    if targets.is_empty() {
        attempt.record_reason("discover", "no_targets");
        print_problem(
            2,
            "Файлы Antigravity не найдены",
            &format!("в папке {} нет файлов Antigravity", display_path(root)),
            Some("проверьте путь к установке."),
        );
        return false;
    }
    patch_targets(targets, &Steps::unnumbered(), Some(attempt)).succeeded()
}

const FILES_STEP: (&str, &str) = ("Настраиваем файлы Antigravity", "Файлы Antigravity");

fn patch_targets(
    targets: Vec<FoundTarget>,
    steps: &Steps,
    mut attempt: Option<&mut AttemptRecorder>,
) -> FileSetupOutcome {
    let paths: Vec<_> = targets.iter().map(|target| target.path.clone()).collect();
    if !ensure_application_closed(&paths, "настроить файлы", attempt.as_deref_mut()) {
        return FileSetupOutcome::Stopped;
    }
    FileSetupOutcome::Completed(run_file_step(
        steps,
        FILES_STEP,
        targets,
        patch_target,
        attempt,
    ))
}
fn apply_endpoints() -> Result<(), String> {
    let mut errors = Vec::new();
    for note in crate::core::endpoint::apply_all() {
        match note {
            Ok(msg) => crate::net::relay::log_event(&msg),
            Err(e) => {
                errors.push(e);
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupStatus {
    Complete,
    Limited,
    Failed,
}

impl SetupStatus {
    fn succeeded(self) -> bool {
        self != Self::Failed
    }
}

/// What the final screen tells the user besides the verdict.
#[derive(Default)]
struct Summary {
    next: Option<&'static str>,
    notes: Vec<String>,
}

fn stage_titles(stage: SetupStage) -> (&'static str, &'static str) {
    match stage {
        SetupStage::Connection => (
            "Проверяем связь с серверами Google",
            "Связь с серверами Google",
        ),
        SetupStage::Service => ("Запускаем фоновую службу", "Фоновая служба"),
        SetupStage::Saving => ("Сохраняем настройки системы", "Настройки системы"),
    }
}

fn configure_network(steps: &Steps) -> Result<NetworkSetup, String> {
    let progress = Progress::new();
    let result = apply_dns_rules(&mut |event| {
        let message = match event {
            SetupProgress::Stage(stage) => {
                let (running, done) = stage_titles(stage);
                progress.stage(steps, running, done);
                running
            }
            SetupProgress::Working(message) => {
                progress.working(message);
                message
            }
            SetupProgress::Detail(message) => {
                progress.detail(message);
                message
            }
        };
        crate::net::relay::log_event(message);
    });
    progress.finish(result.is_ok());
    result
}

fn apply_connection(
    steps: &Steps,
    summary: &mut Summary,
    attempt: &mut AttemptRecorder,
) -> SetupStatus {
    let mut failed_step = "network";
    let result = configure_connection_with(
        || configure_network(steps),
        || {
            failed_step = "endpoints";
            apply_endpoints()
        },
    );
    match result {
        Ok(setup) => network_result(&setup, summary),
        Err(error) => {
            attempt.record_error(failed_step, &error, None, None);
            operation_error("Подключение не настроено", &error);
            SetupStatus::Failed
        }
    }
}
fn patch_installations(steps: &Steps, attempt: &mut AttemptRecorder) -> FileSetupOutcome {
    if let Err(error) = recover_installations() {
        attempt.record_error("recover", &error, None, None);
        operation_error("Не удалось восстановить прерванную запись", &error);
        return FileSetupOutcome::Stopped;
    }
    let installs = find_installations();
    if installs.is_empty() {
        attempt.record_reason("discover", "no_installations");
        print_problem(
            2,
            "Antigravity не найден",
            "утилита не нашла установку в стандартных папках",
            Some("если Antigravity установлен, укажите путь к нему в пункте 4."),
        );
        return FileSetupOutcome::Stopped;
    }
    let targets = find_installation_targets(&installs);
    if targets.is_empty() {
        attempt.record_reason("discover", "no_targets");
        print_problem(
            2,
            "Файлы Antigravity не найдены",
            "в найденных папках нет файлов, которые нужно настроить",
            Some("укажите путь к установке Antigravity в пункте 4."),
        );
        return FileSetupOutcome::Stopped;
    }
    patch_targets(targets, steps, Some(attempt))
}
fn show_result(ok: bool) {
    if ok {
        println!(
            "\n  {} Перезапустите Antigravity, чтобы изменения вступили в силу.",
            style::status(Tone::Ok, "Готово.")
        );
    } else {
        eprintln!(
            "\n  {} Причина и что сделать — в строках с ✗ выше.",
            style::status(Tone::Error, "Не всё получилось.")
        );
        print_error_details();
    }
}

/// Network facts become notes in plain words; technical details go to the log.
fn network_result(setup: &NetworkSetup, summary: &mut Summary) -> SetupStatus {
    crate::net::relay::log_event(&setup.message);
    if setup.system_routes {
        crate::net::relay::log_event("Используются системные маршруты Windows");
    }
    if !setup.local_relay_running && !setup.hosts_fallback {
        summary.notes.push(
            "Фоновая служба не запустилась, поэтому используются запасные серверы адресов. \
             Если Antigravity будет работать с перебоями, включите обход ещё раз."
                .into(),
        );
    }
    if setup.primary_skipped {
        summary.notes.push(
            "Основной сервер Antigravity недоступен из вашей сети, поэтому Antigravity \
             переключён на резервный сервер Google. Так и должно быть."
                .into(),
        );
        for hint in crate::core::endpoint::primary_skip_hints() {
            crate::net::relay::log_event(&hint);
            summary.notes.push(hint);
        }
    }
    if setup.hosts_write_blocked {
        summary.notes.push(
            "Файл C:\\Windows\\System32\\drivers\\etc\\hosts защищён от записи (антивирус или права). \
             Обход работает через системный DNS (NRPT); при включении VPN может понадобиться добавить hosts в исключения антивируса."
                .into(),
        );
    }
    if setup.browser_dns_confirmed {
        summary.notes.push(BROWSER_MAY_NEED_DOH_OFF.into());
        if setup.hosts_write_blocked {
            SetupStatus::Limited
        } else {
            SetupStatus::Complete
        }
    } else {
        summary.notes.push(BROWSER_UNCHECKED.into());
        SetupStatus::Limited
    }
}

const BROWSER_UNCHECKED: &str =
    "Веб-версии Gemini и AI Studio могут не работать. На Antigravity это не влияет.";

const BROWSER_MAY_NEED_DOH_OFF: &str = "Веб-версии Gemini и AI Studio могут не работать, если в браузере включён «Безопасный DNS» (DoH); приложение Gemini Desktop не поддерживается.";

#[cfg(windows)]
const BROWSER_VPN: &str = "Веб-версии Gemini и AI Studio могут не работать: во время настройки был \
     включён VPN. Если они не открываются в браузере, отключите VPN и включите обход ещё раз. \
     На Antigravity это не влияет.";

#[cfg(windows)]
const BROWSER_FOLLOWS_VPN: &str = "Пока включён VPN, веб-версии Gemini и AI Studio открываются через него. Когда вы \
     отключите VPN, утилита сама включит для них обход, перезапускать её не нужно. \
     На Antigravity это не влияет.";

#[cfg(windows)]
fn apply_connection_and_launch(
    steps: &Steps,
    summary: &mut Summary,
    attempt: &mut AttemptRecorder,
) -> SetupStatus {
    use crate::net::windows_connect;
    use crate::system::windows_connect_launch::{
        DesktopLaunch, launch_desktop, remove_retired_browser_profile,
    };

    remove_retired_browser_profile();
    let mut failed_step = "network";
    let setup = configure_connection_with(
        || configure_network(steps),
        || {
            failed_step = "endpoints";
            apply_endpoints()
        },
    );
    let browser_dns = setup
        .as_ref()
        .is_ok_and(|setup| setup.browser_dns_confirmed);
    let vpn = windows_connect::vpn_present();
    let try_app = setup.is_ok() || windows_connect::fallback_available();
    match &setup {
        Ok(setup) => {
            network_result(setup, summary);
        }
        Err(error) if try_app => {
            attempt.record_error(failed_step, error, None, None);
            crate::net::relay::log_event(&format!("Настройка DNS: {error}"));
            summary.notes.push(
                "Обычная настройка не удалась из-за VPN, поэтому используется резервный канал."
                    .into(),
            );
        }
        Err(error) => {
            attempt.record_error(failed_step, error, None, None);
            operation_error("Подключение не настроено", error);
            return SetupStatus::Failed;
        }
    };
    // The VPN blocked the local DNS service: the service itself moves the web
    // versions to the bypass once the VPN is off (net::web_rules).
    let follows_vpn = vpn && setup.as_ref().is_ok_and(|setup| !setup.local_relay_running);
    if !browser_dns && vpn {
        // With a VPN the reason is known: say it instead of the generic note.
        summary.notes.retain(|note| note != BROWSER_UNCHECKED);
        summary.notes.push(
            if follows_vpn {
                BROWSER_FOLLOWS_VPN
            } else {
                BROWSER_VPN
            }
            .into(),
        );
    }
    let progress = Progress::new();
    progress.stage(steps, "Запускаем Antigravity", "Antigravity запущен");
    let antigravity_ok = if try_app {
        match launch_desktop() {
            Ok(DesktopLaunch::Started | DesktopLaunch::AlreadyRunning) => {
                summary.next = Some(
                    "Antigravity открыт. Войдите в аккаунт Google и отправьте короткий запрос, чтобы проверить работу.",
                );
                true
            }
            Ok(DesktopLaunch::NotInstalled) => {
                if let Err(error) = &setup {
                    progress.finish(false);
                    drop(progress);
                    operation_error("Для резервного канала нужен Antigravity App или IDE", error);
                    return SetupStatus::Failed;
                }
                true
            }
            Ok(DesktopLaunch::ElevatedSession(reason)) | Err(reason) => {
                crate::net::relay::log_event(&format!("Запуск CONNECT не выполнен: {reason}"));
                summary.notes.push(format!(
                    "Не удалось запустить Antigravity через резервный канал: {reason}"
                ));
                false
            }
        }
    } else {
        false
    };
    progress.finish(antigravity_ok);
    drop(progress);
    let hosts_blocked = setup.as_ref().is_ok_and(|setup| setup.hosts_write_blocked);
    if setup.is_ok() && antigravity_ok && !hosts_blocked && (browser_dns || follows_vpn) {
        SetupStatus::Complete
    } else if setup.is_ok() || antigravity_ok {
        SetupStatus::Limited
    } else {
        SetupStatus::Failed
    }
}

/// The verdict titles of one operation: complete, limited, failed.
type Verdicts = (&'static str, &'static str, &'static str);

const UNLOCK_VERDICTS: Verdicts = (
    "Готово — обход включён",
    "Обход включён, но есть замечания",
    "Обход не включён",
);

fn finish_setup(status: SetupStatus, started: Instant, verdicts: Verdicts, summary: &Summary) {
    let (tone, title) = match status {
        SetupStatus::Complete => (Tone::Ok, verdicts.0),
        SetupStatus::Limited => (Tone::Warn, verdicts.1),
        SetupStatus::Failed => (Tone::Error, verdicts.2),
    };
    let seconds = started.elapsed().as_secs();
    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
    let headline = style::bold(&style::status(tone, title));
    let padding =
        style::width().saturating_sub(style::visible_width(&headline) + time.chars().count());
    println!("\n{}", style::rule());
    println!(
        "  {headline}{}{}",
        " ".repeat(padding),
        paint(Tone::Muted, &time)
    );
    println!("{}", style::rule());
    match (status, summary.next) {
        (SetupStatus::Failed, _) => {
            println!("  Причина и что сделать — в строке с ✗ выше.");
        }
        (_, next) => println!(
            "  {} {}",
            paint(Tone::Accent, "Что дальше:"),
            next.unwrap_or("перезапустите Antigravity и войдите в аккаунт Google.")
        ),
    }
    if !summary.notes.is_empty() {
        println!("\n  Обратите внимание:");
        for note in &summary.notes {
            println!("    {} {note}", style::BULLET);
        }
    }
    if status != SetupStatus::Complete {
        println!();
        print_error_details();
    }
}

pub fn handle_unlock_all() -> bool {
    let started = Instant::now();
    let mut attempt = AttemptRecorder::start(Operation::Unlock);
    clear_screen();
    banner();
    style::screen_title("ВКЛЮЧЕНИЕ ОБХОДА");
    let mut summary = Summary::default();
    if !check_vpn_before_setup(&mut attempt) {
        attempt.finish(AttemptOutcome::Failed);
        finish_setup(SetupStatus::Failed, started, UNLOCK_VERDICTS, &summary);
        pause();
        return false;
    }
    #[cfg(windows)]
    let launch = crate::system::env::args().nth(1).is_none();
    #[cfg(not(windows))]
    let launch = false;
    let steps = Steps::new(if launch { 5 } else { 4 });
    let mut status = SetupStatus::Failed;
    let files_outcome = patch_installations(&steps, &mut attempt);
    let outcome = continue_setup(files_outcome, || {
        #[cfg(windows)]
        if launch {
            status = apply_connection_and_launch(&steps, &mut summary, &mut attempt);
            return status.succeeded();
        }
        status = apply_connection(&steps, &mut summary, &mut attempt);
        status.succeeded()
    });
    let ok = outcome.succeeded();
    if !ok && status.succeeded() {
        status = SetupStatus::Limited;
        summary.notes.insert(
            0,
            "Не все файлы Antigravity удалось настроить — подробности выше.".into(),
        );
    }
    let attempt_outcome = if files_outcome == FileSetupOutcome::Stopped {
        AttemptOutcome::Stopped
    } else {
        match status {
            SetupStatus::Complete => AttemptOutcome::Complete,
            SetupStatus::Limited => AttemptOutcome::Limited,
            SetupStatus::Failed => AttemptOutcome::Failed,
        }
    };
    attempt.finish(attempt_outcome);
    finish_setup(status, started, UNLOCK_VERDICTS, &summary);
    pause();
    ok
}
pub fn handle_patch_files_only() -> bool {
    let mut attempt = AttemptRecorder::start(Operation::PatchFiles);
    let ok = if let Some(path) = crate::system::env::args().nth(2) {
        patch_root(&expand_env_vars(&path), &mut attempt)
    } else {
        patch_installations(&Steps::unnumbered(), &mut attempt).succeeded()
    };
    attempt.finish(if ok {
        AttemptOutcome::Complete
    } else {
        AttemptOutcome::Failed
    });
    show_result(ok);
    pause();
    ok
}
pub fn handle_dns_only() -> bool {
    const VERDICTS: Verdicts = (
        "Готово — подключение настроено",
        "Подключение настроено, но есть замечания",
        "Подключение не настроено",
    );
    let started = Instant::now();
    let mut attempt = AttemptRecorder::start(Operation::Dns);
    let mut summary = Summary::default();
    if !check_vpn_before_setup(&mut attempt) {
        attempt.finish(AttemptOutcome::Failed);
        finish_setup(SetupStatus::Failed, started, VERDICTS, &summary);
        pause();
        return false;
    }
    summary.next = Some("перезапустите Antigravity, чтобы он подхватил новые настройки.");
    let status = apply_connection(&Steps::new(3), &mut summary, &mut attempt);
    attempt.finish(match status {
        SetupStatus::Complete => AttemptOutcome::Complete,
        SetupStatus::Limited => AttemptOutcome::Limited,
        SetupStatus::Failed => AttemptOutcome::Failed,
    });
    finish_setup(status, started, VERDICTS, &summary);
    pause();
    status.succeeded()
}

/// Pi-режим: сокращает служебную обвязку агента в бинарях IDE и CLI.
/// Обход региона и сетевая часть не затрагиваются; полный откат — пункт [6].
pub fn handle_pi_mode(enable: bool) -> bool {
    clear_screen();
    banner();
    println!(
        "  {}\n",
        if enable {
            "ВКЛЮЧЕНИЕ PI-РЕЖИМА"
        } else {
            "ОТКЛЮЧЕНИЕ PI-РЕЖИМА"
        }
    );
    if enable {
        println!("  Сводим директивы обвязки агента к минимуму в духе pi.");
        println!("  Размер файлов не меняется; обход региона остаётся включённым.\n");
    } else {
        println!("  Возвращаем директивы обвязки к исходным байтам из backup.");
        println!("  Обход региона остаётся включённым.\n");
    }
    let ok = pi_mode_apply(enable);
    show_result(ok);
    pause();
    ok
}

fn pi_mode_roots() -> Option<Vec<std::path::PathBuf>> {
    if let Some(path) = crate::system::env::args().nth(2) {
        let root = expand_env_vars(&path);
        if let Err(error) = recover_targets_in_path(&root) {
            operation_error("Не удалось восстановить прерванную запись", &error);
            return None;
        }
        return Some(vec![root]);
    }
    if let Err(error) = recover_installations() {
        operation_error("Не удалось восстановить прерванную запись", &error);
        return None;
    }
    Some(find_installations())
}

/// Цели, в которых включён режим полного промпта. Точечные директивы обвязки
/// с ним несовместимы, поэтому `[8]`/`[9]` не должны менять такие файлы.
fn targets_in_prompt_mode(targets: &[FoundTarget]) -> Vec<&FoundTarget> {
    targets
        .iter()
        .filter(|target| {
            std::fs::read(&target.path)
                .is_ok_and(|data| promptmode::state_for_data(&data).prompt().is_some())
        })
        .collect()
}

fn pi_mode_apply(enable: bool) -> bool {
    let roots = match pi_mode_roots() {
        Some(roots) => roots,
        None => return false,
    };
    let targets: Vec<FoundTarget> = roots
        .iter()
        .flat_map(|root| find_targets_in_path(root))
        .filter(|t| harness::is_supported_target(t.kind))
        .collect();
    if targets.is_empty() {
        eprintln!(
            "  \x1b[31m✗\x1b[0m Нет целей, поддерживающих Pi-режим (языковой сервер или agy)."
        );
        return false;
    }
    let blocked = targets_in_prompt_mode(&targets);
    if !blocked.is_empty() {
        for target in &blocked {
            println!(
                "  \x1b[33m–\x1b[0m {}: включён режим промпта — сначала выключите его на экране 10",
                target_label(target)
            );
        }
        return false;
    }
    let paths: Vec<_> = targets.iter().map(|t| t.path.clone()).collect();
    let action = if enable {
        "включению Pi-режима"
    } else {
        "отключению Pi-режима"
    };
    if !ensure_application_closed(&paths, action, None) {
        return false;
    }
    let mut ok = true;
    for target in &targets {
        let result = if enable {
            harness::apply_target(target)
        } else {
            restore_pi_mode(target)
        };
        ok &= print_harness_result(target, result, enable);
    }
    ok
}

/// Pi-mode rollback restores the whole file and retires the shared journal, so
/// independently selected clawgod items are planned again from the restored
/// bytes. Turning Pi off must not silently drop them.
fn restore_pi_mode(target: &FoundTarget) -> Result<PatchOutcome, String> {
    let names = if clawgod::is_supported_target(target.kind) {
        std::fs::read(&target.path)
            .map(|data| clawgod::patched_names(&data))
            .unwrap_or_default()
    } else {
        Default::default()
    };
    let outcome = harness::restore_target(target)?;
    if !names.is_empty() {
        clawgod::reapply(target, &names)?;
    }
    Ok(outcome)
}

fn print_harness_result(
    target: &FoundTarget,
    result: Result<PatchOutcome, String>,
    enable: bool,
) -> bool {
    let label = target_label(target);
    match result {
        Ok(PatchOutcome::NotApplicable) => {
            println!("  \x1b[90m– {label}: не поддерживает Pi-режим\x1b[0m");
            true
        }
        Ok(PatchOutcome::Changed(count)) => {
            let verb = if enable {
                "директив обвязки сокращено"
            } else {
                "участков обвязки восстановлено"
            };
            println!("  \x1b[92m✓\x1b[0m {label}: {count} {verb}");
            true
        }
        Ok(PatchOutcome::AlreadyPatched) => {
            println!(
                "  \x1b[92m✓\x1b[0m {label}: {}",
                harness::state_label(HarnessState::On)
            );
            true
        }
        Ok(PatchOutcome::Restored | PatchOutcome::AlreadyStock) => {
            println!(
                "  \x1b[92m✓\x1b[0m {label}: {}",
                harness::state_label(HarnessState::Off)
            );
            true
        }
        Err(error) => {
            operation_error(
                &format!("{label}: Pi-режим не изменён"),
                &format!("{} ({}): {error}", target.name, target.path.display()),
            );
            false
        }
    }
}

fn check_vpn_before_setup(attempt: &mut AttemptRecorder) -> bool {
    #[cfg(windows)]
    let vpn_active = crate::net::windows_connect::vpn_present();
    #[cfg(not(windows))]
    let vpn_active = crate::net::egress::detect().is_some_and(|egress| egress.vpn_active);
    if vpn_active {
        println!(
            "  {} Включён VPN. Он может помешать настройке.",
            mark(Tone::Warn)
        );
        println!("    Если VPN сейчас не нужен, лучше временно его отключить.\n");
    }
    match crate::net::preflight() {
        Ok(()) => true,
        Err(message) => {
            attempt.record_error("preflight", &message, None, None);
            crate::net::relay::log_event(&message);
            print_problem(2, "Включение обхода приостановлено", &message, None);
            false
        }
    }
}
/// Экран точечных патчей: пользователь отмечает желаемое состояние файлов.
/// Отмеченное применяется целиком, снятое возвращается к исходным байтам из
/// backup. Гейт региона и директивы обвязки пересобираются из одного эталона,
/// поэтому порядок отмеченных пунктов не влияет на результат.
pub fn handle_patch_selection() -> bool {
    let targets = patchset::selectable_targets();
    if targets.is_empty() {
        eprintln!("  \x1b[31m✗\x1b[0m Нет целей для точечных патчей.");
        pause();
        return false;
    }
    let mut items = patchset::inventory(&targets);
    let mut selection = patchset::current_selection(&targets);
    let mut ok = true;
    loop {
        clear_screen();
        banner();
        println!("  ПАТЧИ ПРОМПТА\n");
        println!("  Отмеченное = состояние файлов после применения.");
        println!("  Снятый пункт возвращается к исходным байтам из backup.");
        println!("  Агентский промпт (pi или clawgod) и root-пресет (Argon, Carbon,");
        println!("  Neon, Hydrogen) складываются: root-пресет идёт следом за агентом,");
        println!("  повторы строк убираются. Полная замена промпта снимает точечные");
        println!("  пункты: их участки стираются.\n");
        for (index, item) in items.iter().enumerate() {
            let state = item.state();
            let blocked = blocked_by_prompt(&selection, &item.id);
            let mark = if selection_contains(&selection, &item.id) {
                "\x1b[92m[✓]\x1b[0m"
            } else {
                "\x1b[90m[ ]\x1b[0m"
            };
            let note = if blocked {
                format!(
                    "\x1b[90mнедоступно вместе с промптом {}\x1b[0m",
                    selection.prompt.title()
                )
            } else if state == patchset::ItemState::Absent {
                "\x1b[90mнет в этой версии\x1b[0m".to_string()
            } else {
                format!(
                    "\x1b[90mв файлах: {} ({} из {})\x1b[0m",
                    patchset::state_label(state),
                    item.on,
                    item.available
                )
            };
            let number = if blocked {
                format!("\x1b[90m[{}]\x1b[0m", index + 1)
            } else {
                format!("\x1b[96m[{}]\x1b[0m", index + 1)
            };
            let title = if blocked {
                format!("\x1b[90m{:<24}\x1b[0m", item.title)
            } else {
                format!("{:<24}", item.title)
            };
            println!("  {} {} {} {}", number, mark, title, note);
            println!("      \x1b[90m{}\x1b[0m", item.effect);
        }
        println!(
            "\n  \x1b[92m[a]\x1b[0m включить все точечные   \x1b[91m[n]\x1b[0m снять все   \x1b[96m[v]\x1b[0m окно промпта   \x1b[96m[p]\x1b[0m просмотр изменений   \x1b[96m[s]\x1b[0m применить   \x1b[90m[0]\x1b[0m назад\n"
        );
        let answer = prompt("Действие: ").trim().to_lowercase();
        match answer.as_str() {
            "" | "0" => return ok,
            "a" => selection = full_selection(&items),
            "n" => selection = patchset::Selection::default(),
            "v" => {
                crate::ui::promptview::show(&targets, &mut selection);
                items = patchset::inventory(&targets);
            }
            "p" => show_change_preview(&targets, &items, &selection),
            "s" => {
                ok = apply_selection(&targets, &mut items, &selection);
                selection = patchset::current_selection(&targets);
            }
            other => match other.parse::<usize>() {
                Ok(number) if (1..=items.len()).contains(&number) => {
                    let item = &items[number - 1];
                    if blocked_by_prompt(&selection, &item.id) {
                        println!(
                            "  Недоступно: выбран «{}». Снимите режим, чтобы менять точечные пункты.",
                            selection.prompt.title()
                        );
                        pause();
                    } else if item.state() == patchset::ItemState::Absent {
                        println!("  Такой участок в установленной версии не найден.");
                        pause();
                    } else {
                        toggle_selection(&mut selection, &item.id);
                    }
                }
                _ => {
                    println!(
                        "  Нужно число от 1 до {}, либо a, n, p, s или 0.",
                        items.len()
                    );
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            },
        }
    }
}

/// Экран предварительного просмотра: что именно изменится в пунктах и файлах,
/// если применить текущий набор. Ничего не пишет — пересборка считается в
/// памяти по тем же правилам, что и применение, поэтому показанное совпадает с
/// результатом.
fn show_change_preview(
    targets: &[FoundTarget],
    items: &[patchset::Item],
    selection: &patchset::Selection,
) {
    let applied = patchset::current_selection(targets);
    clear_screen();
    banner();
    style::screen_title("ПРОСМОТР ИЗМЕНЕНИЙ: ПРОМПТ И ПАТЧИ");
    println!("  План применения. Файлы не меняются, пока не выбран пункт [s].\n");
    println!(
        "  {} {}",
        paint(Tone::Accent, "Режим полного промпта:"),
        promptmode::state_label(PromptState::from_prompt(selection.prompt))
    );
    if !selection.prompt.is_off() {
        println!(
            "  {}",
            paint(
                Tone::Muted,
                "режим заменяет пять поведенческих шаблонов; второй режим той же семьи заменяет первый, а точечные пункты снимаются"
            )
        );
    }
    println!();
    style::screen_title("ПУНКТЫ");
    for item in items {
        if item.state() == patchset::ItemState::Absent {
            continue;
        }
        let change = change_kind(
            selection_contains(&applied, &item.id),
            selection_contains(selection, &item.id),
        );
        println!(
            "  {} {:<28} {}",
            style::mark(change.tone()),
            item.title,
            paint(change.tone(), change.label())
        );
    }
    println!();
    style::screen_title("ФАЙЛЫ");
    for target in targets {
        println!(
            "  {} {}",
            paint(Tone::Accent, target_label(target)),
            paint(Tone::Muted, &display_path(&target.path))
        );
        let before = match std::fs::read(&target.path) {
            Ok(before) => before,
            Err(error) => {
                println!("    {} {error}", paint(Tone::Error, "не читается:"));
                continue;
            }
        };
        let rebuilt = match patchset::rebuild(target, &before, selection) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                println!("    {} {error}", paint(Tone::Error, "не будет применено:"));
                continue;
            }
        };
        if rebuilt.data == before {
            println!("    {}", paint(Tone::Muted, "без изменений"));
            continue;
        }
        let delta = rebuilt.data.len() as i64 - before.len() as i64;
        println!(
            "    {} → {} байт ({}{})",
            grouped(before.len()),
            grouped(rebuilt.data.len()),
            if delta < 0 { "−" } else { "+" },
            grouped(delta.unsigned_abs() as usize)
        );
        if delta > 0 {
            println!(
                "    {}",
                paint(
                    Tone::Accent,
                    "текст режима переносится в хвост файла: запись ресурса получает новый адрес и длину"
                )
            );
        }
        if delta < 0 {
            println!(
                "    {}",
                paint(Tone::Warn, "файл короче исходного: проверьте выбор")
            );
        }
        let ranges = patchset::diff_ranges(&before, &rebuilt.data);
        println!(
            "    изменяется {} {}",
            ranges.len(),
            style::plural(ranges.len() as u64, ["диапазон", "диапазона", "диапазонов"])
        );
        for (start, end) in ranges.iter().take(12) {
            println!(
                "      {} ({})",
                paint(Tone::Muted, &format!("{start:#010x}..{end:#010x}")),
                style::plural((end - start) as u64, ["байт", "байта", "байт"])
            );
        }
        if ranges.len() > 12 {
            println!(
                "      {}",
                paint(Tone::Muted, &format!("… ещё {}", ranges.len() - 12))
            );
        }
    }
    pause();
}

/// Что произойдёт с пунктом при применении выбранного набора.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    Enable,
    Disable,
    KeepOn,
    KeepOff,
}

impl ChangeKind {
    fn tone(self) -> Tone {
        match self {
            ChangeKind::Enable => Tone::Ok,
            ChangeKind::Disable => Tone::Warn,
            ChangeKind::KeepOn | ChangeKind::KeepOff => Tone::Muted,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ChangeKind::Enable => "включается",
            ChangeKind::Disable => "снимается",
            ChangeKind::KeepOn => "без изменений: включён",
            ChangeKind::KeepOff => "без изменений: выключен",
        }
    }
}

/// Сравнение текущего и выбранного состояния одного пункта.
fn change_kind(now: bool, next: bool) -> ChangeKind {
    match (now, next) {
        (false, true) => ChangeKind::Enable,
        (true, false) => ChangeKind::Disable,
        (true, true) => ChangeKind::KeepOn,
        (false, false) => ChangeKind::KeepOff,
    }
}

/// Число с разделителями разрядов: 1249709 → 1 249 709.
fn grouped(value: usize) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (at, digit) in digits.char_indices() {
        if at > 0 && (len - at).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

/// Точечные пункты недоступны, пока выбран режим полного промпта: включение
/// режима снимает их, поэтому менять их при выбранном режиме бессмысленно.
/// Гейт региона и второй режим остаются доступны — второй режим заменяет первый.
fn blocked_by_prompt(selection: &patchset::Selection, id: &patchset::ItemId) -> bool {
    !selection.prompt.is_off()
        && matches!(id, patchset::ItemId::Pi(_) | patchset::ItemId::Clawgod(_))
}

fn selection_contains(selection: &patchset::Selection, id: &patchset::ItemId) -> bool {
    match id {
        patchset::ItemId::Region => selection.region,
        patchset::ItemId::Prompt(mode) => selection.prompt.has(*mode),
        patchset::ItemId::Pi(name) => selection.pi.contains(name),
        patchset::ItemId::Clawgod(name) => selection.clawgod.contains(name),
    }
}

fn toggle_selection(selection: &mut patchset::Selection, id: &patchset::ItemId) {
    match id {
        patchset::ItemId::Region => selection.region = !selection.region,
        patchset::ItemId::Prompt(mode) => {
            // Семьи складываются: снятие агентского режима оставляет root-пресет.
            selection.prompt = selection.prompt.toggle(*mode);
            // Полная замена промпта и точечные директивы взаимоисключающие.
            if !selection.prompt.is_off() {
                selection.pi.clear();
                selection.clawgod.clear();
            }
        }
        patchset::ItemId::Pi(name) => {
            if !selection.pi.remove(name) {
                selection.pi.insert(name);
                selection.prompt = patchset::Prompt::OFF;
            }
        }
        patchset::ItemId::Clawgod(name) => {
            if !selection.clawgod.remove(name) {
                selection.clawgod.insert(name);
                selection.prompt = patchset::Prompt::OFF;
            }
        }
    }
}

/// Всё, что доступно в установленной версии; недоступные пункты не отмечаются.
/// Режимы полного промпта взаимоисключающие, поэтому «включить все» их не
/// снимает: действующий режим сохраняется, а точечные пункты не отмечаются.
fn full_selection(items: &[patchset::Item]) -> patchset::Selection {
    let mut selection = patchset::Selection::default();
    for mode in items.iter().filter_map(|item| match item.id {
        patchset::ItemId::Prompt(mode) if item.selected() => Some(mode),
        _ => None,
    }) {
        selection.prompt = selection.prompt.with(mode);
    }
    if !selection.prompt.is_off() {
        selection.region = items.iter().any(|item| {
            item.id == patchset::ItemId::Region && item.state() != patchset::ItemState::Absent
        });
        return selection;
    }
    for item in items {
        if item.state() == patchset::ItemState::Absent {
            continue;
        }
        match item.id {
            patchset::ItemId::Region => selection.region = true,
            patchset::ItemId::Prompt(_) => {}
            patchset::ItemId::Pi(name) => {
                selection.pi.insert(name);
            }
            patchset::ItemId::Clawgod(name) => {
                selection.clawgod.insert(name);
            }
        }
    }
    selection
}

fn apply_selection(
    targets: &[FoundTarget],
    items: &mut Vec<patchset::Item>,
    selection: &patchset::Selection,
) -> bool {
    let paths: Vec<_> = targets.iter().map(|target| target.path.clone()).collect();
    if !ensure_application_closed(&paths, "применению выбранных патчей", None)
    {
        return false;
    }
    let mut ok = true;
    for target in targets {
        let label = target_label(target);
        match patchset::apply_target(target, selection) {
            Ok(0) => println!("  \x1b[90m– {label}: уже в выбранном состоянии\x1b[0m"),
            Ok(count) => println!("  \x1b[92m✓\x1b[0m {label}: изменено участков — {count}"),
            Err(error) => {
                operation_error(
                    &format!("{label}: выбор не применён"),
                    &format!("{}: {error}", target.path.display()),
                );
                ok = false;
            }
        }
    }
    if let Err(error) = clear_ide_v8_caches() {
        operation_error("Не удалось очистить кэш приложения", &error);
        ok = false;
    }
    *items = patchset::inventory(targets);
    println!(
        "\n  {}",
        if ok {
            "\x1b[92mГотово. Файлы соответствуют выбору.\x1b[0m"
        } else {
            "\x1b[91mЧасть целей не изменена.\x1b[0m"
        }
    );
    pause();
    ok
}

fn target_label(target: &FoundTarget) -> &'static str {
    use crate::core::detector::TargetKind;
    match target.kind {
        TargetKind::LanguageServer => "Языковой сервер Antigravity",
        TargetKind::AgyCli => "Командная строка Antigravity",
        TargetKind::IdeAsar => "Архив интерфейса Antigravity",
        TargetKind::IdeMainJs => "Интерфейс Antigravity",
    }
}

pub fn handle_manual_path() {
    use crate::core::install_paths;
    if install_paths::saved().is_empty() {
        add_manual_path();
        return;
    }
    loop {
        let saved = install_paths::saved();
        if saved.is_empty() {
            return;
        }
        clear_screen();
        banner();
        style::screen_title("ПУТИ К ANTIGRAVITY");
        println!("  Сохранённые пути:");
        for (index, path) in saved.iter().enumerate() {
            let note = if path.exists() {
                ""
            } else {
                "  (нет на диске)"
            };
            println!(
                "    {}. {}{}",
                index + 1,
                display_path(path),
                paint(Tone::Muted, note)
            );
        }
        println!();
        style::menu_item("1", "Добавить путь", Tone::Ok);
        style::menu_item("2", "Убрать сохранённый путь", Tone::Error);
        println!();
        style::menu_item("0", "Назад", Tone::Plain);
        println!();
        match prompt("  Выберите действие [0-2]: ").as_str() {
            "1" => {
                add_manual_path();
                return;
            }
            "2" => remove_manual_path(&saved),
            "0" | "" => return,
            _ => {
                println!("  {}", paint(Tone::Error, "Неверный выбор."));
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
    }
}

fn add_manual_path() {
    use crate::core::install_paths;
    let input = prompt("Путь к папке или файлу Antigravity (Enter — отмена): ");
    if input.is_empty() {
        return;
    }
    let path = expand_env_vars(input.trim_matches('"'));
    let (root, targets) = match install_paths::inspect(&path) {
        Ok(found) => found,
        Err(error) => {
            operation_error("Не удалось добавить путь к Antigravity", &error);
            pause();
            return;
        }
    };
    println!("\n  Найдено в {}:", display_path(&root));
    print_found_targets(&root, &targets);
    println!();
    style::menu_item("1", "Сохранить путь и настроить эти файлы", Tone::Ok);
    style::menu_item("0", "Отмена — ничего не сохранять", Tone::Plain);
    println!();
    if choose(&["1", "0"]) != "1" {
        println!("  Путь не сохранён.");
        pause();
        return;
    }
    if let Err(error) = install_paths::save(&root) {
        operation_error("Не удалось сохранить путь", &error);
        pause();
        return;
    }
    println!(
        "  Путь сохранён, пункты [1] и [6] будут его учитывать: {}",
        display_path(&root)
    );
    show_result(patch_targets(targets, &Steps::unnumbered(), None).succeeded());
    pause();
}

fn remove_manual_path(saved: &[std::path::PathBuf]) {
    use crate::core::detector::found_automatically;
    use crate::core::patcher::{BinaryState, check_target_state};
    let choice = prompt(&format!(
        "Номер пути, который убрать [1-{}], Enter — отмена: ",
        saved.len()
    ));
    let Some(root) = choice
        .parse::<usize>()
        .ok()
        .and_then(|number| saved.get(number.checked_sub(1)?))
    else {
        if !choice.is_empty() {
            println!("  Нет пути с таким номером.");
            pause();
        }
        return;
    };
    // Without the saved path, rollback no longer finds files that only it
    // pointed to; offer to restore them first.
    let automatic = root.exists() && found_automatically(root);
    if root.exists() && !automatic {
        if let Err(error) = recover_targets_in_path(root) {
            operation_error("Не удалось восстановить прерванную запись", &error);
            pause();
            return;
        }
        let patched: Vec<_> = find_targets_in_path(root)
            .into_iter()
            .filter(|target| {
                matches!(
                    check_target_state(target),
                    BinaryState::Patched | BinaryState::PartiallyPatched
                )
            })
            .collect();
        if !patched.is_empty() {
            println!("\n  В {} есть настроенные файлы:", display_path(root));
            print_found_targets(root, &patched);
            println!("  Без сохранённого пути пункт [6] их не найдёт.\n");
            style::menu_item("1", "Вернуть исходные файлы и убрать путь", Tone::Ok);
            style::menu_item(
                "2",
                "Только убрать путь — файлы останутся настроенными",
                Tone::Plain,
            );
            style::menu_item("0", "Отмена", Tone::Plain);
            println!();
            match choose(&["1", "2", "0"]) {
                "1" => {
                    if !restore_targets(patched) {
                        eprintln!("\n  Путь не убран: сначала нужно вернуть исходные файлы.");
                        pause();
                        return;
                    }
                }
                "2" => {}
                _ => return,
            }
        }
    }
    match crate::core::install_paths::forget(root) {
        Ok(_) => println!("  {} Путь убран: {}", mark(Tone::Ok), display_path(root)),
        Err(error) => operation_error("Не удалось убрать путь", &error),
    }
    if automatic {
        println!(
            "  Эта установка находится и без сохранённого пути: статус и пункты [1] и [6] по-прежнему её учитывают."
        );
    }
    pause();
}

/// Restores the given files after the application is closed.
fn restore_targets(targets: Vec<FoundTarget>) -> bool {
    let paths: Vec<_> = targets.iter().map(|target| target.path.clone()).collect();
    if !ensure_application_closed(&paths, "вернуть исходные файлы", None) {
        return false;
    }
    run_file_step(
        &Steps::unnumbered(),
        RESTORE_STEP,
        targets,
        restore_target,
        None,
    )
}

fn print_found_targets(root: &Path, targets: &[FoundTarget]) {
    use crate::core::patcher::{BinaryState, check_target_state};
    for target in targets {
        let file = target
            .path
            .strip_prefix(root)
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(&target.name));
        let state = match check_target_state(target) {
            BinaryState::Patched => "настроено",
            BinaryState::Stock => "не настроено",
            BinaryState::PartiallyPatched => "настроено частично",
            BinaryState::Unknown => "версия не распознана",
        };
        println!(
            "    {} {} — {} {}",
            style::BULLET,
            component_name(target.kind),
            file.display(),
            paint(Tone::Muted, &format!("({state})"))
        );
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn component_name(kind: crate::core::detector::TargetKind) -> &'static str {
    use crate::core::detector::TargetKind;
    match kind {
        TargetKind::LanguageServer => "Antigravity",
        TargetKind::IdeMainJs | TargetKind::IdeAsar => "Antigravity IDE",
        TargetKind::AgyCli => "Antigravity CLI",
    }
}

/// Asks until one of `options` is entered.
fn choose(options: &[&'static str]) -> &'static str {
    loop {
        let answer = prompt(&format!(
            "  Введите {} и нажмите Enter: ",
            options.join(", ")
        ));
        if let Some(option) = options.iter().find(|option| **option == answer) {
            return option;
        }
    }
}
/// "Antigravity (12 процессов), служебный процесс Antigravity": open programs
/// by name, each process once. PIDs only help support; they go to the log.
fn describe_holders(holders: &[String]) -> String {
    let mut programs: Vec<(String, std::collections::BTreeSet<String>)> = Vec::new();
    for holder in holders {
        let (name, pid) = holder
            .rsplit_once(" (PID ")
            .map(|(name, pid)| (name, pid.trim_end_matches(')')))
            .unwrap_or((holder.as_str(), holder.as_str()));
        let program = program_name(name);
        match programs.iter_mut().find(|(known, _)| *known == program) {
            Some((_, pids)) => {
                pids.insert(pid.to_owned());
            }
            None => programs.push((program, [pid.to_owned()].into())),
        }
    }
    programs
        .into_iter()
        .map(|(program, pids)| match pids.len() {
            1 => program,
            count => format!("{program} ({count} {})", processes_word(count)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn program_name(executable: &str) -> String {
    let name = executable
        .strip_suffix(".exe")
        .or_else(|| executable.strip_suffix(".EXE"))
        .unwrap_or(executable);
    let lower = name.to_lowercase();
    if lower.starts_with("language_server") {
        "служебный процесс Antigravity".into()
    } else if (lower != "antigravity" && crate::core::detector::is_agy_cli_name(&lower))
        || lower.contains("antigravity-cli")
    {
        "Antigravity CLI".into()
    } else if lower.contains("antigravity") && lower.contains("ide") {
        "Antigravity IDE".into()
    } else if lower.starts_with("antigravity") {
        "Antigravity".into()
    } else {
        name.to_owned()
    }
}

fn processes_word(count: usize) -> &'static str {
    style::plural(count as u64, ["процесс", "процесса", "процессов"])
}

#[cfg(test)]
mod holder_tests {
    use super::{describe_holders, processes_word};

    #[test]
    fn processes_are_grouped_by_program_without_pids() {
        let mut holders = vec!["Antigravity (PID 17752)".to_string()];
        for pid in [
            11744, 13344, 17752, 20256, 20584, 26420, 29872, 31588, 35268, 5964, 6628,
        ] {
            holders.push(format!("Antigravity.exe (PID {pid})"));
        }
        holders.push("language_server.exe (PID 38816)".into());
        assert_eq!(
            describe_holders(&holders),
            "Antigravity (11 процессов), служебный процесс Antigravity"
        );
        assert_eq!(
            describe_holders(&[
                "Antigravity IDE.exe (PID 1)".into(),
                "agy.exe (PID 2)".into(),
                "agy.exe (PID 3)".into(),
                "agy-desktop-rtc (PID 5)".into(),
                "Code.exe (PID 4)".into(),
            ]),
            "Antigravity IDE, Antigravity CLI (2 процесса), agy-desktop-rtc, Code"
        );
        assert_eq!(
            [1, 2, 5, 11, 21, 22, 112].map(processes_word),
            [
                "процесс",
                "процесса",
                "процессов",
                "процессов",
                "процесс",
                "процесса",
                "процессов"
            ]
        );
    }
}

fn ensure_application_closed(
    paths: &[std::path::PathBuf],
    action: &str,
    mut attempt: Option<&mut AttemptRecorder>,
) -> bool {
    let running = crate::system::file_lock::running_applications(paths).and_then(|mut running| {
        running.extend(crate::system::file_lock::holders(paths)?);
        running.sort();
        running.dedup();
        Ok(running)
    });
    match running {
        Ok(holders) if !holders.is_empty() => {
            crate::net::relay::log_event(&format!(
                "Открытые процессы Antigravity: {}",
                holders.join(", ")
            ));
            println!(
                "  {}",
                style::status(Tone::Warn, "Antigravity сейчас открыт")
            );
            println!("    Чтобы изменить его файлы, его нужно закрыть.");
            println!(
                "    {}",
                paint(
                    Tone::Muted,
                    &format!("Открыто: {}", describe_holders(&holders))
                )
            );
            println!("    Несохранённые изменения будут потеряны — сохраните работу.\n");
            if crate::system::env::args().len() > 1 {
                if let Some(recorder) = attempt.as_deref_mut() {
                    recorder.record_reason("close_app", "application_open");
                }
                print_problem(
                    2,
                    "Antigravity открыт",
                    "",
                    Some("закройте Antigravity и повторите команду."),
                );
                return false;
            }
            #[cfg(any(windows, unix))]
            style::menu_item("1", &format!("Закрыть Antigravity и {action}"), Tone::Ok);
            #[cfg(not(any(windows, unix)))]
            style::menu_item("1", &format!("Я закрыл Antigravity — {action}"), Tone::Ok);
            style::menu_item("0", "Отмена", Tone::Plain);
            println!();
            if choose(&["1", "0"]) == "0" {
                if let Some(recorder) = attempt.as_deref_mut() {
                    recorder.record_reason("close_app", "user_cancelled");
                }
                println!("  Отменено, ничего не изменено.");
                return false;
            }
            println!();
            let closed = {
                let progress = Progress::new();
                #[cfg(any(windows, unix))]
                progress.working("Закрываем Antigravity");
                #[cfg(not(any(windows, unix)))]
                progress.working("Проверяем, что Antigravity закрыт");
                crate::system::file_lock::close_application(paths)
            };
            if let Err(error) = closed {
                if let Some(recorder) = attempt.as_deref_mut() {
                    recorder.record_error("close_app", &error, None, None);
                }
                #[cfg(any(windows, unix))]
                let message = "Не удалось закрыть Antigravity";
                #[cfg(not(any(windows, unix)))]
                let message = "Antigravity ещё открыт";
                print_problem(
                    2,
                    message,
                    &error,
                    Some("закройте Antigravity вручную и повторите."),
                );
                print_error_details();
                pause();
                return false;
            }
            println!("  {} Antigravity закрыт\n", mark(Tone::Ok));
        }
        Err(error) => {
            if let Some(recorder) = attempt {
                recorder.record_error("close_app", &error, None, None);
            }
            operation_error("Не удалось проверить, закрыто ли приложение", &error);
            print_error_details();
            pause();
            return false;
        }
        _ => {}
    }
    true
}

pub fn handle_rollback() -> bool {
    let started = Instant::now();
    let mut attempt = AttemptRecorder::start(Operation::Rollback);
    let explicit_root = crate::system::env::args()
        .nth(2)
        .map(|path| expand_env_vars(&path));
    let installs = if let Some(root) = &explicit_root {
        if let Err(error) = recover_targets_in_path(root) {
            attempt.record_error("recover", &error, None, Some(root));
            attempt.finish(AttemptOutcome::Failed);
            operation_error("Не удалось восстановить прерванную запись", &error);
            return false;
        }
        vec![root.clone()]
    } else {
        if let Err(error) = recover_installations() {
            attempt.record_error("recover", &error, None, None);
            attempt.finish(AttemptOutcome::Failed);
            operation_error("Не удалось восстановить прерванную запись", &error);
            return false;
        }
        find_installations()
    };
    let targets = find_installation_targets(&installs);
    let paths: Vec<_> = targets.iter().map(|target| target.path.clone()).collect();
    clear_screen();
    banner();
    style::screen_title("ОТКЛЮЧЕНИЕ ОБХОДА");
    if !ensure_application_closed(&paths, "отключить обход", Some(&mut attempt)) {
        attempt.finish(AttemptOutcome::Stopped);
        return false;
    }
    let steps = Steps::new(2);
    let mut ok = true;
    if let Some(root) = explicit_root.filter(|_| targets.is_empty()) {
        attempt.record_reason("discover", "no_targets");
        print_problem(
            2,
            "Файлы Antigravity не найдены",
            &format!("в папке {} нечего возвращать", display_path(&root)),
            Some("проверьте путь к установке."),
        );
        ok = false;
    }
    if !targets.is_empty() {
        ok &= run_file_step(
            &steps,
            RESTORE_STEP,
            targets,
            restore_target,
            Some(&mut attempt),
        );
    }
    let progress = Progress::new();
    progress.stage(&steps, "Отключаем обход в системе", "Настройки системы");
    let endpoint_errors = crate::core::endpoint::remove_all();
    if !endpoint_errors.is_empty() {
        progress.finish(false);
        drop(progress);
        for error in endpoint_errors {
            attempt.record_error("endpoints", &error, None, None);
            print_problem(6, "Не удалось вернуть настройки Antigravity", &error, None);
        }
        print_problem(
            6,
            "Подключение оставлено включённым",
            "без прежних настроек Antigravity потерял бы связь",
            Some("закройте Antigravity и выберите пункт 6 ещё раз."),
        );
        attempt.finish(AttemptOutcome::Failed);
        finish_setup(
            SetupStatus::Failed,
            started,
            ROLLBACK_VERDICTS,
            &Summary::default(),
        );
        pause();
        return false;
    }
    let mut problems = Vec::new();
    match remove_dns_rules() {
        Err(error) => {
            attempt.record_error("network", &error, None, None);
            problems.push(("Не удалось вернуть настройки подключения", error));
        }
        Ok(()) => {
            // Резервный канал и его профиль живут только на Windows: при
            // откате они снимаются вместе с настройками подключения.
            #[cfg(windows)]
            if let Err(error) = crate::net::windows_connect::disable() {
                attempt.record_error("network", &error, None, None);
                problems.push(("Не удалось отключить резервный канал", error));
            }
            #[cfg(windows)]
            crate::system::windows_connect_launch::remove_retired_browser_profile();
        }
    }
    progress.finish(problems.is_empty());
    drop(progress);
    for (message, error) in &problems {
        print_problem(6, message, error, None);
    }
    ok &= problems.is_empty();
    let mut summary = Summary {
        next: Some("можно открыть Antigravity — он работает так же, как до включения обхода."),
        notes: Vec::new(),
    };
    if !ok {
        summary
            .notes
            .push("Резервные копии исходных файлов сохранены — ничего не потеряно.".into());
    }
    let status = if ok {
        SetupStatus::Complete
    } else {
        SetupStatus::Failed
    };
    attempt.finish(if ok {
        AttemptOutcome::Complete
    } else {
        AttemptOutcome::Failed
    });
    finish_setup(status, started, ROLLBACK_VERDICTS, &summary);
    pause();
    ok
}

const RESTORE_STEP: (&str, &str) = ("Возвращаем исходные файлы", "Исходные файлы Antigravity");

const ROLLBACK_VERDICTS: Verdicts = (
    "Готово — обход отключён",
    "Обход отключён, но есть замечания",
    "Обход отключён не полностью",
);

pub fn handle_diagnostics() -> bool {
    clear_screen();
    banner();
    style::screen_title("ПРОВЕРКА ПОДКЛЮЧЕНИЯ");
    // Reading the IDE logs does not depend on the network checks.
    let observation = std::thread::spawn(crate::model_status::snapshot);
    let reports = {
        let progress = Progress::new();
        progress.working("Проверяем связь с серверами Google");
        crate::net::health::probe_all()
    };
    let mut ok = true;
    for report in &reports {
        let label = capitalized(crate::net::server_label(&report.host));
        if let Some(error) = &report.error {
            operation_error(&format!("{label}: нет связи"), error);
            ok = false;
        } else {
            println!("  {} {label}: связь есть", mark(Tone::Ok));
        }
    }
    println!("\n  Проверена только связь с серверами. Работает ли модель в вашем аккаунте,");
    println!("  эта проверка не показывает: откройте Antigravity и отправьте короткий запрос.");
    let observation = observation
        .join()
        .unwrap_or_else(|_| crate::model_status::snapshot());
    println!("\n  Модель: {}.", observation.label());
    println!("  Учитываются события за 15 минут. Начало ответа не подтверждает его завершение.");
    if observation.last_failure.is_some()
        && observation.state == crate::model_status::State::StreamStarted
    {
        println!("  Ранее в этом интервале была ошибка; начало нового ответа её не опровергает.");
    }
    if observation.partial {
        println!("  Прочитана только часть журналов; сведения могут быть неполными.");
    }
    for report in &reports {
        crate::net::relay::log_event(&format!("Диагностика: {report:?}"));
    }
    #[cfg(windows)]
    crate::net::relay::log_event(&format!(
        "System DoH disabled: {}",
        crate::net::doh::is_doh_disabled()
    ));
    if let Some(egress) = crate::net::egress::detect() {
        crate::net::relay::log_event(&format!("VPN active: {}", egress.vpn_active));
    }
    if !ok {
        print_error_details();
    }
    pause();
    ok
}

pub fn handle_save_diagnostics(directory: Option<&std::path::Path>) -> bool {
    println!("\n  Собираем диагностику подключения и приложения…");
    println!("  Отчёт сохраняется локально; тексты переписок и токены не включаются.");
    let ok = match crate::diagnostics::save(directory) {
        Ok(path) => {
            println!("\n  Диагностика сохранена:\n  {}", display_path(&path));
            println!("\n  Файл можно приложить к Issue.");
            true
        }
        Err(error) => {
            eprintln!("  Не удалось сохранить диагностику: {error}");
            false
        }
    };
    pause();
    ok
}

pub fn run_app() {
    loop {
        clear_screen();
        banner();
        print_dashboard();

        style::menu_item("1", "Включить обход", Tone::Ok);
        style::menu_item("2", "Настроить только файлы приложения", Tone::Plain);
        style::menu_item("3", "Настроить только подключение", Tone::Plain);
        style::menu_item("4", "Пути к Antigravity", Tone::Plain);
        style::menu_item("5", "Проверить подключение", Tone::Accent);
        style::menu_item("6", "Отключить обход", Tone::Error);
        style::menu_item("7", "Сохранить диагностику", Tone::Plain);
        style::menu_item("8", "Включить Pi-режим агента", Tone::Ok);
        style::menu_item("9", "Отключить Pi-режим агента", Tone::Error);
        style::menu_item("10", "Промпт и патчи: выбрать по пунктам", Tone::Accent);
        println!();
        style::menu_item("0", "Выход", Tone::Plain);
        println!();

        match prompt("  Выберите действие [0-10]: ").as_str() {
            "1" => {
                handle_unlock_all();
            }
            "2" => {
                handle_patch_files_only();
            }
            "3" => {
                handle_dns_only();
            }
            "4" => handle_manual_path(),
            "5" => {
                handle_diagnostics();
            }
            "6" => {
                handle_rollback();
            }
            "7" => {
                handle_save_diagnostics(None);
            }
            "8" => {
                handle_pi_mode(true);
            }
            "9" => {
                handle_pi_mode(false);
            }
            "10" => {
                handle_patch_selection();
            }
            "0" => {
                clear_screen();
                break;
            }
            _ => {
                println!("  {}", paint(Tone::Error, "Неверный выбор."));
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: patchset::ItemId, available: usize) -> patchset::Item {
        patchset::Item {
            id,
            title: "",
            effect: "",
            available,
            on: 0,
            off: available,
        }
    }

    /// Пункты clawgod проходят через тот же экран, что и пункты Pi: отмечаются
    /// по одному, снимаются повторным выбором и попадают в «включить все».
    #[test]
    fn the_preview_names_every_transition() {
        assert_eq!(change_kind(false, true), ChangeKind::Enable);
        assert_eq!(change_kind(true, false), ChangeKind::Disable);
        assert_eq!(change_kind(true, true), ChangeKind::KeepOn);
        assert_eq!(change_kind(false, false), ChangeKind::KeepOff);
        // Снимаемые пункты показываются предупреждением, включаемые — успехом.
        assert_eq!(ChangeKind::Disable.tone(), Tone::Warn);
        assert_eq!(ChangeKind::Enable.tone(), Tone::Ok);
        assert_ne!(ChangeKind::KeepOn.tone(), Tone::Error);
    }

    #[test]
    fn the_preview_groups_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1 000");
        assert_eq!(grouped(1_249_709), "1 249 709");
        assert_eq!(grouped(123_456_789), "123 456 789");
    }

    #[test]
    fn clawgod_items_are_toggled_like_pi_items() {
        let id = patchset::ItemId::Clawgod("captcha");
        let mut selection = patchset::Selection::default();
        assert!(!selection_contains(&selection, &id));
        toggle_selection(&mut selection, &id);
        assert!(selection_contains(&selection, &id));
        assert!(selection.clawgod.contains("captcha"));
        toggle_selection(&mut selection, &id);
        assert!(!selection_contains(&selection, &id));
        assert!(selection.clawgod.is_empty());

        let items = vec![
            item(patchset::ItemId::Clawgod("access_control"), 1),
            item(patchset::ItemId::Clawgod("captcha"), 0),
        ];
        let all = full_selection(&items);
        assert!(all.clawgod.contains("access_control"));
        assert!(
            !all.clawgod.contains("captcha"),
            "пункт, отсутствующий в этой версии, отмечен"
        );
    }

    /// Отключение Pi-режима возвращает исходные директивы, но не снимает
    /// независимо выбранные пункты clawgod: они применяются снова из эталона.
    #[test]
    fn turning_pi_off_keeps_selected_clawgod_items() {
        use crate::core::harness::fixture::{build_elf, harness_text};
        let dir = tempfile::tempdir().unwrap();
        let mut rodata = harness_text(None);
        rodata.extend_from_slice(&crate::core::clawgod::fixture::prompt_text(None));
        let stock = build_elf(b"code", &rodata);
        let path = dir.path().join("language_server");
        std::fs::write(&path, &stock).unwrap();
        let target = FoundTarget {
            path: path.clone(),
            kind: crate::core::detector::TargetKind::LanguageServer,
            name: "language_server".into(),
        };
        let mut selection = patchset::Selection {
            pi: harness::declared_patches()
                .iter()
                .map(|patch| patch.name)
                .collect(),
            ..Default::default()
        };
        let clawgod_names: std::collections::BTreeSet<&'static str> =
            ["access_control", "captcha"].into_iter().collect();
        selection.clawgod = clawgod_names.clone();
        patchset::apply_target(&target, &selection).unwrap();
        let patched = std::fs::read(&path).unwrap();
        assert_eq!(harness::state_for_data(&patched), HarnessState::On);
        assert_eq!(crate::core::clawgod::patched_names(&patched), clawgod_names);

        restore_pi_mode(&target).unwrap();
        let restored = std::fs::read(&path).unwrap();
        assert_eq!(restored.len(), stock.len(), "размер файла изменён");
        assert_eq!(harness::state_for_data(&restored), HarnessState::Off);
        assert_eq!(
            crate::core::clawgod::patched_names(&restored),
            clawgod_names,
            "отключение Pi-режима сняло независимые пункты clawgod"
        );
    }

    /// Выбранный режим полного промпта блокирует только точечные пункты:
    /// гейт региона и второй режим остаются доступными.
    #[test]
    fn a_selected_prompt_mode_locks_pointwise_items() {
        let mut selection = patchset::Selection {
            region: true,
            prompt: patchset::Prompt::OFF.with(patchset::PromptMode::Clawgod),
            ..Default::default()
        };
        assert!(blocked_by_prompt(
            &selection,
            &patchset::ItemId::Pi("tool_paranoia")
        ));
        assert!(blocked_by_prompt(
            &selection,
            &patchset::ItemId::Clawgod("captcha")
        ));
        assert!(!blocked_by_prompt(&selection, &patchset::ItemId::Region));
        assert!(!blocked_by_prompt(
            &selection,
            &patchset::ItemId::Prompt(patchset::PromptMode::Pi)
        ));

        selection.prompt = patchset::Prompt::OFF;
        assert!(!blocked_by_prompt(
            &selection,
            &patchset::ItemId::Pi("tool_paranoia")
        ));
    }

    #[test]
    fn prompt_mode_and_pointwise_items_are_mutually_exclusive() {
        let mut selection = patchset::Selection {
            region: true,
            prompt: patchset::Prompt::OFF,
            pi: ["tool_paranoia"].into_iter().collect(),
            clawgod: ["access_control"].into_iter().collect(),
        };
        let pi_prompt = patchset::ItemId::Prompt(patchset::PromptMode::Pi);
        toggle_selection(&mut selection, &pi_prompt);
        assert_eq!(
            selection.prompt,
            patchset::Prompt::OFF.with(patchset::PromptMode::Pi)
        );
        assert!(selection.pi.is_empty(), "точечные пункты не сняты");
        assert!(selection.clawgod.is_empty(), "пункты clawgod не сняты");
        assert!(selection.region, "гейт региона снят вместе с режимом");

        // Включение точечного пункта возвращает исходный промпт.
        toggle_selection(&mut selection, &patchset::ItemId::Clawgod("access_control"));
        assert_eq!(selection.prompt, patchset::Prompt::OFF);

        // Повторное нажатие на режим выключает его без побочных эффектов.
        toggle_selection(&mut selection, &pi_prompt);
        toggle_selection(&mut selection, &pi_prompt);
        assert_eq!(selection.prompt, patchset::Prompt::OFF);
    }

    /// «Включить все точечные» не должно молча снимать действующий режим
    /// полного промпта: режим сохраняется, несовместимые пункты не отмечаются.
    #[test]
    fn full_selection_keeps_an_active_prompt_mode() {
        let mut prompt = item(patchset::ItemId::Prompt(patchset::PromptMode::Pi), 2);
        prompt.on = 2;
        prompt.off = 0;
        let items = vec![
            item(patchset::ItemId::Region, 2),
            prompt,
            item(patchset::ItemId::Pi("tool_paranoia"), 2),
        ];
        let all = full_selection(&items);
        assert_eq!(
            all.prompt,
            patchset::Prompt::OFF.with(patchset::PromptMode::Pi)
        );
        assert!(
            all.pi.is_empty(),
            "точечные пункты отмечены вместе с режимом"
        );
        assert!(all.region, "гейт региона снят вместе с режимом");
    }

    #[test]
    fn targets_in_prompt_mode_detects_a_mode_file() {
        use crate::core::harness::fixture::build_elf;
        use crate::core::promptmode::{self, Prompt, PromptMode};

        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(b"code", &promptmode::fixture_text());
        let stock_path = dir.path().join("stock");
        std::fs::write(&stock_path, &stock).unwrap();
        let patched_path = dir.path().join("patched");
        let patched = promptmode::plan(&stock, Prompt::OFF.with(PromptMode::Pi)).unwrap();
        std::fs::write(&patched_path, patched.as_ref()).unwrap();

        let target = |path| FoundTarget {
            path,
            kind: crate::core::detector::TargetKind::LanguageServer,
            name: "language_server".into(),
        };
        let targets = vec![target(stock_path), target(patched_path.clone())];
        let blocked = targets_in_prompt_mode(&targets);
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].path, patched_path);
    }
}
