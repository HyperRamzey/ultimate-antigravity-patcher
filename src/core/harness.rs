//! Pi-режим: длина-безопасное сокращение директив агентской обвязки Antigravity.
//!
//! Обвязка хранит тексты директив в read-only секциях Go-бинарника как строки
//! `{ptr, len}` без терминатора, поэтому каждый участок заменяется байтами строго
//! своей же длины: размер файла не меняется, заголовки строк и дескрипторы
//! protobuf остаются валидными. Дополняется участок пробелами, а не NUL: NUL не
//! обрезает go-строку, но попадает в промпт и в шаблоны, где читающие сторону
//! C-функции и парсеры увидят обрыв. Машинный код (`.text`) не сканируется и не
//! затрагивается. Исходные байты возвращаются существующим журналом `journal`,
//! так же, как для гейтов региона.
use crate::core::detector::{FoundTarget, TargetKind};
use crate::core::patcher::{
    PatchOutcome, Plan, ensure_file_closed, ensure_not_symlink, operation_guard,
    patch_target_while_locked, prepare_for_write, region_gate_is_patched,
};
use object::{Object, ObjectSection, SectionKind};
use std::fs;
use std::path::Path;

pub const PROFILE: &str = "harness-pi-v1";

/// Участок задаётся якорем начала и (включая) якорем конца; `fixed_end` означает,
/// что участок совпадает с началом. `marker` — префикс любой possible замены, по
/// нему определяется уже включённое состояние. Текст замены строится под длину
/// конкретного участка (см. `replacements`), поэтому директива умещается и в
/// короткую, и в длинную версию обвязки.
pub struct PromptPatch {
    pub name: &'static str,
    /// Название пункта для меню выбора точечных патчей.
    pub title: &'static str,
    /// Что меняет патч, одной строкой под пунктом меню.
    pub effect: &'static str,
    pub start: &'static [u8],
    pub end: &'static [u8],
    pub fixed_end: bool,
    pub marker: &'static [u8],
    pub max: usize,
}

const PATCHES: &[PromptPatch] = &[
    PromptPatch {
        name: "tool_paranoia",
        title: "Выбор инструмента",
        effect: "вместо перечисления инструментов: есть выделенный инструмент — он, иначе оболочка",
        start: b"CRITICAL INSTRUCTION 1:",
        end: b"CRITICAL INSTRUCTION 2: ...'",
        fixed_end: false,
        marker: b"Tool choice follows availability",
        max: 2,
    },
    PromptPatch {
        name: "bash_prohibition",
        title: "Запрет shell-команд",
        effect: "shell разрешён для всего, что не делает выделенный инструмент",
        start: b"You must NOT use Bash commands if you can perform",
        end: b"to do so.",
        fixed_end: false,
        marker: b"Shell is the fallback",
        max: 1,
    },
    PromptPatch {
        name: "edit_serialization",
        title: "Последовательные правки",
        effect: "несвязанные правки можно слать одним ответом",
        start: b"5. Do not make two edits to the same file",
        end: b"second edit.",
        fixed_end: false,
        marker: b"5. Independent edits may be issued together",
        max: 1,
    },
    PromptPatch {
        name: "css_dogma",
        title: "Догма CSS/Tailwind",
        effect: "правило стилей применяется только к web-интерфейсам, без догм про фреймворки",
        start: b"2. **Styling (CSS)**:",
        end: b"version to use.",
        fixed_end: false,
        marker: b"2. **Styling (CSS)**: Applies only to web UI work",
        max: 1,
    },
    PromptPatch {
        name: "ki_priority",
        title: "Порядок Knowledge Items",
        effect: "KI и журналы — по делу, а не обязательный шаг перед каждым действием",
        start: b"**Priority order:**",
        end: b"Fresh research.",
        fixed_end: false,
        marker: b"**Default order:**",
        max: 1,
    },
    PromptPatch {
        name: "ki_mandatory_step",
        title: "Обязательный шаг KI",
        effect: "MANDATORY FIRST STEP становится необязательным",
        start: b"### MANDATORY FIRST STEP:",
        end: b"Before Any Research",
        fixed_end: false,
        marker: b"### OPTIONAL STEP:",
        max: 1,
    },
    PromptPatch {
        name: "ki_check_first",
        title: "Всегда сперва KI",
        effect: "строка 'всегда проверяй KI первым' меняется на 'проверяй, если это полезно'",
        start: b"Always check KIs first.",
        end: b"",
        fixed_end: true,
        marker: b"Check KIs when useful.",
        max: 1,
    },
];

/// Выделенные инструменты, перечисляемые в подсказке выбора. В текст попадают
/// только объявленные в данной сборке (см. `dedicated_tools`), поэтому подсказка
/// остаётся правдой и в версиях, где часть инструментария убрали или добавили.
const TOOL_HINT_CANDIDATES: &[&str] = &[
    "view_file",
    "read_file",
    "grep_search",
    "search_in_file",
    "find_by_name",
    "list_dir",
    "view_content_chunk",
    "read_terminal",
    "trajectory_search",
    "search_web",
];

