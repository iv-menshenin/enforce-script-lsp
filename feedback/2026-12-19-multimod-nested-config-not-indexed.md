# Файлы мода с вложенным `config.cpp` не индексируются как модуль (ложные `Undefined member`)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (Target damage / AllowedWeapon), dayz-dev
- **Команда LSP**: `diagnostics` (`--root /home/devalio/dayz/Work/dayz-devaliada`, `--profile server`)
- **Severity**: high (файл исключён из компиляции → ложные ERROR в активном коде монорепо)

## Симптом
В монорепо `dayz-devaliada` мод `tR_Custom` лежит в `src/mods/tR_Custom/`, его `config.cpp`
задаёт `files[]` относительно `src/mods`:

```cpp
// src/mods/tR_Custom/config.cpp
class defs {
    class worldScriptModule {
        files[] = { "tR_Custom/tR_Devaliada/4_World" };
    };
};
```

При диагностике файла этого мода с `--root` на корень репозитория:

```bash
/opt/enf-lsp/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server \
  diagnostics src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c
```

выдаётся:

```
WARN  1: File is not included in any module's files[] — excluded from compilation
ERROR 14: Undefined member 'DM_GetBotsCount' on type 'OSD_ObjectiveToComplete' at line 14
ERROR 49: Undefined member 'DM_GetBotsCount' on type 'OSD_ObjectiveToComplete' at line 49
```

`DM_GetBotsCount` — поле `modded class OSD_ObjectiveToComplete` из
`src/mods/tR_Custom/tR_Devaliada/3_Game/BanditCamp/DM_BanditCampModel.c`; оно не попадает в
индекс/окружение, потому что файлы `tR_Custom` не признаны частью модуля.

Проверено также:
- `--root .../src/mods` — те же WARN + 2 ERROR;
- `--root .../src/mods/tR_Custom` — WARN + 5 ERROR (`Undefined member 'IsCompleted'/'FindData'` и т.п.
  у `OSD_ObjectiveDispatch`, т.е. базовый мод не в окружении).

При этом `OneShotDevaliada` (config в `src/mods/OneShotDevaliada/config.cpp`, `files[] =
"OneShotDevaliada/4_World"`) с тем же `--root` на корень репозитория диагностируется нормально
(`0 errors`). Разница — в расположении/резолве путей `files[]` для вложенного мода.

## Ожидание
LSP должен определять модуль/`files[]` для `config.cpp` в `src/mods/<Mod>/config.cpp` так же,
как для `src/mods/OneShotDevaliada/config.cpp` (резолв `files[]` относительно родителя каталога
мода / `src/mods`, либо автоопределение модуля по ближайшему `config.cpp`). Файл
`OSD_ObjectiveDispatch_BanditCamp.c` не должен получать WARN «excluded from compilation», а его
`modded`-поля из соседних файлов того же мода должны быть видны.

## Воспроизведение (кратко)
- `src/mods/tR_Custom/config.cpp` + `files[] = "tR_Custom/tR_Devaliada/4_World"`;
- `src/mods/tR_Custom/tR_Devaliada/3_Game/BanditCamp/DM_BanditCampModel.c` — `modded class
  OSD_ObjectiveToComplete { ... DM_GetBotsCount() ... }`;
- `diagnostics` на `OSD_ObjectiveDispatch_BanditCamp.c` с `--root /home/devalio/dayz/Work/dayz-devaliada`
  `--profile server` → WARN + 2 ERROR (см. выше).

## Попутные мелочи (low)

1. **`references` игнорирует `includeDeclaration: True`** (`lsp_query.py` шлёт его в
   `textDocument/references`): на объявлении `OnPlayerDied` (`OSD_QuestModule.c:1716`) выдача
   содержит только 2 вызова (`:1201`, `PlayerBase.c:42`), саму декларацию `:1716` — нет.
   Ожидание: либо включать декларацию при `includeDeclaration: true`, либо не отправлять флаг /
   задокументировать поведение.
2. **`lsp_query.py <subcommand> --help` не показывает глобальные флаги**: `references --help` и
   `document-symbols --help` печатают только `file [line col]`, без `--root`/`--profile`/`--limit`
   (хотя они работают до/после подкоманды). Из-за этого при исследовании возникли ложные выводы
   «`document-symbols` не принимает `--profile`». Достаточно добавить epilog/usage с глобальными
   опциями или упомянуть их в `add_parser(...)`.
3. **`symbols <общее слово> --limit N`**: первые N результатов идут из dependency roots
   (например, `symbols EEHitBy --limit 20` — все Expansion, ваниль за пределами). Полезен фильтр
   `--scope workspace|dependencies` или сортировка по корню.
