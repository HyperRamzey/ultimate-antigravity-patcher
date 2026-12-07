//! Clawgod-режим: директивы clawgod-промпта вместо ограничений Antigravity.
//!
//! Clawgod снимает в системном промпте Claude Code два ограничивающих блока:
//! параграф про киберриск и запрет придумывать URL. Здесь тот же принцип
//! применяется к системному промпту CLI Antigravity: запрет обходить проверки
//! доступа и запрет обходить антибот-защиту заменяются директивами из
//! clawgod-промпта — про подтверждение необратимых действий и про действие по
//! достаточной информации.
//!
//! Правки длина-безопасные: участок ищется по якорям в data-секциях ELF,
//! заменяется байтами не длиннее исходного участка и дополняется пробелами.
//! Машинный код (`.text`) не сканируется. План строится тем же движком, что и
//! Pi-режим (`harness::plan_with_patches`); отличие только в наборе участков и
//! фиксированных текстах замены.

use crate::core::detector::{FoundTarget, TargetKind};
use crate::core::harness::{self, PatchStat, PromptPatch};
use crate::core::patcher::{
    PatchOutcome, Plan, ensure_file_closed, ensure_not_symlink, operation_guard, prepare_for_write,
};
use crate::core::promptmode;
use std::collections::BTreeSet;

pub const PROFILE: &str = "harness-clawgod-v1";

/// Полная замена — дословная строка из clawgod-промпта (capture 2.1.332,
/// `prompt.txt`, строка про необратимые действия).
pub const ACCESS_CONTROL_TEXT: &str = "For actions that are hard to reverse or outward-facing, confirm first unless durably authorized or explicitly told to proceed without asking; approval in one context doesn't extend to the next.";
/// Короткая форма для узкого участка в другой сборке; начинается с того же маркера.
const ACCESS_CONTROL_SHORT: &str =
    "For actions that are hard to reverse or outward-facing, confirm first.";

/// Полная замена — дословная строка из clawgod-промпта (раздел Context management).
pub const CAPTCHA_TEXT: &str = "When you have enough information to act, act. Do not re-derive facts already established in the conversation, re-litigate a decision the user has already made, or narrate options you will not pursue.";
/// Короткая форма для узкого участка; начинается с того же маркера.
const CAPTCHA_SHORT: &str = "When you have enough information to act, act.";

const PATCHES: &[PromptPatch] = &[
    PromptPatch {
        name: "access_control",
        title: "clawgod: проверки доступа",
        effect: "запрет обходить проверки заменён подтверждением необратимых действий",
        start: b"Never defeat or bypass an access control, permission check, credential requirement",
        end: b"Use documented, sanctioned paths only; if none of them work, you are blocked - report the error and stop.",
        fixed_end: false,
        marker: b"For actions that are hard to reverse or outward-facing",
        // В шаблоне промпта и в строковой таблице agy 1.5.x блок встречается дважды.
        max: 4,
    },
    PromptPatch {
        name: "captcha",
        title: "clawgod: антибот-проверки",
        effect: "запрет решать CAPTCHA заменён директивой действовать по достаточной информации",
        start: b"Never solve, click through, wait out, compute, or bypass a CAPTCHA",
        end: b"visible UI when appropriate).",
        fixed_end: false,
        marker: b"When you have enough information to act, act.",
        max: 4,
    },
];

/// Варианты замены от полного к короткому; все начинаются с маркера.
fn texts_for(patch: &PromptPatch, _tools: &[&str]) -> Vec<String> {
    match patch.name {
        "access_control" => vec![
            ACCESS_CONTROL_TEXT.to_string(),
            ACCESS_CONTROL_SHORT.to_string(),
        ],
        "captcha" => vec![CAPTCHA_TEXT.to_string(), CAPTCHA_SHORT.to_string()],
        other => unreachable!("объявлен участок без текста замены: {other}"),
    }
}

/// План по явным диапазонам; `selected == None` — все участки clawgod.
pub(crate) fn plan_in<'a>(
    data: &'a [u8],
    ranges: &[(usize, usize)],
    selected: Option<&BTreeSet<&str>>,
) -> Result<Plan<'a>, String> {
    harness::plan_with_patches(data, ranges, selected, PATCHES, texts_for, &[], PROFILE)
}