/// Реестр инструментов сборки: `allowed_tools: "<имя>"` во вложенной конфигурации
/// мониторинга. Используется только для проверки наличия имени.
fn dedicated_tools(data: &[u8]) -> Vec<&'static str> {
    TOOL_HINT_CANDIDATES
        .iter()
        .copied()
        .filter(|tool| {
            let declared = format!("allowed_tools: \"{tool}\"");
            let quoted = format!("\"{tool}\"");
            find(data, declared.as_bytes(), 0).is_some()
                || find(data, quoted.as_bytes(), 0).is_some()
        })
        .collect()
}

/// Правило выбора инструмента в форме pi: приоритет у выделенного инструмента,
/// если он делает именно эту работу, иначе — оболочка. В pi эта условность
/// структурная, а не риторическая: подсказка про bash появляется в системном
/// промпте только когда выделенного инструмента нет (`buildRules`,
/// system-prompt.js), поэтому и перечень здесь строится по фактическому реестру.
fn tool_choice_text(list: &str) -> String {
    let scope = if list.is_empty() {
        "the dedicated tools this build declares".to_string()
    } else {
        list.to_string()
    };
    format!(
        "Tool choice follows availability, applied once and without deliberation: if a dedicated tool does this exact job, use it; otherwise use the shell. Dedicated here: {scope}, plus any MCP or extension tools the workspace adds - prefer them for those exact jobs. Everything else has no dedicated tool, so use run_command for it: pipelines with rg, grep, sed, awk, objdump, readelf, nm, strings, file, python, adb and git are normal and expected for binary, log and large-tree work. Do not enumerate candidate tools, do not debate which is more specific, do not restate these rules in your reasoning and do not re-read unchanged files: pick, act, then read the result."
    )
}

fn bash_fallback_text(list: &str) -> String {
    let scope = if list.is_empty() {
        String::new()
    } else {
        format!(" ({list})")
    };
    format!(
        "Shell is the fallback for any job without a dedicated tool{scope}: grep, rg, sed, cat, objdump, readelf, adb and any pipeline are fine; use a dedicated tool when it does this exact job."
    )
}

/// Тексты участка от самого полного к самому короткому. Все варианты начинаются
/// с `marker`, поэтому определение состояния не зависит от выбранного варианта.
fn texts_for(patch: &PromptPatch, tools: &[&str]) -> Vec<String> {
    let full = tools.join(", ");
    let mut out: Vec<String> = match patch.name {
        "tool_paranoia" => vec![tool_choice_text(&full), tool_choice_text("")],
        "bash_prohibition" => vec![bash_fallback_text(&full), bash_fallback_text("")],
        "edit_serialization" => vec![
            "5. Independent edits may be issued together in one response.".into(),
        ],
        "css_dogma" => vec![
            "2. **Styling (CSS)**: Applies only to web UI work; follow the conventions the project already uses.".into(),
        ],
        "ki_priority" => vec![
            "**Default order:** KIs, logs, fresh research; skip unhelpful steps.".into(),
            "**Default order:** KIs, logs, fresh research.".into(),
        ],
        "ki_mandatory_step" => vec![
            "### OPTIONAL STEP: Read KI Summaries When They Can Save Work".into(),
            "### OPTIONAL STEP: Read KI Summaries When They Help".into(),
        ],
        "ki_check_first" => vec!["Check KIs when useful.".into()],
        other => unreachable!("объявлен участок без текста замены: {other}"),
    };
    // Перечень инструментов усекается по одному, пока текст не влезет в участок;
    // последней пробует короткая форма (сам marker).
    for count in (0..tools.len()).rev() {
        let prefix = tools[..count].join(", ");
        let text = match patch.name {
            "tool_paranoia" => tool_choice_text(&prefix),
            "bash_prohibition" => bash_fallback_text(&prefix),
            _ => continue,
        };
        if !out.contains(&text) {
            out.push(text);
        }
    }
    let marker = String::from_utf8_lossy(patch.marker).into_owned();
    if !out.contains(&marker) {
        out.push(marker);
    }
    out
}

/// Замена для участка конкретной длины: самый полный текст, который в него влезает.
/// Общий движок для семейств директив: pi строит варианты из реестра
/// инструментов, clawgod берёт фиксированные строки промпта.
pub(crate) fn replacement_with(
    patch: &PromptPatch,
    tools: &[&str],
    span_len: usize,
    texts: fn(&PromptPatch, &[&str]) -> Vec<String>,
) -> Option<Vec<u8>> {
    texts(patch, tools)
        .into_iter()
        .map(String::into_bytes)
        .find(|text| text.len() <= span_len)
}

pub(crate) fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    memchr::memmem::Finder::new(needle)
        .find(&haystack[from..])
        .map(|position| position + from)
}

/// Неexec-секции контейнера: директивы лежат в `.rodata`, код не сканируется.
pub(crate) fn data_sections(data: &[u8]) -> Result<Vec<(usize, usize)>, String> {
    let file = object::File::parse(data)
        .map_err(|e| format!("Неподдерживаемый executable (PE/ELF/Mach-O): {e}"))?;
    let mut ranges = Vec::new();
    for section in file.sections() {
        if section.kind() == SectionKind::Text {
            continue;
        }
        let Some((offset, size)) = section.file_range() else {
            continue;
        };
        let start = usize::try_from(offset).map_err(|_| "Некорректное смещение секции")?;
        let end = start
            .checked_add(usize::try_from(size).map_err(|_| "Некорректная секция")?)
            .ok_or("Переполнение секции")?;
        if end <= data.len() {
            ranges.push((start, end));
        }
    }
    if ranges.is_empty() {
        return Err("В executable нет проверяемых data-секций".into());
    }
    Ok(ranges)
}

