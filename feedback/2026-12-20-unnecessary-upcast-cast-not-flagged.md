# diagnostics не предупреждает о лишнем `Cast` при up-casting (расхождение с компилятором)

- **Дата**: 2026-12-20
- **Источник**: E2E-сборка/серверный лог `OneShotDevaliada`, dayz-tester/orchestrator
- **Команда LSP**: `diagnostics` (client/server)
- **Severity**: improvement (низкий приоритет; warning, не ошибка)

## Симптом
`diagnostics` по `OneShotDevaliada/4_World/OSD_QuestModule.c` (client и server) —
**0 errors, 0 warnings**. Серверный компилятор Enforce выдаёт предупреждение:
```
SCRIPT    (W): @"OneShotDevaliada/4_World/osd_questmodule.c,3073": No need to use 'Cast' for up-casting
```
Код (`OSD_QuestModule.c:3073`):
```c
UndergroundStash stash = UndergroundStash.Cast(GetGame().CreateObjectEx("UndergroundStash", pos, ECE_PLACE_ON_SURFACE));
...
ItemBase stashItem = ItemBase.Cast(stash);
```
`UndergroundStash` наследует `ItemBase` (`scripts/4_world/entities/undergroundstash.c:1`:
`class UndergroundStash extends ItemBase`). `stash` уже статически имеет тип `UndergroundStash`,
поэтому `ItemBase.Cast(stash)` — up-cast к базовому классу; компилятор предупреждает, что
`Cast` не нужен (достаточно `ItemBase stashItem = stash;`).

## Ожидание
`diagnostics` должен выдавать **WARNING** (не ERROR) на `Target.Cast(expr)`, когда статический
тип `expr` известен и уже совпадает с целевым типом или является его наследником (up-cast /
no-op cast), — чтобы паритет с предупреждением компилятора `No need to use 'Cast' for up-casting`
позволял ловить лишние `Cast` до запуска сервера. Неизвестные/динамические типы и down-cast
(цель — наследник) не флагать.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:3073`,
  метод `SpawnTreasureStash(...)`.
- Иерархия: `scripts/4_world/entities/undergroundstash.c:1`
  (`class UndergroundStash extends ItemBase`), `scripts/4_world/entities/itembase.c:23`
  (`class ItemBase extends InventoryItem`).
- Аналогичные предупреждения компилятора в этот же запуск (для калибровки):
  `tR_Custom/tR_Devaliada/4_World/unrestrainhard/actionunrestrainself.c:9`,
  `devaliada/4_World/faction/styleinspector.c:78`,
  `devaliada/4_World/gunsmith/missionbaseworld.c:110`,
  `devaliada/5_Mission/missionserver.c:198,204`.

## Заметки
- Не дубль существующих файлов: здесь речь о предупреждении компилятора про избыточный
  `Cast` (up-cast), а не об ошибках типов/членов.
- Код строки 3073 существовал и раньше (коммит `58c246a`), замечание всплыло при проверке
  серверного лога после rework.

## Статус после ответа LSP-разработчика (index.md)
- **✅ Исправлено (2026-12-20):** бинарник `/opt/enf-lsp/enforce-script-lsp` обновлён
  (mtime 2026-12-20 07:24). Проверка `diagnostics --no-cache`:
  - client-профиль на `ItemBase.Cast(stash)` (где `stash: UndergroundStash extends ItemBase`) →
    `WARN: No need to use 'Cast' for up-casting: expression already has type 'UndergroundStash'
    (subclass of 'ItemBase')`;
  - server-профиль на `OSD_ActionDigOutStash.c:31` (`PlayerBase.Cast(action_data.m_Player)`, где
    `m_Player: PlayerBase`) → `WARN: No need to use 'Cast' for up-casting: expression already has
    type 'PlayerBase' (same as 'PlayerBase')`.
  Замечание закрыто; строка `OSD_QuestModule.c:3073` в моде также исправлена (`ItemBase stashItem = stash;`).
