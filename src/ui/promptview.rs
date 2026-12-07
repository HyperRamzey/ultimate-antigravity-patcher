//! Окно промпта: что именно попадёт в шаблон и чем это отличается от
//! исходного текста.
//!
//! Окно живое: каждый пункт промпта переключается прямо здесь, и различие
//! пересчитывается тем же кодом, что пишет файл (`core::preview` по тексту
//! `promptmode::Prompt`). Поэтому показанное всегда совпадает с тем, что
//! применит `[s]`.

use crate::core::detector::FoundTarget;
use crate::core::patchset;
use crate::core::preview::{Kind, Preview};
use crate::core::promptmode::PromptMode;
use crate::ui::dashboard::banner;
use crate::ui::style::{self, Tone, paint};
use crate::ui::terminal::{clear_screen, prompt};

/// Сколько строк помещается на одной странице окна.
const PAGE: usize = 22;

/// Пункты промпта в порядке клавиш `1`…`6`.
const KEYS: [PromptMode; 6] = [
    PromptMode::Pi,
    PromptMode::Clawgod,
    PromptMode::Argon,
    PromptMode::Carbon,
    PromptMode::Neon,
    PromptMode::Hydrogen,
];

/// Длинная строка, разложенная по строкам окна. Знак различия ставится только
/// на первой части: продолжение читается как тот же текст.
pub fn wrap(text: &str, limit: usize) -> Vec<String> {
    let limit = limit.max(8);
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    for word in text.split(' ') {
        if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word.chars().count() <= limit {
            current.push(' ');
            current.push_str(word);
        } else {
            parts.push(std::mem::take(&mut current));
            current.push_str(word);
        }
        // Слово длиннее строки режется по символам, а не вылезает за край.
        while current.chars().count() > limit {
            let head: String = current.chars().take(limit).collect();
            parts.push(head);
            current = current.chars().skip(limit).collect();
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    if parts.is_empty() {
        parts.push(String::new());
    }
    parts
}

/// Строки различия для окна: тон, отступ, знак и текст.
pub fn lines(preview: &Preview, width: usize) -> Vec<(Tone, String)> {
    let mut out = Vec::with_capacity(preview.diff.rows.len());
    for row in &preview.diff.rows {
        let tone = match row.kind {
            Kind::Same => Tone::Muted,
            Kind::Added => Tone::Ok,
            Kind::Removed => Tone::Warn,
        };
        let text_width = width.saturating_sub(2).max(8);
        for (index, part) in wrap(&row.text, text_width).into_iter().enumerate() {
            let sign = if index == 0 { row.kind.sign() } else { " " };
            out.push((tone, format!("{sign} {part}")));
        }
    }
    out
}

/// Заголовок окна: выбранный набор, объём текста и сводка различия.
fn header(preview: &Preview, selection: &patchset::Selection, width: usize) -> Vec<String> {
    let prompt = selection.prompt;
    let mut rows = Vec::new();
    rows.push(format!(
        "  {} {}",
        paint(Tone::Accent, "Набор:"),
        prompt.title()
    ));
    if selection.region {
        rows.push(format!(
            "  {} гейт региона и точечные пункты",
            paint(Tone::Accent, "Вместе с:")
        ));
    }
    rows.push(format!(
        "  {} {} байт, {}",
        paint(Tone::Accent, "Будет записано:"),
        preview.planned.len(),
        preview.diff.summary()
    ));
    rows.push(format!(
        "  {} {} ({} байт)",
        paint(Tone::Accent, "Сравнение с:"),
        preview.origin,
        preview.original.len()
    ));
    let parts = prompt
        .modes()
        .map(|mode| {
            let size = mode.prompt().map(str::len).unwrap_or(0);
            format!("{} ({size} байт)", mode.name())
        })
        .collect::<Vec<_>>()
        .join(" → ");
    if !parts.is_empty() {
        rows.push(format!("  {} {parts}", paint(Tone::Accent, "Части:")));
    }
    let legend = [Kind::Added, Kind::Removed, Kind::Same]
        .iter()
        .map(|kind| format!("{} {}", kind.sign(), kind.label()))
        .collect::<Vec<_>>()
        .join("   ");
    rows.push(format!("  {}", paint(Tone::Muted, &legend)));
    if preview.replaces_everything() {
        rows.push(format!(
            "  {}",
            paint(
                Tone::Muted,
                "исходный текст заменяется целиком: шаблоны режима стираются"
            )
        ));
    }
    if !preview.deduped.is_empty() {
        rows.push(format!(
            "  {} {} {}",
            paint(Tone::Accent, "Повторы убраны:"),
            preview.deduped.len(),
            style::plural(preview.deduped.len() as u64, ["строка", "строки", "строк"])
        ));
    }
    let keys: Vec<String> = KEYS
        .iter()
        .enumerate()
        .map(|(index, mode)| {
            let mark = if prompt.has(*mode) { "[✓]" } else { "[ ]" };
            let tone = if prompt.has(*mode) {
                Tone::Ok
            } else {
                Tone::Muted
            };
            format!(
                "{} {} {}",
                paint(tone, mark),
                paint(Tone::Accent, &format!("{}", index + 1)),
                style::fit(mode.title(), width.saturating_sub(8))
            )
        })
        .collect();
    rows.push(String::new());
    for pair in keys.chunks(2) {
        rows.push(format!("  {}", pair.join("   ")));
    }
    rows
}

/// Окно промпта. Меняет только выбор в памяти: файл пишет `[s]` на экране
/// пунктов.
pub fn show(targets: &[FoundTarget], selection: &mut patchset::Selection) {
    let readable: Vec<&FoundTarget> = targets
        .iter()
        .filter(|target| {
            std::fs::read(&target.path)
                .ok()
                .is_some_and(|data| crate::core::promptmode::host_text(&data).is_some())
        })
        .collect();
    if readable.is_empty() {
        clear_screen();
        banner();
        eprintln!("  Нет файла с шаблонами промпта: показывать нечего.");
        crate::ui::terminal::pause();
        return;
    }
    let mut index = 0;
    let mut top = 0;
    // Просмотр зависит только от файла и набора: без этого кэша каждое нажатие
    // заново читало бы стомегабайтный бинарник и его журнал.
    let mut cached: Option<(usize, patchset::Selection, Result<Preview, String>)> = None;
    loop {
        let target = readable[index];
        if cached
            .as_ref()
            .is_none_or(|(file, chosen, _)| *file != index || *chosen != *selection)
        {
            cached = Some((
                index,
                selection.clone(),
                patchset::prompt_preview(target, selection),
            ));
        }
        let preview = &cached.as_ref().expect("просмотр посчитан выше").2;
        clear_screen();
        banner();
        style::screen_title("ОКНО ПРОМПТА: ЧТО БУДЕТ ЗАПИСАНО");
        let width = style::width();
        let rows = match preview {
            Ok(preview) => {
                for line in header(preview, selection, width) {
                    println!("{line}");
                }
                println!();
                lines(preview, width)
            }
            Err(error) => {
                println!(
                    "  {} {}",
                    paint(Tone::Error, "не читается:"),
                    error.as_str()
                );
                println!();
                Vec::new()
            }
        };
        let pages = rows.len().div_ceil(PAGE).max(1);
        let page = (top / PAGE).min(pages - 1);
        let from = page * PAGE;
        for (tone, text) in rows.iter().skip(from).take(PAGE) {
            println!("  {}", paint(*tone, text));
        }
        if rows.is_empty() {
            println!("  {}", paint(Tone::Muted, "различий нет"));
        }
        println!();
        println!(
            "  {} {} · {}",
            paint(Tone::Muted, "файл:"),
            crate::system::env::display_path(&target.path),
            paint(Tone::Muted, &format!("страница {} из {}", page + 1, pages))
        );
        println!(
            "  {}",
            paint(
                Tone::Muted,
                "[Enter] далее  [b] назад  [1-6] пункт промпта  [t] другая цель  [0] назад"
            )
        );
        match prompt("  Действие: ").trim().to_lowercase().as_str() {
            "" | " " => {
                if from + PAGE < rows.len() {
                    top = from + PAGE;
                }
            }
            "b" => top = from.saturating_sub(PAGE),
            "0" | "q" => return,
            "t" => {
                index = (index + 1) % readable.len();
                top = 0;
            }
            other => match other.parse::<usize>() {
                Ok(number) if (1..=KEYS.len()).contains(&number) => {
                    selection.prompt = selection.prompt.toggle(KEYS[number - 1]);
                    // Полная замена промпта исключает точечные директивы: их
                    // участки к этому моменту стёрты.
                    if !selection.prompt.is_off() {
                        selection.pi.clear();
                        selection.clawgod.clear();
                    }
                    top = 0;
                }
                _ => {
                    println!("  Нужно 1-6, t, b, Enter или 0.");
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::preview;
    use crate::core::promptmode::Prompt;

    fn preview_for(prompt: Prompt) -> Preview {
        let planned = prompt.text().unwrap_or_default();
        preview::build(
            "файл".into(),
            "Artifacts are special".into(),
            planned,
            prompt,
        )
    }

    #[test]
    fn added_and_removed_lines_carry_signs_and_tones() {
        let preview = preview_for(Prompt::OFF.with(PromptMode::Pi));
        let lines = lines(&preview, 78);
        assert!(
            lines
                .iter()
                .any(|(tone, text)| *tone == Tone::Warn && text.starts_with("- ")),
            "удалённая строка не отмечена"
        );
        assert!(
            lines
                .iter()
                .any(|(tone, text)| *tone == Tone::Ok && text.starts_with("+ ")),
            "добавленная строка не отмечена"
        );
    }

    #[test]
    fn an_empty_selection_shows_the_original_text_only() {
        let preview = preview_for(Prompt::OFF);
        let lines = lines(&preview, 78);
        assert_eq!(lines.len(), 1);
        // Пустой набор ничего не пишет: исходная строка показана как удалённая.
        assert_eq!(lines[0].0, Tone::Warn);
        assert_eq!(lines[0].1, "- Artifacts are special");
    }

    #[test]
    fn long_lines_wrap_and_only_the_first_part_carries_the_sign() {
        let long = "word ".repeat(40);
        let mut preview = preview::build("файл".into(), String::new(), String::new(), Prompt::OFF);
        preview.diff.rows = vec![crate::core::preview::Row {
            kind: Kind::Added,
            text: long,
        }];
        preview.diff.added = 1;
        let lines = lines(&preview, 20);
        assert!(lines.len() > 1, "строка не разложена");
        assert!(lines[0].1.starts_with("+ "));
        for (_, text) in &lines[1..] {
            assert!(text.starts_with("  "), "продолжение с знаком: {text}");
            assert!(text.chars().count() <= 20, "строка шире окна: {text}");
        }
    }

    #[test]
    fn wrapping_keeps_every_word() {
        let text = "alpha beta gamma delta epsilon";
        let parts = wrap(text, 12);
        assert_eq!(parts.join(" ").split_whitespace().count(), 5);
        assert!(parts.iter().all(|part| part.chars().count() <= 12));
    }

    #[test]
    fn the_header_names_the_composition_and_the_dedupe_count() {
        let prompt = Prompt::OFF.with(PromptMode::Pi).with(PromptMode::Carbon);
        let preview = preview_for(prompt);
        let selection = patchset::Selection {
            prompt,
            region: true,
            ..Default::default()
        };
        let rows = header(&preview, &selection, 78);
        let text = rows.join("\n");
        assert!(text.contains("Промпт pi + Root-режим Carbon"), "{text}");
        assert!(text.contains("[✓] 1"), "пункт pi не отмечен: {text}");
        assert!(text.contains("[✓] 4"), "пункт Carbon не отмечен: {text}");
        assert!(text.contains("[ ] 3"), "пункт Argon отмечен зря: {text}");
        assert!(text.contains("Вместе с:"), "гейт региона не назван: {text}");
    }

    /// Точечный пункт меняет текст внутри другого шаблона: просмотр считает
    /// весь поведенческий промпт, поэтому изменение видно так же, как замена
    /// режима.
    #[test]
    fn pointwise_changes_appear_in_the_same_diff() {
        let before = "=== guidelines.tmpl ===\nAlways check KIs first.\nrest";
        let after = "=== guidelines.tmpl ===\nCheck KIs when useful.\nrest";
        let preview = preview::build(
            "исходный промпт в файле".into(),
            before.into(),
            after.into(),
            Prompt::OFF,
        );
        assert_eq!(
            preview.diff.to_text(),
            "  === guidelines.tmpl ===\n- Always check KIs first.\n+ Check KIs when useful.\n  rest\n"
        );
        assert!(preview.deduped.is_empty());
    }

    /// Готовый вид окна на реальном промпте: строки печатаются тестом и служат
    /// снимком того, что видит пользователь.
    #[test]
    fn the_window_renders_the_composed_prompt() {
        let prompt = Prompt::OFF.with(PromptMode::Pi).with(PromptMode::Carbon);
        let original = "=== artifacts.tmpl ===\nArtifacts are special markers for the agent.\n";
        let preview = preview::build(
            "исходный промпт из журнала (backup)".into(),
            original.into(),
            prompt.text().unwrap(),
            prompt,
        );
        let selection = patchset::Selection {
            prompt,
            ..Default::default()
        };
        let mut snapshot = String::new();
        for line in header(&preview, &selection, 78) {
            snapshot.push_str(&line);
            snapshot.push('\n');
        }
        snapshot.push('\n');
        for (tone, text) in lines(&preview, 78).into_iter().take(8) {
            snapshot.push_str(&format!("  {}{}\n", tone.icon(), text));
        }
        eprintln!("{snapshot}");
        assert!(snapshot.contains("Набор: Промпт pi + Root-режим Carbon"));
        // Pi и Carbon не делят ни одной строки, поэтому повторов в этом наборе
        // нет — и шапка молчит о них.
        assert!(preview.deduped.is_empty());
        assert!(!snapshot.contains("Повторы убраны:"));
        assert!(snapshot.contains("- Artifacts are special markers"));
        assert!(snapshot.contains("+ You are pi, a coding assistant"));
    }
}
