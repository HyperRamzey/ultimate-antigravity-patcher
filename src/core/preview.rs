//! Просмотр промпта: что будет записано в шаблон и чем это отличается от
//! исходного текста.
//!
//! Модуль только считает: строки различия строятся по тем же текстам, что
//! пишет `promptmode::plan`, поэтому показанное не может разойтись с
//! записанным. Рисует их экран `ui::promptview`.

use crate::core::promptmode::Prompt;

/// Предел размера текста для построчной таблицы: дальше различие строится
/// грубо (всё удалено, всё добавлено). Промпт Antigravity — сотни строк.
const LCS_LIMIT: usize = 2_000;

/// Вид строки различия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Строка есть и в исходном, и в новом тексте.
    Same,
    /// Строка появляется только в новом тексте.
    Added,
    /// Строка была только в исходном тексте.
    Removed,
}

impl Kind {
    /// Знак строки в различии.
    pub fn sign(self) -> &'static str {
        match self {
            Kind::Same => " ",
            Kind::Added => "+",
            Kind::Removed => "-",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Same => "без изменений",
            Kind::Added => "добавлено",
            Kind::Removed => "удалено",
        }
    }
}

/// Строка с видом различия.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    pub text: String,
}

impl Row {
    fn new(kind: Kind, text: &str) -> Row {
        Row {
            kind,
            text: text.to_string(),
        }
    }
}

/// Построчное различие двух текстов.
#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub rows: Vec<Row>,
    pub added: usize,
    pub removed: usize,
}

impl Diff {
    /// Короткая сводка для заголовка окна: `+12 −3`.
    pub fn summary(&self) -> String {
        format!("+{} −{}", self.added, self.removed)
    }

    /// Различие в виде текста: тесты читают его напрямую.
    #[cfg(test)]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(row.kind.sign());
            out.push(' ');
            out.push_str(&row.text);
            out.push('\n');
        }
        out
    }
}

/// Построчное различие: строки, общие для обоих текстов, остаются на месте.
pub fn diff(before: &str, after: &str) -> Diff {
    let rows = lcs_rows(before.lines(), after.lines());
    let added = rows.iter().filter(|row| row.kind == Kind::Added).count();
    let removed = rows.iter().filter(|row| row.kind == Kind::Removed).count();
    Diff {
        rows,
        added,
        removed,
    }
}

fn lcs_rows<'a>(
    before: impl Iterator<Item = &'a str>,
    after: impl Iterator<Item = &'a str>,
) -> Vec<Row> {
    let before: Vec<&str> = before.collect();
    let after: Vec<&str> = after.collect();
    if before.len() > LCS_LIMIT || after.len() > LCS_LIMIT {
        let mut rows: Vec<Row> = before
            .iter()
            .map(|line| Row::new(Kind::Removed, line))
            .collect();
        rows.extend(after.iter().map(|line| Row::new(Kind::Added, line)));
        return rows;
    }
    // Длина общей подпоследовательности для каждого суффикса: таблица
    // (before.len() + 1) × (after.len() + 1), по строке на элемент.
    let width = after.len() + 1;
    let mut table = vec![0u32; (before.len() + 1) * width];
    for i in (0..before.len()).rev() {
        for j in (0..after.len()).rev() {
            table[i * width + j] = if before[i] == after[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut rows = Vec::with_capacity(before.len() + after.len());
    let (mut i, mut j) = (0, 0);
    while i < before.len() && j < after.len() {
        if before[i] == after[j] {
            rows.push(Row::new(Kind::Same, before[i]));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            rows.push(Row::new(Kind::Removed, before[i]));
            i += 1;
        } else {
            rows.push(Row::new(Kind::Added, after[j]));
            j += 1;
        }
    }
    for line in &before[i..] {
        rows.push(Row::new(Kind::Removed, line));
    }
    for line in &after[j..] {
        rows.push(Row::new(Kind::Added, line));
    }
    rows
}

/// Что попадёт в файл при выбранном наборе и чем это отличается от исходного
/// промпта.
#[derive(Debug, Clone)]
pub struct Preview {
    /// Откуда взят исходный текст: файл или журнал.
    pub origin: String,
    pub original: String,
    pub planned: String,
    pub diff: Diff,
    /// Строки root-пресета, не продублированные в агентском промпте.
    pub deduped: Vec<String>,
}

impl Preview {
    /// Заменяется ли промпт целиком (исходный текст уходит) или набор пуст.
    pub fn replaces_everything(&self) -> bool {
        self.diff.removed > 0 && self.diff.added > 0
    }
}

/// Просмотр собранного промпта: `planned` — текст из той же пересборки, что
/// запишет применение, `prompt` нужен только для подписи убранных повторов.
pub fn build(origin: String, original: String, planned: String, prompt: Prompt) -> Preview {
    let deduped = prompt
        .composition()
        .map(|composition| composition.deduped)
        .unwrap_or_default();
    let diff = diff(&original, &planned);
    Preview {
        origin,
        original,
        planned,
        diff,
        deduped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::promptmode::{Prompt, PromptMode};

    #[test]
    fn identical_texts_have_no_changes() {
        let diff = diff("a\nb\n", "a\nb\n");
        assert_eq!((diff.added, diff.removed), (0, 0));
        assert!(diff.rows.iter().all(|row| row.kind == Kind::Same));
    }

    #[test]
    fn replaced_text_is_shown_line_by_line() {
        let diff = diff("keep\nold one\nold two\n", "keep\nnew one\n");
        assert_eq!(diff.to_text(), "  keep\n- old one\n- old two\n+ new one\n");
        assert_eq!((diff.added, diff.removed), (1, 2));
    }

    /// Общие строки не дублируются: иначе вставка одного блока выглядела бы
    /// как замена всего текста.
    #[test]
    fn common_lines_stay_shared() {
        let before = "one\ntwo\nthree\nfour\n";
        let after = "one\ntwo\nfour\n";
        let diff = diff(before, after);
        assert_eq!(diff.to_text(), "  one\n  two\n- three\n  four\n");
    }

    #[test]
    fn an_empty_replacement_removes_everything() {
        let preview = build(
            "файл".into(),
            "one\ntwo\n".into(),
            String::new(),
            Prompt::OFF,
        );
        assert_eq!(preview.planned, "");
        assert_eq!(preview.diff.removed, 2);
        assert_eq!(preview.diff.added, 0);
        assert!(!preview.replaces_everything());
    }

    #[test]
    fn composition_is_planned_exactly_as_it_is_written() {
        let prompt = Prompt::OFF.with(PromptMode::Pi).with(PromptMode::Argon);
        let written = prompt.text().unwrap();
        let preview = build(
            "журнал".into(),
            "Artifacts are special".into(),
            written.clone(),
            prompt,
        );
        assert_eq!(preview.planned, written);
        assert!(
            preview
                .planned
                .starts_with(crate::core::promptmode::PI_PROMPT.trim_end_matches('\n'))
        );
        assert!(preview.diff.added > 1);
        assert!(preview.replaces_everything());
    }

    /// Огромные тексты не строят таблицу: различие остаётся грубым, но верным.
    #[test]
    fn oversized_texts_fall_back_to_a_plain_replacement() {
        let before: String = "line\n".repeat(LCS_LIMIT + 10);
        let after: String = "line\n".repeat(LCS_LIMIT + 10);
        let diff = diff(&before, &after);
        assert_eq!(diff.rows.len(), 2 * (LCS_LIMIT + 10));
        assert_eq!(diff.added, LCS_LIMIT + 10);
        assert_eq!(diff.removed, LCS_LIMIT + 10);
    }
}
