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

/// Исполняемые файлы в каталог состояния не переносим: службу ставит свой
/// бинарник сама, а старый форвардер в новом каталоге только мешает.
const STATE_SKIP: &[&str] = &[
    "ag_dns",
    "antigravity-bypass-russia",
    "antigravity-bypass-russia.exe",
];

/// Каталог для чтения: новый, если он существует; иначе старый, если он
/// существует; иначе новый (его ещё нет — состояние пустое).
pub fn read_root(base: &Path) -> PathBuf {
    let current = base.join(BRAND_DIR);
    if current.exists() {
        // Повышенный запуск мог оставить здесь файлы root: читающему запуску
        // это чиним на месте, иначе он не увидит собственный конфиг.
        repair_ownership(base, &current);
        return current;
    }
    let legacy = base.join(LEGACY_BRAND_DIR);
    if legacy.exists() {
        return legacy;
    }
    current
}

/// Перенос состояния службы из старого каталога в новый: идемпотентно,
/// исходник остаётся, исполняемые файлы не копируются.
pub fn adopt_state(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("Создать {}: {e}", to.display()))?;
    copy_missing(from, to)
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
    repair_ownership(base, &current);
    Ok(current)
}

/// Каталог пользователя, созданный повышенным запуском, не должен оставаться
/// собственником root: обычный запуск не сможет прочитать свой конфиг. Владелец
/// берётся из base (например ~/.config); чужие файлы не трогаем.
pub fn repair_ownership(base: &Path, dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(base_owner) = fs::metadata(base) else {
            return;
        };
        if base_owner.uid() == 0 {
            return; // базовый каталог принадлежит root — чинить не для кого
        }
        repair_owned_by_root(dir, base_owner.uid(), base_owner.gid());
    }
    #[cfg(not(unix))]
    {
        let _ = (base, dir);
    }
}

#[cfg(unix)]
fn repair_owned_by_root(dir: &Path, uid: u32, gid: u32) {
    use std::os::unix::fs::MetadataExt;
    if fs::symlink_metadata(dir)
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
    {
        chown(dir, uid, gid);
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if fs::symlink_metadata(&path)
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
        {
            chown(&path, uid, gid);
        }
        if is_dir {
            repair_owned_by_root(&path, uid, gid);
        }
    }
}

#[cfg(unix)]
fn chown(path: &Path, uid: u32, gid: u32) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    // Best effort: без прав на chown ничего не меняем.
    unsafe { libc::lchown(name.as_ptr(), uid as libc::uid_t, gid as libc::gid_t) };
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
        if STATE_SKIP.contains(&name.to_str().unwrap_or(""))
            || name == *crate::system::service::EXE_NAME
        {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| format!("Тип {name:?}: {e}"))?;
        if kind.is_dir() {
            if target.exists() {
                copy_missing(&source, &target)?;
                continue;
            }
            fs::create_dir_all(&target)
                .map_err(|e| format!("Создать {}: {e}", target.display()))?;
            copy_missing(&source, &target)?;
        } else if !target.exists() {
            fs::copy(&source, &target)
                .map_err(|e| format!("Копировать {}: {e}", source.display()))?;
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
        fs::write(
            base.join(LEGACY_BRAND_DIR).join("network/config.json"),
            b"{}",
        )
        .unwrap();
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
        assert_eq!(
            fs::read(root.join("hosts.bak")).unwrap(),
            b"original".to_vec()
        );
        assert!(
            legacy.join("network/config.json").exists(),
            "первоисточник удалён"
        );
    }

    #[test]
    fn service_state_adoption_skips_executables() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("legacy");
        let current = dir.path().join("current");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("proxy_rank.conf"), b"ranked").unwrap();
        fs::write(legacy.join("iface.conf"), b"2").unwrap();
        fs::write(legacy.join("ag_dns"), b"\x7fELFold").unwrap();

        adopt_state(&legacy, &current).unwrap();
        assert_eq!(
            fs::read(current.join("proxy_rank.conf")).unwrap(),
            b"ranked"
        );
        assert_eq!(fs::read(current.join("iface.conf")).unwrap(), b"2");
        assert!(
            !current.join("ag_dns").exists(),
            "старый форвардер не должен попадать в новый каталог"
        );
        assert!(legacy.join("ag_dns").exists(), "исходник службы удалён");
    }

    #[cfg(unix)]
    #[test]
    fn ownership_repair_leaves_owners_it_should_not_touch() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let brand = base.join(BRAND_DIR);
        fs::create_dir_all(brand.join("network")).unwrap();
        let file = brand.join("network/network.json");
        fs::write(&file, b"{}").unwrap();

        repair_ownership(base, &brand);
        let kept = fs::metadata(&file).unwrap();
        assert_eq!(fs::metadata(base).unwrap().uid(), kept.uid());
        assert_eq!(fs::metadata(&brand).unwrap().uid(), kept.uid());
        // Несуществующий каталог и пустой base не должны паниковать.
        repair_ownership(base, &base.join("absent"));
        repair_ownership(&base.join("absent-base"), &brand);
    }

    /// Настоящий ремонт работает только под root: файл root в каталоге
    /// пользователя чинится на владельца каталога.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn ownership_repair_returns_root_owned_state_to_the_user() {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(unsafe { libc::geteuid() }, 0, "нужен root");
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let brand = base.join(BRAND_DIR);
        fs::create_dir_all(brand.join("network")).unwrap();
        let file = brand.join("network/network.json");
        fs::write(&file, b"{}").unwrap();
        assert_eq!(fs::metadata(&file).unwrap().uid(), 0);

        repair_ownership(base, &brand);

        let owner = fs::metadata(base).unwrap();
        assert_ne!(owner.uid(), 0, "base должен принадлежать не root");
        assert_eq!(fs::metadata(&brand).unwrap().uid(), owner.uid());
        assert_eq!(fs::metadata(&file).unwrap().uid(), owner.uid());
        assert_eq!(fs::metadata(&file).unwrap().gid(), owner.gid());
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
        assert!(
            !base.join(BRAND_DIR).exists(),
            "пустой перенос не создаёт каталог"
        );
    }
}
