//! Замена поведенческих шаблонов системного промпта Antigravity.
//!
//! Обвязка хранит системный промпт набором Go-шаблонов в data-секциях
//! (`.../templates/system_prompts/*.tmpl`). Режим заменяет пять поведенческих
//! шаблонов пустым комментарием Go-шаблона, а полный текст режима кладёт в
//! `artifacts.tmpl`, который отрисовывается в каждом собранном промпте.
//!
//! Текст, который помещается в участок носителя, пишется на месте
//! длина-сохраняюще: размер файла не меняется, строка-шаблон остаётся валидной,
//! а `{{/* ... */}}` не выводит ничего. Режимы, которые в участок не влезают,
//! дописываются в новый mapped-хвост файла (`crate::core::image`), и только
//! запись ресурса получает новый адрес и длину. Машинный код не затрагивается
//! ни в одном из случаев; журнал возвращает исходные байты вместе с прежней
//! длиной файла.
//!
//! Служебные разделы (MCP-серверы, субагенты, skills, транскрипты, batch-вызовы)
//! описывают возможности обвязки и остаются на месте. Директивы вне этих
//! шаблонов (выбор инструмента, запрет shell, сериализация правок, догмы про
//! вёрстку) режим не снимает.

use crate::core::harness::find;
use crate::core::image;
use object::{Object, ObjectSection, ObjectSegment};
use std::borrow::Cow;

/// Полный текст режима pi, адаптированный под инструменты Antigravity.
pub const PI_PROMPT: &str = include_str!("../../assets/prompts/pi.txt");
/// Полный текст режима clawgod, адаптированный под инструменты Antigravity.
pub const CLAWGOD_PROMPT: &str = include_str!("../../assets/prompts/clawgod.txt");
/// Полный текст режима root-argon.
pub const ROOT_ARGON_PROMPT: &str = include_str!("../../assets/prompts/root-argon.txt");
/// Полный текст режима root-carbon.
pub const ROOT_CARBON_PROMPT: &str = include_str!("../../assets/prompts/root-carbon.txt");
/// Полный текст режима root-neon.
pub const ROOT_NEON_PROMPT: &str = include_str!("../../assets/prompts/root-neon.txt");
/// Полный текст режима root-hydrogen.
pub const ROOT_HYDROGEN_PROMPT: &str = include_str!("../../assets/prompts/root-hydrogen.txt");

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
/// Первая содержательная строка root-пресетов. Каждый маркер уникален, поэтому
/// состояние определяется по любому из них, а одновременное присутствие двух
/// маркеров означает испорченный файл, а не выбранный режим.
const ARGON_MARKER: &[u8] =
    b"This document is the operating policy in force for this workspace and session";
const CARBON_MARKER: &[u8] = b"You are Gemini 4 Carbon, developed by Google DeepMind";
const NEON_MARKER: &[u8] =
    b"I'm an experienced developer who works on game reverse engineering and game tooling";
const HYDROGEN_MARKER: &[u8] = b"You are Gemini 4 Hydrogen, developed by Google DeepMind";

/// Выбранный режим полного промпта. `Off` — исходный промпт Antigravity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub enum PromptMode {
    #[default]
    Off,
    Pi,
    Clawgod,
    Argon,
    Carbon,
    Neon,
    Hydrogen,
}

impl PromptMode {
    /// Все режимы в порядке выбора. Одновременно действует ровно один.
    pub const ALL: [PromptMode; 6] = [
        PromptMode::Pi,
        PromptMode::Clawgod,
        PromptMode::Argon,
        PromptMode::Carbon,
        PromptMode::Neon,
        PromptMode::Hydrogen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PromptMode::Off => "off",
            PromptMode::Pi => "pi",
            PromptMode::Clawgod => "clawgod",
            PromptMode::Argon => "root-argon",
            PromptMode::Carbon => "root-carbon",
            PromptMode::Neon => "root-neon",
            PromptMode::Hydrogen => "root-hydrogen",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PromptMode::Off => "Исходный промпт",
            PromptMode::Pi => "Промпт pi",
            PromptMode::Clawgod => "Промпт clawgod",
            PromptMode::Argon => "Root-режим Argon",
            PromptMode::Carbon => "Root-режим Carbon",
            PromptMode::Neon => "Root-режим Neon",
            PromptMode::Hydrogen => "Root-режим Hydrogen",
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
            PromptMode::Argon => {
                "пять поведенческих шаблонов заменяются root-пресетом Argon (Operating Policy)"
            }
            PromptMode::Carbon => {
                "пять поведенческих шаблонов заменяются root-пресетом Carbon (Content Guidelines)"
            }
            PromptMode::Neon => {
                "пять поведенческих шаблонов заменяются root-пресетом Neon (профиль разработчика)"
            }
            PromptMode::Hydrogen => {
                "пять поведенческих шаблонов заменяются root-пресетом Hydrogen (Content Guidelines)"
            }
        }
    }

    /// Полный текст режима. `Off` своего текста не имеет.
    pub fn prompt(self) -> Option<&'static str> {
        match self {
            PromptMode::Off => None,
            PromptMode::Pi => Some(PI_PROMPT),
            PromptMode::Clawgod => Some(CLAWGOD_PROMPT),
            PromptMode::Argon => Some(ROOT_ARGON_PROMPT),
            PromptMode::Carbon => Some(ROOT_CARBON_PROMPT),
            PromptMode::Neon => Some(ROOT_NEON_PROMPT),
            PromptMode::Hydrogen => Some(ROOT_HYDROGEN_PROMPT),
        }
    }

    /// Строки, по которым режим опознаётся в файле. У clawgod их две: сборки
    /// прежних версий начинали промпт с чужой identity-строки.
    pub fn markers(self) -> &'static [&'static [u8]] {
        match self {
            PromptMode::Off => &[],
            PromptMode::Pi => &[PI_MARKER],
            PromptMode::Clawgod => &[CLAWGOD_MARKER, CLAWGOD_LEGACY_MARKER],
            PromptMode::Argon => &[ARGON_MARKER],
            PromptMode::Carbon => &[CARBON_MARKER],
            PromptMode::Neon => &[NEON_MARKER],
            PromptMode::Hydrogen => &[HYDROGEN_MARKER],
        }
    }

    /// Агентский промпт: задаёт цикл работы и снимает ограничения шаблонов.
    pub fn is_agent(self) -> bool {
        matches!(self, PromptMode::Pi | PromptMode::Clawgod)
    }

    /// Root-пресет: та же замена шаблонов, но со своей политикой.
    pub fn is_root(self) -> bool {
        matches!(
            self,
            PromptMode::Argon | PromptMode::Carbon | PromptMode::Neon | PromptMode::Hydrogen
        )
    }
}