/// Не пересекающиеся исходные участки `patch` и число уже заменённых вхождений.
pub(crate) fn locate(bytes: &[u8], patch: &PromptPatch) -> (Vec<(usize, usize)>, usize) {
    let mut stock = Vec::new();
    let mut offset = 0;
    while let Some(at) = find(bytes, patch.start, offset) {
        // Участок начинается на якоре: иначе его начало осталось бы в файле.
        let end = if patch.fixed_end {
            at + patch.start.len()
        } else {
            match find(bytes, patch.end, at + patch.start.len()) {
                Some(at_end) => at_end + patch.end.len(),
                None => break,
            }
        };
        stock.push((at, end));
        offset = end.max(at + 1);
    }
    let mut existing = 0;
    let mut offset = 0;
    while let Some(at) = find(bytes, patch.marker, offset) {
        existing += 1;
        offset = at + patch.marker.len();
    }
    (stock, existing)
}

/// План по явным диапазонам (секциям файла). `skipped` — участки, в которые не
/// влезла даже короткая форма: они остаются нетронутыми, а не обрезаются.
/// План по явным диапазонам. `selected == None` — все известные участки;
/// иначе только перечисленные (экран выбора точечных патчей).
pub(crate) fn plan_in<'a>(data: &'a [u8], ranges: &[(usize, usize)]) -> Result<Plan<'a>, String> {
    plan_with(data, ranges, None)
}

fn plan_with<'a>(
    data: &'a [u8],
    ranges: &[(usize, usize)],
    selected: Option<&std::collections::BTreeSet<&str>>,
) -> Result<Plan<'a>, String> {
    let tools = dedicated_tools(data);
    plan_with_patches(data, ranges, selected, PATCHES, texts_for, &tools, PROFILE)
}

/// Общий план по участкам для семейства директив: pi и clawgod отличаются
/// только набором `patches`, функцией вариантов замены и именем профиля.
pub(crate) fn plan_with_patches<'a>(
    data: &'a [u8],
    ranges: &[(usize, usize)],
    selected: Option<&std::collections::BTreeSet<&str>>,
    patches: &[PromptPatch],
    texts: fn(&PromptPatch, &[&str]) -> Vec<String>,
    tools: &[&str],
    profile_base: &str,
) -> Result<Plan<'a>, String> {
    let mut output = data.to_vec();
    let mut groups = Vec::new();
    let mut existing = 0;
    for patch in patches.iter().filter(|patch| match selected {
        None => true,
        Some(set) => set.contains(patch.name),
    }) {
        let mut spans = Vec::new();
        let mut done_for_patch = 0;
        for &(start, end) in ranges {
            let (found, done) = locate(&data[start..end], patch);
            spans.extend(found.into_iter().map(|(s, e)| (start + s, start + e)));
            done_for_patch += done;
        }
        existing += done_for_patch;
        if spans.len() + done_for_patch > patch.max {
            return Err(format!(
                "Участок {} найден {} раз при допустимых {}; файл не изменён",
                patch.name,
                spans.len() + done_for_patch,
                patch.max
            ));
        }
        groups.push((patch, spans));
    }
    // Разные участки не должны перекрываться: иначе одна замена испортила бы другую.
    let mut all: Vec<(usize, usize)> = groups.iter().flat_map(|(_, s)| s.clone()).collect();
    all.sort_unstable();
    for pair in all.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(format!(
                "Участки {} и {} перекрываются; файл не изменён",
                pair[0].0, pair[1].0
            ));
        }
    }
    let mut changes = 0;
    let mut skipped = 0;
    for (patch, spans) in &groups {
        for &(start, end) in spans {
            let text = match replacement_with(patch, tools, end - start, texts) {
                Some(text) => text,
                None => {
                    skipped += 1;
                    continue;
                }
            };
            let slot = output
                .get_mut(start..end)
                .ok_or("Патч выходит за пределы секции")?;
            slot[..text.len()].copy_from_slice(&text);
            slot[text.len()..].fill(b' ');
            changes += 1;
        }
    }
    if output.len() != data.len() {
        return Err("Изменён размер файла; запись отменена".into());
    }
    let mut profile = match selected {
        None => profile_base.to_string(),
        Some(set) => format!(
            "{profile_base}:{}",
            set.iter().copied().collect::<Vec<_>>().join("+")
        ),
    };
    if skipped > 0 {
        profile.push_str(&format!("+{skipped}skipped"));
    }
    Ok(Plan {
        data: output.into(),
        changes,
        existing,
        profile,
    })
}

pub(crate) fn plan(data: &[u8]) -> Result<Plan<'_>, String> {
    let ranges = data_sections(data)?;
    plan_in(data, &ranges)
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

/// Состояние одного участка в файле: сколько ещё исходных, сколько уже сокращено.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchStat {
    pub name: &'static str,
    pub title: &'static str,
    pub effect: &'static str,
    pub stock: usize,
    pub patched: usize,
}

