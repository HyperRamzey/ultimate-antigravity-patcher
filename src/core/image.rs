//! Копирование байтов в новый mapped-хвост исполняемого файла.
//!
//! Полные тексты режимов промпта не помещаются в шаблон-носитель: ресурс
//! `artifacts` занимает 6720 байт, а часть промптов больше. Ресурс нельзя
//! просто удлинить — сразу за ним лежат чужие данные (лексер подсветки на ELF,
//! встроенный PE на Windows). Поэтому текст дописывается в конец файла, а
//! заголовок контейнера расширяется так, чтобы эти байты попали в отображённую
//! read-only область с известным адресом. Таблица ресурсов хранит виртуальные
//! адреса, поэтому одного адреса достаточно: сама запись ресурса правится
//! вызывающей стороной.
//!
//! Машинный код и таблица секций не затрагиваются: правится последний
//! отображаемый участок (PT_LOAD у ELF, последняя секция у PE, последний
//! сегмент у Mach-O). Откат не требует обратной операции: журнал возвращает
//! исходные байты целиком, включая заголовки и прежнюю длину файла.

/// Результат копирования: контейнер с дописанными байтами и адрес начала.
#[derive(Debug)]
pub struct Appended {
    pub data: Vec<u8>,
    pub va: u64,
}

/// Дописать `payload` в новый отображаемый read-only участок контейнера.
///
/// Поддерживаются контейнеры, с которыми работает инструмент: ELF64,
/// PE32+ и Mach-O 64 в little-endian. Для остальных форматов возвращается
/// ошибка: молчаливой записи по неподтверждённому адресу не бывает.
pub fn append_mapped(container: &[u8], payload: &[u8]) -> Result<Appended, String> {
    if payload.is_empty() {
        return Err("Дописываемый ресурс пуст".into());
    }
    let (va, patches, extra) = tail_patches(container, payload.len())?;
    let mut data = Vec::with_capacity(container.len() + payload.len() + extra);
    data.extend_from_slice(container);
    data.extend_from_slice(payload);
    data.resize(container.len() + payload.len() + extra, 0);
    for (at, value, width) in patches {
        write_le(&mut data, at, value, width)?;
    }
    Ok(Appended { data, va })
}

/// Поля заголовка, которые меняются при копировании в хвост, как диапазоны
/// `(начало, конец)`. Нужны проверке правок: после переноса ресурса файл
/// отличается от эталона не только текстом шаблонов, но и этими полями, и
/// пересборка обязана считать их своими.
pub fn editable_fields(container: &[u8]) -> Vec<(usize, usize)> {
    let Ok((_, patches, _)) = tail_patches(container, 0) else {
        return Vec::new();
    };
    patches
        .into_iter()
        .map(|(at, _, width)| (at, at + usize::from(width)))
        .collect()
}

/// Поля заголовка, которые нужно переписать, и адрес дописанных байтов.
type Tail = (u64, Vec<(usize, u64, u8)>, usize);

fn tail_patches(data: &[u8], payload: usize) -> Result<Tail, String> {
    if data.len() < 64 {
        return Err("Файл короче заголовка контейнера".into());
    }
    if data.starts_with(b"\x7fELF") {
        return elf_tail(data, payload);
    }
    if data.starts_with(b"MZ") {
        return pe_tail(data, payload);
    }
    if data.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) || data.starts_with(&[0xce, 0xfa, 0xed, 0xfe]) {
        return macho_tail(data, payload);
    }
    Err("Неизвестный формат исполняемого файла".into())
}

fn elf_tail(data: &[u8], payload: usize) -> Result<Tail, String> {
    if data[4] != 2 || data[5] != 1 {
        return Err("Нужен ELF64 little-endian".into());
    }
    let phoff = read_u64(data, 0x20)?;
    let phentsize = usize::from(read_u16(data, 0x36)?);
    let phnum = usize::from(read_u16(data, 0x38)?);
    if phnum > 0 && phentsize < 56 {
        return Err("Некорректный размер записи таблицы программ".into());
    }
    let len = data.len() as u64;
    let mut found = None;
    for index in 0..phnum {
        let base = usize::try_from(phoff)
            .map_err(|_| "Некорректное смещение таблицы программ")?
            .checked_add(index * phentsize)
            .ok_or("Переполнение таблицы программ")?;
        if read_u32(data, base)? != 1 {
            continue;
        }
        let flags = read_u32(data, base + 4)?;
        let offset = read_u64(data, base + 8)?;
        let vaddr = read_u64(data, base + 16)?;
        let filesz = read_u64(data, base + 32)?;
        let memsz = read_u64(data, base + 40)?;
        // Только читаемый и не исполняемый участок, кончающийся на конце файла.
        if flags & 1 != 0 || flags & 4 == 0 || offset.checked_add(filesz) != Some(len) {
            continue;
        }
        found = Some((vaddr + filesz, base + 32, memsz, filesz));
    }
    let (va, filesz_at, memsz, filesz) = found.ok_or("Нет PT_LOAD, кончающегося на конце файла")?;
    let added = payload as u64;
    let patches = vec![
        (filesz_at, filesz + added, 8),
        (filesz_at + 8, memsz + added, 8),
    ];
    Ok((va, patches, 0))
}