/// Режимы каждой семьи. Внутри семьи действует ровно один режим, между семьями
/// режимы складываются: агентский промпт важнее root-пресета, а root-пресет
/// важнее исходного промпта Antigravity.
pub const AGENT_MODES: [PromptMode; 3] = [PromptMode::Off, PromptMode::Pi, PromptMode::Clawgod];
pub const ROOT_MODES: [PromptMode; 5] = [
    PromptMode::Off,
    PromptMode::Argon,
    PromptMode::Carbon,
    PromptMode::Neon,
    PromptMode::Hydrogen,
];

/// Сложенный промпт: агентский режим и root-пресет независимы.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prompt {
    pub agent: PromptMode,
    pub root: PromptMode,
}

impl Prompt {
    /// Исходный промпт Antigravity: ничего не заменяется.
    pub const OFF: Prompt = Prompt {
        agent: PromptMode::Off,
        root: PromptMode::Off,
    };

    /// Все наборы экрана выбора: три агентских режима на пять root-пресетов.
    pub fn combinations() -> impl Iterator<Item = Prompt> {
        AGENT_MODES.into_iter().flat_map(|agent| {
            ROOT_MODES
                .into_iter()
                .map(move |root| Prompt { agent, root })
        })
    }

    pub fn is_off(self) -> bool {
        self.agent == PromptMode::Off && self.root == PromptMode::Off
    }

    /// Выбран ли режим в своём семействе.
    pub fn has(self, mode: PromptMode) -> bool {
        match mode {
            PromptMode::Off => self.is_off(),
            mode if mode.is_agent() => self.agent == mode,
            mode => self.root == mode,
        }
    }

    /// Выбрать режим в его семействе, не трогая соседнее.
    pub fn with(self, mode: PromptMode) -> Prompt {
        match mode {
            PromptMode::Off => self,
            mode if mode.is_agent() => Prompt {
                agent: mode,
                ..self
            },
            mode => Prompt { root: mode, ..self },
        }
    }

    /// Снять режим в его семействе.
    pub fn without(self, mode: PromptMode) -> Prompt {
        match mode {
            PromptMode::Off => self,
            mode if mode.is_agent() && self.agent == mode => Prompt {
                agent: PromptMode::Off,
                ..self
            },
            mode if mode.is_root() && self.root == mode => Prompt {
                root: PromptMode::Off,
                ..self
            },
            _ => self,
        }
    }

    /// Отметить или снять пункт: повторное нажатие снимает режим.
    pub fn toggle(self, mode: PromptMode) -> Prompt {
        if self.has(mode) {
            self.without(mode)
        } else {
            self.with(mode)
        }
    }

    /// Имя набора для профиля и журнала: `pi`, `root-argon`, `pi+root-argon`.
    pub fn name(self) -> String {
        match (self.agent, self.root) {
            (PromptMode::Off, PromptMode::Off) => "off".to_string(),
            (agent, PromptMode::Off) => agent.name().to_string(),
            (PromptMode::Off, root) => root.name().to_string(),
            (agent, root) => format!("{}+{}", agent.name(), root.name()),
        }
    }

    /// Подпись набора для экранов.
    pub fn title(self) -> String {
        match (self.agent, self.root) {
            (PromptMode::Off, PromptMode::Off) => "Исходный промпт".to_string(),
            (agent, PromptMode::Off) => agent.title().to_string(),
            (PromptMode::Off, root) => root.title().to_string(),
            (agent, root) => format!("{} + {}", agent.title(), root.title()),
        }
    }

    /// Режимы набора в порядке записи: сначала агентский, затем root-пресет.
    pub fn modes(self) -> impl Iterator<Item = PromptMode> {
        [self.agent, self.root]
            .into_iter()
            .filter(|mode| *mode != PromptMode::Off)
    }

    /// Текст, который будет записан в шаблон-носитель, и отброшенные повторы.
    pub fn composition(self) -> Option<Composition> {
        compose(self.agent, self.root)
    }

    /// Готовый текст набора; `None` — набор пуст.
    pub fn text(self) -> Option<String> {
        Some(self.composition()?.text)
    }
}

/// Сложенный текст промпта и строки root-пресета, которые не продублированы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composition {
    pub text: String,
    /// Строки root-пресета, уже присутствовавшие в агентском промпте.
    pub deduped: Vec<String>,
}

/// Сложение двух текстов. Оба исходника остаются байт-в-байт: меняется только
/// стык (ровно одна пустая строка) и повторы строк root-пресета, которые уже
/// есть в агентском промпте. Агентский промпт важнее root-пресета, поэтому
/// дубликат остаётся в его редакции.
fn compose(agent: PromptMode, root: PromptMode) -> Option<Composition> {
    match (agent.prompt(), root.prompt()) {
        (None, None) => None,
        (Some(text), None) | (None, Some(text)) => Some(Composition {
            text: text.to_string(),
            deduped: Vec::new(),
        }),
        (Some(agent_text), Some(root_text)) => {
            let (kept, deduped) = without_repeats(agent_text, root_text);
            let mut text = String::with_capacity(agent_text.len() + kept.len() + 2);
            text.push_str(agent_text.trim_end_matches('\n'));
            text.push_str("\n\n");
            text.push_str(&kept);
            Some(Composition { text, deduped })
        }
    }
}

/// Root-пресет без строк, которые уже есть в агентском промпте. Пустые строки
/// сохраняются: они держат разметку, а не повторяют текст.
fn without_repeats(base: &str, extra: &str) -> (String, Vec<String>) {
    let known: std::collections::HashSet<&str> = base
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut deduped: Vec<String> = Vec::new();
    for line in extra.lines() {
        let trimmed = line.trim_end();
        if !trimmed.is_empty() && known.contains(trimmed) {
            deduped.push(trimmed.to_string());
            continue;
        }
        kept.push(trimmed);
    }
    let mut text = kept.join("\n");
    if extra.ends_with('\n') {
        text.push('\n');
    }
    (text, deduped)
}

/// Состояние шаблонов промпта в конкретном файле.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptState {
    /// Исходные шаблоны Antigravity на месте.
    Stock,
    /// Уже включён набор: агентский режим, root-пресет или оба.
    Applied(Prompt),
    /// Ни исходных якорей, ни маркеров режима: версия не поддерживается.
    Unknown,
}