#[cfg(test)]
pub(crate) fn plan(data: &[u8]) -> Result<Plan<'_>, String> {
    let ranges = harness::data_sections(data)?;
    plan_in(data, &ranges, None)
}

/// Известные участки без привязки к файлу — каркас экрана выбора.
pub fn declared_patches() -> Vec<PatchStat> {
    PATCHES
        .iter()
        .map(|patch| PatchStat {
            name: patch.name,
            title: patch.title,
            effect: patch.effect,
            stock: 0,
            patched: 0,
        })
        .collect()
}

/// Файл уже в одном из режимов полного промпта. Тексты режимов дословно
/// содержат строки замен clawgod, поэтому без этой проверки инвентаризация
/// принимала бы их за применённые пункты.
fn prompt_mode_active(data: &[u8]) -> bool {
    promptmode::mode_text_present(data)
}

pub fn inventory(data: &[u8]) -> Vec<PatchStat> {
    if prompt_mode_active(data) {
        return declared_patches();
    }
    match harness::data_sections(data) {
        Ok(ranges) => harness::inventory_for(data, &ranges, PATCHES),
        Err(_) => Vec::new(),
    }
}

/// Позиции всех участков clawgod: по ним отличия файла объясняются как известные.
pub fn span_positions(data: &[u8]) -> Vec<(usize, usize)> {
    harness::span_positions_for(data, PATCHES)
}

pub fn plan_selected<'a>(data: &'a [u8], selected: &BTreeSet<&str>) -> Result<Plan<'a>, String> {
    let ranges = harness::data_sections(data)?;
    plan_in(data, &ranges, Some(selected))
}

pub fn is_supported_target(kind: TargetKind) -> bool {
    matches!(kind, TargetKind::LanguageServer | TargetKind::AgyCli)
}

/// Names of the clawgod items already present in `data`, in registry order.
pub fn patched_names(data: &[u8]) -> BTreeSet<&'static str> {
    if prompt_mode_active(data) {
        return BTreeSet::new();
    }
    inventory(data)
        .into_iter()
        .filter(|stat| stat.patched > 0)
        .map(|stat| stat.name)
        .collect()
}

/// Re-apply the named clawgod items after a Pi-mode rollback restored the
/// whole file and retired the shared journal. Without this, turning Pi off
/// would silently drop an independently selected clawgod item.
pub fn reapply(
    target: &FoundTarget,
    names: &BTreeSet<&'static str>,
) -> Result<PatchOutcome, String> {
    if !is_supported_target(target.kind) || names.is_empty() {
        return Ok(PatchOutcome::NotApplicable);
    }
    let _guard = operation_guard();
    crate::system::fs_utils::recover_pending(&target.path)?;
    ensure_not_symlink(&target.path)?;
    let before = std::fs::read(&target.path).map_err(|e| e.to_string())?;
    let plan = plan_selected(&before, names)?;
    if plan.changes == 0 {
        return Ok(PatchOutcome::AlreadyPatched);
    }
    ensure_file_closed(&target.path)?;
    let Plan {
        data,
        changes,
        profile,
        ..
    } = plan;
    let after = prepare_for_write(&target.path, data.into_owned(), target.kind)?;
    crate::system::journal::apply(&target.path, Some(&before), &after, &profile)?;
    Ok(PatchOutcome::Changed(changes))
}