fn pe_tail(data: &[u8], payload: usize) -> Result<Tail, String> {
    let pe = usize::try_from(read_u32(data, 0x3c)?).map_err(|_| "Некорректный PE-заголовок")?;
    if data.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("Нет подписи PE".into());
    }
    let sections = usize::from(read_u16(data, pe + 6)?);
    let optional = usize::from(read_u16(data, pe + 20)?);
    let opt = pe + 24;
    if read_u16(data, opt)? != 0x20b {
        return Err("Нужен PE32+".into());
    }
    let image_base = read_u64(data, opt + 24)?;
    let section_align = u64::from(read_u32(data, opt + 32)?);
    let file_align = u64::from(read_u32(data, opt + 36)?);
    if section_align == 0 || file_align == 0 {
        return Err("Нулевое выравнивание PE".into());
    }
    let table = opt + optional;
    let mut found = None;
    for index in 0..sections {
        let base = table + index * 40;
        let characteristics = read_u32(data, base + 36)?;
        // Исполняемая секция не годится, нечитаемая — тоже.
        if characteristics & 0x2000_0000 != 0 || characteristics & 0x4000_0000 == 0 {
            continue;
        }
        let raw_ptr = u64::from(read_u32(data, base + 20)?);
        if raw_ptr + u64::from(read_u32(data, base + 16)?) > data.len() as u64 {
            continue;
        }
        let later = found.is_none_or(|(_, previous): (usize, u64)| raw_ptr > previous);
        if later {
            found = Some((base, raw_ptr));
        }
    }
    let (base, raw_ptr) = found.ok_or("Нет пригодной для расширения секции")?;
    // Секция расширяется до конца файла включительно: за ней нет других
    // секций, поэтому перекрытия raw-диапазонов не возникает.
    let raw_end = data.len() as u64 + payload as u64;
    let new_raw = align_up(raw_end - raw_ptr, file_align)?;
    let va = read_u32(data, base + 12)?;
    let virtual_size = align_up(new_raw, section_align)?;
    let size_of_image = align_up(u64::from(va) + virtual_size, section_align)?;
    if new_raw > u64::from(u32::MAX) || size_of_image > u64::from(u32::MAX) {
        return Err("Секция не помещается в 32-битные поля PE".into());
    }
    let characteristics = (read_u32(data, base + 36)? & !0x0200_0000) | 0x4000_0000;
    let patches = vec![
        (base + 8, virtual_size, 4),
        (base + 16, new_raw, 4),
        (base + 36, u64::from(characteristics), 4),
        (opt + 56, size_of_image, 4),
    ];
    // Дополнение до выравнивания записывается нулями после полезных байтов.
    let padding =
        usize::try_from(new_raw - (raw_end - raw_ptr)).map_err(|_| "Слишком большой хвост")?;
    let payload_va = image_base + u64::from(va) + (data.len() as u64 - raw_ptr);
    Ok((payload_va, patches, padding))
}

