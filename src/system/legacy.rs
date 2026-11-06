//! Старые имена состояния после переименования проекта в Ultimate Antigravity Patcher.
//!
//! Переименование не должно оставлять уже настроенную машину без отката: машина,
//! на которой обход включён старым бинарником, хранит конфиги DNS, резервные копии
//! и журналы в каталогах со старым именем. Правило одно: новый каталог имеет
//! приоритет, старый остаётся читаемым, а при первой записи содержимое старого
//! переносится в новый (старый не удаляется — старый бинарник должен уметь
//! откатить то, что включал).

use std::fs;
use std::path::{Path, PathBuf};

/// Имя каталога состояния в этой версии.
pub const BRAND_DIR: &str = "UltimateAntigravityPatcher";
/// Имя каталога состояния до переименования.
pub const LEGACY_BRAND_DIR: &str = "AntigravityBypass";

/// Каталог для чтения: новый, если он существует; иначе старый, если он
/// существует; иначе новый (его ещё нет — состояние пустое).
pub fn read_root(base: &Path) -> PathBuf {
    let current = base.join(BRAND_DIR);
    if current.exists() {
        return current;
    }
    let legacy = base.join(LEGACY_BRAND_DIR);
    if legacy.exists() {
        return legacy;
    }
    current
}

/// Каталог для записи: всегда новый. Если новый пуст, а старый есть —
/// содержимое старого копируется в новый (лучшее усилие, без удаления первоисточника).
pub fn adopt_root(base: &Path) -> Result<PathBuf, String> {
    let current = base.join(BRAND_DIR);
    let legacy = base.join(LEGACY_BRAND_DIR);
    if !current.exists() && legacy.exists() {
        fs::create_dir_all(&current).map_err(|e| format!("Создать {}: {e}", current.display()))?;
        copy_missing(&legacy, &current)?;
    }
    Ok(current)
}

/// Копирует то, чего нет в приёмнике: перенос идемпотентен и не перетирает
/// более новые файлы нового каталога.
fn copy_missing(from: &Path, to: &Path) -> Result<(), String> {
    let entries = fs::read_dir(from).map_err(|e| format!("Читать {}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Читать {}: {e}", from.display()))?;
        let name = entry.file_name();
        let source = entry.path();
        let target = to.join(&name);
        let kind = entry.file_type().map_err(|e| format!("Тип {name:?}: {e}"))?;
        if kind.is_dir() {
            if target.exists() {
                copy_missing(&source, &target)?;
                continue;
            }
            fs::create_dir_all(&target)
                .map_err(|e| format!("Создать {}: {e}", target.display()))?;
            copy_missing(&source, &target)?;
        } else if !target.exists() {
            fs::copy(&source, &target).map_err(|e| format!("Копировать {}: {e}", source.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_prefers_the_new_directory_then_falls_back_to_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert_eq!(read_root(base), base.join(BRAND_DIR), "пусто — ждём новый");

        fs::create_dir_all(base.join(LEGACY_BRAND_DIR).join("network")).unwrap();
        fs::write(base.join(LEGACY_BRAND_DIR).join("network/config.json"), b"{}").unwrap();
        assert_eq!(read_root(base), base.join(LEGACY_BRAND_DIR));

        fs::create_dir_all(base.join(BRAND_DIR)).unwrap();
        assert_eq!(read_root(base), base.join(BRAND_DIR));
    }

    #[test]
    fn adoption_copies_legacy_state_without_touching_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let legacy = base.join(LEGACY_BRAND_DIR);
        fs::create_dir_all(legacy.join("network")).unwrap();
        fs::write(legacy.join("network/config.json"), b"{\"dns\":1}").unwrap();
        fs::write(legacy.join("hosts.bak"), b"original").unwrap();

        let root = adopt_root(base).unwrap();
        assert_eq!(root, base.join(BRAND_DIR));
        assert_eq!(
            fs::read(root.join("network/config.json")).unwrap(),
            b"{\"dns\":1}".to_vec()
        );
        assert_eq!(fs::read(root.join("hosts.bak")).unwrap(), b"original".to_vec());
        assert!(legacy.join("network/config.json").exists(), "первоисточник удалён");
    }

    #[test]
    fn adoption_never_overwrites_whats_already_in_the_new_directory() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let legacy = base.join(LEGACY_BRAND_DIR);
        let current = base.join(BRAND_DIR);
        fs::create_dir_all(legacy.join("network")).unwrap();
        fs::create_dir_all(current.join("network")).unwrap();
        fs::write(legacy.join("network/config.json"), "старый".as_bytes()).unwrap();
        fs::write(current.join("network/config.json"), "новый".as_bytes()).unwrap();

        adopt_root(base).unwrap();
        assert_eq!(
            fs::read(current.join("network/config.json")).unwrap(),
            "новый".as_bytes().to_vec()
        );
    }

    #[test]
    fn adoption_without_legacy_state_just_returns_the_new_directory() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert_eq!(adopt_root(base).unwrap(), base.join(BRAND_DIR));
        assert!(!base.join(BRAND_DIR).exists(), "пустой перенос не создаёт каталог");
    }
}
