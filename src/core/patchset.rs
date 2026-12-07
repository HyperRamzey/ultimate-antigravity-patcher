//! Выбор точечных патчей: отмеченные пункты = желаемое состояние файлов.
//!
//! Файл всегда пересобирается из подтверждённого исходного эталона журнала:
//! гейт региона накладывается plan-ом патчера, директивы обвязки — планом
//! Pi-режима. Снятый пункт просто не накладывается, поэтому отключение любого
//! патча возвращает ровно исходные байты этого участка. Перед записью
//! проверяется, что все отличия текущего файла от эталона объясняются известными
//! патчами: правки третьего рода не затираются.
pub use crate::core::promptmode::{Prompt, PromptMode};
use crate::core::{
    clawgod,
    detector::{FoundTarget, TargetKind},
    harness, patcher,
    promptmode::{self, PromptState},
};
use std::collections::BTreeSet;
use std::fs;

pub const PROFILE: &str = "patchset-v1";

/// Пункт экрана выбора: гейт региона одним пунктом, каждая директива обвязки — своим.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemId {
    Region,
    /// Полная замена системного промпта одним из режимов.
    Prompt(PromptMode),
    Pi(&'static str),
    Clawgod(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    /// Патч включён везде, где возможен.
    On,
    /// Включён частично.
    Partial,
    /// Выключен везде.
    Off,
    /// В установленной версии таких участков нет.
    Absent,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: ItemId,
    pub title: &'static str,
    pub effect: &'static str,
    /// Целей с таким участком в текущей установке.
    pub available: usize,
    /// Из них уже пропатчено.
    pub on: usize,
    /// Из них в исходном виде.
    pub off: usize,
}

impl Item {
    pub fn state(&self) -> ItemState {
        match (self.available, self.on, self.off) {
            (0, _, _) => ItemState::Absent,
            (_, 0, _) => ItemState::Off,
            (_, on, 0) if on == self.available => ItemState::On,
            _ => ItemState::Partial,
        }
    }

    pub fn selected(&self) -> bool {
        self.state() != ItemState::Off && self.state() != ItemState::Absent
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub region: bool,
    /// Полная замена системного промпта: агентский режим и root-пресет
    /// складываются. Точечные директивы правят те же шаблоны, поэтому вместе с
    /// заменой они не применяются.
    pub prompt: Prompt,
    pub pi: BTreeSet<&'static str>,
    pub clawgod: BTreeSet<&'static str>,
}

impl Selection {
    pub fn profile(&self) -> String {
        let mut parts = Vec::new();
        if self.region {
            parts.push("region".to_string());
        }
        if !self.prompt.is_off() {
            parts.push(format!("prompt:{}", self.prompt.name()));
        } else {
            parts.extend(self.pi.iter().map(|name| (*name).to_string()));
            parts.extend(self.clawgod.iter().map(|name| format!("clawgod:{name}")));
        }
        if parts.is_empty() {
            format!("{PROFILE}:clean")
        } else {
            format!("{PROFILE}:{}", parts.join("+"))
        }
    }
}

/// Желательное состояние по текущим файлам: включено то, что уже включено.
pub fn current_selection(targets: &[FoundTarget]) -> Selection {
    let mut selection = Selection::default();
    for item in inventory(targets) {
        match item.id {
            ItemId::Prompt(mode) => {
                // Режим считается включённым только когда он включён везде.
                if item.state() == ItemState::On {
                    selection.prompt = selection.prompt.with(mode);
                }
            }
            _ if !item.selected() => {}
            ItemId::Region => selection.region = true,
            ItemId::Pi(name) => {
                selection.pi.insert(name);
            }
            ItemId::Clawgod(name) => {
                selection.clawgod.insert(name);
            }
        }
    }
    if !selection.prompt.is_off() {
        // Точечные директивы правят шаблоны, которые замена промпта стирает.
        selection.pi.clear();
        selection.clawgod.clear();
    }
    selection
}

/// Список пунктов с состоянием по всем целям установки.
pub fn inventory(targets: &[FoundTarget]) -> Vec<Item> {
    let mut region = Item {
        id: ItemId::Region,
        title: "Гейт региона",
        effect: "проверка региона и доступности моделей в IDE и CLI",
        available: 0,
        on: 0,
        off: 0,
    };
    let mut pi: Vec<Item> = harness::declared_patches()
        .into_iter()
        .map(|stat| Item {
            id: ItemId::Pi(stat.name),
            title: stat.title,
            effect: stat.effect,
            available: 0,
            on: 0,
            off: 0,
        })
        .collect();
    let mut clawgod_items: Vec<Item> = clawgod::declared_patches()
        .into_iter()
        .map(|stat| Item {
            id: ItemId::Clawgod(stat.name),
            title: stat.title,
            effect: stat.effect,
            available: 0,
            on: 0,
            off: 0,
        })
        .collect();
    let mut prompt_items: Vec<Item> = PromptMode::ALL
        .into_iter()
        .map(|mode| Item {
            id: ItemId::Prompt(mode),
            title: mode.title(),
            effect: mode.effect(),
            available: 0,
            on: 0,
            off: 0,
        })
        .collect();
    for target in targets {
        let Ok(data) = fs::read(&target.path) else {
            continue;
        };
        if let Ok(plan) = patcher::plan_region(&data, target.kind)
            && plan.changes + plan.existing > 0
        {
            region.available += 1;
            // Бинарник пропатчен целиком или не пропатчен вовсе: цель = один голос.
            region.on += usize::from(plan.existing > 0);
            region.off += usize::from(plan.changes > 0);
        }
        if harness::is_supported_target(target.kind) {
            for stat in harness::inventory(&data) {
                if let Some(item) = pi.iter_mut().find(|item| item.id == ItemId::Pi(stat.name))
                    && stat.stock + stat.patched > 0
                {
                    item.available += 1;
                    item.on += usize::from(stat.patched > 0);
                    item.off += usize::from(stat.stock > 0);
                }
            }
        }
        if clawgod::is_supported_target(target.kind) {
            for stat in clawgod::inventory(&data) {
                if let Some(item) = clawgod_items
                    .iter_mut()
                    .find(|item| item.id == ItemId::Clawgod(stat.name))
                    && stat.stock + stat.patched > 0
                {
                    item.available += 1;
                    item.on += usize::from(stat.patched > 0);
                    item.off += usize::from(stat.stock > 0);
                }
            }
        }
        if harness::is_supported_target(target.kind) {
            let state = promptmode::state_for_data(&data);
            for item in prompt_items.iter_mut() {
                let ItemId::Prompt(mode) = item.id else {
                    continue;
                };
                match state {
                    PromptState::Unknown => {}
                    PromptState::Stock => {
                        item.available += 1;
                        item.off += 1;
                    }
                    PromptState::Applied(active) => {
                        item.available += 1;
                        if active.has(mode) {
                            item.on += 1;
                        } else {
                            item.off += 1;
                        }
                    }
                }
            }
        }
    }
    let mut items = Vec::with_capacity(pi.len() + clawgod_items.len() + prompt_items.len() + 1);
    items.push(region);
    items.extend(prompt_items);
    items.extend(pi);
    items.extend(clawgod_items);
    items
}

/// Результат по одной цели: число изменённых участков (0 — файл уже вdesired виде).
pub fn apply_target(target: &FoundTarget, selection: &Selection) -> Result<usize, String> {
    let _guard = patcher::operation_guard();
    crate::system::fs_utils::recover_pending(&target.path)?;
    patcher::ensure_not_symlink(&target.path)?;
    let before = fs::read(&target.path).map_err(|e| e.to_string())?;
    let rebuilt = rebuild(target, &before, selection)?;
    if rebuilt.data == before {
        return Ok(0);
    }
    patcher::ensure_file_closed(&target.path)?;
    let after = patcher::prepare_for_write(&target.path, rebuilt.data, target.kind)?;
    crate::system::journal::apply(&target.path, Some(&before), &after, &rebuilt.profile)?;
    Ok(rebuilt.changes)
}

/// Результат пересборки: байты, которые должны лежать в файле, и цена операции.
pub(crate) struct Rebuilt {
    pub data: Vec<u8>,
    /// Число диапазонов, которые действительно меняются.
    pub changes: usize,
    pub profile: String,
}

/// Пересборка файла из исходного эталона. Принимает байты, лежащие в файле
/// сейчас, и возвращает байты, которые в нём должны быть при данном выборе.
pub(crate) fn rebuild(
    target: &FoundTarget,
    current: &[u8],
    selection: &Selection,
) -> Result<Rebuilt, String> {
    let (stock, from_journal) = stock_bytes(&target.path, current)?;
    if !from_journal
        && !selection.region
        && patcher::plan_region(&stock, target.kind).is_ok_and(|plan| plan.existing > 0)
    {
        return Err(
            "гейт региона пропатчен не этим инструментом и исходного эталона нет;              отключение не выполнено"
                .into(),
        );
    }
    // Право инструмента менять байты ограничено известными участками эталона.
    let mut allowed = harness::span_positions(&stock);
    allowed.extend(clawgod::span_positions(&stock));
    allowed.extend(promptmode::span_positions(&stock));
    // 3.3.1 писал промпт на байт дальше ресурса artifacts: без этого диапазона
    // выбор не пересобирался бы и требовал полного отката.
    if let Some(prompt) = promptmode::state_for_data(current).prompt() {
        // 3.3.1 оставлял промпт на байт за ресурсом, 3.5.0 переносит длинный
        // текст в хвост файла: и то и другое — свои правки, их диапазоны входят
        // в разрешённые, иначе выбор нельзя было бы ни изменить, ни снять.
        allowed.extend(promptmode::legacy_tail(&stock));
        allowed.extend(promptmode::editable_fields(current));
        // Диапазоны и текущего, и выбранного набора: переключение режима
        // переписывает те же участки, включая хвост файла.
        for prompt in [prompt, selection.prompt] {
            if let Ok(planned) = promptmode::plan(&stock, prompt) {
                allowed.extend(diff_ranges(&stock, planned.as_ref()));
            }
        }
    }
    if let Ok(plan) = patcher::plan_region(&stock, target.kind) {
        allowed.extend(diff_ranges(&stock, &plan.data));
    }
    merge(&mut allowed);
    if let Some(unknown) = diff_ranges(&stock, current)
        .into_iter()
        .find(|range| !covered(*range, &allowed))
    {
        return Err(format!(
            "в файле есть правки вне известных патчей ({:#x}..{:#x}); выбор не применён",
            unknown.0, unknown.1
        ));
    }
    let stock_len = stock.len();
    let mut data = stock;
    if selection.region {
        data = patcher::plan_region(&data, target.kind)?.data.into_owned();
    }
    if harness::is_supported_target(target.kind) {
        if !selection.prompt.is_off() {
            data = promptmode::plan(&data, selection.prompt)?.into_owned();
        } else {
            if !selection.pi.is_empty() {
                data = harness::plan_selected(&data, &selection.pi)?
                    .data
                    .into_owned();
            }
            if clawgod::is_supported_target(target.kind) && !selection.clawgod.is_empty() {
                data = clawgod::plan_selected(&data, &selection.clawgod)?
                    .data
                    .into_owned();
            }
        }
    }
    // Размер файла меняет только перенос длинного текста режима в хвост: всё
    // остальное обязано остаться длина-сохраняющим.
    match data.len().checked_sub(stock_len) {
        Some(0) => {}
        Some(growth)
            if !selection.prompt.is_off()
                && growth <= promptmode::tail_reserve() + promptmode::TAIL_SLACK
                && promptmode::tail_holds(&data, selection.prompt) => {}
        _ => return Err("изменён размер файла; запись отменена".into()),
    }
    let changes = diff_ranges(current, &data).len();
    Ok(Rebuilt {
        data,
        changes,
        profile: selection.profile(),
    })
}

/// Просмотр промпта для выбранного набора: исходный текст берётся из файла
/// или из журнала, планируемый — из того же сложения текстов, что пишет
/// `promptmode::plan`. Ничего не меняет.
pub fn prompt_preview(
    target: &FoundTarget,
    selection: &Selection,
) -> Result<crate::core::preview::Preview, String> {
    let current = fs::read(&target.path).map_err(|error| error.to_string())?;
    let (stock, from_journal) = stock_bytes(&target.path, &current)?;
    // Планируется тот же файл, что запишет `[s]`, и сравнивается весь
    // поведенческий промпт: и замена промпта, и точечные директивы видны одним
    // и тем же просмотром.
    let rebuilt = rebuild(target, &current, selection)?.data;
    let original = promptmode::prompt_text(&stock)
        .ok_or_else(|| "в файле нет шаблонов поведенческого промпта".to_string())?;
    let planned = promptmode::prompt_text(&rebuilt)
        .ok_or_else(|| "после применения шаблоны промпта не читаются".to_string())?;
    let origin = if from_journal {
        "исходный промпт из журнала (backup)"
    } else {
        "исходный промпт в файле"
    };
    Ok(crate::core::preview::build(
        origin.to_string(),
        original,
        planned,
        selection.prompt,
    ))
}

/// Исходные байты файла и признак, что они взяты из журнала. Без журнала эталоном
/// считается сам файл — но только если в нём нет пропатченных участков.
fn stock_bytes(path: &std::path::Path, current: &[u8]) -> Result<(Vec<u8>, bool), String> {
    if let Some(original) = crate::system::journal::verified_original(path, current)? {
        return Ok((original, true));
    }
    let clean = harness::inventory(current)
        .iter()
        .all(|stat| stat.patched == 0)
        && clawgod::inventory(current)
            .iter()
            .all(|stat| stat.patched == 0)
        && promptmode::state_for_data(current).prompt().is_none();
    if clean {
        return Ok((current.to_vec(), false));
    }
    Err("файл пропатчен, но исходный backup не найден или не совпадает; операция отменена".into())
}

/// Отличия двух версий одного файла, слитые в диапазоны.
pub(crate) fn diff_ranges(before: &[u8], after: &[u8]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut index = 0;
    while index < before.len().min(after.len()) {
        if before[index] == after[index] {
            index += 1;
            continue;
        }
        let start = index;
        while index < before.len().min(after.len()) && before[index] != after[index] {
            index += 1;
        }
        ranges.push((start, index));
    }
    // Хвост за общим префиксом — тоже изменение: у перенесённого промпта он
    // содержит весь текст режима.
    if after.len() != before.len() {
        ranges.push((before.len().min(after.len()), before.len().max(after.len())));
    }
    merge(&mut ranges);
    ranges
}

fn merge(ranges: &mut Vec<(usize, usize)>) {
    ranges.sort_unstable();
    let mut unique: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        match unique.last_mut() {
            Some(last) if range.0 <= last.1 => last.1 = last.1.max(range.1),
            _ => unique.push(range),
        }
    }
    *ranges = unique;
}

fn covered(range: (usize, usize), allowed: &[(usize, usize)]) -> bool {
    allowed
        .iter()
        .any(|known| known.0 <= range.0 && range.1 <= known.1)
}

/// Совместимость с существующим списком целей: какие цели вообще участвуют в выборе.
pub fn is_selectable(kind: TargetKind) -> bool {
    matches!(
        kind,
        TargetKind::LanguageServer
            | TargetKind::AgyCli
            | TargetKind::IdeMainJs
            | TargetKind::IdeAsar
    )
}

pub fn filter_selectable(targets: &[FoundTarget]) -> Vec<FoundTarget> {
    let mut seen = std::collections::BTreeSet::new();
    targets
        .iter()
        .filter(|target| is_selectable(target.kind))
        .filter(|target| seen.insert(target.path.clone()))
        .cloned()
        .collect()
}

/// Все установленные файлы с известными сигнатурами — цели экрана выбора.
pub(crate) fn selectable_targets() -> Vec<FoundTarget> {
    filter_selectable(
        &crate::core::detector::find_installations()
            .iter()
            .flat_map(|root| crate::core::detector::find_targets_in_path(root))
            .collect::<Vec<_>>(),
    )
}

/// Для меню: краткая подпись состояния пункта.
pub fn state_label(state: ItemState) -> &'static str {
    match state {
        ItemState::On => "включён",
        ItemState::Partial => "частично",
        ItemState::Off => "выключен",
        ItemState::Absent => "нет в этой версии",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::harness::fixture::{build_elf, harness_text, region_gate_x64};
    use crate::core::{detector::TargetKind, harness::HarnessState};
    use std::path::PathBuf;

    const GATE_FIX: &[u8] = &[0xc6, 0x40, 0x08, 0x01, 0x90, 0x90];

    fn target(dir: &std::path::Path, bytes: &[u8]) -> FoundTarget {
        target_named(dir, bytes, TargetKind::LanguageServer)
    }

    fn target_named(dir: &std::path::Path, bytes: &[u8], kind: TargetKind) -> FoundTarget {
        let name = match kind {
            TargetKind::AgyCli => "agy",
            _ => "language_server",
        };
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        FoundTarget {
            name: name.into(),
            path,
            kind,
        }
    }

    fn selection_all(pi: &[&'static str]) -> Selection {
        Selection {
            region: true,
            prompt: Prompt::OFF,
            pi: pi.iter().copied().collect(),
            clawgod: Default::default(),
        }
    }

    fn all_pi() -> Vec<&'static str> {
        harness::declared_patches()
            .into_iter()
            .map(|stat| stat.name)
            .collect()
    }

    #[test]
    fn full_selection_patches_region_and_directives_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let target = target(dir.path(), &stock);
        let everything = selection_all(&all_pi());

        let declared = harness::declared_patches();
        let changed = apply_target(&target, &everything).unwrap();
        assert!(
            changed > declared.len(),
            "EXPECTED гейт и все директивы, ИЗМЕНИНЕНО {changed}"
        );
        let patched = fs::read(&target.path).unwrap();
        assert_eq!(patched.len(), stock.len());
        assert!(patched.windows(GATE_FIX.len()).any(|w| w == GATE_FIX));
        for stat in harness::inventory(&patched) {
            assert_eq!(stat.stock, 0, "{} остался исходным", stat.name);
            assert!(stat.patched > 0, "{} не сокращён", stat.name);
        }

        // Повторение того же выбора ничего не пишет.
        assert_eq!(apply_target(&target, &everything).unwrap(), 0);

        // Снятие директив оставляет гейт пропатченным и возвращает исходные тексты.
        let region_only = selection_all(&[]);
        assert!(apply_target(&target, &region_only).unwrap() > 0);
        let after = fs::read(&target.path).unwrap();
        let expected = {
            let mut data = stock.clone();
            let plan = patcher::plan_region(&data, TargetKind::LanguageServer).unwrap();
            assert_eq!(plan.existing, 0);
            data = plan.data.into_owned();
            data
        };
        assert_eq!(after, expected, "снятые директивы вернулись не к эталону");
        assert!(after.windows(GATE_FIX.len()).any(|w| w == GATE_FIX));

        // Снятый гейт возвращает файл к исходным байтам полностью.
        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(fs::read(&target.path).unwrap(), stock);
    }

    #[test]
    fn partial_selection_touches_only_marked_directives() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let target = target(dir.path(), &stock);
        let chosen: &[&str] = &["tool_paranoia", "ki_check_first"];
        apply_target(&target, &selection_all(chosen)).unwrap();
        let data = fs::read(&target.path).unwrap();
        for stat in harness::inventory(&data) {
            if chosen.contains(&stat.name) {
                assert_eq!(stat.stock, 0, "{} не сокращён", stat.name);
                assert!(stat.patched > 0);
            } else {
                assert_eq!(stat.patched, 0, "{} изменён без выбора", stat.name);
                assert!(stat.stock > 0);
            }
        }
        assert_eq!(harness::state_for_data(&data), HarnessState::PartlyOn);
    }

    /// Fixture без участков clawgod и без шаблонов промпта: эти пункты
    /// отсутствуют, остальные должны быть в ожидаемом состоянии.
    fn assert_state(items: &[Item], expected: ItemState) {
        for item in items {
            match item.id {
                ItemId::Clawgod(_) | ItemId::Prompt(_) => {
                    assert_eq!(item.state(), ItemState::Absent, "{item:?}")
                }
                _ => assert_eq!(item.state(), expected, "{item:?}"),
            }
        }
    }

    #[test]
    fn inventory_tracks_the_applied_selection() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let target = target(dir.path(), &stock);
        let items = inventory(std::slice::from_ref(&target));
        assert_eq!(items.first().unwrap().state(), ItemState::Off);
        assert_state(&items, ItemState::Off);

        apply_target(&target, &selection_all(&all_pi())).unwrap();
        let items = inventory(std::slice::from_ref(&target));
        assert_state(&items, ItemState::On);
        assert_eq!(
            current_selection(std::slice::from_ref(&target)).pi.len(),
            harness::declared_patches().len()
        );
        assert!(
            current_selection(std::slice::from_ref(&target))
                .clawgod
                .is_empty()
        );

        apply_target(&target, &Selection::default()).unwrap();
        assert_state(&inventory(&[target]), ItemState::Off);
    }

    #[test]
    fn prompt_mode_applies_switches_and_reverts_through_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(
            &region_gate_x64(),
            &harness_text(Some(&promptmode::fixture_text())),
        );
        let target = target(dir.path(), &stock);
        let items = inventory(std::slice::from_ref(&target));
        for mode in [PromptMode::Pi, PromptMode::Clawgod] {
            let item = items
                .iter()
                .find(|item| item.id == ItemId::Prompt(mode))
                .unwrap();
            assert_eq!(item.state(), ItemState::Off, "{item:?}");
            assert_eq!(item.available, 1, "{item:?}");
        }

        // Включение: полный промпт заменяет поведенческие шаблоны, размер цел.
        let pi = Selection {
            region: true,
            prompt: Prompt::OFF.with(PromptMode::Pi),
            ..Default::default()
        };
        assert!(apply_target(&target, &pi).unwrap() > 0);
        let patched = fs::read(&target.path).unwrap();
        assert_eq!(patched.len(), stock.len());
        assert_eq!(
            promptmode::state_for_data(&patched),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Pi))
        );
        assert_eq!(
            current_selection(std::slice::from_ref(&target)).prompt,
            Prompt::OFF.with(PromptMode::Pi)
        );

        // Повторение того же выбора ничего не пишет.
        assert_eq!(apply_target(&target, &pi).unwrap(), 0);

        // Прямое переключение режима: эталон берётся из журнала.
        let clawgod = Selection {
            region: true,
            prompt: Prompt::OFF.with(PromptMode::Clawgod),
            ..Default::default()
        };
        assert!(apply_target(&target, &clawgod).unwrap() > 0);
        let patched = fs::read(&target.path).unwrap();
        assert_eq!(patched.len(), stock.len());
        assert_eq!(
            promptmode::state_for_data(&patched),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );

        // Снятие возвращает ровно исходные байты.
        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(fs::read(&target.path).unwrap(), stock);
    }

    /// Патч 3.3.1 писал промпт на байт дальше ресурса artifacts (в разделитель
    /// data-секции). Такой файл должен пересобираться, а не требовать полного
    /// отката: переполнение входит в известные правки, пока включён режим.
    #[test]
    fn legacy_prompt_overrun_byte_is_rebuilt_not_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(
            &region_gate_x64(),
            &harness_text(Some(&promptmode::fixture_text())),
        );
        let target = target(dir.path(), &stock);
        let pi = Selection {
            region: true,
            prompt: Prompt::OFF.with(PromptMode::Pi),
            ..Default::default()
        };
        apply_target(&target, &pi).unwrap();
        let patched = fs::read(&target.path).unwrap();

        let (tail, _) = promptmode::legacy_tail(&stock).unwrap();
        let mut legacy = patched.clone();
        legacy[tail] = b'Z';
        assert_ne!(legacy[tail], stock[tail]);
        fs::write(&target.path, &legacy).unwrap();
        crate::system::journal::rebase_modified(&target.path, &patched, &legacy).unwrap();

        // Повторный выбор того же режима снимает переполнение, не откатывая всё.
        assert!(apply_target(&target, &pi).unwrap() > 0);
        assert_eq!(fs::read(&target.path).unwrap(), patched);

        // Полное снятие возвращает эталон, включая разделитель.
        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(fs::read(&target.path).unwrap(), stock);
    }

    /// Правки вне известных патчей переживают операцию: файл берётся как эталон
    /// целиком, и при снятии выбора возвращается именно к нему, а не к «чистому».
    #[test]
    fn third_party_bytes_survive_selection_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut stock = build_elf(&region_gate_x64(), &harness_text(None));
        let spans = harness::span_positions(&stock);
        let outside = spans.iter().map(|(start, _)| *start).min().unwrap() - 1;
        assert!(
            spans
                .iter()
                .all(|(start, end)| !(outside >= *start && outside < *end))
        );
        stock[outside] = b'X';
        let target = target(dir.path(), &stock);

        apply_target(&target, &selection_all(&all_pi())).unwrap();
        let patched = fs::read(&target.path).unwrap();
        assert_eq!(patched[outside], b'X', "сторонний байт затёрт патчем");
        assert!(patched.windows(GATE_FIX.len()).any(|w| w == GATE_FIX));

        apply_target(&target, &Selection::default()).unwrap();
        assert_eq!(
            fs::read(&target.path).unwrap(),
            stock,
            "эталон восстановлен неточно"
        );
    }

    /// Файл поменяли вне Инструмента после записи журнала — операцию отменяем.
    #[test]
    fn file_changed_behind_the_journal_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let target = target(dir.path(), &stock);
        apply_target(&target, &selection_all(&all_pi())).unwrap();
        let mut poked = fs::read(&target.path).unwrap();
        let last = poked.len() - 1;
        poked[last] ^= 0xFF;
        fs::write(&target.path, &poked).unwrap();
        let error = apply_target(&target, &Selection::default()).unwrap_err();
        assert!(
            error.contains("не соответствует") || error.contains("backup"),
            "{error}"
        );
        assert_eq!(fs::read(&target.path).unwrap(), poked);
    }

    #[test]
    fn foreign_gate_without_journal_cannot_be_deselected() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let foreign = patcher::plan_region(&stock, TargetKind::LanguageServer)
            .unwrap()
            .data;
        let target = target(dir.path(), &foreign);
        let error = apply_target(&target, &Selection::default()).unwrap_err();
        assert!(error.contains("не этим инструментом"), "{error}");
        assert_eq!(fs::read(&target.path).unwrap(), foreign);
        // Оставить как есть — легальная операция: файл уже соответствует выбору.
        assert_eq!(apply_target(&target, &selection_all(&[])).unwrap(), 0);
    }

    #[test]
    fn patched_file_with_lost_journal_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let stock = build_elf(&region_gate_x64(), &harness_text(None));
        let target = target(dir.path(), &stock);
        apply_target(&target, &selection_all(&all_pi())).unwrap();
        let patched = fs::read(&target.path).unwrap();
        let backups = PathBuf::from(format!("{}.ag-backups", target.path.display()));
        fs::remove_dir_all(&backups).unwrap();
        let error = apply_target(&target, &Selection::default()).unwrap_err();
        assert!(error.contains("backup не найден"), "{error}");
        assert_eq!(fs::read(&target.path).unwrap(), patched);
    }

    #[test]
    fn selection_profile_names_the_marked_items() {
        let mut selection = Selection::default();
        assert_eq!(selection.profile(), "patchset-v1:clean");
        selection.region = true;
        selection.pi.insert("bash_prohibition");
        assert_eq!(selection.profile(), "patchset-v1:region+bash_prohibition");
        selection.clawgod.insert("captcha");
        assert_eq!(
            selection.profile(),
            "patchset-v1:region+bash_prohibition+clawgod:captcha"
        );
    }

    /// Clawgod-пункты проходят тот же путь выбора, что и Pi: применяются
    /// выборочно, переживают снятие одних только Pi-директив и полностью
    /// откатываются к эталону.
    #[test]
    fn clawgod_items_follow_the_same_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut rodata = harness_text(None);
        rodata.extend_from_slice(&crate::core::clawgod::fixture::prompt_text(None));
        let stock = build_elf(&region_gate_x64(), &rodata);
        let target = target(dir.path(), &stock);

        let items = inventory(std::slice::from_ref(&target));
        let clawgod_items: Vec<&Item> = items
            .iter()
            .filter(|item| matches!(item.id, ItemId::Clawgod(_)))
            .collect();
        assert_eq!(
            clawgod_items.len(),
            crate::core::clawgod::declared_patches().len()
        );
        assert!(
            clawgod_items
                .iter()
                .all(|item| item.state() == ItemState::Off)
        );

        let mut everything = selection_all(&all_pi());
        everything.clawgod = ["access_control", "captcha"].into_iter().collect();
        assert!(apply_target(&target, &everything).unwrap() > 0);
        let patched = fs::read(&target.path).unwrap();
        assert_eq!(patched.len(), stock.len(), "размер файла изменён");
        assert_eq!(
            crate::core::clawgod::state_for_data(&patched),
            HarnessState::On
        );
        assert_eq!(harness::state_for_data(&patched), HarnessState::On);
        assert_eq!(current_selection(std::slice::from_ref(&target)), everything);

        // Повтор ничего не пишет.
        assert_eq!(apply_target(&target, &everything).unwrap(), 0);

        // Снятие только clawgod возвращает его участки к эталону, Pi остаётся.
        let pi_only = selection_all(&all_pi());
        assert!(apply_target(&target, &pi_only).unwrap() > 0);
        let after = fs::read(&target.path).unwrap();
        assert_eq!(after.len(), stock.len());
        assert_eq!(
            crate::core::clawgod::state_for_data(&after),
            HarnessState::Off
        );
        assert_eq!(harness::state_for_data(&after), HarnessState::On);
        for (start, end) in crate::core::clawgod::span_positions(&stock) {
            assert_eq!(
                after[start..end],
                stock[start..end],
                "участок clawgod не восстановлен"
            );
        }

        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(
            fs::read(&target.path).unwrap(),
            stock,
            "полный откат неточен"
        );
    }

    /// Файл интерфейса (не executable): тот же экран умеет и включать гейт,
    /// и возвращать его к исходным байтам.
    #[test]
    fn ide_javascript_target_follows_the_same_selection() {
        let dir = tempfile::tempdir().unwrap();
        let stock = b"x.resetIsTierGCPTos(),x.isGoogleInternal;".to_vec();
        let path = dir.path().join("main.js");
        fs::write(&path, &stock).unwrap();
        let target = FoundTarget {
            name: "main.js".into(),
            path,
            kind: TargetKind::IdeMainJs,
        };
        let region = Selection {
            region: true,
            prompt: Prompt::OFF,
            pi: Default::default(),
            clawgod: Default::default(),
        };
        assert!(apply_target(&target, &region).unwrap() > 0);
        let patched = fs::read(&target.path).unwrap();
        assert_ne!(patched, stock);
        assert_eq!(patched.len(), stock.len());
        assert_eq!(apply_target(&target, &region).unwrap(), 0);

        let items = inventory(std::slice::from_ref(&target));
        assert_eq!(items.first().unwrap().state(), ItemState::On);
        assert!(
            items[1..]
                .iter()
                .all(|item| item.state() == ItemState::Absent)
        );

        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(fs::read(&target.path).unwrap(), stock);
    }

    /// Реальная сборка: `AGY_PI_HARNESS_FIXTURE=/путь/к/эталону`,
    /// `AGY_PI_HARNESS_KIND=language_server|agy_cli`. Проверяет весь цикл экрана
    /// выбора на настоящем файле: полное применение, снятие директив, полный откат.
    #[test]
    #[ignore = "нужен эталон установленной сборки в AGY_PI_HARNESS_FIXTURE"]
    fn installed_build_applies_and_reverts_every_item() {
        let path = PathBuf::from(std::env::var("AGY_PI_HARNESS_FIXTURE").unwrap());
        let kind = match std::env::var("AGY_PI_HARNESS_KIND").as_deref() {
            Ok("agy_cli") => TargetKind::AgyCli,
            _ => TargetKind::LanguageServer,
        };
        let expected_pi = std::env::var("AGY_PI_HARNESS_SPANS")
            .unwrap_or_else(|_| "8".into())
            .parse::<usize>()
            .unwrap();
        let stock = fs::read(&path).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let target = target_named(dir.path(), &stock, kind);

        let everything = selection_all(&all_pi());
        let changed = apply_target(&target, &everything).unwrap();
        assert!(changed > expected_pi, "изменено участков: {changed}");
        let data = fs::read(&target.path).unwrap();
        assert_eq!(data.len(), stock.len());
        assert_eq!(harness::state_for_data(&data), HarnessState::On);
        assert!(patcher::region_gate_is_patched(&data, kind));
        assert_eq!(apply_target(&target, &everything).unwrap(), 0);

        assert!(apply_target(&target, &selection_all(&[])).unwrap() > 0);
        let data = fs::read(&target.path).unwrap();
        assert_eq!(harness::state_for_data(&data), HarnessState::Off);
        assert!(patcher::region_gate_is_patched(&data, kind));

        assert!(apply_target(&target, &Selection::default()).unwrap() > 0);
        assert_eq!(
            fs::read(&target.path).unwrap(),
            stock,
            "полный откат не вернул исходные байты"
        );
    }

    fn selection_for(id: &ItemId) -> Selection {
        let mut selection = Selection::default();
        match id.clone() {
            ItemId::Region => selection.region = true,
            ItemId::Prompt(mode) => selection.prompt = selection.prompt.with(mode),
            ItemId::Pi(name) => {
                selection.pi.insert(name);
            }
            ItemId::Clawgod(name) => {
                selection.clawgod.insert(name);
            }
        }
        selection
    }

    fn state_of(target: &FoundTarget, id: &ItemId) -> ItemState {
        inventory(std::slice::from_ref(target))
            .into_iter()
            .find(|item| &item.id == id)
            .map_or(ItemState::Absent, |item| item.state())
    }

    /// Реальные сборки: `AGY_ROUND_TRIP_FIXTURES=/путь/agy,/путь/language_server`.
    ///
    /// Каждый пункт экрана выбора проверяется на копии официальной сборки
    /// отдельно: применить → убедиться, что пункт распознан включённым и байты
    /// изменились → откатить → сверить SHA-256 с исходником. Отдельно
    /// проверяется, что два режима промпта не уживаются: второй вытесняет первый.
    #[test]
    #[ignore = "set AGY_ROUND_TRIP_FIXTURES to official CLI and language_server binaries"]
    fn every_item_round_trips_on_official_builds() {
        use crate::core::patcher::PatchOutcome;
        use sha2::{Digest, Sha256};

        let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let list = std::env::var("AGY_ROUND_TRIP_FIXTURES").expect("AGY_ROUND_TRIP_FIXTURES");
        for path in list
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let source = PathBuf::from(path);
            let stock = fs::read(&source).unwrap();
            let found = crate::core::detector::find_targets_in_path(&source);
            assert_eq!(found.len(), 1, "{}: цель не распознана", source.display());
            let kind = found[0].kind;
            // Эталон обязан быть исходным: пропатченный файл проверял бы не тот
            // набор байтов, а отказ «ничего не записал» ничего не объясняет.
            assert_eq!(
                promptmode::state_for_data(&stock),
                PromptState::Stock,
                "{}: в файле уже заменён промпт",
                source.display()
            );
            assert!(
                !patcher::region_gate_is_patched(&stock, kind),
                "{}: гейт региона уже пропатчен",
                source.display()
            );
            assert_eq!(
                harness::state_for_data(&stock),
                crate::core::harness::HarnessState::Off,
                "{}: директивы Pi уже включены",
                source.display()
            );
            assert!(
                clawgod::patched_names(&stock).is_empty(),
                "{}: пункты clawgod уже включены",
                source.display()
            );
            let dir = tempfile::tempdir().unwrap();
            let copy = dir.path().join(source.file_name().unwrap());
            fs::write(&copy, &stock).unwrap();
            let target = FoundTarget {
                path: copy.clone(),
                kind,
                name: source.display().to_string(),
            };
            let items: Vec<ItemId> = inventory(std::slice::from_ref(&target))
                .into_iter()
                .filter(|item| item.available > 0)
                .map(|item| item.id)
                .collect();
            if items.is_empty() {
                // Пакет приложения без кода IDE (resources/app.asar обычного
                // приложения) не патчится: пунктов для него нет.
                eprintln!("SKIP {}: ни один пункт не распознан", source.display());
                continue;
            }
            for id in &items {
                let selection = selection_for(id);
                let written = apply_target(&target, &selection).unwrap();
                let patched = fs::read(&copy).unwrap();
                let on = state_of(&target, id);
                assert_eq!(
                    on,
                    ItemState::On,
                    "{}: {id:?} не включился",
                    source.display()
                );
                assert!(
                    written > 0 || patched != stock,
                    "{}: {id:?} ничего не записал",
                    source.display()
                );
                let patched_digest = digest(&patched);
                let outcome = patcher::restore_target(&target);
                eprintln!(
                    "  {id:?} pi {:?} clawgod {:?} prompt {:?} restore {:?}",
                    harness::state_for_data(&patched),
                    clawgod::state_for_data(&patched),
                    promptmode::state_for_data(&patched),
                    outcome
                );
                match outcome {
                    Ok(PatchOutcome::Restored) | Ok(PatchOutcome::AlreadyStock) => {}
                    other => panic!("{}: {id:?}: откат вернул {other:?}", source.display()),
                }
                let restored = fs::read(&copy).unwrap();
                if restored != stock {
                    let offset = restored
                        .iter()
                        .zip(stock.iter())
                        .position(|(left, right)| left != right)
                        .unwrap_or_else(|| restored.len().min(stock.len()));
                    panic!(
                        "{}: {id:?}: откат не вернул исходные байты (первое отличие {offset:#x}, размеры {} -> {} -> {})",
                        source.display(),
                        stock.len(),
                        patched.len(),
                        restored.len()
                    );
                }
                assert_eq!(digest(&restored), digest(&stock));
                assert_eq!(
                    state_of(&target, id),
                    ItemState::Off,
                    "{}: {id:?}",
                    source.display()
                );
                eprintln!(
                    "PASS {kind:?} {id:?}: {patched_digest} -> restore {}",
                    digest(&restored)
                );
            }
            // Два режима промпта: второй вытесняет первый, откат возвращает эталон.
            let modes: Vec<PromptMode> = items
                .iter()
                .filter_map(|id| match id {
                    ItemId::Prompt(mode) => Some(*mode),
                    _ => None,
                })
                .collect();
            if modes.len() >= 2 {
                let first = Selection {
                    prompt: Prompt::OFF.with(modes[0]),
                    ..Default::default()
                };
                apply_target(&target, &first).unwrap();
                let second = Selection {
                    prompt: Prompt::OFF.with(modes[1]),
                    ..Default::default()
                };
                apply_target(&target, &second).unwrap();
                assert_eq!(
                    state_of(&target, &ItemId::Prompt(modes[0])),
                    ItemState::Off,
                    "{}: {} не вытеснен",
                    source.display(),
                    modes[0].name()
                );
                assert_eq!(
                    state_of(&target, &ItemId::Prompt(modes[1])),
                    ItemState::On,
                    "{}: {} не включился",
                    source.display(),
                    modes[1].name()
                );
                assert!(matches!(
                    patcher::restore_target(&target),
                    Ok(PatchOutcome::Restored)
                ));
                assert_eq!(digest(&fs::read(&copy).unwrap()), digest(&stock));
                assert_eq!(promptmode::state_for_data(&stock), PromptState::Stock);
                eprintln!(
                    "PASS {kind:?} prompt switch {} -> {}: restore {}",
                    modes[0].name(),
                    modes[1].name(),
                    digest(&stock)
                );
            }
            // Сложение промптов: агентский режим и root-пресет работают вместе,
            // текст в файле совпадает с планом байт-в-байт.
            let available = |mode: PromptMode| items.contains(&ItemId::Prompt(mode));
            let agents: Vec<PromptMode> = [PromptMode::Pi, PromptMode::Clawgod]
                .into_iter()
                .filter(|mode| available(*mode))
                .collect();
            let roots: Vec<PromptMode> = [
                PromptMode::Argon,
                PromptMode::Carbon,
                PromptMode::Neon,
                PromptMode::Hydrogen,
            ]
            .into_iter()
            .filter(|mode| available(*mode))
            .collect();
            for agent in &agents {
                for root in &roots {
                    let prompt = Prompt {
                        agent: *agent,
                        root: *root,
                    };
                    let selection = Selection {
                        prompt,
                        ..Default::default()
                    };
                    apply_target(&target, &selection).unwrap();
                    let patched = fs::read(&copy).unwrap();
                    assert_eq!(
                        state_of(&target, &ItemId::Prompt(*agent)),
                        ItemState::On,
                        "{}: {} не включился вместе с {}",
                        source.display(),
                        agent.name(),
                        root.name()
                    );
                    assert_eq!(
                        state_of(&target, &ItemId::Prompt(*root)),
                        ItemState::On,
                        "{}: {} не включился вместе с {}",
                        source.display(),
                        root.name(),
                        agent.name()
                    );
                    let planned = prompt.text().unwrap();
                    assert_eq!(
                        promptmode::host_text(&patched).as_deref(),
                        Some(planned.as_str()),
                        "{}: {} записан не целиком",
                        source.display(),
                        prompt.name()
                    );
                    assert_eq!(
                        patcher::restore_target(&target).ok(),
                        Some(PatchOutcome::Restored),
                        "{}: откат после {}",
                        source.display(),
                        prompt.name()
                    );
                    let restored = fs::read(&copy).unwrap();
                    assert_eq!(
                        digest(&restored),
                        digest(&stock),
                        "{}: откат после {} не вернул эталон",
                        source.display(),
                        prompt.name()
                    );
                    eprintln!(
                        "PASS {kind:?} prompt {}: {} байт, restore {}",
                        prompt.name(),
                        planned.len(),
                        digest(&restored)
                    );
                }
            }
        }
    }

    #[test]
    fn diff_ranges_merges_neighbouring_changes() {
        assert_eq!(diff_ranges(b"abcd", b"abcd"), Vec::<(usize, usize)>::new());
        assert_eq!(diff_ranges(b"abcd", b"abXd"), vec![(2, 3)]);
        assert_eq!(diff_ranges(b"abcd", b"abXY"), vec![(2, 4)]);
        assert_eq!(diff_ranges(b"aaaa", b"babb"), vec![(0, 1), (2, 4)]);
    }
}