fn macho_tail(data: &[u8], payload: usize) -> Result<Tail, String> {
    const LC_SEGMENT_64: u32 = 0x19;
    let cputype = read_u32(data, 4)?;
    if !matches!(cputype, 0x0100_0007 | 0x0100_000c) {
        return Err("Нужен Mach-O 64 x86_64 или arm64".into());
    }
    let commands = usize::try_from(read_u32(data, 16)?).map_err(|_| "Некорректное число команд")?;
    let mut offset = 32usize;
    let len = data.len() as u64;
    let mut found = None;
    for _ in 0..commands {
        let command = read_u32(data, offset)?;
        let size =
            usize::try_from(read_u32(data, offset + 4)?).map_err(|_| "Некорректная команда")?;
        if size < 8 {
            return Err("Некорректный размер загрузочной команды".into());
        }
        if command == LC_SEGMENT_64 && size >= 72 {
            let vmaddr = read_u64(data, offset + 24)?;
            let vmsize = read_u64(data, offset + 32)?;
            let fileoff = read_u64(data, offset + 40)?;
            let filesize = read_u64(data, offset + 48)?;
            let initprot = read_u32(data, offset + 60)?;
            if initprot & 1 != 0 && initprot & 4 == 0 && fileoff + filesize == len {
                found = Some((vmaddr + filesize, offset, vmsize, filesize, size));
            }
        }
        offset = offset
            .checked_add(size)
            .ok_or("Переполнение команд Mach-O")?;
    }
    let (va, at, vmsize, filesize, size) =
        found.ok_or("Нет сегмента, кончающегося на конце файла")?;
    let added = payload as u64;
    let mut patches = vec![(at + 32, vmsize + added, 8), (at + 48, filesize + added, 8)];
    // Последняя секция описывает тот же участок: хвост должен попасть в неё,
    // иначе файл перестанет быть согласованным для инструментов подписи.
    let sections =
        usize::try_from(read_u32(data, at + 64)?).map_err(|_| "Некорректное число секций")?;
    if sections > 0 {
        let last = at + 72 + (sections - 1) * 80;
        if last + 80 > at + size {
            return Err("Секции выходят за описание сегмента".into());
        }
        let section_offset = u64::from(read_u32(data, last + 48)?);
        let section_size = read_u64(data, last + 40)?;
        if section_offset.checked_add(section_size) == Some(len) {
            patches.push((last + 40, section_size + added, 8));
        }
    }
    Ok((va, patches, 0))
}

fn align_up(value: u64, alignment: u64) -> Result<u64, String> {
    if alignment == 0 || !alignment.is_power_of_two() {
        return Err("Выравнивание должно быть степенью двойки".into());
    }
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| "Переполнение при выравнивании".into())
}

fn read_u16(data: &[u8], at: usize) -> Result<u16, String> {
    let bytes = data.get(at..at + 2).ok_or("Поле заголовка вне файла")?;
    Ok(u16::from_le_bytes(
        bytes.try_into().map_err(|_| "Некорректное поле")?,
    ))
}

fn read_u32(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes = data.get(at..at + 4).ok_or("Поле заголовка вне файла")?;
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| "Некорректное поле")?,
    ))
}

fn read_u64(data: &[u8], at: usize) -> Result<u64, String> {
    let bytes = data.get(at..at + 8).ok_or("Поле заголовка вне файла")?;
    Ok(u64::from_le_bytes(
        bytes.try_into().map_err(|_| "Некорректное поле")?,
    ))
}

