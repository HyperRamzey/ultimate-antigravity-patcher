//! Замена поведенческих шаблонов системного промпта Antigravity.
//!
//! Обвязка хранит системный промпт набором Go-шаблонов в data-секциях
//! (`.../templates/system_prompts/*.tmpl`). Режим заменяет пять поведенческих
//! шаблонов пустым комментарием Go-шаблона, а полный текст режима кладёт в
//! `artifacts.tmpl`, который отрисовывается в каждом собранном промпте.
//!
//! Все замены длина-сохраняющие: размер файла не меняется, строка-шаблон
//! остаётся валидной, а `{{/* ... */}}` не выводит ничего. Машинный код не
//! затрагивается. Служебные разделы (MCP-серверы, субагенты, skills,
//! транскрипты, batch-вызовы) описывают возможности обвязки и остаются на
//! месте. Директивы вне этих шаблонов (выбор инструмента, запрет shell,
//! сериализация правок, догмы про вёрстку) режим не снимает.

use crate::core::harness::find;
use object::{Object, ObjectSection};
use std::borrow::Cow;

/// Полный текст режима pi, адаптированный под инструменты Antigravity.
pub const PI_PROMPT: &str = include_str!("../../assets/prompts/pi.txt");
/// Полный текст режима clawgod, адаптированный под инструменты Antigravity.
pub const CLAWGOD_PROMPT: &str = include_str!("../../assets/prompts/clawgod.txt");

const PI_MARKER: &[u8] = b"You are pi, a coding assistant running inside Antigravity";
/// Identity line of the clawgod mode. It must not claim to be another vendor's
/// agent: such a claim is not true of the backend that renders the prompt, and
/// a prompt that impersonates a different vendor is the first thing the Code
/// Assist gateway rejects.
const CLAWGOD_MARKER: &[u8] = b"You are a coding agent running inside Antigravity";
/// Identity line of clawgod modes applied by earlier versions; still recognized
/// so the selection screen can see and revert them.
const CLAWGOD_LEGACY_MARKER: &[u8] =
    b"You are a Claude agent, built on Anthropic's Claude Agent SDK.";

/// Выбранный режим полного промпта. `Off` — исходный промпт Antigravity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum PromptMode {
    #[default]
    Off,
    Pi,
    Clawgod,
}

impl PromptMode {
    pub fn name(self) -> &'static str {
        match self {
            PromptMode::Off => "off",
            PromptMode::Pi => "pi",
            PromptMode::Clawgod => "clawgod",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PromptMode::Off => "Исходный промпт",
            PromptMode::Pi => "Промпт pi",
            PromptMode::Clawgod => "Промпт clawgod",
        }
    }

    pub fn effect(self) -> &'static str {
        match self {
            PromptMode::Off => "поведенческий промпт Antigravity без замены",
            PromptMode::Pi => {
                "пять поведенческих шаблонов заменяются промптом pi с агентским циклом под инструменты Antigravity"
            }
            PromptMode::Clawgod => {
                "пять поведенческих шаблонов заменяются промптом clawgod (Claude Code) с агентским циклом под инструменты Antigravity"
            }
        }
    }

    fn prompt(self) -> Option<&'static str> {
        match self {
            PromptMode::Off => None,
            PromptMode::Pi => Some(PI_PROMPT),
            PromptMode::Clawgod => Some(CLAWGOD_PROMPT),
        }
    }
}

/// Состояние шаблонов промпта в конкретном файле.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptState {
    /// Исходные шаблоны Antigravity на месте.
    Stock,
    /// Уже включён режим pi.
    Pi,
    /// Уже включён режим clawgod.
    Clawgod,
    /// Ни исходных якорей, ни маркеров режима: версия не поддерживается.
    Unknown,
}

/// Шаблон системного промпта: якорь начала и (включая) якорь конца.
///
/// Якоря взяты из самих файлов шаблонов; каждый встречается в бинарнике ровно
/// один раз, поэтому замена не может задеть чужую строку. Если версия изменила
/// шаблон, якорь не найдётся и режим не применится — молчаливой частичной
/// замены не бывает.
struct Template {
    name: &'static str,
    start: &'static [u8],
    /// Возможные якоря конца: Google переписывает последнюю строку шаблона
    /// между релизами CLI, поэтому каждая известная редакция остаётся здесь.
    ends: &'static [&'static [u8]],
}