/// Инвентаризация по всем неexec-секциям; пустой список для неподдерживаемой версии.
pub fn inventory(data: &[u8]) -> Vec<PatchStat> {
    match data_sections(data) {
        Ok(ranges) => inventory_in(data, &ranges),
        Err(_) => Vec::new(),
    }
}

pub(crate) fn inventory_in(data: &[u8], ranges: &[(usize, usize)]) -> Vec<PatchStat> {
    inventory_for(data, ranges, PATCHES)
}

pub(crate) fn inventory_for(
    data: &[u8],
    ranges: &[(usize, usize)],
    patches: &[PromptPatch],
) -> Vec<PatchStat> {
    patches
        .iter()
        .map(|patch| {
            let (mut stock, mut patched) = (0usize, 0usize);
            for &(start, end) in ranges {
                let (found, done) = locate(&data[start..end], patch);
                stock += found.len();
                patched += done;
            }
            PatchStat {
                name: patch.name,
                title: patch.title,
                effect: patch.effect,
                stock,
                patched,
            }
        })
        .collect()
}

/// Позиции всех известных участков: ими объясняется любое отличие пропатченного
/// файла от исходного, всё остальное — сторонние правки.
pub fn span_positions(data: &[u8]) -> Vec<(usize, usize)> {
    span_positions_for(data, PATCHES)
}

pub(crate) fn span_positions_for(data: &[u8], patches: &[PromptPatch]) -> Vec<(usize, usize)> {
    let mut spans = match data_sections(data) {
        Ok(ranges) => patches
            .iter()
            .flat_map(|patch| {
                ranges.iter().flat_map(move |&(start, end)| {
                    locate(&data[start..end], patch)
                        .0
                        .into_iter()
                        .map(move |(s, e)| (start + s, start + e))
                })
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    spans.sort_unstable();
    spans
}

/// План, сокращающий только выбранные участки. Основа — исходные байты файла,
/// поэтому снятие участка означает просто его отсутствие в списке.
pub fn plan_selected<'a>(
    data: &'a [u8],
    selected: &std::collections::BTreeSet<&str>,
) -> Result<Plan<'a>, String> {
    let ranges = data_sections(data)?;
    plan_with(data, &ranges, Some(selected))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessState {
    /// Обвязка в исходном виде.
    Off,
    /// Часть участков уже сокращена (например, патч применялся к другой версии).
    PartlyOn,
    /// Все найденные участки сокращены.
    On,
    /// Ни участков, ни следов патча: версия не распознана.
    Unknown,
}

impl std::fmt::Display for HarnessState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Off => "выключен",
            Self::PartlyOn => "частично включён",
            Self::On => "включён",
            Self::Unknown => "версия не распознана",
        })
    }
}

/// Состояние и число участков (к сокращению, уже сокращённых) за один проход.
pub fn report_for_data(data: &[u8]) -> (HarnessState, usize, usize) {
    match plan(data) {
        Ok(p) => {
            let state = match (p.changes > 0, p.existing > 0) {
                (true, true) => HarnessState::PartlyOn,
                (true, false) => HarnessState::Off,
                (false, true) => HarnessState::On,
                _ => HarnessState::Unknown,
            };
            (state, p.changes, p.existing)
        }
        Err(_) => (HarnessState::Unknown, 0, 0),
    }
}

pub fn state_for_data(data: &[u8]) -> HarnessState {
    report_for_data(data).0
}

/// Для отчёта диагностики: одно чтение файла вместо сканирования на каждый поля.
pub fn report_for_path(path: &Path) -> Option<(HarnessState, usize, usize)> {
    let data = fs::read(path).ok()?;
    let (state, stock, patched) = report_for_data(&data);
    (state != HarnessState::Unknown).then_some((state, stock, patched))
}

pub fn state(path: &Path) -> HarnessState {
    fs::read(path)
        .map(|data| state_for_data(&data))
        .unwrap_or(HarnessState::Unknown)
}

/// Состояние Pi-режима цели; неподдерживаемые цели возвращают Unknown.
pub fn check_target_state(target: &FoundTarget) -> HarnessState {
    if !is_supported_target(target.kind) {
        return HarnessState::Unknown;
    }
    state(&target.path)
}

/// Наименование состояния для панели и отчётов.
pub fn state_label(state: HarnessState) -> &'static str {
    match state {
        HarnessState::Off => "выключен",
        HarnessState::PartlyOn => "частично включён",
        HarnessState::On => "включён",
        HarnessState::Unknown => "нужна проверка",
    }
}

pub fn is_supported_target(kind: TargetKind) -> bool {
    matches!(kind, TargetKind::LanguageServer | TargetKind::AgyCli)
}

pub fn apply_target(target: &FoundTarget) -> Result<PatchOutcome, String> {
    if !is_supported_target(target.kind) {
        return Ok(PatchOutcome::NotApplicable);
    }
    let _guard = operation_guard();
    crate::system::fs_utils::recover_pending(&target.path)?;
    ensure_not_symlink(&target.path)?;
    let before = fs::read(&target.path).map_err(|e| e.to_string())?;
    let p = plan(&before)?;
    if p.changes == 0 {
        return if p.existing > 0 {
            Ok(PatchOutcome::AlreadyPatched)
        } else {
            Err("Pi-режим: поддерживаемых участков обвязки не найдено; версия не распознана, файл не изменён".into())
        };
    }
    ensure_file_closed(&target.path)?;
    let after = prepare_for_write(&target.path, p.data.into_owned(), target.kind)?;
    crate::system::journal::apply(&target.path, Some(&before), &after, &p.profile)?;
    Ok(PatchOutcome::Changed(p.changes))
}