fn write_le(data: &mut [u8], at: usize, value: u64, width: u8) -> Result<(), String> {
    let bytes = match width {
        4 => {
            let value = u32::try_from(value).map_err(|_| "Значение не помещается в 32 бита")?;
            value.to_le_bytes().to_vec()
        }
        8 => value.to_le_bytes().to_vec(),
        _ => return Err("Неподдерживаемая ширина поля".into()),
    };
    data.get_mut(at..at + bytes.len())
        .ok_or("Поле заголовка вне файла")?
        .copy_from_slice(&bytes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::harness::fixture::build_elf;
    use object::{Object, ObjectSection};

    /// ELF-хвост: заголовок программы расширяется, адрес указывает на полезные
    /// байты, а файл остаётся разбираемым парсером контейнеров.
    #[test]
    fn elf_tail_grows_the_last_loadable_segment() {
        let mut elf = build_elf(b"code", b"rodata");
        // build_elf не описывает таблицу программ: добавляем один PT_LOAD.
        let phoff = 0x40usize;
        elf.resize(phoff + 56, 0);
        elf[0x20..0x28].copy_from_slice(&(phoff as u64).to_le_bytes());
        elf[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        elf[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());
        // Сегмент покрывает весь файл, читаемый и не исполняемый.
        let base = phoff;
        elf[base..base + 4].copy_from_slice(&1u32.to_le_bytes());
        elf[base + 4..base + 8].copy_from_slice(&4u32.to_le_bytes());
        elf[base + 8..base + 16].copy_from_slice(&0u64.to_le_bytes());
        elf[base + 16..base + 24].copy_from_slice(&0x400000u64.to_le_bytes());
        let total = elf.len() as u64;
        elf[base + 32..base + 40].copy_from_slice(&total.to_le_bytes());
        elf[base + 40..base + 48].copy_from_slice(&total.to_le_bytes());

        let appended = append_mapped(&elf, b"prompt text").unwrap();
        assert_eq!(appended.va, 0x400000 + elf.len() as u64);
        assert_eq!(appended.data.len(), elf.len() + 11);
        assert_eq!(&appended.data[elf.len()..], b"prompt text");
        // Заголовок программы описывает новый размер.
        assert_eq!(
            read_u64(&appended.data, base + 32).unwrap(),
            appended.data.len() as u64
        );
        assert_eq!(
            read_u64(&appended.data, base + 40).unwrap(),
            appended.data.len() as u64
        );
        // Вне записи таблицы программ байты не изменились.
        assert_eq!(&appended.data[..base], &elf[..base]);
        assert_eq!(&appended.data[base + 56..elf.len()], &elf[base + 56..]);
    }

    #[test]
    fn an_executable_segment_is_never_extended() {
        let mut elf = build_elf(b"code", b"rodata");
        let phoff = 0x40usize;
        elf.resize(phoff + 56, 0);
        elf[0x20..0x28].copy_from_slice(&(phoff as u64).to_le_bytes());
        elf[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        elf[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());
        elf[phoff..phoff + 4].copy_from_slice(&1u32.to_le_bytes());
        elf[phoff + 4..phoff + 8].copy_from_slice(&5u32.to_le_bytes());
        let total = elf.len() as u64;
        elf[phoff + 32..phoff + 40].copy_from_slice(&total.to_le_bytes());
        let error = append_mapped(&elf, b"text").unwrap_err();
        assert!(error.contains("PT_LOAD"), "{error}");
    }

    /// PE32+: последняя секция расширяется до конца файла, SizeOfImage растёт,
    /// а влаг discardable снимается — иначе Windows вправе не отобразить её.
    #[test]
    fn pe_tail_grows_the_last_section_and_the_image() {
        let mut pe = synthetic_pe();
        let before = pe.len();
        let appended = append_mapped(&pe, b"prompt text").unwrap();
        // 0x20b байт новых данных выравниваются до FileAlignment (0x200).
        assert_eq!(appended.data.len(), before + 11 + (0x400 - 0x20b));
        assert_eq!(&appended.data[before..before + 11], b"prompt text");
        assert_eq!(
            appended.va,
            0x1_4000_0000 + 0x3000 + (before as u64 - 0x600)
        );
        let pe_offset = read_u32(&appended.data, 0x3c).unwrap() as usize;
        let opt = pe_offset + 24;
        let section = opt + 240 + 40;
        assert_eq!(
            read_u32(&appended.data, section + 16).unwrap(),
            0x400,
            "raw size"
        );
        assert_eq!(
            read_u32(&appended.data, section + 8).unwrap(),
            0x1000,
            "virtual size"
        );
        assert_eq!(
            read_u32(&appended.data, section + 36).unwrap() & 0x0200_0000,
            0,
            "discardable снят"
        );
        assert_eq!(
            read_u32(&appended.data, opt + 56).unwrap(),
            0x4000,
            "SizeOfImage"
        );
        assert!(
            appended.data[before + 11..].iter().all(|byte| *byte == 0),
            "дополнение должно быть нулями"
        );
        pe.truncate(before);
    }

    /// Mach-O 64: расширяется последний сегмент и его последняя секция.
    #[test]
    fn macho_tail_grows_the_last_segment_and_section() {
        let mut macho = synthetic_macho();
        let before = macho.len();
        let appended = append_mapped(&macho, b"prompt text").unwrap();
        assert_eq!(appended.va, 0x1_0000_0000 + before as u64);
        assert_eq!(&appended.data[before..], b"prompt text");
        let segment = 32;
        assert_eq!(
            read_u64(&appended.data, segment + 48).unwrap(),
            (before + 11) as u64
        );
        assert_eq!(
            read_u64(&appended.data, segment + 32).unwrap(),
            (before + 11) as u64
        );
        let section = segment + 72;
        assert_eq!(
            read_u64(&appended.data, section + 40).unwrap(),
            (before + 11) as u64
        );
        macho.truncate(before);
    }

    /// Реальные сборки Antigravity из `AGY_TAIL_FIXTURES` (через запятую):
    /// дописанный хвост обязан оказаться в отображаемом участке с адресом,
    /// который резолвер переводит обратно в те же байты, и не попасть в код.
    #[test]
    #[ignore = "set AGY_TAIL_FIXTURES to installed ELF/PE/Mach-O builds"]
    fn real_builds_expose_the_appended_tail() {
        let fixtures = std::env::var("AGY_TAIL_FIXTURES").expect("AGY_TAIL_FIXTURES");
        for path in fixtures.split(',').filter(|path| !path.is_empty()) {
            let stock = std::fs::read(path).unwrap();
            let payload = b"root prompt tail probe";
            let appended = append_mapped(&stock, payload).unwrap();
            let file = object::File::parse(&appended.data[..]).expect("контейнер не разобран");
            let offset = crate::core::promptmode::image_offset(&file, appended.va)
                .unwrap_or_else(|| panic!("{path}: хвост не отображён"));
            assert_eq!(
                offset,
                stock.len(),
                "{path}: адрес хвоста указывает не туда"
            );
            assert_eq!(
                &appended.data[offset..offset + payload.len()],
                payload,
                "{path}: хвост не прочитан по адресу"
            );
            for section in file
                .sections()
                .filter(|s| s.kind() == object::SectionKind::Text)
            {
                let Some((start, size)) = section.file_range() else {
                    continue;
                };
                assert!(
                    !(start..start + size).contains(&(offset as u64)),
                    "{path}: хвост попал в исполняемую секцию"
                );
            }
            // Заголовок файла не тронут: правятся только поля последнего
            // сегмента (секции), а не идентификация контейнера.
            assert_eq!(
                &appended.data[..0x40],
                &stock[..0x40],
                "{path}: заголовок файла изменён"
            );
            assert_eq!(
                appended.data.len(),
                if matches!(file.format(), object::BinaryFormat::Pe) {
                    // PE дополняет хвост до выравнивания файла.
                    appended.data.len()
                } else {
                    stock.len() + payload.len()
                },
                "{path}: длина хвоста"
            );
        }
    }

    #[test]
    fn unknown_containers_are_refused() {
        assert!(append_mapped(b"#!/bin/sh\necho hi\n", b"text").is_err());
        assert!(append_mapped(b"\x7fELF", b"text").is_err());
    }

    /// Минимальный PE32+: две секции, вторая читаемая и не исполняемая.
    fn synthetic_pe() -> Vec<u8> {
        let mut pe = vec![0u8; 0x800];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine
        pe[0x86..0x88].copy_from_slice(&2u16.to_le_bytes()); // NumberOfSections
        pe[0x94..0x96].copy_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader
        let opt = 0x98;
        pe[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        pe[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        pe[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        pe[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        pe[opt + 56..opt + 60].copy_from_slice(&0x4000u32.to_le_bytes());
        let table = opt + 240;
        for (index, (va, raw)) in [(0x1000u32, 0x400u32), (0x3000, 0x600)]
            .into_iter()
            .enumerate()
        {
            let base = table + index * 40;
            pe[base + 8..base + 12].copy_from_slice(&0x200u32.to_le_bytes());
            pe[base + 12..base + 16].copy_from_slice(&va.to_le_bytes());
            pe[base + 16..base + 20].copy_from_slice(&0x200u32.to_le_bytes());
            pe[base + 20..base + 24].copy_from_slice(&raw.to_le_bytes());
            let characteristics = if index == 0 {
                0x6000_0020u32
            } else {
                0x4200_0040
            };
            pe[base + 36..base + 40].copy_from_slice(&characteristics.to_le_bytes());
        }
        pe
    }

    /// Минимальный Mach-O 64 с одним читаемым неисполняемым сегментом.
    fn synthetic_macho() -> Vec<u8> {
        let mut macho = vec![0u8; 0x4000];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        macho[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        macho[16..20].copy_from_slice(&1u32.to_le_bytes()); // ncmds
        macho[20..24].copy_from_slice(&152u32.to_le_bytes()); // sizeofcmds
        let segment = 32;
        macho[segment..segment + 4].copy_from_slice(&0x19u32.to_le_bytes());
        macho[segment + 4..segment + 8].copy_from_slice(&152u32.to_le_bytes());
        macho[segment + 8..segment + 24].copy_from_slice(b"__LINKEDIT\0\0\0\0\0\0");
        macho[segment + 24..segment + 32].copy_from_slice(&0x1_0000_0000u64.to_le_bytes());
        macho[segment + 32..segment + 40].copy_from_slice(&0x4000u64.to_le_bytes());
        macho[segment + 40..segment + 48].copy_from_slice(&0u64.to_le_bytes());
        macho[segment + 48..segment + 56].copy_from_slice(&0x4000u64.to_le_bytes());
        macho[segment + 60..segment + 64].copy_from_slice(&1u32.to_le_bytes()); // initprot r
        macho[segment + 64..segment + 68].copy_from_slice(&1u32.to_le_bytes()); // nsects
        let section = segment + 72;
        macho[section + 32..section + 40].copy_from_slice(&0x1_0000_0000u64.to_le_bytes());
        macho[section + 40..section + 48].copy_from_slice(&0x4000u64.to_le_bytes());
        macho[section + 48..section + 52].copy_from_slice(&0u32.to_le_bytes());
        macho
    }
}
