# `modded class` вне модуля оригинала не ловится (LSP 0 errors, компилятор DayZ — `Unknown type`)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (Target damage), dayz-dev
- **Команда LSP**: `diagnostics` (`--root /home/devalio/dayz/Work/dayz-devaliada`, `--profile client|server`)
- **Severity**: high (сервер/клиент падает на компиляции модуля, LSP молчит)

## Симптом
Если объявить `modded class X` в script-модуле, отличном от модуля, где объявлен `X`,
LSP выдаёт `0 errors / 0 warnings`, а реальный компилятор DayZ падает.

Воспроизведение (реальный инцидент):
- `src/mods/OneShotDevaliada/4_World/OSD_TargetDamage.c`:
  ```enforce
  #ifdef SERVER
  modded class EntityAI
  {
      bool m_OSD_TargetProcessed;
      ref OSD_TargetDamageState m_OSD_TargetDamageState;
      OSD_TargetDamageState OSD_EnsureTargetDamageState() { ... }
  }
  #endif
  ```
- `EntityAI` объявлен в ванильном `3_Game` (`scripts/3_game/entities/entityai.c:115`), а не в `4_World`.
- `lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server diagnostics src/mods/OneShotDevaliada/4_World/OSD_TargetDamage.c` → **0 errors, 0 warnings** (в обоих профилях).
- Сервер (`profiles-mods-free/script_2026-12-19_22-55-53.log`):
  ```
  SCRIPT (E): @"OneShotDevaliada/4_World/osd_targetdamage.c,63": Unknown type 'EntityAI'
  Can't compile "World" script module!
  OneShotDevaliada/4_World/osd_targetdamage.c(63): Unknown type 'EntityAI'
  SCRIPT (E): Failed to load entities script!
  ```
  Дальше каскад `Virtual Machine Exception ... EntityAIType.InitConstructionDataTypeHolder`.

При переносе того же файла в `3_Game` (`src/mods/OneShotDevaliada/3_Game/OSD_TargetDamage.c`)
сервер компилируется нормально.

## Ожидание
Для `modded class X` проверять, что `X` объявлен в том же script-модуле (Game/World/Mission),
что и файл с `modded class` (или в более раннем? — фактически Enfusion требует совпадения
модуля для `modded`-расширения). Если нет — Error в diagnostics:
`modded class 'EntityAI' is declared in module 'Game' (3_Game), but file belongs to 'World' (4_World)`
(аналогично для `modded class` от dependency-модов). Помнить про `#ifdef`-профили.

## Заметки
- Это не про `files[]`/root (см. `2026-12-18-module-files-not-indexed.md`): файл был в модуле
  `4_World`, LSP его видел и анализировал, но не проверял правило «`modded class` должен быть
  в модуле оригинала».
- Поле/метод `modded EntityAI` перенесены в `3_Game`, поля видны из `4_World` (проверено сборкой).

## Список non-moddable (engine) классов: калибровка 2026-12-26

Изначально список состоял из 7 задокументированных имён (`Object`, `Entity`, `EntityAI`, `Man`,
`Human`, `DayZPlayer`, `InventoryItem`); остальные требовали подтверждения компилятором.
Калибровка на DayZServer 1.30 (см. `docs/research/enforce-non-moddable-classes.md`,
`tools/e2e/discover_non_moddable.py`) подтвердила **274 non-moddable класса** в
`3_Game`/`4_World`/`5_Mission` (222 + 52 + 0): 185 из эвристического среза + 89 из полного
адаптивного прогона 5972 классов. Список хранится в `src/non_moddable.rs`;
`nonModdableClasses` добавляет имена сверх него. 141 `other_error` (129 неактивных
`#ifdef`-веток, 10 шаблонных, `Liquid`) остаются вне списка.

Проверка выполняется **в парсере** (`Parser::parse_class`): `modded class <non-modable>` добавляет
recoverable critical error `Engine class 'X' cannot be modded at line N` в `parser.errors`
(AST строится дальше; LSP публикует как `DiagnosticSeverity::ERROR`, не lint).
Module mismatch (`modded class` в другом script-модуле) остаётся в
`modded_class_diagnostics` как ERROR. Unit-тесты: `modded class WeatherPhenomenon`/`EntityAI` →
ERROR; `modded class ItemBase`/`DayZGame`/`MissionServer` → ok.