/// Шаблон, в который кладётся полный текст режима. `artifacts.tmpl` — самый
/// большой из поведенческих шаблонов; он отрисовывается в каждом промпте.
const HOST: &str = "artifacts";

const TEMPLATES: &[Template] = &[
    Template {
        name: HOST,
        start: b"Artifacts are special ma",
        ends: &[
            // Старые сборки CLI (проверено на 1.5.20).
            b"They will be persisted.\n",
            // CLI 1.5.22 и новее (проверено на 1.5.22 и 1.5.24): последняя
            // строка сокращена. За ней в data-секции идёт
            // байт-разделитель, который в длину ресурса не входит: загрузчик
            // читает ровно записанную длину (6720 байт), поэтому якорь обязан
            // оканчиваться на одном переводе строки. Якорь с двумя переводами
            // захватывает разделитель, и замена на байт длиннее ресурса
            // обрезает последний `}` комментария `{{/* ... */}}`.
            b"**Scratch files:** put one-off scripts, temporary data and intermediate outputs in `{{ArtifactDirectoryPath}}/scratch/` (persisted).\n",
        ],
    },
    Template {
        name: "identity",
        start: b"{{- /* LINT.IfChange(ant",
        ends: &[b":antigravity_identity) */ -}}\n"],
    },
    Template {
        name: "guidelines",
        start: b"{{- /*\nThis template file s",
        ends: &[b"e UI when appropriate).\n"],
    },
    Template {
        name: "communication_style",
        start: b"{{- /*\nThis template file is used to specify the C",
        ends: &[b"lashes for paths.{{end}}"],
    },
    Template {
        name: "persistent_context",
        start: b"# Persistent Context\n\nYo",
        ends: &[b"nd you need raw details\n"],
    },
];

/// Число заменяемых шаблонов: каждый занимает ровно один участок.
pub(crate) const REPLACED_TEMPLATES: usize = TEMPLATES.len();

/// Путь встроенного шаблона в таблице ресурсов сборки.
const RESOURCE_PATH: &str =
    "google3/third_party/jetski/prompt/template_provider/templates/system_prompts/";
/// Строка таблицы: [8, указатель на путь, указатель на запись]. От указателя
/// на путь запись лежит на 8 байт дальше, содержимое ресурса — на 24.
const RECORD_OFFSET: usize = 8;
const CONTENT_OFFSET: usize = 24;
const RECORD_SIZE: usize = 48;
/// Начало шаблона в ресурсе: у artifacts это первый байт, у остальных его
/// предваряет LINT-комментарий. Больше 256 байт не встречается.
const MAX_PREFIX: usize = 256;

/// Участок ресурса из таблицы встроенных файлов.
struct TableSpan {
    name: &'static str,
    start: usize,
    end: usize,
}

/// Виртуальный адрес → смещение в файле по секциям исполняемого файла.
fn section_offset(file: &object::File<'_>, address: u64) -> Option<usize> {
    for section in file.sections() {
        let Some((offset, length)) = section.file_range() else {
            continue;
        };
        let Some(delta) = address.checked_sub(section.address()) else {
            continue;
        };
        if delta >= section.size() || delta >= length {
            continue;
        }
        return usize::try_from(offset.checked_add(delta)?).ok();
    }
    None
}

/// Смещение в файле → виртуальный адрес по секциям исполняемого файла.
fn section_address(file: &object::File<'_>, offset: usize) -> Option<u64> {
    let offset = u64::try_from(offset).ok()?;
    for section in file.sections() {
        let Some((start, length)) = section.file_range() else {
            continue;
        };
        let Some(delta) = offset.checked_sub(start) else {
            continue;
        };
        if delta >= length {
            continue;
        }
        return section.address().checked_add(delta);
    }
    None
}

fn read_u64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// Проверка кандидата: длина в разумных пределах, якорь начала внутри первых
/// `MAX_PREFIX` байт ресурса.
fn checked_span(
    data: &[u8],
    template: &Template,
    start: usize,
    length: usize,
) -> Option<(usize, usize)> {
    if length < template.start.len() || length > (1 << 20) {
        return None;
    }
    let end = start.checked_add(length)?;
    if end > data.len() {
        return None;
    }
    let anchor = find(data, template.start, start)?;
    (anchor < end && anchor - start <= MAX_PREFIX).then_some((start, end))
}