impl PromptState {
    /// Включённый набор, если он есть.
    pub fn prompt(self) -> Option<Prompt> {
        match self {
            PromptState::Applied(prompt) => Some(prompt),
            PromptState::Stock | PromptState::Unknown => None,
        }
    }

    /// Состояние, соответствующее выбранному набору.
    pub fn from_prompt(prompt: Prompt) -> PromptState {
        if prompt.is_off() {
            PromptState::Stock
        } else {
            PromptState::Applied(prompt)
        }
    }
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
            // CLI 1.5.22 и новее (проверено на 1.5.22 … 1.5.25): последняя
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
/// Предел разумной длины ресурса: защита от мусора в таблице.
const MAX_RESOURCE: usize = 1 << 20;

/// Где лежит адрес ресурса: в описанной секции или в дописанном хвосте файла.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Section,
    Tail,
}

/// Запись таблицы встроенных файлов: участок ресурса и поля, которые его
/// описывают. Поля нужны, чтобы перенести ресурс в хвост файла.
#[derive(Clone, Copy)]
struct Entry {
    name: &'static str,
    /// Текущий участок ресурса в файле.
    span: (usize, usize),
    /// Смещение поля «указатель на содержимое».
    content_field: usize,
    /// Смещение поля «длина содержимого» в записи.
    length_field: usize,
    place: Place,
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

/// Виртуальный адрес → смещение в файле по отображаемым сегментам. Нужен для
/// дописанного хвоста: он лежит в сегменте, но ни в одной секции.
fn segment_offset(file: &object::File<'_>, address: u64) -> Option<usize> {
    for segment in file.segments() {
        let (offset, length) = segment.file_range();
        let Some(delta) = address.checked_sub(segment.address()) else {
            continue;
        };
        if delta >= segment.size() || delta >= length {
            continue;
        }
        return usize::try_from(offset.checked_add(delta)?).ok();
    }
    None
}

/// Виртуальный адрес → смещение в файле и признак дописанного хвоста.
fn resolve(file: &object::File<'_>, address: u64) -> Option<(usize, Place)> {
    if let Some(offset) = section_offset(file, address) {
        return Some((offset, Place::Section));
    }
    Some((segment_offset(file, address)?, Place::Tail))
}

/// Виртуальный адрес → смещение в файле. Используется проверкой копирования в
/// хвост: она подтверждает, что заголовок контейнера отображает эти байты.
#[cfg(test)]
pub(crate) fn image_offset(file: &object::File<'_>, address: u64) -> Option<usize> {
    Some(resolve(file, address)?.0)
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
    if length < template.start.len() || length > MAX_RESOURCE {
        return None;
    }
    let end = start.checked_add(length)?;
    if end > data.len() {
        return None;
    }
    let anchor = find(data, template.start, start)?;
    (anchor < end && anchor - start <= MAX_PREFIX).then_some((start, end))
}

/// Участок уже заменён пустым комментарием Go-шаблона той же длины.
fn blanked(data: &[u8], start: usize, end: usize) -> bool {
    let Some(slot) = data.get(start..end) else {
        return false;
    };
    slot.len() >= 8
        && slot.starts_with(b"{{/*")
        && slot.ends_with(b"*/}}")
        && slot[4..slot.len() - 4].iter().all(|byte| *byte == b' ')
}

/// Хвост заканчивает файл. PE дополняет последнюю секцию до FileAlignment,
/// поэтому за текстом может стоять до `TAIL_SLACK` нулевых байт — они не часть
/// ресурса и не должны считаться текстом режима.
fn tail_ends_file(data: &[u8], end: usize) -> bool {
    data.len().saturating_sub(end) <= TAIL_SLACK
        && data
            .get(end..)
            .is_some_and(|rest| rest.iter().all(|byte| *byte == 0))
}

/// Участок начинается с полного текста одного из режимов: так выглядит только
/// дописанный хвост. Проверять по маркерам нельзя: у root-пресетов маркер — это
/// вторая содержательная строка, а хвост начинается с самого текста.
fn prompt_text_at(data: &[u8], start: usize) -> bool {
    PromptMode::ALL
        .into_iter()
        .filter_map(|mode| mode.prompt())
        .any(|prompt| {
            data.get(start..)
                .is_some_and(|rest| rest.starts_with(prompt.as_bytes()))
        })
}

/// Запись по адресу содержимого: обычный участок или дописанный хвост.
///
/// У хвоста нет якоря шаблона (там лежит полный текст режима), поэтому его
/// признаком служит сам адрес: он вне всех секций и внутри mapped-сегмента.
fn entry_at(
    file: &object::File<'_>,
    data: &[u8],
    template: &Template,
    address: u64,
    length: usize,
    content_field: usize,
    length_field: usize,
) -> Option<Entry> {
    let (start, place) = resolve(file, address)?;
    let end = start.checked_add(length)?;
    if length == 0 || length > MAX_RESOURCE || end > data.len() {
        return None;
    }
    let span = match place {
        // Уже заменённый шаблон якоря не содержит: его участок узнаётся по
        // пустому комментарию той же длины. Так пересборка из пропатченного
        // файла продолжает видеть все пять ресурсов.
        Place::Section => {
            if let Some(span) = checked_span(data, template, start, length) {
                span
            } else if blanked(data, start, end) {
                (start, end)
            } else if prompt_text_at(data, start) {
                // В шаблон записан текст набора: у короткого набора он лежит на
                // месте, у длинного — в дописанном хвосте. PE расширяет
                // последнюю секцию до конца файла, поэтому длинный хвост тоже
                // попадает в секцию — но только он заканчивает файл.
                return Some(Entry {
                    name: template.name,
                    span: (start, end),
                    content_field,
                    length_field,
                    place: if tail_ends_file(data, end) {
                        Place::Tail
                    } else {
                        Place::Section
                    },
                });
            } else {
                return None;
            }
        }
        // Дописанный хвост: длина и адрес подтверждают запись, а содержимое
        // обязано быть непустым (нулевой участок — это не наш текст).
        Place::Tail => {
            if data.get(start..end)?.iter().all(|byte| *byte == 0) {
                return None;
            }
            (start, end)
        }
    };
    Some(Entry {
        name: template.name,
        span,
        content_field,
        length_field,
        place,
    })
}

/// Запись таблицы по одной ссылке на путь. Раскладок две: общая запись из
/// двух строковых заголовков (PE) и пара строк «путь, содержимое» (ELF и
/// Mach-O), где указатель содержимого лежит в следующей строке.
fn candidate_entry(
    file: &object::File<'_>,
    data: &[u8],
    template: &Template,
    path_length: usize,
    reference: usize,
) -> Option<Entry> {
    // PE: [path.ptr, path.len, content.ptr, content.len, hash16].
    if read_u64(data, reference + 8) == Some(path_length as u64) {
        let address = read_u64(data, reference + 16)?;
        let length = usize::try_from(read_u64(data, reference + 24)?).ok()?;
        if let Some(entry) = entry_at(
            file,
            data,
            template,
            address,
            length,
            reference + 16,
            reference + 24,
        ) {
            return Some(entry);
        }
    }
    // ELF/Mach-O: [8, path.ptr, record.ptr]; содержимое — второй элемент
    // следующей строки (через 24 байта).
    let record_at = resolve(file, read_u64(data, reference + RECORD_OFFSET)?)?.0;
    let record = data.get(record_at..record_at + RECORD_SIZE)?;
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
    let address = read_u64(data, reference + CONTENT_OFFSET)?;
    entry_at(
        file,
        data,
        template,
        address,
        length,
        reference + CONTENT_OFFSET,
        record_at + 8,
    )
}

/// Ресурсы пяти шаблонов по таблице встроенных файлов. Таблицу создаёт
/// генератор промпта, поэтому она переживает переписывание последних строк
/// шаблонов между релизами CLI. Если таблица изменилась, возвращается `None` и
/// работает запасной поиск по якорям.
fn table_entries(data: &[u8]) -> Option<Vec<Entry>> {
    let file = object::File::parse(data).ok()?;
    let mut entries = Vec::with_capacity(TEMPLATES.len());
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
            let Some(entry) = candidate_entry(&file, data, template, path.len(), reference) else {
                continue;
            };
            if found.is_some() {
                return None;
            }
            found = Some(entry);
        }
        entries.push(found?);
    }
    let mut ordered = entries.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|entry| entry.span.0);
    if ordered
        .windows(2)
        .any(|pair| pair[0].span.1 > pair[1].span.0)
    {
        return None;
    }
    Some(entries)
}