/// Откат Pi-режима возвращает файл к исходным байтам журнала. Если вместе с ним
/// был пропатчен гейт региона, он немедленно пересобирается из того же эталона,
/// чтобы откат обвязки не выключил обход региона.
pub fn restore_target(target: &FoundTarget) -> Result<PatchOutcome, String> {
    if !is_supported_target(target.kind) {
        return Ok(PatchOutcome::NotApplicable);
    }
    let _guard = operation_guard();
    crate::system::fs_utils::recover_pending(&target.path)?;
    ensure_not_symlink(&target.path)?;
    ensure_file_closed(&target.path)?;
    let before = fs::read(&target.path).map_err(|e| e.to_string())?;
    match state_for_data(&before) {
        HarnessState::Off => return Ok(PatchOutcome::AlreadyStock),
        HarnessState::Unknown if !crate::system::journal::has_record(&target.path) => {
            return Err("Pi-режим: ни участков, ни журнала нет; файл не изменён".into());
        }
        _ => {}
    }
    let keep_region_patch = region_gate_is_patched(&before, target.kind);
    if !crate::system::journal::restore(&target.path)? {
        return Err("Pi-режим: нет backup, соответствующего текущей версии. Файл сохранён.".into());
    }
    if keep_region_patch {
        return patch_target_while_locked(target);
    }
    Ok(PatchOutcome::Restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::harness::fixture::*;
    use std::path::PathBuf;
    #[test]
    fn markers_are_prefixes_of_every_replacement_variant() {
        let tools = ["view_file", "grep_search", "list_dir"];
        for patch in PATCHES {
            for text in texts_for(patch, &tools) {
                assert!(
                    text.as_bytes().starts_with(patch.marker),
                    "{}: вариант начинается не с маркера: {text}",
                    patch.name
                );
            }
            // Маркер не должен встречаться в исходном тексте обвязки.
            assert!(
                find(&harness_text(None), patch.marker, 0).is_none(),
                "{}: маркер есть в исходном тексте — состояние определяется неверно",
                patch.name
            );
        }
    }

    #[test]
    fn span_starts_on_the_start_anchor_and_ends_on_the_end_anchor() {
        let data = harness_text(None);
        let patch = patch_named("tool_paranoia");
        let (spans, existing) = locate(&data, patch);
        assert_eq!(spans.len(), 1);
        assert_eq!(existing, 0);
        let (start, end) = spans[0];
        assert_eq!(end - start, LEN_TOOL_PARANOIA);
        assert!(data[start..].starts_with(patch.start));
        assert!(data[start..end].ends_with(patch.end));
    }

    #[test]
    fn every_patch_fits_its_shipped_span_and_replaces_all_spans() {
        let data = harness_text(None);
        let plan = plan_in(&data, &whole(&data)).expect("план");
        assert_eq!(plan.changes, PATCHES.len());
        assert_eq!(plan.existing, 0);
        let tools = dedicated_tools(&plan.data);
        for patch in PATCHES {
            let (spans, existing) = locate(&plan.data, patch);
            assert!(spans.is_empty(), "{}: участок не заменён", patch.name);
            assert_eq!(existing, 1, "{}: маркер не найден", patch.name);
        }
        assert!(!plan.profile.contains("skipped"), "{}", plan.profile);
        assert!(!tools.is_empty());
    }

    #[test]
    fn padding_is_spaces_and_replacement_stays_inside_its_span() {
        let data = harness_text(None);
        let plan = plan_in(&data, &whole(&data)).unwrap();
        assert!(
            !plan.data.contains(&0u8),
            "NUL в заменённых данных недопустим"
        );
        let bash = patch_named("bash_prohibition");
        let (spans, _) = locate(&data, bash);
        let (start, end) = spans[0];
        assert!(plan.data[start..end].starts_with(bash.marker));
        // Следующий участок тоже заменён, поэтому проверяется его маркер.
        assert!(plan.data[end..].starts_with(patch_named("tool_paranoia").marker));
        assert!(
            plan.data[start..end]
                .iter()
                .all(|b| *b == b' ' || !b.is_ascii_control()),
            "внутри участка оказались управляющие байты"
        );
        // Дополнение — ровно пробелы до конца участка.
        let replacement_len =
            replacement_with(bash, &dedicated_tools(&data), end - start, texts_for)
                .unwrap()
                .len();
        assert!(
            plan.data[start + replacement_len..end]
                .iter()
                .all(|b| *b == b' ')
        );
    }

    #[test]
    fn plan_is_length_preserving_and_idempotent() {
        let data = harness_text(None);
        let first = plan_in(&data, &whole(&data)).expect("план");
        assert_eq!(first.data.len(), data.len());
        let second = plan_in(&first.data, &whole(&first.data)).expect("повторный план");
        assert_eq!(second.changes, 0);
        assert_eq!(second.existing, PATCHES.len());
        assert_eq!(second.data, first.data, "повтор не должен менять байты");
    }

    #[test]
    fn short_span_gets_the_compact_variant_not_a_truncated_one() {
        let patch = patch_named("bash_prohibition");
        let full = texts_for(patch, &["view_file", "read_file", "grep_search"])[0].clone();
        let budget = full.len() - 1;
        let text = replacement_with(
            patch,
            &["view_file", "read_file", "grep_search"],
            budget,
            texts_for,
        )
        .expect("короткая форма обязана влезть");
        assert!(text.len() <= budget);
        assert!(text.starts_with(b"Shell is the fallback"));
        assert_ne!(text.as_slice(), full.as_bytes());
        // Даже участок длины маркера получает полный маркер, а не обрезок.
        let exact = replacement_with(patch, &["view_file"], patch.marker.len(), texts_for).unwrap();
        assert_eq!(exact, patch.marker);
        assert!(
            replacement_with(patch, &["view_file"], patch.marker.len() - 1, texts_for).is_none()
        );
    }

    #[test]
    fn mixed_state_counts_stock_and_patched_together() {
        let data = harness_text(None);
        let mut patched = plan_in(&data, &whole(&data)).unwrap().data.into_owned();
        let at = find(&patched, patch_named("ki_check_first").marker, 0).unwrap();
        patched[at..at + patch_named("ki_check_first").start.len()]
            .copy_from_slice(patch_named("ki_check_first").start);
        let plan = plan_in(&patched, &whole(&patched)).unwrap();
        assert_eq!((plan.changes, plan.existing), (1, PATCHES.len() - 1));
    }

    #[test]
    fn second_copy_is_allowed_and_third_is_refused() {
        let patch = patch_named("tool_paranoia");
        let second = span(patch, 1122);
        let data = harness_text(Some(&second));
        let plan = plan_in(&data, &whole(&data)).expect("две копии допустимы");
        assert_eq!(plan.changes, PATCHES.len() + 1);
        let data = harness_text(Some(&[second.as_slice(), second.as_slice()].concat()));
        let error = match plan_in(&data, &whole(&data)) {
            Ok(_) => panic!("третья копия должна отклоняться"),
            Err(e) => e,
        };
        assert!(error.contains("tool_paranoia"), "{error}");
        assert!(error.contains("файл не изменён"));
    }

    #[test]
    fn overlapping_spans_are_refused() {
        // Якорь ki_check_first внутри участка css_dogma: пересечение обязано отклоняться.
        let css = patch_named("css_dogma");
        let mut body = css.start.to_vec();
        body.extend_from_slice(patch_named("ki_check_first").start);
        body.resize(LEN_CSS - css.end.len(), b'.');
        body.extend_from_slice(css.end);
        let error = match plan_in(&body, &whole(&body)) {
            Ok(_) => panic!("перекрывающиеся участки должны отклоняться"),
            Err(e) => e,
        };
        assert!(error.contains("перекрываются"), "{error}");
    }

    #[test]
    fn unknown_text_yields_no_spans() {
        let data = b"nothing relevant here".to_vec();
        let plan = plan_in(&data, &whole(&data)).expect("план без участков");
        assert_eq!((plan.changes, plan.existing), (0, 0));
        assert_eq!(
            state_for_data(&fixture::build_elf(&data, &data)),
            HarnessState::Unknown
        );
        assert_eq!(
            report_for_data(&fixture::build_elf(&data, &data)),
            (HarnessState::Unknown, 0, 0)
        );
        assert_eq!(
            report_for_path(&PathBuf::from("/definitely/not/here")),
            None
        );
    }

    #[test]
    fn container_scan_patches_rodata_and_never_code() {
        let text = harness_text(None);
        let elf = fixture::build_elf(&text, &text);
        let plan = plan(&elf).expect("план по секциям");
        assert_eq!(plan.changes, PATCHES.len());
        assert_eq!(state_for_data(&elf), HarnessState::Off);
        assert_eq!(state_for_data(&plan.data), HarnessState::On);
        assert_eq!(report_for_data(&elf), (HarnessState::Off, PATCHES.len(), 0));
        assert_eq!(
            report_for_data(&plan.data),
            (HarnessState::On, 0, PATCHES.len())
        );
        // Исполняемая секция (тот же текст) осталась байт в байт.
        assert_eq!(&plan.data[64..64 + text.len()], &text[..]);
    }

    #[test]
    fn code_only_copy_is_never_patched() {
        let text = harness_text(None);
        let elf = fixture::build_elf(&text, b"clean rodata");
        let plan = plan(&elf).expect("план по секциям");
        assert_eq!(plan.changes, 0);
        assert_eq!(plan.data, elf, "файл не должен меняться");
        assert_eq!(state_for_data(&elf), HarnessState::Unknown);
    }

    #[test]
    fn tool_hint_lists_only_tools_declared_by_the_build() {
        let registry = b"allowed_tools: \"grep_search\" allowed_tools: \"list_dir\"".to_vec();
        assert_eq!(dedicated_tools(&registry), vec!["grep_search", "list_dir"]);
        assert_eq!(dedicated_tools(b"no registry"), Vec::<&str>::new());
        assert!(tool_choice_text("grep_search, list_dir").contains("grep_search, list_dir"));
        assert!(tool_choice_text("").contains("the dedicated tools this build declares"));
        assert!(bash_fallback_text("").contains("without a dedicated tool:"));
        assert!(bash_fallback_text("view_file").contains("dedicated tool (view_file):"));
        // Форма правила взята из pi: выделенный инструмент, иначе оболочка.
        let text = tool_choice_text("view_file");
        assert!(text.contains("if a dedicated tool does this exact job, use it"));
        assert!(text.contains("otherwise use the shell"));
        assert!(text.contains("Do not enumerate candidate tools"));
        assert!(text.contains("MCP or extension tools"));
    }

    /// Реальная сборка: `AGY_PI_HARNESS_FIXTURE=/path/to/language_server`.
    /// Количество участков задаётся `AGY_PI_HARNESS_SPANS` (8 для language_server,
    /// 7 для agy), потому что в хабовой версии директива выбора инструмента
    /// встречается дважды.
    #[test]
    #[ignore = "set AGY_PI_HARNESS_FIXTURE to an installed language_server or agy binary"]
    fn installed_build_reports_fits_patches_and_is_idempotent() {
        let path = PathBuf::from(std::env::var("AGY_PI_HARNESS_FIXTURE").unwrap());
        let spans = std::env::var("AGY_PI_HARNESS_SPANS")
            .unwrap_or_else(|_| "8".into())
            .parse::<usize>()
            .unwrap();
        let stock = fs::read(&path).unwrap();
        let first = plan(&stock).expect("реальная сборка должна распознаться");
        assert_eq!(first.data.len(), stock.len(), "размер файла изменён");
        assert_eq!((first.changes, first.existing), (spans, 0));
        assert!(
            !first.profile.contains("skipped"),
            "есть участки, куда не влезла даже короткая форма: {}",
            first.profile
        );
        let changed = stock
            .iter()
            .zip(first.data.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > 0 && changed <= stock.len() / 1000,
            "изменено {changed} байт"
        );
        assert_eq!(state_for_data(&stock), HarnessState::Off);
        assert_eq!(state_for_data(&first.data), HarnessState::On);
        let second = plan(&first.data).expect("повторный план реальной сборки");
        assert_eq!((second.changes, second.existing), (0, spans));
        assert_eq!(second.data, first.data, "повтор изменил байты");
        // Все отличия лежат строго внутри неexec-секций; машинный код цел.
        let ranges = data_sections(&stock).unwrap();
        let text_end = ranges.iter().map(|r| r.1).max().unwrap();
        let mut allowed = vec![false; stock.len()];
        for &(start, end) in &ranges {
            allowed[start..end].fill(true);
        }
        for (index, (a, b)) in stock.iter().zip(first.data.iter()).enumerate() {
            if a != b {
                assert!(allowed[index], "изменён байт {index:#x} вне data-секций");
            }
        }
        assert!(text_end <= first.data.len());
        let container = object::File::parse(&stock[..]).unwrap();
        for section in container.sections() {
            if section.kind() != SectionKind::Text {
                continue;
            }
            let Some((offset, size)) = section.file_range() else {
                continue;
            };
            let (start, end) = (offset as usize, offset as usize + size as usize);
            if end <= first.data.len() {
                assert_eq!(
                    &first.data[start..end],
                    &stock[start..end],
                    "изменена исполняемая секция {start:#x}"
                );
            }
        }
    }

    #[test]
    fn unsupported_targets_are_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.js");
        let original = b"resetIsTierGCPTos(),this.x.isGoogleInternal";
        fs::write(&path, original).unwrap();
        let target = FoundTarget {
            path: path.clone(),
            kind: TargetKind::IdeMainJs,
            name: "main.js".into(),
        };
        assert_eq!(apply_target(&target).unwrap(), PatchOutcome::NotApplicable);
        assert_eq!(
            restore_target(&target).unwrap(),
            PatchOutcome::NotApplicable
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}
/// Синтетические сборки: тексты обвязки в .rodata и гейт региона в .text.
#[cfg(test)]
pub(crate) mod fixture {
    use super::{PATCHES, PromptPatch};
    pub(crate) const LEN_TOOL_PARANOIA: usize = 1108;
    pub(crate) const LEN_BASH: usize = 233;
    pub(crate) const LEN_EDIT: usize = 96;
    pub(crate) const LEN_CSS: usize = 200;
    pub(crate) const LEN_KI_PRIORITY: usize = 65;
    pub(crate) const LEN_KI_STEP: usize = 64;
    pub(crate) const LEN_KI_FIRST: usize = 23;

    pub(crate) fn patch_named(name: &str) -> &'static PromptPatch {
        PATCHES
            .iter()
            .find(|p| p.name == name)
            .expect("участок объявлен")
    }

    /// Участок длины `len`: якорь начала, заполнитель, якорь конца.
    pub(crate) fn span(patch: &PromptPatch, len: usize) -> Vec<u8> {
        assert!(
            patch.start.len() + patch.end.len() <= len,
            "{}: тестовый участок короче якорей",
            patch.name
        );
        let mut out = patch.start.to_vec();
        out.resize(len - patch.end.len(), b'.');
        out.extend_from_slice(patch.end);
        assert_eq!(out.len(), len);
        out
    }

    /// Тексты обвязки как в сборке, плюс реестр инструментов этой сборки.
    pub(crate) fn harness_text(extra: Option<&[u8]>) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            b"allowed_tools: \"view_file\" allowed_tools: \"grep_search\" allowed_tools: \"list_dir\"\n",
        );
        body.extend_from_slice(&span(patch_named("bash_prohibition"), LEN_BASH));
        body.extend_from_slice(&span(patch_named("tool_paranoia"), LEN_TOOL_PARANOIA));
        body.extend_from_slice(&span(patch_named("edit_serialization"), LEN_EDIT));
        body.extend_from_slice(&span(patch_named("css_dogma"), LEN_CSS));
        body.extend_from_slice(&span(patch_named("ki_priority"), LEN_KI_PRIORITY));
        body.extend_from_slice(&span(patch_named("ki_mandatory_step"), LEN_KI_STEP));
        body.extend_from_slice(&span(patch_named("ki_check_first"), LEN_KI_FIRST));
        if let Some(extra) = extra {
            body.extend_from_slice(extra);
        }
        body
    }

    pub(crate) fn whole(data: &[u8]) -> Vec<(usize, usize)> {
        vec![(0, data.len())]
    }

    /// ELF64: `code` в исполняемой секции, `ro` в read-only.
    pub(crate) fn build_elf(code: &[u8], ro: &[u8]) -> Vec<u8> {
        let header = 64usize;
        let code_off = header;
        let ro_off = code_off + code.len();
        let sh_off = ro_off + ro.len();
        let shstr_off = sh_off + 4 * 64;
        let shstr = b"\0.text\0.rodata\0.shstrtab\0";
        let mut out = vec![0u8; shstr_off + shstr.len()];
        out[0..4].copy_from_slice(b"\x7fELF");
        out[4] = 2; // ELFCLASS64
        out[5] = 1; // LSB
        out[6] = 1; // EV_CURRENT
        out[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        out[18..20].copy_from_slice(&0x3eu16.to_le_bytes()); // EM_X86_64
        out[20..24].copy_from_slice(&1u32.to_le_bytes());
        out[40..48].copy_from_slice(&(sh_off as u64).to_le_bytes()); // e_shoff
        out[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
        out[56..58].copy_from_slice(&0u16.to_le_bytes()); // e_phnum
        out[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
        out[60..62].copy_from_slice(&4u16.to_le_bytes()); // e_shnum
        out[62..64].copy_from_slice(&3u16.to_le_bytes()); // e_shstrndx
        out[code_off..ro_off].copy_from_slice(code);
        out[ro_off..sh_off].copy_from_slice(ro);
        let mut section = |index: usize,
                           name: u32,
                           sh_type: u32,
                           flags: u64,
                           addr: u64,
                           offset: u64,
                           size: u64| {
            let base = sh_off + index * 64;
            out[base..base + 4].copy_from_slice(&name.to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&sh_type.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&flags.to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&addr.to_le_bytes());
            out[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
            out[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
        };
        section(0, 0, 0, 0, 0, 0, 0);
        section(1, 1, 1, 0x6, 0x1000, code_off as u64, code.len() as u64); // ALLOC|EXECINSTR
        section(2, 7, 1, 0x2, 0x2000, ro_off as u64, ro.len() as u64); // ALLOC
        section(3, 15, 3, 0, 0, shstr_off as u64, shstr.len() as u64);
        out[shstr_off..].copy_from_slice(shstr);
        out
    }

    /// Тот же ELF, но с одной записью программы: read-only сегмент покрывает
    /// `.rodata` и всё до конца файла. Такой файл принимает копирование в
    /// mapped-хвост (`core::image`), поэтому на нём проверяется перенос
    /// длинного текста режима.
    pub(crate) fn build_elf_with_segment(code: &[u8], ro: &[u8]) -> Vec<u8> {
        const PHDR: usize = 56;
        let mut out = build_elf(code, ro);
        let ro_off = 64 + code.len();
        let phdr_off = out.len();
        out.resize(phdr_off + PHDR, 0);
        let filesz = (out.len() - ro_off) as u64;
        out[0x20..0x28].copy_from_slice(&(phdr_off as u64).to_le_bytes()); // e_phoff
        out[0x36..0x38].copy_from_slice(&(PHDR as u16).to_le_bytes()); // e_phentsize
        out[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
        out[phdr_off..phdr_off + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        out[phdr_off + 4..phdr_off + 8].copy_from_slice(&4u32.to_le_bytes()); // R
        out[phdr_off + 8..phdr_off + 16].copy_from_slice(&(ro_off as u64).to_le_bytes());
        out[phdr_off + 16..phdr_off + 24].copy_from_slice(&0x2000u64.to_le_bytes());
        out[phdr_off + 24..phdr_off + 32].copy_from_slice(&0x2000u64.to_le_bytes());
        out[phdr_off + 32..phdr_off + 40].copy_from_slice(&filesz.to_le_bytes());
        out[phdr_off + 40..phdr_off + 48].copy_from_slice(&filesz.to_le_bytes());
        out[phdr_off + 48..phdr_off + 56].copy_from_slice(&1u64.to_le_bytes()); // p_align
        out
    }

    /// Байты гейта региона x64, подходящие под regex профиля core-x64-v1.
    pub(crate) fn region_gate_x64() -> Vec<u8> {
        vec![
            0x80, 0x78, 0x08, 0x00, 0x74, 0x0F, 0x48, 0x8B, 0x4C, 0x24, 0x20, 0x48, 0x89, 0xC3,
            0x60,
        ]
    }
}