/// Кандидат участка по одной ссылке на путь. Раскладок две: общая запись из
/// двух строковых заголовков (PE) и пара строк «путь, содержимое» (ELF и
/// Mach-O), где указатель содержимого лежит в следующей строке.
fn candidate_span(
    file: &object::File<'_>,
    data: &[u8],
    template: &Template,
    path_length: usize,
    reference: usize,
) -> Option<(usize, usize)> {
    // PE: [path.ptr, path.len, content.ptr, content.len, hash16].
    if read_u64(data, reference + 8) == Some(path_length as u64) {
        let start = section_offset(file, read_u64(data, reference + 16)?)?;
        let length = usize::try_from(read_u64(data, reference + 24)?).ok()?;
        if let Some(span) = checked_span(data, template, start, length) {
            return Some(span);
        }
    }
    // ELF/Mach-O: [8, path.ptr, record.ptr]; содержимое — второй элемент
    // следующей строки (через 24 байта).
    let record = section_offset(file, read_u64(data, reference + RECORD_OFFSET)?)?;
    let record = data.get(record..record + RECORD_SIZE)?;
    let (Some(reserved), Some(length), Some(tail), Some(lines)) = (
        read_u64(record, 0),
        read_u64(record, 8),
        read_u64(record, 32),
        read_u64(record, 40),
    ) else {
        return None;
    };
    if reserved != 0 || tail != 0 || lines == 0 {
        return None;
    }
    let length = usize::try_from(length).ok()?;
    let start = section_offset(file, read_u64(data, reference + CONTENT_OFFSET)?)?;
    checked_span(data, template, start, length)
}

/// Ресурсы пяти шаблонов по таблице встроенных файлов: начало и записанная
/// длина. Таблицу создаёт генератор промпта, поэтому она переживает
/// переписывание последних строк шаблонов между релизами CLI. Если таблица
/// изменилась, возвращается `None` и работает запасной поиск по якорям.
fn table_spans(data: &[u8]) -> Option<Vec<TableSpan>> {
    let file = object::File::parse(data).ok()?;
    let mut spans = Vec::with_capacity(TEMPLATES.len());
    for template in TEMPLATES {
        let path = format!("{RESOURCE_PATH}{}.tmpl", template.name);
        let path_offset = find(data, path.as_bytes(), 0)?;
        if find(data, path.as_bytes(), path_offset + 1).is_some() {
            return None;
        }
        let path_address = section_address(&file, path_offset)?;
        let mut found = None;
        let mut from = 0;
        while let Some(reference) = find(data, &path_address.to_le_bytes(), from) {
            from = reference + 1;
            let Some((start, end)) = candidate_span(&file, data, template, path.len(), reference)
            else {
                continue;
            };
            if found.is_some() {
                return None;
            }
            found = Some(TableSpan {
                name: template.name,
                start,
                end,
            });
        }
        spans.push(found?);
    }
    let mut ordered = spans.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|span| span.start);
    if ordered.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return None;
    }
    Some(spans)
}

fn locate_with(
    table: Option<&[TableSpan]>,
    data: &[u8],
    template: &Template,
) -> Result<(usize, usize), String> {
    if let Some(span) = table.and_then(|spans| spans.iter().find(|span| span.name == template.name))
    {
        return Ok((span.start, span.end));
    }
    // Запасной путь: якоря из конкретной редакции шаблона.
    let start = find(data, template.start, 0)
        .ok_or_else(|| format!("шаблон {} не найден в этой версии", template.name))?;
    if find(data, template.start, start + 1).is_some() {
        return Err(format!("якорь начала {} неоднозначен", template.name));
    }
    let mut candidate = None;
    for end in template.ends {
        let Some(position) = find(data, end, start + template.start.len()) else {
            continue;
        };
        if find(data, end, position + 1).is_some() {
            return Err(format!("якорь конца {} неоднозначен", template.name));
        }
        if candidate.is_some() {
            return Err(format!("якорь конца {} неоднозначен", template.name));
        }
        candidate = Some((position, *end));
    }
    let (end, anchor) = candidate
        .ok_or_else(|| format!("конец шаблона {} не найден в этой версии", template.name))?;
    Ok((start, end + anchor.len()))
}

/// Участок шаблона в файле: строго по одному вхождению каждого якоря.
fn locate(data: &[u8], template: &Template) -> Result<(usize, usize), String> {
    let table = table_spans(data);
    locate_with(table.as_deref(), data, template)
}