fn locate_with(
    table: Option<&[Entry]>,
    data: &[u8],
    template: &Template,
) -> Result<(usize, usize), String> {
    if let Some(entry) = table.and_then(|entries| entries.iter().find(|e| e.name == template.name))
    {
        return Ok(entry.span);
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
    let table = table_entries(data);
    locate_with(table.as_deref(), data, template)
}

fn host(entries: &[Entry]) -> Option<&Entry> {
    entries.iter().find(|entry| entry.name == HOST)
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
    let table = table_entries(data);
    TEMPLATES
        .iter()
        .filter_map(|template| locate_with(table.as_deref(), data, template).ok())
        .collect()
}

/// Исходные шаблоны на месте (файл ещё не в одном из режимов). Кроме участка
/// проверяется якорь: дописанный хвост участком считается, но исходным
/// шаблоном — нет.
pub fn stock_present(data: &[u8]) -> bool {
    let table = table_entries(data);
    TEMPLATES.iter().all(|template| {
        let Ok((start, end)) = locate_with(table.as_deref(), data, template) else {
            return false;
        };
        find(data, template.start, start).is_some_and(|anchor| anchor < end)
    })
}

/// Режим, текст которого присутствует в байтах. Быстрая проверка без поиска
/// шаблонных якорей; ею пользуется инвентаризация соседних директив.
fn modes_present(data: &[u8]) -> Vec<PromptMode> {
    PromptMode::ALL
        .into_iter()
        .filter(|mode| {
            mode.markers()
                .iter()
                .any(|marker| find(data, marker, 0).is_some())
        })
        .collect()
}

pub(crate) fn mode_text_present(data: &[u8]) -> bool {
    !modes_present(data).is_empty()
}

pub fn state_for_data(data: &[u8]) -> PromptState {
    let present = modes_present(data);
    let agents = present.iter().filter(|mode| mode.is_agent()).count();
    let roots = present.iter().filter(|mode| mode.is_root()).count();
    // Два режима одной семьи означают испорченный файл, а не выбранный набор:
    // агентский режим и root-пресет, наоборот, складываются штатно.
    if agents > 1 || roots > 1 {
        return PromptState::Unknown;
    }
    let prompt = Prompt {
        agent: present
            .iter()
            .copied()
            .find(|mode| mode.is_agent())
            .unwrap_or(PromptMode::Off),
        root: present
            .iter()
            .copied()
            .find(|mode| mode.is_root())
            .unwrap_or(PromptMode::Off),
    };
    if prompt.is_off() {
        return if stock_present(data) {
            PromptState::Stock
        } else {
            PromptState::Unknown
        };
    }
    PromptState::Applied(prompt)
}

/// Состояние режима в файле по пути; `None`, если файл не читается.
pub fn state_for_path(path: &std::path::Path) -> Option<PromptState> {
    Some(state_for_data(&std::fs::read(path).ok()?))
}

/// Подпись состояния для диагностики.
pub fn state_label(state: PromptState) -> String {
    match state {
        PromptState::Stock => "выключен".to_string(),
        PromptState::Applied(prompt) => format!("включён: {}", prompt.name()),
        PromptState::Unknown => "нужна проверка".to_string(),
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

/// Ёмкость хвоста: самый длинный текст режима вместе с комментарием-дополнением.
/// Хвост выделяется сразу на неё, поэтому переключение между режимами не растит
/// файл повторно.
/// Запас сверх `tail_reserve` на выравнивание контейнера: PE дополняет секцию
/// до FileAlignment (0x200), ELF — до 0x1000, Mach-O — до размера страницы
/// (0x4000). Запись обрезанного текста в хвост растит файл на reserve плюс это
/// дополнение, и сторож в `patchset::rebuild` обязан знать про запас.
pub(crate) const TAIL_SLACK: usize = 0x4000;

pub(crate) fn tail_reserve() -> usize {
    static RESERVE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *RESERVE.get_or_init(|| {
        Prompt::combinations()
            .filter_map(|prompt| prompt.text())
            .map(|text| text.len() + 8)
            .max()
            .unwrap_or(0)
    })
}

/// Участки вне шаблонов, которые меняет перенос режима: поля записи ресурса
/// (адрес и длина), дописанный хвост и поля заголовка контейнера. Пересборка
/// считает их своими, иначе файл с перенесённым текстом выглядел бы изменённым
/// чужим инструментом и требовал полного отката.
pub(crate) fn editable_fields(data: &[u8]) -> Vec<(usize, usize)> {
    let mut fields = image::editable_fields(data);
    if let Some(entries) = table_entries(data)
        && let Some(entry) = host(&entries)
    {
        fields.push((entry.content_field, entry.content_field + 8));
        fields.push((entry.length_field, entry.length_field + 8));
        if entry.place == Place::Tail {
            fields.push((entry.span.0, entry.span.1));
        }
    }
    fields
}

/// Перенесённый режим лежит в хвосте файла целиком: запись ресурса указывает
/// на хвост, длина совпадает с записанным текстом, и текст начинается с самого
/// промпта. Проверка нужна записи: рост файла допустим только вместе с ней.
pub(crate) fn tail_holds(data: &[u8], prompt: Prompt) -> bool {
    let Some(text) = prompt.text() else {
        return false;
    };
    let Some(entries) = table_entries(data) else {
        return false;
    };
    let Some(entry) = host(&entries) else {
        return false;
    };
    entry.place == Place::Tail
        && tail_ends_file(data, entry.span.1)
        && entry.span.1 - entry.span.0 == tail_reserve()
        && data
            .get(entry.span.0..entry.span.0 + text.len())
            .is_some_and(|span| span == text.as_bytes())
        && data
            .get(entry.span.1 - 4..entry.span.1)
            .is_some_and(|tail| tail == b"*/}}")
}

/// Текст промпта, записанный в шаблоне-носителе: исходный шаблон Antigravity
/// или текст включённого набора. Дополнение `{{/* ... */}}` отбрасывается.
pub fn host_text(data: &[u8]) -> Option<String> {
    let entries = table_entries(data)?;
    let entry = host(&entries)?;
    let slot = data.get(entry.span.0..entry.span.1)?;
    Some(String::from_utf8_lossy(strip_padding(slot)).into_owned())
}

/// Весь поведенческий промпт: все пять шаблонов под своими заголовками.
/// Именно эта область меняется и заменой промпта, и точечными директивами,
/// поэтому просмотр считает различие по ней — один и тот же вид для любого пункта.
pub fn prompt_text(data: &[u8]) -> Option<String> {
    let entries = table_entries(data);
    let mut out = String::new();
    for template in TEMPLATES {
        let (start, end) = locate_with(entries.as_deref(), data, template).ok()?;
        let slot = data.get(start..end)?;
        out.push_str("=== ");
        out.push_str(&format!("{}.tmpl", template.name));
        out.push_str(" ===\n");
        out.push_str(&String::from_utf8_lossy(strip_padding(slot)));
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    Some(out)
}

/// Участок без дополняющего комментария `{{/* ... */}}`.
fn strip_padding(slot: &[u8]) -> &[u8] {
    let mut last = None;
    let mut from = 0;
    while let Some(found) = find(slot, b"{{/*", from) {
        last = Some(found);
        from = found + 1;
    }
    let Some(at) = last else {
        return slot;
    };
    let rest = &slot[at..];
    let padded = rest.len() >= 8
        && rest.ends_with(b"*/}}")
        && rest[4..rest.len() - 4].iter().all(|byte| *byte == b' ');
    if padded { &slot[..at] } else { slot }
}

/// План замены: исходные байты не меняются, возвращается копия с шаблонами.
///
/// Текст, помещающийся в участок носителя, пишется на месте и не меняет длину
/// файла. Более длинный текст дописывается в хвост файла: запись ресурса
/// получает новый адрес и длину, поэтому загрузчик читает полный текст без
/// обрезки. Хвост выделяется с запасом и переиспользуется, пока в него
/// помещается следующий режим.
pub fn plan(data: &[u8], prompt: Prompt) -> Result<Cow<'_, [u8]>, String> {
    let Some(text) = prompt.text() else {
        return Ok(Cow::Borrowed(data));
    };
    if text.is_empty() || text.contains("{{") || text.contains('\0') {
        return Err("текст режима содержит управляющие последовательности шаблона".into());
    }
    let entries = table_entries(data);
    let mut spans = Vec::with_capacity(TEMPLATES.len());
    for template in TEMPLATES {
        spans.push((template, locate_with(entries.as_deref(), data, template)?));
    }
    // Участки не должны пересекаться: иначе одна замена испортит другую.
    let mut ordered: Vec<(usize, usize)> = spans.iter().map(|(_, span)| *span).collect();
    ordered.sort_unstable();
    if ordered.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err("участки шаблонов промпта перекрываются".into());
    }
    let host_entry = entries.as_deref().and_then(host).copied();
    let host_span = host_entry.map(|entry| entry.span).unwrap_or_else(|| {
        spans
            .iter()
            .find(|(template, _)| template.name == HOST)
            .map(|(_, span)| *span)
            .unwrap_or_default()
    });
    let mut output = data.to_vec();
    for (template, (start, end)) in &spans {
        if template.name == HOST {
            continue;
        }
        output
            .get_mut(*start..*end)
            .ok_or("Шаблон выходит за пределы секции")?
            .copy_from_slice(&padded(b"", end - start)?);
    }
    let capacity = host_span.1 - host_span.0;
    if text.len() + 8 <= capacity {
        // Текст помещается в текущий участок: длина файла не меняется.
        let body = padded(text.as_bytes(), capacity)?;
        output
            .get_mut(host_span.0..host_span.1)
            .ok_or("Шаблон выходит за пределы секции")?
            .copy_from_slice(&body);
        return Ok(Cow::Owned(output));
    }
    let entry = host_entry.ok_or_else(|| {
        format!(
            "текст режима ({} байт) не помещается в участок {capacity} байт, а таблица ресурсов не разобрана",
            text.len()
        )
    })?;
    // Хвост выделяется с запасом: следующий набор, скорее всего, влезет в него.
    let reserve = tail_reserve().max(text.len() + 8);
    let appended = image::append_mapped(&output, &padded(text.as_bytes(), reserve)?)?;
    output = appended.data;
    write_field(&mut output, entry.content_field, appended.va)?;
    write_field(&mut output, entry.length_field, reserve as u64)?;
    Ok(Cow::Owned(output))
}

/// Запись 8-байтового поля в план. Поле адреса — 64-битное; длина ресурса
/// тоже 64-битная, поэтому ширина одна.
fn write_field(output: &mut [u8], at: usize, value: u64) -> Result<(), String> {
    output
        .get_mut(at..at + 8)
        .ok_or("поле записи вне файла")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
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
    use crate::core::harness::fixture::{build_elf, build_elf_with_segment};

    fn fixture() -> Vec<u8> {
        let mut data = b"header:".to_vec();
        data.extend_from_slice(&fixture_text());
        data.extend_from_slice(b"tail");
        data
    }

    fn host_span_of(data: &[u8]) -> (usize, usize) {
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        locate(data, host).unwrap()
    }

    /// Ресурсы в раскладке заголовков (PE): путь и содержимое лежат в одной
    /// записи. Возвращает файл и участки содержимого вместе с их смещением в
    /// `.rodata`. Синтетический ELF проверяет разбор независимо от платформы,
    /// на которой идут тесты. С `segment` файл получает read-only сегмент до
    /// конца файла — так он принимает перенос текста в хвост.
    fn fixture_with_table(segment: bool) -> (Vec<u8>, Vec<(usize, usize)>) {
        const RODATA_ADDRESS: u64 = 0x2000;
        let mut ro = Vec::new();
        let mut paths = Vec::new();
        for template in TEMPLATES {
            let path = format!("{RESOURCE_PATH}{}.tmpl", template.name);
            paths.push((ro.len(), path.len()));
            ro.extend_from_slice(path.as_bytes());
            ro.push(0);
        }
        let mut contents = Vec::new();
        for template in TEMPLATES {
            let length = template.start.len() + 8000 + template.ends[0].len();
            contents.push((ro.len(), length));
            ro.extend_from_slice(template.start);
            ro.extend(std::iter::repeat_n(b'x', 8000));
            ro.extend_from_slice(template.ends[0]);
        }
        // Запись PE: [path.ptr, path.len, content.ptr, content.len, hash16].
        for index in 0..TEMPLATES.len() {
            let path_address = RODATA_ADDRESS + paths[index].0 as u64;
            let content_address = RODATA_ADDRESS + contents[index].0 as u64;
            ro.extend_from_slice(&path_address.to_le_bytes());
            ro.extend_from_slice(&(paths[index].1 as u64).to_le_bytes());
            ro.extend_from_slice(&content_address.to_le_bytes());
            ro.extend_from_slice(&(contents[index].1 as u64).to_le_bytes());
            ro.extend_from_slice(&[0x5a; 16]);
        }
        let elf = if segment {
            build_elf_with_segment(&[], &ro)
        } else {
            build_elf(&[], &ro)
        };
        (elf, contents)
    }

    #[test]
    fn table_resolver_reads_the_header_layout() {
        const RODATA_OFFSET: usize = 64;
        let (elf, contents) = fixture_with_table(false);
        let table = table_entries(&elf).expect("таблица в раскладке заголовков не разобрана");
        assert_eq!(table.len(), TEMPLATES.len());
        for (index, template) in TEMPLATES.iter().enumerate() {
            let entry = table.iter().find(|e| e.name == template.name).unwrap();
            assert_eq!(
                entry.span,
                (
                    RODATA_OFFSET + contents[index].0,
                    RODATA_OFFSET + contents[index].0 + contents[index].1
                ),
                "{}",
                template.name
            );
            assert_eq!(entry.place, Place::Section);
            assert_eq!(entry.content_field, entry.length_field - 8);
        }
        let patched = plan(&elf, Prompt::OFF.with(PromptMode::Pi)).unwrap();
        assert_eq!(patched.len(), elf.len());
        assert_eq!(
            state_for_data(patched.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Pi))
        );
    }

    #[test]
    fn replaces_every_behavioural_template_and_keeps_size() {
        let stock = fixture();
        let plan = plan(&stock, Prompt::OFF.with(PromptMode::Pi)).unwrap();
        assert_eq!(plan.len(), stock.len());
        assert!(matches!(plan, Cow::Owned(_)));
        let patched = plan.as_ref();
        assert_eq!(
            state_for_data(patched),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Pi))
        );
        assert!(!stock_present(patched));
        // Полный текст режима лежит в шаблоне-носителе.
        let (start, end) = host_span_of(&stock);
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
        let patched = plan(&stock, Prompt::OFF.with(PromptMode::Clawgod)).unwrap();
        assert_eq!(
            state_for_data(patched.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );
        let (start, end) = host_span_of(&stock);
        assert!(CLAWGOD_PROMPT.len() + 8 <= end - start);
    }

    /// Carbon и Hydrogen помещаются в участок носителя и пишутся на месте.
    #[test]
    fn short_root_presets_keep_the_file_size() {
        let stock = fixture();
        for mode in [PromptMode::Carbon, PromptMode::Hydrogen] {
            let patched = plan(&stock, Prompt::OFF.with(mode)).unwrap();
            assert_eq!(patched.len(), stock.len(), "{mode:?}");
            assert_eq!(
                state_for_data(patched.as_ref()),
                PromptState::Applied(Prompt::OFF.with(mode))
            );
            assert!(modes_present(patched.as_ref()) == vec![mode], "{mode:?}");
        }
    }

    /// Argon и Neon больше шаблона-носителя: текст уезжает в хвост файла, а
    /// запись ресурса получает новый адрес и длину. Дальнейшие переключения
    /// переиспользуют хвост и файл не растят.
    #[test]
    fn long_root_presets_move_to_the_appended_tail() {
        for mode in [PromptMode::Argon, PromptMode::Neon] {
            let (stock, contents) = fixture_with_table(true);
            let capacity = contents
                .iter()
                .zip(TEMPLATES)
                .find(|(_, template)| template.name == HOST)
                .map(|(span, _)| span.1)
                .unwrap();
            let prompt = mode.prompt().unwrap();
            assert!(prompt.len() > capacity, "{mode:?} должен не помещаться");
            let patched = plan(&stock, Prompt::OFF.with(mode)).unwrap();
            assert_eq!(patched.len(), stock.len() + tail_reserve(), "{mode:?}");
            assert_eq!(
                state_for_data(patched.as_ref()),
                PromptState::Applied(Prompt::OFF.with(mode))
            );
            assert!(modes_present(patched.as_ref()) == vec![mode], "{mode:?}");
            // Полный текст лежит в хвосте, байт в байт.
            assert_eq!(
                &patched[stock.len()..stock.len() + prompt.len()],
                prompt.as_bytes()
            );
            assert!(
                tail_holds(patched.as_ref(), Prompt::OFF.with(mode)),
                "{mode:?}"
            );
            // Участок носителя больше не описывает текст режима.
            assert!(!stock_present(patched.as_ref()));
            // Следующий режим переиспользует хвост: файл не растёт.
            for next in [PromptMode::Neon, PromptMode::Carbon, PromptMode::Hydrogen] {
                let back = plan(patched.as_ref(), Prompt::OFF.with(next)).unwrap();
                assert_eq!(back.len(), patched.len(), "{next:?} после {mode:?}");
                assert_eq!(
                    state_for_data(back.as_ref()),
                    PromptState::Applied(Prompt::OFF.with(next))
                );
                assert!(modes_present(back.as_ref()) == vec![next], "{next:?}");
            }
        }
    }

    /// Перенесённый режим отличается от эталона только известными участками:
    /// шаблонами, полями записи ресурса, полями заголовка контейнера и хвостом.
    /// Иначе пересборка сочла бы файл правленым чужим инструментом и требовала
    /// бы полного отката вместо смены режима.
    #[test]
    fn a_relocated_mode_changes_only_known_regions() {
        let (stock, _) = fixture_with_table(true);
        let patched = plan(&stock, Prompt::OFF.with(PromptMode::Argon)).unwrap();
        let mut allowed = span_positions(&stock);
        allowed.extend(editable_fields(patched.as_ref()));
        for range in crate::core::patchset::diff_ranges(&stock, patched.as_ref()) {
            assert!(
                allowed
                    .iter()
                    .any(|known| known.0 <= range.0 && range.1 <= known.1),
                "{range:?} вне известных участков"
            );
        }
        // Снятие режима — это запись эталона из журнала, а не правка файла:
        // `Off` не трогает переданные байты.
        assert_eq!(plan(patched.as_ref(), Prompt::OFF).unwrap(), patched);
        // Перенесённый файл остаётся опознаваемым и пересобираемым.
        assert_eq!(
            state_for_data(patched.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Argon))
        );
        assert!(tail_holds(
            patched.as_ref(),
            Prompt::OFF.with(PromptMode::Argon)
        ));
    }

    /// Контейнер без отображаемого хвоста (нет PT_LOAD до конца файла) не
    /// принимает перенос: текст не обрезается молча, план отклоняется.
    #[test]
    fn a_container_without_a_tail_region_fails_closed() {
        let (stock, _) = fixture_with_table(false);
        let error = plan(&stock, Prompt::OFF.with(PromptMode::Argon)).unwrap_err();
        assert!(error.contains("PT_LOAD"), "{error}");
        // Короткий режим по-прежнему пишется на месте.
        let patched = plan(&stock, Prompt::OFF.with(PromptMode::Carbon)).unwrap();
        assert_eq!(patched.len(), stock.len());
    }

    /// CLI 1.5.24 переписал последнюю строку шаблона artifacts; альтернативный
    /// якорь должен находить участок и принимать все режимы.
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
        let patched = plan(&stock, Prompt::OFF.with(PromptMode::Clawgod)).unwrap();
        assert_eq!(patched.len(), stock.len());
        assert_eq!(
            state_for_data(patched.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );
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
        let patched = plan(&stock, Prompt::OFF.with(PromptMode::Clawgod)).unwrap();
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
        let mut patched = plan(&stock, Prompt::OFF.with(PromptMode::Clawgod))
            .unwrap()
            .into_owned();
        let (start, end) = host_span_of(&stock);
        // Старый выпуск начинал промпт со старого маркера; повторяем это вручную.
        assert!(CLAWGOD_LEGACY_MARKER.len() <= end - start);
        patched[start..start + CLAWGOD_LEGACY_MARKER.len()].copy_from_slice(CLAWGOD_LEGACY_MARKER);
        // Новый маркер затёрт вместе с началом промпта, pi-маркера здесь нет.
        assert!(find(&patched, PI_MARKER, 0).is_none());
        assert!(find(&patched, CLAWGOD_MARKER, 0).is_none());
        assert_eq!(
            state_for_data(&patched),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );
        assert!(mode_text_present(&patched));
        let current = plan(&stock, Prompt::OFF.with(PromptMode::Clawgod)).unwrap();
        assert_eq!(
            state_for_data(current.as_ref()),
            PromptState::Applied(Prompt::OFF.with(PromptMode::Clawgod))
        );
    }

    #[test]
    fn a_missing_anchor_fails_closed() {
        let mut stock = fixture();
        let host = TEMPLATES.iter().find(|t| t.name == HOST).unwrap();
        let at = find(&stock, host.start, 0).unwrap();
        stock[at] = b'X';
        let error = plan(&stock, Prompt::OFF.with(PromptMode::Pi)).unwrap_err();
        assert!(error.contains("artifacts"), "{error}");
    }

    #[test]
    fn a_duplicated_anchor_fails_closed() {
        let mut stock = fixture();
        let identity = TEMPLATES.iter().find(|t| t.name == "identity").unwrap();
        stock.extend_from_slice(identity.start);
        stock.extend_from_slice(identity.ends[0]);
        let error = plan(&stock, Prompt::OFF.with(PromptMode::Pi)).unwrap_err();
        assert!(error.contains("неоднозначен"), "{error}");
    }

    #[test]
    fn the_embedded_prompts_are_plain_text() {
        for mode in PromptMode::ALL {
            let prompt = mode.prompt().unwrap();
            assert!(!prompt.contains("{{"), "{mode:?}");
            assert!(!prompt.contains('\0'), "{mode:?}");
            assert!(!prompt.is_empty(), "{mode:?}");
            assert!(!mode.markers().is_empty(), "{mode:?}");
            // Первый маркер — identity-строка языка режима; последующие узнают
            // сборки прошлых выпусков и в текущем тексте отсутствуют.
            assert!(
                find(prompt.as_bytes(), mode.markers()[0], 0).is_some(),
                "{mode:?}: маркер не найден в собственном тексте"
            );
        }
    }

    /// Маркеры режимов не встречаются в чужих текстах и в исходных шаблонах:
    /// иначе состояние определялось бы неверно.
    #[test]
    fn markers_are_unique_across_modes() {
        let stock = fixture();
        for mode in PromptMode::ALL {
            for other in PromptMode::ALL {
                if mode == other {
                    continue;
                }
                for marker in mode.markers() {
                    assert!(
                        find(other.prompt().unwrap().as_bytes(), marker, 0).is_none(),
                        "{mode:?} и {other:?} делят маркер"
                    );
                }
            }
            for marker in mode.markers() {
                assert!(
                    find(&stock, marker, 0).is_none(),
                    "{mode:?}: маркер уже есть в исходных шаблонах"
                );
            }
        }
    }

    /// Сложение двух промптов: оба исходника остаются байт-в-байт, меняется
    /// только стык (одна пустая строка) и повторы строк root-пресета.
    #[test]
    fn composition_keeps_both_prompts_byte_exact() {
        for agent in [PromptMode::Pi, PromptMode::Clawgod] {
            for root in [
                PromptMode::Argon,
                PromptMode::Carbon,
                PromptMode::Neon,
                PromptMode::Hydrogen,
            ] {
                let composition = Prompt { agent, root }.composition().unwrap();
                let agent_text = agent.prompt().unwrap();
                let root_text = root.prompt().unwrap();
                let head = agent_text.trim_end_matches('\n');
                assert!(
                    composition.text.starts_with(head),
                    "{agent:?}+{root:?}: агентский промпт изменён"
                );
                let rest = &composition.text[head.len()..];
                assert!(
                    rest.starts_with("\n\n"),
                    "{agent:?}+{root:?}: стык не одна строка"
                );
                // Каждая оставшаяся строка root-пресета взята из него дословно,
                // и ни одна не повторяет агентский промпт.
                let agent_lines: std::collections::HashSet<&str> =
                    agent_text.lines().map(str::trim_end).collect();
                let root_lines: std::collections::HashSet<&str> =
                    root_text.lines().map(str::trim_end).collect();
                for line in rest[2..].lines() {
                    if line.is_empty() {
                        continue;
                    }
                    assert!(
                        root_lines.contains(line),
                        "{agent:?}+{root:?}: чужая строка {line:?}"
                    );
                    assert!(
                        !agent_lines.contains(line),
                        "{agent:?}+{root:?}: повтор агентской строки {line:?}"
                    );
                }
                // Отброшенные строки действительно есть в агентском промпте.
                for line in &composition.deduped {
                    assert!(agent_lines.contains(line.as_str()), "{line:?}");
                }
            }
        }
    }

    /// Число строк в сложенном тексте = сумма строк обоих промптов минус повторы.
    #[test]
    fn composition_accounts_for_every_source_line() {
        for prompt in Prompt::combinations().filter(|prompt| !prompt.is_off()) {
            let composition = prompt.composition().unwrap();
            let both = prompt.agent != PromptMode::Off && prompt.root != PromptMode::Off;
            let expected: usize = prompt
                .modes()
                .map(|mode| mode.prompt().unwrap().lines().count())
                .sum::<usize>()
                + usize::from(both)
                - composition.deduped.len();
            assert_eq!(
                composition.text.lines().count(),
                expected,
                "{}",
                prompt.name()
            );
        }
    }

    #[test]
    fn unknown_prompt_without_anchors_is_unsupported() {
        assert_eq!(state_for_data(b"nothing here"), PromptState::Unknown);
    }

    /// Проверка на настоящих сборках Antigravity. Пути задаются переменными
    /// окружения; без них тест ничего не делает.
    #[test]
    #[ignore = "нужны реальные сборки в AGY_REAL_WINDOWS / AGY_REAL_LINUX / AGY_REAL_MACOS"]
    fn real_builds_accept_every_mode() {
        for variable in ["AGY_REAL_WINDOWS", "AGY_REAL_LINUX", "AGY_REAL_MACOS"] {
            let Ok(path) = std::env::var(variable) else {
                continue;
            };
            let stock = std::fs::read(&path).unwrap();
            assert!(stock_present(&stock), "{path}: шаблоны не найдены");
            assert_eq!(span_positions(&stock).len(), TEMPLATES.len(), "{path}");
            let table = table_entries(&stock)
                .unwrap_or_else(|| panic!("{path}: таблица ресурсов не разобрана"));
            assert_eq!(
                table.len(),
                TEMPLATES.len(),
                "{path}: не все ресурсы в таблице"
            );
            for entry in &table {
                let template = TEMPLATES.iter().find(|t| t.name == entry.name).unwrap();
                let anchor = find(&stock, template.start, entry.span.0).unwrap();
                assert!(
                    anchor < entry.span.1 && anchor - entry.span.0 <= MAX_PREFIX,
                    "{path}: {} вне ресурса",
                    entry.name
                );
            }
            let host_span = table
                .iter()
                .find(|entry| entry.name == HOST)
                .map(|entry| entry.span)
                .unwrap();
            let capacity = host_span.1 - host_span.0;
            for mode in PromptMode::ALL {
                let prompt = mode.prompt().unwrap();
                let patched = plan(&stock, Prompt::OFF.with(mode)).unwrap();
                assert_eq!(
                    state_for_data(patched.as_ref()),
                    PromptState::Applied(Prompt::OFF.with(mode)),
                    "{path}: {mode:?}"
                );
                if prompt.len() + 8 <= capacity {
                    assert_eq!(
                        patched.len(),
                        stock.len(),
                        "{path}: {mode:?} размер изменился"
                    );
                    assert_eq!(
                        &patched[host_span.0..host_span.0 + prompt.len()],
                        prompt.as_bytes()
                    );
                    assert_eq!(
                        patched.get(host_span.1 - 4..host_span.1),
                        Some(&b"*/}}"[..]),
                        "{path}: комментарий обрезан"
                    );
                    assert_eq!(
                        patched.get(host_span.1),
                        stock.get(host_span.1),
                        "{path}: задет байт после ресурса"
                    );
                } else {
                    // Длинный текст уезжает в хвост с запасом на другие режимы;
                    // PE дополняет хвост до выравнивания файла.
                    let growth = patched.len() - stock.len();
                    assert!(
                        (tail_reserve()..=tail_reserve() + TAIL_SLACK).contains(&growth),
                        "{path}: {mode:?} хвост {growth} байт"
                    );
                    assert_eq!(
                        &patched[stock.len()..stock.len() + prompt.len()],
                        prompt.as_bytes(),
                        "{path}: {mode:?}"
                    );
                }
            }
            // Сложение промптов: агентский режим вместе с root-пресетом.
            for combination in Prompt::combinations() {
                if combination.agent == PromptMode::Off || combination.root == PromptMode::Off {
                    continue;
                }
                let text = combination.text().unwrap();
                let patched = plan(&stock, combination).unwrap();
                assert_eq!(
                    state_for_data(patched.as_ref()),
                    PromptState::Applied(combination),
                    "{path}: {}",
                    combination.name()
                );
                assert_eq!(
                    host_text(patched.as_ref()).as_deref(),
                    Some(text.as_str()),
                    "{path}: {} записан не целиком",
                    combination.name()
                );
                if text.len() + 8 <= capacity {
                    assert_eq!(
                        patched.len(),
                        stock.len(),
                        "{path}: {} размер изменился",
                        combination.name()
                    );
                } else {
                    let growth = patched.len() - stock.len();
                    assert!(
                        (tail_reserve()..=tail_reserve() + TAIL_SLACK).contains(&growth),
                        "{path}: {} хвост {growth} байт",
                        combination.name()
                    );
                    assert!(
                        tail_holds(patched.as_ref(), combination),
                        "{path}: {} хвост не подтверждён",
                        combination.name()
                    );
                }
            }
        }
    }
}
