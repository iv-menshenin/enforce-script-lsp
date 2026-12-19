# LSP не включает файлы мода в модуль (`File is not included in any module's files[]`) → нет кросс-файловой резолюции

- **Дата**: 2026-12-18
- **Источник**: клиентские логи HUD (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: high (диагностика по файлам мода почти бесполезна: только внутрифайловые ошибки)

## Симптом
`diagnostics` по каждому файлу `OneShotDevaliada` выдаёт warning
`File is not included in any module's files[] — excluded from compilation`, а все символы,
определённые в других файлах того же мода, — как `Undefined identifier`:

- `OSDMissionLog` (определён в `4_World/OSD_Log.c`) — undefined в `OSD_QuestModule.c`;
- `RPC_OSD_QUEST_*` (`3_Game/OSD_Constants.c`) — undefined в `OSD_QuestModule.c`;
- `OSD_QuestModule`, `OSD_ObjectiveDispatch`, `OSD_ObjectiveState`, `OSD_QuestState`,
  `OSD_ObjectiveCheck` — undefined в `OSD_QuestHUD.c` / `OSD_QuestModule.c`;
- `m_WgtRoot`, `ShowWindow`, `HideWindow` (базовый ванильный класс `UIScriptedWindow`,
  `3_game/tools/uiscriptedwindow.c`) — undefined в `OSD_QuestHUD.c`;
- `m_WgtRoot`/`MainWindow` — поле базового класса не находится.

Пример вывода (`diagnostics 4_World/OSD_QuestModule.c`): **0 errors, 20 warnings**, из них
большинство — `Undefined identifier 'OSDMissionLog'`, `'RPC_OSD_QUEST_*'`, `'OSD_QuestState'`,
`'OSD_ObjectiveDispatch'`. По `OSD_QuestHUD.c`: `Undefined identifier 'm_WgtRoot'`,
`'HideWindow'`, `'ShowWindow'`, `'OSD_QuestModule'`, `'OSD_ObjectiveDispatch'`.

## Ожидание
Файлы мода должны индексироваться как один модуль (World/Mission), чтобы:
- не было warning `File is not included in any module's files[]`;
- символы из соседних файлов модуля резолвились (`OSDMissionLog`, `RPC_*`, классы);
- поля/методы базовых классов (`m_WgtRoot`, `ShowWindow`/`HideWindow` из `UIScriptedWindow`)
  резолвились.

## Минимальное воспроизведение
Структура мода (PBO root = `src/mods/OneShotDevaliada`, `config.cpp` в корне мода):
```
src/mods/OneShotDevaliada/
├── config.cpp            # CfgPats/CfgMods, см. ниже
├── 3_Game/OSD_Constants.c, OSD_Log?...
├── 4_World/OSD_Log.c, OSD_QuestModule.c, ...
└── 5_Mission/GUI/OSD_QuestHUD.c, MissionGameplay.c, ...
```

`config.cpp`:
```c
class CfgMods
{
    class OneShotDevaliada
    {
        ...
        class defs
        {
            class gameScriptModule   { value = ""; files[] = {"OneShotDevaliada/3_Game"}; };
            class worldScriptModule  { value = ""; files[] = {"OneShotDevaliada/4_World"}; };
            class missionScriptModule{ value = ""; files[] = {"OneShotDevaliada/5_Mission"}; };
        };
    };
};
```

Похоже, LSP либо не парсит `CfgMods.<mod>.defs.<module>.files[]`, либо не сопоставляет
`files[] = {"OneShotDevaliada/<dir>"}` с реальными подкаталогами `src/mods/OneShotDevaliada/<dir>`.
При этом ванильные/Expansion файлы LSP видит и резолвит (их файлы индексируются), т.е. проблема
именно с подключением файлов мода через `config.cpp`.

## Заметки
- Практическая цена: на эти warning'и перестаёшь смотреть, а `diagnostics` по файлам мода
  фактически ловит только внутрифайловые синтаксические ошибки. При этом реальные ошибки этого
  же файла оно не поймало (`Formula too complex`, `Incompatible parameter`,
  `Bad type 'OSD_JsonConfig'`) — см. `2026-12-18-formula-too-complex-not-caught.md`.
- Желательно также, чтобы `m_WgtRoot`/`ShowWindow`/`HideWindow` из `UIScriptedWindow`
  (`3_game/tools/uiscriptedwindow.c`) резолвились — это ванильный базовый класс, а не
  натив; сейчас поля/методы базы дают `Undefined identifier`.