/// Байт, который патч 3.3.1 записал за концом шаблона-носителя (разделитель
/// data-секции). Пересборка принимает его, чтобы выбор снимался без полного
/// отката.
pub(crate) fn legacy_tail(data: &[u8]) -> Option<(usize, usize)> {
    let host = TEMPLATES.iter().find(|template| template.name == HOST)?;
    let (_, end) = locate(data, host).ok()?;
    (end < data.len()).then_some((end, end + 1))
}

/// Все участки шаблонов; используется проверкой прав инструмента и тестами.
pub fn span_positions(data: &[u8]) -> Vec<(usize, usize)> {
    let table = table_spans(data);
    TEMPLATES
        .iter()
        .filter_map(|template| locate_with(table.as_deref(), data, template).ok())
        .collect()
}

/// Исходные шаблоны на месте (файл ещё не в одном из режимов).
pub fn stock_present(data: &[u8]) -> bool {
    let table = table_spans(data);
    TEMPLATES
        .iter()
        .all(|template| locate_with(table.as_deref(), data, template).is_ok())
}

/// Текст любого режима присутствует в байтах. Быстрая проверка без поиска
/// шаблонных якорей; ею пользуется инвентаризация соседних директив.
fn clawgod_present(data: &[u8]) -> bool {
    find(data, CLAWGOD_MARKER, 0).is_some() || find(data, CLAWGOD_LEGACY_MARKER, 0).is_some()
}

pub(crate) fn mode_text_present(data: &[u8]) -> bool {
    find(data, PI_MARKER, 0).is_some() || clawgod_present(data)
}

pub fn state_for_data(data: &[u8]) -> PromptState {
    let pi = find(data, PI_MARKER, 0).is_some();
    let clawgod = clawgod_present(data);
    match (pi, clawgod) {
        (true, false) => PromptState::Pi,
        (false, true) => PromptState::Clawgod,
        (true, true) => PromptState::Unknown,
        (false, false) => {
            if stock_present(data) {
                PromptState::Stock
            } else {
                PromptState::Unknown
            }
        }
    }
}

/// Состояние режима в файле по пути; `None`, если файл не читается.
pub fn state_for_path(path: &std::path::Path) -> Option<PromptState> {
    Some(state_for_data(&std::fs::read(path).ok()?))
}

/// Подпись состояния для диагностики.
pub fn state_label(state: PromptState) -> &'static str {
    match state {
        PromptState::Stock => "выключен",
        PromptState::Pi => "включён: pi",
        PromptState::Clawgod => "включён: clawgod",
        PromptState::Unknown => "нужна проверка",
    }
}

/// Комментарий Go-шаблона ровно на `len` байт: текст, затем `{{/* ... */}}`.
/// Комментарий не выводится, поэтому дополнение не попадает в промпт.
fn padded(text: &[u8], len: usize) -> Result<Vec<u8>, String> {
    // Комментарий `{{/* ... */}}` занимает 8 байт и не выводится.
    if text.len() + 8 > len {
        return Err(format!(
            "текст режима ({} байт) не помещается в участок {} байт",
            text.len(),
            len
        ));
    }
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(text);
    out.extend_from_slice(b"{{/*");
    out.resize(len - 4, b' ');
    out.extend_from_slice(b"*/}}");
    Ok(out)
}

/// План замены: исходные байты не меняются, возвращается копия с шаблонами.
pub fn plan(data: &[u8], mode: PromptMode) -> Result<Cow<'_, [u8]>, String> {
    if mode == PromptMode::Off {
        return Ok(Cow::Borrowed(data));
    }
    let prompt = mode
        .prompt()
        .ok_or_else(|| "режим промпта не выбран".to_string())?;
    if prompt.contains("{{") || prompt.contains('\0') {
        return Err("текст режима содержит управляющие последовательности шаблона".into());
    }
    let table = table_spans(data);
    let mut spans = Vec::with_capacity(TEMPLATES.len());
    for template in TEMPLATES {
        spans.push((template, locate_with(table.as_deref(), data, template)?));
    }
    // Участки не должны пересекаться: иначе одна замена испортит другую.
    let mut ordered: Vec<(usize, usize)> = spans.iter().map(|(_, span)| *span).collect();
    ordered.sort_unstable();
    if ordered.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err("участки шаблонов промпта перекрываются".into());
    }
    let host = spans
        .iter()
        .find(|(template, _)| template.name == HOST)
        .map(|(_, span)| *span)
        .ok_or("шаблон-носитель промпта не найден")?;
    let body = padded(prompt.as_bytes(), host.1 - host.0)?;
    let mut output = data.to_vec();
    for (template, (start, end)) in &spans {
        let replacement = if template.name == HOST {
            body.clone()
        } else {
            padded(b"", end - start)?
        };
        let slot = output
            .get_mut(*start..*end)
            .ok_or("Шаблон выходит за пределы секции")?;
        slot.copy_from_slice(&replacement);
    }
    Ok(Cow::Owned(output))
}

