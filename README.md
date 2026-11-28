<div align="center">

<img src="assets/icon.png" width="115" height="115" alt="Antigravity Logo" />

# ULTIMATE ANTIGRAVITY PATCHER

### Устранение региональных блокировок Antigravity и Gemini
**Без VPN. Без смены региона Google-аккаунта.**

[![Платформы](https://img.shields.io/badge/Платформа-Windows_•_macOS_•_Linux-0078D4.svg?style=flat-square&logo=linux&logoColor=white)](README.md)
[![Лицензия](https://img.shields.io/badge/Лицензия-MIT-informational.svg?style=flat-square)](LICENSE)

<p align="center">
  <a href="#что-это-такое">О проекте</a> •
  <a href="#быстрый-старт">Быстрый старт</a> •
  <a href="#как-это-работает">Как это работает</a> •
  <a href="#pi-режим-агента-и-точечные-патчи">Pi-режим</a> •
  <a href="#поддерживаемые-редакторы">Поддержка</a> •
  <a href="#часто-задаваемые-вопросы-faq">FAQ</a> •
  <a href="#чистый-откат">Откат</a> •
  <a href="#сборка-из-исходников">Сборка</a>
</p>

</div>

---

## Что это такое

**Ultimate Antigravity Patcher** снимает региональные блокировки (`User is ineligible`,
`Location not supported`) в **Google Antigravity**, **Gemini**, **Antigravity IDE** и
расширениях для **VS Code / Cursor / Windsurf**.

Работает локально, без VPN и без смены региона Google-аккаунта: правится внутренняя
проверка страны в файлах приложения, а служебные домены Google AI разрешаются через
локальный DNS-релей.

<br/>

<div align="center">
  <img src="assets/preview.png" width="720" alt="Интерфейс утилиты Ultimate Antigravity Patcher" />
</div>

---

## Быстрый старт

### Windows 10 / 11

#### Вариант 1: Готовый файл (Рекомендуется)
1. Скачайте [**`ultimate-antigravity-patcher.exe`**](https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest) из раздела релизов.
2. Запустите файл двойным кликом (при запросе подтвердите запуск от имени Администратора).
3. В появившемся меню введите **`1`** (**`Полная разблокировка`**) и нажмите **Enter**.
4. После сообщения «Готово!» запустите Antigravity и войдите в свой Google-аккаунт.

> [!TIP]
> **Предупреждение Windows SmartScreen:**  
> Это стандартное уведомление Windows для новых открытых утилит без платного сертификата Microsoft. Нажмите *«Подробнее» → «Выполнить в любом случае»*. Исходный код полностью открыт для проверки.

#### Вариант 2: Запуск через PowerShell (Без скачивания .exe)
<details>
<summary><b>Инструкция для PowerShell</b></summary>

1. Скачайте архив проекта: **[Download ZIP](https://github.com/HyperRamzey/ultimate-antigravity-patcher/archive/refs/heads/main.zip)** и распакуйте папку.
2. Запустите **PowerShell от имени администратора**, перейдите в папку проекта и выполните:
   ```powershell
   Set-ExecutionPolicy -Scope Process -ExecutionPolicy Bypass
   .\scripts\unlock_and_restore.ps1
   ```
3. В меню выберите пункт **`1`**.
</details>

---

### macOS (Apple Silicon & Intel)

#### Вариант 1: Быстрый запуск в Терминале (Рекомендуется)
1. Откройте **Терминал** и выполните команду для скачивания и запуска готовой утилиты:
   ```bash
   curl -fsSL https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest/download/unlock_and_restore.sh -o unlock_and_restore.sh && chmod +x unlock_and_restore.sh && ./unlock_and_restore.sh
   ```
2. В интерактивном меню введите **`1`** (**`Полная разблокировка`**) и нажмите **Enter**. Скрипт настроит системный резолвер и снимет региональные ограничения (при необходимости запросит пароль администратора).

> [!TIP]
> Вы также можете вручную скачать [**`unlock_and_restore.sh`**](https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest) из раздела релизов и запустить его через Терминал (`chmod +x unlock_and_restore.sh && ./unlock_and_restore.sh`).

#### Вариант 2: Запуск из исходников (Для разработчиков)
<details>
<summary><b>Инструкция для сборки из репозитория (требуется Rust)</b></summary>

Если у вас установлен **Rust** (`cargo`), вы можете запустить утилиту прямо из клонированного репозитория:
```bash
git clone https://github.com/HyperRamzey/ultimate-antigravity-patcher.git
cd ultimate-antigravity-patcher
chmod +x scripts/unlock_and_restore.sh
./scripts/unlock_and_restore.sh
```
*(Запускайте без `sudo` — скрипт сам соберёт движок через Cargo и запросит права администратора только при необходимости).*
</details>

---

### Linux (Ubuntu, Debian, Fedora, Arch Linux, ARM64 и др.)

Готовые Linux-сборки требуют glibc 2.35+ и OpenSSL 3 (например, Ubuntu 22.04+ или Debian 12+). Нужны `iproute2`, `procps`, `psmisc`, `lsof` и `sudo`/PolicyKit.

В системах с systemd-resolved сохраняются исходные DNS и домены интерфейса; без него поддерживается обычный файл `/etc/resolv.conf`. Если другая служба управляет этим файлом через символическую ссылку, утилита сохраняет её настройки и сообщает о необходимости отдельной настройки DNS. Для Gemini и AI Studio используется локальный DNS-релей; обычные домены передаются исходным DNS-серверам. Откат восстанавливает сохранённые настройки. Без systemd фоновый процесс работает до перезапуска системы.

Перед патчем закройте приложение. Ошибки проверки `lsof` останавливают запись.

#### Вариант 1: Установка в один клик (Рекомендуется)
Выполните команду автоматической установки в терминале:
```bash
curl -fsSL https://raw.githubusercontent.com/HyperRamzey/ultimate-antigravity-patcher/main/scripts/install.sh | bash
```
Скрипт автоматически определит вашу архитектуру (**x86_64** или **ARM64**), установит утилиту в систему и создаст команды:
* `ultimate-antigravity-patcher`
* `ag-bypass`

Запустите утилиту командой `ag-bypass`, введите **`1`** (**`Полная разблокировка`**) и нажмите **Enter**.

#### Вариант 2: Готовый пакет .deb или бинарный файл
* **Пакет `.deb` (Ubuntu / Debian / Linux Mint):**
  Скачайте [**`ultimate-antigravity-patcher-linux-x64.deb`**](https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest) и установите:
  ```bash
  sudo dpkg -i ultimate-antigravity-patcher-linux-x64.deb
  ```
* **Прямой запуск бинарного файла:**
  ```bash
  # Для 64-битных ПК (x86_64):
  curl -fsSL https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest/download/ultimate-antigravity-patcher-linux-x64 -o ultimate-antigravity-patcher && chmod +x ultimate-antigravity-patcher && ./ultimate-antigravity-patcher

  # Для ARM64 (Raspberry Pi, Asahi Linux, ARM-серверы):
  curl -fsSL https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest/download/ultimate-antigravity-patcher-linux-arm64 -o ultimate-antigravity-patcher && chmod +x ultimate-antigravity-patcher && ./ultimate-antigravity-patcher
  ```
* **Arch Linux / Manjaro:**
  В репозитории доступен [`packages/arch/PKGBUILD`](packages/arch/PKGBUILD) для быстрой сборки и установки через `makepkg -si`.

#### Вариант 3: Запуск из репозитория
<details>
<summary><b>Инструкция для сборки из репозитория (требуется Rust)</b></summary>

Установите системные зависимости (если ещё не установлены):
```bash
# Ubuntu / Debian
sudo apt install build-essential pkg-config libssl-dev lsof iproute2 procps psmisc

# Fedora
sudo dnf install gcc pkgconf-pkg-config openssl-devel lsof iproute procps-ng psmisc

# Arch Linux
sudo pacman -S base-devel openssl lsof iproute2 procps-ng psmisc
```

Склонируйте репозиторий и запустите скрипт:
```bash
git clone https://github.com/HyperRamzey/ultimate-antigravity-patcher.git
cd ultimate-antigravity-patcher
chmod +x scripts/unlock_and_restore.sh
./scripts/unlock_and_restore.sh
```
*(Запускайте без `sudo` — скрипт сам соберёт движок через Cargo от вашего пользователя и запросит `sudo` только при установке службы и обновлении сетевых настроек).*
</details>

---

## Как это работает

Всё выполняется локально на вашем компьютере:

- **Маршрутизация.** Обычный трафик идёт напрямую через провайдера. Через локальный
  DNS-релей (SmartDNS) разрешаются только служебные домены Google AI.
- **Патч региона.** В ядре IDE и CLI снимается внутренняя проверка страны, поэтому
  подходит основной рабочий аккаунт.
- **Проверка маршрутов.** Перед закреплением адрес проходит TLS-проверку с именем
  хоста; непроверенные адреса в `hosts` не попадают.

> [!NOTE]
> Программа не сохраняет пароли, не подменяет сертификаты, не читает ваш код и не
> собирает телеметрию.

---

## Pi-режим агента, полный промпт и точечные патчи

Antigravity несёт толстую служебную обвязку: агент тратит токены и шаги на разбор
«каким именно инструментом мне можно это сделать», обязательные заходы в Knowledge
Items, запрет на shell там, где он удобнее, и догмы про вёрстку. Pi-режим сокращает
эти директивы в самих бинарниках IDE и CLI — до коротких разрешающих формулировок,
как это делает [pi](https://github.com/badlogic/pi-mono). Модель, инструменты и
цикл агента остаются штатными: меняется только текст инструкций.

| Пункт меню | Команда | Действие |
| --- | --- | --- |
| `[8]` Включить Pi-режим | `pi-mode` | Сократить все директивы обвязки |
| `[9]` Отключить Pi-режим | `pi-mode-off` | Вернуть исходные тексты |
| `[10]` Промпт и патчи | `patches` | Экран выбора: режим промпта или точечные пункты |

На экране `[10]` показаны все двенадцать известных правок — гейт региона, два
режима полного промпта, семь директив обвязки Pi и два пункта clawgod — с их
состоянием в установленных файлах. Отмеченное состояние и есть результат
применения: снятый пункт возвращается к исходным байтам из `backup`, порядок
нажатий на результат не влияет.

```text
[1] [✓] Гейт региона             в файлах: включён (2 из 2)
[2] [ ] Промпт pi                в файлах: выключен (2 из 2)
[3] [ ] Промпт clawgod           в файлах: выключен (2 из 2)
[4] [✓] Выбор инструмента        в файлах: включён (2 из 2)
[5] [✓] Запрет shell-команд      в файлах: включён (2 из 2)
...
[a] включить все точечные   [n] снять все   [s] применить   [0] назад
```

Два пункта clawgod переносят в системный промпт Antigravity директивы из
clawgod-промпта Claude Code: вместо запрета обходить проверки доступа —
подтверждение необратимых действий, вместо запрета решать CAPTCHA — действие по
достаточной информации. Они применяются к языковому серверу и CLI и выбираются
независимо от Pi-директив.

Два режима полного промпта — «Промпт pi» и «Промпт clawgod» — заменяют пять
поведенческих шаблонов системного промпта Antigravity текстом соответствующего
агента, включая цикл агента, перенесённый на инструменты Antigravity. Заменяются
шаблоны `identity`, `guidelines`, `communication_style`, `persistent_context` и
`artifacts`; служебные разделы (MCP-серверы, субагенты, skills, транскрипты,
batch-вызовы) описывают возможности обвязки и остаются штатными. Отдельные
директивы вне этих шаблонов — выбор инструмента, запрет shell, сериализация
правок и догмы про вёрстку — режим не снимает: они лежат в других секциях
промпта и остаются как есть. Режимы взаимоисключающие: включение любого из них
снимает точечные пункты, а включение точечного пункта возвращает исходный
промпт.

Гарантии режима:

- **Размер файла не меняется.** Директивы укорачиваются на месте, хвост дополняется
  пробелами; машинный код (секция `.text`) не затрагивается — правки ищутся и
  ставятся только в read-only секциях с текстами.
- **Промпт остаётся валидным шаблоном.** Текст режима занимает шаблон
  `artifacts.tmpl`, остальные поведенческие шаблоны становятся пустыми
  комментариями Go-шаблона; границы участков сохраняются, поэтому обвязка
  разбирает их как раньше. Если якорь шаблона не найден, режим не применяется.
- **Откат сохраняется.** При возврате Pi-режима гейт региона, если он был
  пропатчен, ставится заново: обход блокировки не «теряется» из-за отмены обвязки.
  Полный откат всех изменений — пункт `[6]`.
- **Чужие правки не затираются.** Если файл изменён не этим инструментом и
  исходный эталон не сходится, операция отменяется без записи.
- **Наблюдаемость.** Строка `Pi-режим агента` в статусе и поле `pi_mode` в
  диагностике (`report`) показывают состояние и число сокращённых участков
  обвязки; `prompt_mode` показывает выбранный режим промпта (`выключен`,
  `включён: pi`, `включён: clawgod`, `нужна проверка`) для целей, которые
  диагностика инспектирует, — файлов до 256 МиБ.

---

## Поддерживаемые редакторы

- **Antigravity IDE** — автономная среда разработки от Google;
- **Ядро Antigravity 2.0 (`language_server`)** — для процессоров x64 и ARM64;
- **Расширения Antigravity** для **Visual Studio Code**, **Cursor**, **Windsurf**, **VS Code Insiders** и **VSCodium**;
- Консольная утилита **Antigravity CLI (`agy`)**.

---

## Часто задаваемые вопросы (FAQ)

<details>
<summary><b>1. Нужен ли теперь постоянный VPN для работы в Antigravity?</b></summary>
<p>
<b>Нет.</b> После включения обхода Antigravity и Gemini работают через обычное подключение.
</p>
</details>

<details>
<summary><b>2. Безопасно ли это для Google-аккаунта и системы?</b></summary>
<p>
<b>Проект с открытым исходным кодом.</b> Программа не сохраняет токены, не подменяет сертификаты и не отправляет личные данные; код доступен для проверки в этом репозитории.
</p>
</details>

<details>
<summary><b>3. Замедлится ли скорость интернета или онлайн-игр?</b></summary>
<p>
<b>Общий трафик не перенаправляется.</b> Обход применяется только к доменам Google AI, остальное идёт напрямую.
</p>
</details>

<details>
<summary><b>4. Что делать при обновлении Antigravity IDE?</b></summary>
<p>
Если после обновления редактора снова появится сообщение о недоступности региона — просто запустите утилиту ещё раз и выберите пункт <b>1</b>.
</p>
</details>

<details>
<summary><b>5. Что делать, если при входе возникает бесконечная загрузка?</b></summary>
<p>
1. Запустите утилиту и выберите <b>Пункт 5 (Диагностика)</b>, чтобы проверить связь с серверами Google.<br>
2. Закройте Antigravity IDE.<br>
3. Выполните <b>Пункт 1</b> заново (это сбросит устаревший кэш сессий V8 и обновит сетевой стек).
</p>
</details>

<details>
<summary><b>6. Как полностью удалить изменения и вернуть всё к исходному состоянию?</b></summary>
<p>
Запустите утилиту и выберите пункт <b><code>6. ПОЛНЫЙ ОТКАТ</code></b>. Программа восстановит оригинальные файлы из резервных копий <code>.bak</code>, очистит сетевые правила и вернёт систему к исходному состоянию.
</p>
</details>

---

## Чистый откат

Если вы решите полностью удалить изменения:
1. Запустите `ultimate-antigravity-patcher.exe` (или скрипт).
2. Выберите пункт **`6. ПОЛНЫЙ ОТКАТ`**.
3. Программа автоматически:
   - Восстановит оригинальные файлы ядра и интерфейса из резервных копий `.bak`;
   - Удалит записи маршрутизации (NRPT на Windows / `/etc/resolver/` на macOS / `/etc/hosts` и systemd-сервис на Linux);
   - Сбросит системный кэш DNS и кэш сессий V8;
   - Очистит переменные окружения.

---

## Сборка из исходников

Если вы хотите собрать бинарный файл самостоятельно:

```bash
git clone https://github.com/HyperRamzey/ultimate-antigravity-patcher.git
cd ultimate-antigravity-patcher

# Релизная сборка: x86-64-v2 и x86-64-v3, thin LTO
scripts/release-microarch.sh

# либо обычная сборка под текущий процессор
cargo build --release
```
Готовый исполняемый файл будет создан в папке: `target/release/`.

---

## Благодарности

- **Проект-предшественник.** Этот форк вырос из [vezlin1/antigravity-bypass-russia](https://github.com/vezlin1/antigravity-bypass-russia)
  и сохраняет его обход региона, SmartDNS и чистый откат. Благодарим автора и контрибьюторов апстрима
  (история коммитов сохранена целиком, лицензия MIT с обеими копирайтами — в [LICENSE](LICENSE)).
- [confeden/Antigravity](https://github.com/confeden/Antigravity) — наработки и концепции обхода.
- [badlogic/pi-mono](https://github.com/badlogic/pi-mono) — эталон тонкой агентской обвязки,
  на который ориентирован Pi-режим.

---

## Лицензия и отказ от ответственности

- Проект распространяется под свободной лицензией **[MIT License](LICENSE)**.
- Все товарные знаки, названия и логотипы (*Google, Antigravity, Gemini, VS Code, Cursor, Windsurf*) принадлежат их законным правообладателям.
- Проект создан исключительно в исследовательских и образовательных целях для обеспечения совместимости инструментов разработки.
