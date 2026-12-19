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

## Список non-moddable (engine) классов: источник и что проверять

В `botorama/docs/codeguide.md` (раздел «готчи» — «Движковые классы НЕЛЬЗЯ `modded`») зафиксированы:
- цепочка персонажа (3_Game, все движковые): `Object → Entity → EntityAI → Man → Human → DayZPlayer`
  (первый скриптовый — `DayZPlayerImplement` в 4_World);
- предметная цепочка: `InventoryItem` (3_Game) — движковый (первый скриптовый — `ItemBase` в 4_World).

В самой ванильной иерархии также встречаются `ObjectTyped`, `Pawn`, `Person`
(`FEATURE_NETWORK_RECONCILIATION`) и creature-классы 3_Game (`DayZCreature`/`DayZCreatureAI`/
`DayZInfected`/`DayZAnimal`) — их принадлежность к engine class стоит подтвердить рантаймом/компилятором,
прежде чем добавлять в default-список.

Предложение по реализации:
1. В `src/lint.rs` (или semantic) при `Declaration::Class` с модификатором `modded`, если имя в
   multiple non-moddable списка → ERROR `Engine class 'X' cannot be modded` на строке класса.
2. Default-список — документированные выше (`Object`, `Entity`, `EntityAI`, `Man`, `Human`,
   `DayZPlayer`, `InventoryItem`) + настройка `enforceScriptLsp.nonModdableClasses` для расширения
   без пересборки LSP.
3. Дополнительно — правило «`modded class X` в другом script-модуле, чем объявление `X`»
   (`Unknown type 'X'` на компиляторе); тоже ERROR.
4. Unit-тесты: `modded class EntityAI {}` → error; `modded class ItemBase {}` / `class EntityAI {}` → ok.