/// Синтетические шаблоны с якорями реального файла; для тестов этого и
/// соседних модулей.
#[cfg(test)]
pub(crate) fn fixture_text() -> Vec<u8> {
    let mut data = Vec::new();
    for template in TEMPLATES {
        data.extend_from_slice(b"\x00");
        data.extend_from_slice(template.start);
        data.extend(std::iter::repeat_n(b'x', 8000));
        data.extend_from_slice(template.ends[0]);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::harness::fixture::build_elf;

    fn fixture() -> Vec<u8> {
        let mut data = b"header:".to_vec();
        data.extend_from_slice(&fixture_text());
        data.extend_from_slice(b"tail");
        data
    }

    /// Раскладка таблицы с двумя строковыми заголовками (PE): путь и
    /// содержимое лежат в одной записи. Синтетический ELF с такой таблицей
    /// проверяет разбор независимо от платформы, на которой идут тесты.
    #[test]
    fn table_resolver_reads_the_header_layout() {
        const RODATA_ADDRESS: u64 = 0x2000;
        const RODATA_OFFSET: usize = 64;
        let mut ro = Vec::new();
        let mut path_spans = Vec::new();
        for template in TEMPLATES {
            let path = format!("{RESOURCE_PATH}{}.tmpl", template.name);
            path_spans.push((ro.len(), path.len()));
            ro.extend_from_slice(path.as_bytes());
            ro.push(0);
        }
        let mut content_spans = Vec::new();
        for template in TEMPLATES {
            let length = template.start.len() + 8000 + template.ends[0].len();
            content_spans.push((ro.len(), length));
            ro.extend_from_slice(template.start);
            ro.extend(std::iter::repeat_n(b'x', 8000));
            ro.extend_from_slice(template.ends[0]);
        }
        // Запись PE: [path.ptr, path.len, content.ptr, content.len, hash16].
        for index in 0..TEMPLATES.len() {
            let path_address = RODATA_ADDRESS + path_spans[index].0 as u64;
            let content_address = RODATA_ADDRESS + content_spans[index].0 as u64;
            ro.extend_from_slice(&path_address.to_le_bytes());
            ro.extend_from_slice(&(path_spans[index].1 as u64).to_le_bytes());
            ro.extend_from_slice(&content_address.to_le_bytes());
            ro.extend_from_slice(&(content_spans[index].1 as u64).to_le_bytes());
            ro.extend_from_slice(&[0x5a; 16]);
        }
        let elf = build_elf(&[], &ro);
        let table = table_spans(&elf).expect("таблица в раскладке заголовков не разобрана");
        assert_eq!(table.len(), TEMPLATES.len());
        for (index, template) in TEMPLATES.iter().enumerate() {
            let span = table
                .iter()
                .find(|span| span.name == template.name)
                .unwrap();
            assert_eq!(
                (span.start, span.end),
                (
                    RODATA_OFFSET + content_spans[index].0,
                    RODATA_OFFSET + content_spans[index].0 + content_spans[index].1
                ),
                "{}",
                template.name
            );
        }
        let patched = plan(&elf, PromptMode::Pi).unwrap();
        assert_eq!(patched.len(), elf.len());
        assert_eq!(state_for_data(patched.as_ref()), PromptState::Pi);
    }

    #[test]
    fn replaces_every_behavioural_template_and_keeps_size() {
        let stock = fixture();
        let plan = plan(&stock, PromptMode::Pi).unwrap();
        assert_eq!(plan.len(), stock.len());
        assert!(matches!(plan, Cow::Owned(_)));
        let patched = plan.as_ref();
        assert_eq!(state_for_data(patched), PromptState::Pi);
        assert!(!stock_present(patched));
        // Полный текст режима лежит в шаблоне-носителе.
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        let (start, end) = locate(&stock, host).unwrap();
        assert!(PI_PROMPT.len() + 8 <= end - start);
        assert_eq!(
            &patched[start..start + PI_PROMPT.len()],
            PI_PROMPT.as_bytes()
        );
        // Остальные шаблоны заменены пустым комментарием.
        for template in TEMPLATES.iter().filter(|t| t.name != HOST) {
            let (s, e) = locate(&stock, template).unwrap();
            let slot = &patched[s..e];
            assert!(slot.starts_with(b"{{/*"));
            assert!(slot.ends_with(b"*/}}"));
            assert!(slot[4..slot.len() - 4].iter().all(|b| *b == b' '));
        }
    }

    #[test]
    fn clawgod_fits_the_host_and_is_detected() {
        let stock = fixture();
        let patched = plan(&stock, PromptMode::Clawgod).unwrap();
        assert_eq!(state_for_data(patched.as_ref()), PromptState::Clawgod);
        assert!(
            CLAWGOD_PROMPT.len() + 8 <= {
                let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
                let (s, e) = locate(&stock, host).unwrap();
                e - s
            }
        );
    }

    /// CLI 1.5.24 переписал последнюю строку шаблона artifacts; альтернативный
    /// якорь должен находить участок и принимать оба режима.
    #[test]
    fn a_reworded_host_tail_still_patches() {
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        let mut stock = Vec::new();
        for template in TEMPLATES {
            stock.push(b'\x00');
            stock.extend_from_slice(template.start);
            stock.extend(std::iter::repeat_n(b'x', 8000));
            if template.name == HOST {
                stock.extend_from_slice(template.ends[1]);
            } else {
                stock.extend_from_slice(template.ends[0]);
            }
        }
        let (_, end) = locate(&stock, host).unwrap();
        assert_eq!(&stock[end - host.ends[1].len()..end], host.ends[1]);
        let patched = plan(&stock, PromptMode::Clawgod).unwrap();
        assert_eq!(patched.len(), stock.len());
        assert_eq!(state_for_data(patched.as_ref()), PromptState::Clawgod);
    }

    /// В сборках 1.5.22+ за ресурсом `artifacts` в data-секции идёт байт
    /// `\n`, не входящий в записанную длину. Якорь с двумя переводами строки
    /// захватывает его: замена становится на байт длиннее ресурса, загрузчик
    /// обрезает последний `}`, и Go-шаблон падает на `comment ends before
    /// closing delimiter`. Регрессия 3.3.1.
    #[test]
    fn host_tail_anchor_stops_before_the_blob_separator() {
        // Текст файла в сборках 1.5.22+, зафиксированный по самому бинарнику:
        // ровно один перевод строки, затем `\n`-разделитель data-секции.
        const BLOB_TAIL: &[u8] = b"**Scratch files:** put one-off scripts, temporary data and intermediate outputs in `{{ArtifactDirectoryPath}}/scratch/` (persisted).\n";
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        for end in host.ends {
            assert!(
                end.ends_with(b"\n") && !end.ends_with(b"\n\n"),
                "якорь захватывает байт-разделитель: {}",
                String::from_utf8_lossy(end)
            );
        }
        // Блоб как в сборке: ресурс, затем `\n`-разделитель, затем данные.
        // Содержимое файла не зависит от выбранного якоря.
        let mut stock = Vec::new();
        for template in TEMPLATES {
            stock.push(b'\x00');
            stock.extend_from_slice(template.start);
            stock.extend(std::iter::repeat_n(b'x', 8000));
            if template.name == HOST {
                stock.extend_from_slice(BLOB_TAIL);
                stock.extend_from_slice(b"\n<lexer>");
            } else {
                stock.extend_from_slice(template.ends[0]);
            }
        }
        let (start, end) = locate(&stock, host).unwrap();
        assert_eq!(&stock[end..end + 2], b"\n<");
        let patched = plan(&stock, PromptMode::Clawgod).unwrap();
        assert_eq!(patched.len(), stock.len());
        // Загрузчик читает ровно ресурс: разделитель остаётся за его
        // границей, а комментарий заканчивается целым `*/}}`.
        assert_eq!(&patched[end..end + 2], b"\n<");
        assert!(
            patched[start..end].ends_with(b"*/}}"),
            "комментарий обрезан"
        );
    }

    #[test]
    fn a_legacy_clawgod_patch_is_still_detected() {
        let stock = fixture();
        let mut patched = plan(&stock, PromptMode::Clawgod).unwrap().into_owned();
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        let (start, end) = locate(&stock, host).unwrap();
        // Старый выпуск начинал промпт со старого маркера; повторяем это вручную.
        assert!(CLAWGOD_LEGACY_MARKER.len() <= end - start);
        patched[start..start + CLAWGOD_LEGACY_MARKER.len()].copy_from_slice(CLAWGOD_LEGACY_MARKER);
        // Новый маркер затёрт вместе с началом промпта, pi-маркера здесь нет.
        assert!(find(&patched, PI_MARKER, 0).is_none());
        assert!(find(&patched, CLAWGOD_MARKER, 0).is_none());
        assert_eq!(state_for_data(&patched), PromptState::Clawgod);
        assert!(mode_text_present(&patched));
        // Новый маркер по-прежнему распознаётся.
        let current = plan(&stock, PromptMode::Clawgod).unwrap();
        assert_eq!(state_for_data(current.as_ref()), PromptState::Clawgod);
    }

    #[test]
    fn a_missing_anchor_fails_closed() {
        let mut stock = fixture();
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        let at = find(&stock, host.start, 0).unwrap();
        stock[at] = b'X';
        let error = plan(&stock, PromptMode::Pi).unwrap_err();
        assert!(error.contains("artifacts"), "{error}");
    }

    #[test]
    fn a_duplicated_anchor_fails_closed() {
        let mut stock = fixture();
        let identity = TEMPLATES.iter().find(|t| t.name == "identity").unwrap();
        stock.extend_from_slice(identity.start);
        stock.extend_from_slice(identity.ends[0]);
        let error = plan(&stock, PromptMode::Pi).unwrap_err();
        assert!(error.contains("неоднозначен"), "{error}");
    }

    #[test]
    fn the_embedded_prompts_are_plain_text() {
        for prompt in [PI_PROMPT, CLAWGOD_PROMPT] {
            assert!(!prompt.contains("{{"));
            assert!(!prompt.contains('\0'));
            assert!(!prompt.is_empty());
        }
    }

    #[test]
    fn unknown_prompt_without_anchors_is_unsupported() {
        assert_eq!(state_for_data(b"nothing here"), PromptState::Unknown);
    }

    /// Проверка на настоящих сборках Antigravity. Пути задаются переменными
    /// окружения; без них тест ничего не делает.
    #[test]
    #[ignore = "нужны реальные сборки в AGY_REAL_WINDOWS / AGY_REAL_LINUX"]
    fn real_builds_accept_both_modes() {
        for variable in ["AGY_REAL_WINDOWS", "AGY_REAL_LINUX"] {
            let Ok(path) = std::env::var(variable) else {
                continue;
            };
            let stock = std::fs::read(&path).unwrap();
            assert!(stock_present(&stock), "{path}: шаблоны не найдены");
            assert_eq!(span_positions(&stock).len(), TEMPLATES.len(), "{path}");
            let table = table_spans(&stock)
                .unwrap_or_else(|| panic!("{path}: таблица ресурсов не разобрана"));
            assert_eq!(
                table.len(),
                TEMPLATES.len(),
                "{path}: не все ресурсы в таблице"
            );
            for span in &table {
                let template = TEMPLATES.iter().find(|t| t.name == span.name).unwrap();
                let anchor = find(&stock, template.start, span.start).unwrap();
                assert!(
                    anchor < span.end && anchor - span.start <= MAX_PREFIX,
                    "{path}: {} вне ресурса",
                    span.name
                );
            }
            let host_span = table.iter().find(|span| span.name == HOST).unwrap();
            for (mode, state) in [
                (PromptMode::Pi, PromptState::Pi),
                (PromptMode::Clawgod, PromptState::Clawgod),
            ] {
                let patched = plan(&stock, mode).unwrap();
                assert_eq!(patched.len(), stock.len(), "{path}: размер изменился");
                assert_eq!(state_for_data(patched.as_ref()), state, "{path}");
                let (start, end) = (host_span.start, host_span.end);
                let prompt = mode.prompt().unwrap();
                assert_eq!(&patched[start..start + prompt.len()], prompt.as_bytes());
                assert_eq!(
                    patched.get(end - 4..end),
                    Some(&b"*/}}"[..]),
                    "{path}: комментарий обрезан"
                );
                assert_eq!(
                    patched.get(end),
                    stock.get(end),
                    "{path}: задет байт после ресурса"
                );
            }
        }
    }
}