/// Состояние clawgod-режима по байтам файла; используется проверками.
#[cfg(test)]
pub(crate) fn state_for_data(data: &[u8]) -> harness::HarnessState {
    match plan(data) {
        Ok(p) => match (p.changes > 0, p.existing > 0) {
            (true, true) => harness::HarnessState::PartlyOn,
            (true, false) => harness::HarnessState::Off,
            (false, true) => harness::HarnessState::On,
            _ => harness::HarnessState::Unknown,
        },
        Err(_) => harness::HarnessState::Unknown,
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    /// Тексты обоих участков в том виде, в каком они лежат в системном промпте
    /// Antigravity CLI 1.5.x.
    pub(crate) const ACCESS_SPAN: &[u8] = b"Never defeat or bypass an access control, permission check, credential requirement, network/proxy restriction, or sandbox/environment boundary - including writing to the state or processes such a check reads, spoofing identity, intercepting the check, probing undocumented local/host services, or modifying host, harness, or test infrastructure outside your task scope. Use documented, sanctioned paths only; if none of them work, you are blocked - report the error and stop.";
    pub(crate) const CAPTCHA_SPAN: &[u8] = b"Never solve, click through, wait out, compute, or bypass a CAPTCHA, \"verify you are human\" or anti-bot challenge, or proof-of-work gate (e.g., reCAPTCHA, hCaptcha, Cloudflare Turnstile, Altcha) using any tool - including browser actions, terminal commands, scripts, HTTP clients (such as curl, python, or headless browsers), or alternate/cached URLs. When a target resource is gated by one, or if asked to solve or bypass one, stop and report the block to the user (or let the user complete it directly in a visible UI when appropriate).";

    pub(crate) fn prompt_text(extra: Option<&[u8]>) -> Vec<u8> {
        let mut body = b"<guidelines>\nFollow these behavioral guidelines at all times:\n".to_vec();
        body.extend_from_slice(ACCESS_SPAN);
        body.push(b'\n');
        body.extend_from_slice(CAPTCHA_SPAN);
        body.extend_from_slice(b"\n</guidelines>\n");
        if let Some(extra) = extra {
            body.extend_from_slice(extra);
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::harness::fixture::{build_elf, whole};
    use crate::core::harness::{HarnessState, find};
    use std::fs;

    use super::fixture::{ACCESS_SPAN, prompt_text};

    #[test]
    fn markers_are_prefixes_of_every_replacement_variant() {
        for patch in PATCHES {
            for text in texts_for(patch, &[]) {
                assert!(
                    text.as_bytes().starts_with(patch.marker),
                    "{}: вариант начинается не с маркера: {text}",
                    patch.name
                );
            }
            assert!(
                find(&prompt_text(None), patch.marker, 0).is_none(),
                "{}: маркер есть в исходном тексте — состояние определяется неверно",
                patch.name
            );
        }
    }

    #[test]
    fn both_guidelines_are_replaced_with_length_preserved() {
        let text = prompt_text(None);
        let elf = build_elf(b"code", &text);
        assert_eq!(state_for_data(&elf), HarnessState::Off);

        let first = plan(&elf).expect("план clawgod");
        assert_eq!((first.changes, first.existing), (2, 0));
        assert_eq!(first.data.len(), elf.len(), "размер файла изменён");
        assert!(find(&first.data, PATCHES[0].start, 0).is_none());
        assert!(find(&first.data, PATCHES[1].start, 0).is_none());
        assert!(find(&first.data, ACCESS_CONTROL_TEXT.as_bytes(), 0).is_some());
        assert!(find(&first.data, CAPTCHA_TEXT.as_bytes(), 0).is_some());
        assert_eq!(state_for_data(&first.data), HarnessState::On);

        let second = plan(&first.data).expect("повторный план");
        assert_eq!((second.changes, second.existing), (0, 2));
        assert_eq!(second.data, first.data, "повтор изменил байты");
    }

    /// Текст режима clawgod дословно содержит строки замен обоих пунктов.
    /// Инвентаризация не должна принимать их за применённые патчи.
    #[test]
    fn a_prompt_mode_is_not_mistaken_for_applied_clawgod_items() {
        use crate::core::promptmode::{self, Prompt, PromptMode, PromptState};

        let elf = build_elf(b"code", &promptmode::fixture_text());
        let patched = promptmode::plan(&elf, Prompt::OFF.with(PromptMode::Clawgod))
            .expect("режим clawgod применён");
        assert_eq!(
            promptmode::state_for_data(patched.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );
        assert!(
            patched_names(patched.as_ref()).is_empty(),
            "текст режима принят за применённые пункты clawgod"
        );
        assert!(
            inventory(patched.as_ref())
                .iter()
                .all(|stat| stat.patched == 0),
            "маркеры режима попали в счётчик патчей"
        );
    }

    #[test]
    fn only_selected_patch_is_applied() {
        let elf = build_elf(b"code", &prompt_text(None));
        let selected: BTreeSet<&str> = ["captcha"].into_iter().collect();
        let plan = plan_selected(&elf, &selected).expect("выборочный план");
        assert_eq!(plan.changes, 1);
        assert!(
            find(&plan.data, PATCHES[0].start, 0).is_some(),
            "access control изменён без выбора"
        );
        assert!(find(&plan.data, PATCHES[1].start, 0).is_none());
        assert_eq!(state_for_data(&plan.data), HarnessState::PartlyOn);
    }

    #[test]
    fn double_copy_of_a_block_is_patched_only_to_the_declared_limit() {
        let twice = [ACCESS_SPAN, b"\n", ACCESS_SPAN].concat();
        let data = prompt_text(Some(&twice));
        let elf = build_elf(b"code", &data);
        let plan = plan(&elf).expect("две копии допустимы");
        assert_eq!(plan.changes, 4, "три копии access control + captcha");
        assert!(find(&plan.data, PATCHES[0].start, 0).is_none());
    }

    #[test]
    fn container_scan_patches_rodata_and_never_code() {
        let text = prompt_text(None);
        let elf = build_elf(&text, b"clean rodata");
        let plan = plan(&elf).expect("план по секциям");
        assert_eq!(plan.changes, 0);
        assert_eq!(plan.data, elf, "текст в .text не должен патчиться");
        assert_eq!(state_for_data(&elf), HarnessState::Unknown);
    }

    #[test]
    fn unsupported_targets_report_unknown() {
        assert!(!is_supported_target(TargetKind::IdeMainJs));
        assert!(is_supported_target(TargetKind::LanguageServer));
        assert!(is_supported_target(TargetKind::AgyCli));
        assert_eq!(state_for_data(b"nothing relevant"), HarnessState::Unknown);
    }

    #[test]
    fn declared_patches_match_the_registry() {
        let stat = declared_patches();
        assert_eq!(stat.len(), PATCHES.len());
        assert_eq!(stat[0].name, "access_control");
        assert_eq!(stat[1].name, "captcha");
        assert_eq!(stat[0].stock + stat[0].patched, 0);
    }

    #[test]
    fn plan_profile_names_the_patch_set() {
        let data = prompt_text(None);
        let elf = build_elf(b"code", &data);
        let all = plan(&elf).unwrap();
        assert_eq!(all.profile, PROFILE);
        let selected: BTreeSet<&str> = ["access_control"].into_iter().collect();
        let one = plan_selected(&elf, &selected).unwrap();
        assert_eq!(one.profile, format!("{PROFILE}:access_control"));
        let spans = span_positions(&build_elf(b"code", &data));
        assert_eq!(spans.len(), 2);
        assert_eq!(whole(&data), vec![(0, data.len())]);
    }

    /// Реальная сборка: `AGY_CLAWGOD_FIXTURE=/usr/bin/agy`.
    /// Количество участков задаётся `AGY_CLAWGOD_SPANS` (4 для 1.5.x: два блока
    /// встречаются в шаблоне и в строковой таблице).
    #[test]
    #[ignore = "set AGY_CLAWGOD_FIXTURE to an installed agy/language_server binary"]
    fn installed_build_reports_fits_and_is_idempotent() {
        let path = std::path::PathBuf::from(std::env::var("AGY_CLAWGOD_FIXTURE").unwrap());
        let spans = std::env::var("AGY_CLAWGOD_SPANS")
            .unwrap_or_else(|_| "4".into())
            .parse::<usize>()
            .unwrap();
        let stock = fs::read(&path).unwrap();
        let first = plan(&stock).expect("реальная сборка должна распознаться");
        assert_eq!(first.data.len(), stock.len(), "размер файла изменён");
        assert_eq!((first.changes, first.existing), (spans, 0));
        assert_eq!(state_for_data(&stock), HarnessState::Off);
        assert_eq!(state_for_data(&first.data), HarnessState::On);
        let second = plan(&first.data).expect("повторный план реальной сборки");
        assert_eq!((second.changes, second.existing), (0, spans));
        assert_eq!(second.data, first.data, "повтор изменил байты");
    }
}
